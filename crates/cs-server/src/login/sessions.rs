use std::collections::{HashMap, hash_map::Entry};
use std::sync::{Arc, Mutex, PoisonError};

use cs_proto::DisconnectReason;
use cs_storage::AccountId;
use tokio::sync::watch;
use tokio::time::Instant;

#[derive(Debug, Clone, Copy)]
enum Status {
    Pending,
    Online,
    Ending(DisconnectReason),
    HandedOff { expiry: Instant, finished: bool },
    Finished,
}

/// Shared by the login and world roles.
///
/// After redeeming a ticket with `TicketStore::consume`, the world role calls
/// [Self::claim]. If another session won the claim, ask its owner to
/// [disconnect](ExistingSession::disconnect_duplicate), then
/// [wait for teardown](ExistingSession::wait_finished) before retrying the claim.
/// Activate the new lease when admitting the player and keep it through the
/// character save and transport teardown.
#[derive(Debug, Default)]
pub struct SessionRegistry {
    sessions: Mutex<HashMap<AccountId, watch::Sender<Status>>>,
}

impl SessionRegistry {
    /// Reserve the account during authentication. A pending claim is allowed to
    /// resolve before a contender is told the account is already online.
    pub async fn claim(self: &Arc<Self>, account: AccountId) -> Result<SessionLease, ExistingSession> {
        self.claim_inner(account, false).await
    }

    /// Claim after authenticated ticket redemption. A racing login can issue another
    /// ticket before this claim. Once its old transport is gone, the redeemed
    /// claimant need not wait for that second ticket to expire.
    pub(crate) async fn claim_world(
        self: &Arc<Self>,
        account: AccountId,
    ) -> Result<SessionLease, ExistingSession> {
        self.claim_inner(account, true).await
    }

    async fn claim_inner(
        self: &Arc<Self>,
        account: AccountId,
        redeemed: bool,
    ) -> Result<SessionLease, ExistingSession> {
        loop {
            let mut pending = {
                let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
                if sessions.get(&account).is_some_and(|status| {
                    matches!(*status.borrow(), Status::HandedOff { expiry, finished } if Instant::now() >= expiry || (redeemed && finished))
                }) {
                    sessions.remove(&account);
                }

                match sessions.entry(account) {
                    Entry::Vacant(entry) => {
                        let (status, events) = watch::channel(Status::Pending);
                        entry.insert(status.clone());
                        return Ok(SessionLease {
                            registry: self.clone(),
                            account,
                            status,
                            events,
                        });
                    }
                    Entry::Occupied(entry) => {
                        let status = entry.get();
                        if !matches!(*status.borrow(), Status::Pending) {
                            return Err(ExistingSession(status.clone()));
                        }
                        status.subscribe()
                    }
                }
            };
            let _ = pending
                .wait_for(|status| !matches!(status, Status::Pending))
                .await;
        }
    }
}

/// Handle to an older session. Request a disconnect after queuing the duplicate-login reply.
#[derive(Debug)]
pub struct ExistingSession(watch::Sender<Status>);

impl ExistingSession {
    pub fn disconnect_duplicate(&self) {
        self.0.send_if_modified(|status| {
            if matches!(status, Status::Online) {
                *status = Status::Ending(DisconnectReason::DuplicateLogin);
                true
            } else {
                false
            }
        });
    }

    /// Wait until the owner drops its lease following transport teardown and any save.
    /// After a handoff, an outstanding ticket can still reserve the account.
    pub async fn wait_finished(&self) {
        let _ = self
            .0
            .subscribe()
            .wait_for(|status| {
                matches!(
                    status,
                    Status::Finished | Status::HandedOff { finished: true, .. }
                )
            })
            .await;
    }
}

/// Keep this lease through transport teardown and any world save.
#[derive(Debug)]
pub struct SessionLease {
    registry: Arc<SessionRegistry>,
    account: AccountId,
    status: watch::Sender<Status>,
    events: watch::Receiver<Status>,
}

impl SessionLease {
    pub fn activate(&self) {
        self.status.send_if_modified(|status| {
            if matches!(status, Status::Pending) {
                *status = Status::Online;
                true
            } else {
                false
            }
        });
    }

    /// Resolves once the owner has been asked to end the session, leaving the request for
    /// [`Self::end_requested`] to take (SRV-010A: a session waiting on its zone stops waiting).
    pub(crate) async fn ending(&self) {
        let mut events = self.events.clone();
        let _ = events
            .wait_for(|status| matches!(status, Status::Ending(_)))
            .await;
    }

    /// Wait for the owner to be asked to end the session.
    pub async fn end_requested(&mut self) -> DisconnectReason {
        match self
            .events
            .wait_for(|status| matches!(status, Status::Ending(_)))
            .await
        {
            Ok(status) => match *status {
                Status::Ending(reason) => reason,
                _ => DisconnectReason::Other,
            },
            Err(_) => DisconnectReason::Other,
        }
    }

    pub(super) fn handoff(&self, expiry: Instant) -> Option<Handoff> {
        let transferred = self.status.send_if_modified(|status| {
            if matches!(status, Status::Online) {
                *status = Status::HandedOff {
                    expiry,
                    finished: false,
                };
                true
            } else {
                false
            }
        });
        transferred.then(|| Handoff {
            registry: self.registry.clone(),
            account: self.account,
            status: self.status.clone(),
        })
    }
}

impl Drop for SessionLease {
    fn drop(&mut self) {
        let mut sessions = self
            .registry
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        self.status.send_modify(|status| match status {
            Status::HandedOff { finished, .. } => *finished = true,
            _ => *status = Status::Finished,
        });
        if let Entry::Occupied(entry) = sessions.entry(self.account)
            && entry.get().same_channel(&self.status)
            && matches!(*self.status.borrow(), Status::Finished)
        {
            entry.remove();
        }
    }
}

/// A ticket keeps the account reserved even after the login transport closes.
pub(super) struct Handoff {
    registry: Arc<SessionRegistry>,
    pub(super) account: AccountId,
    status: watch::Sender<Status>,
}

impl Drop for Handoff {
    fn drop(&mut self) {
        let mut sessions = self
            .registry
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Entry::Occupied(entry) = sessions.entry(self.account)
            && entry.get().same_channel(&self.status)
        {
            entry.remove();
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::time::Duration;
    use tokio::time::timeout;

    #[tokio::test]
    async fn late_login_lease_drop_does_not_remove_the_world_lease() {
        let registry = Arc::new(SessionRegistry::default());
        let account = AccountId(1);
        let login = registry.claim(account).await.unwrap();
        login.activate();
        let ticket = login.handoff(Instant::now() + Duration::from_secs(30)).unwrap();
        let old = registry.claim(account).await.unwrap_err();

        drop(ticket);
        let mut world = registry.claim(account).await.unwrap();
        world.activate();
        drop(login);
        old.wait_finished().await;

        let existing = registry.claim(account).await.unwrap_err();
        existing.disconnect_duplicate();
        assert_eq!(world.end_requested().await, DisconnectReason::DuplicateLogin);
        assert!(timeout(Duration::ZERO, existing.wait_finished()).await.is_err());
        drop(world);
        existing.wait_finished().await;
        assert!(registry.claim(account).await.is_ok());
    }

    /// SES-003: a login whose claim is still pending (its password being checked) is let finish
    /// before a contender is answered: once it is online the contender finds it already online,
    /// and once it fails the contender takes the account.
    #[tokio::test]
    async fn ses_003_a_contender_waits_for_a_pending_claim_to_resolve() {
        let registry = Arc::new(SessionRegistry::default());
        let account = AccountId(2);
        for succeeds in [true, false] {
            let first = registry.claim(account).await.unwrap();
            let contender = tokio::spawn({
                let registry = registry.clone();
                async move { registry.claim(account).await }
            });
            for _ in 0..10 {
                tokio::task::yield_now().await;
            }
            assert!(!contender.is_finished(), "succeeds {succeeds}");
            if succeeds {
                first.activate();
                let existing = contender.await.unwrap().unwrap_err();
                existing.disconnect_duplicate();
                drop(first);
                existing.wait_finished().await;
            } else {
                drop(first);
                drop(contender.await.unwrap().unwrap());
            }
        }
        assert!(registry.claim(account).await.is_ok());
    }

    /// SES-006 with SES-010: a world ticket keeps the account reserved after the login
    /// connection closes, until the ticket is redeemed or expires: another login finds it already
    /// online, while the redeeming world claim takes it at once.
    #[tokio::test(start_paused = true)]
    async fn ses_006_an_issued_ticket_keeps_the_account_until_redeemed_or_expired() {
        let registry = Arc::new(SessionRegistry::default());
        let account = AccountId(3);
        for redeemed in [true, false] {
            let login = registry.claim(account).await.unwrap();
            login.activate();
            let ticket = login.handoff(Instant::now() + Duration::from_secs(30)).unwrap();
            assert_eq!(ticket.account, account);
            drop(login);
            let held = registry.claim(account).await.unwrap_err();
            held.wait_finished().await;
            let world = if redeemed {
                registry.claim_world(account).await.unwrap()
            } else {
                tokio::time::advance(Duration::from_secs(30)).await;
                registry.claim(account).await.unwrap()
            };
            drop(ticket);
            world.activate();
            assert!(registry.claim(account).await.is_err(), "redeemed {redeemed}");
            drop(world);
        }
    }
}
