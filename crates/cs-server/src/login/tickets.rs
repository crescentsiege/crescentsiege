use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fmt;
use std::net::IpAddr;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use cs_storage::{AccountId, WorldId};
use tokio::time::Instant;
use tracing::warn;

use super::sessions::{Handoff, SessionLease};

const TOMBSTONE_TTL: Duration = Duration::from_secs(300);
const FULL_LOG_INTERVAL: Duration = Duration::from_secs(60);
type Token = [u8; 32];

/// Failure consuming a world ticket (SES-006).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum TicketError {
    #[error("world ticket has expired")]
    Expired,
    #[error("world ticket has already been used")]
    Used,
    #[error("world ticket is unknown")]
    Forged,
    #[error("world ticket belongs to a different IP address")]
    WrongIp,
    #[error("world ticket belongs to a different world")]
    WrongWorld,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum IssueError {
    #[error("world ticket store is full")]
    Full,
    #[error("could not generate a world ticket")]
    Random,
    #[error("the login session is ending")]
    SessionEnding,
}

struct LiveTicket {
    handoff: Handoff,
    ip: IpAddr,
    world: WorldId,
    expiry: Instant,
}

#[derive(Default)]
struct Entries {
    live: HashMap<Token, LiveTicket>,
    expirations: BTreeSet<(Instant, Token)>,
    retired: HashMap<Token, TicketError>,
    retirement_order: VecDeque<(Instant, Token)>,
    next_full_log: Option<Instant>,
}

impl Entries {
    fn prune(&mut self, now: Instant) {
        while let Some(&(expiry, token)) = self.expirations.first() {
            if now < expiry {
                break;
            }
            self.remove_live(&token);
            if now - expiry < TOMBSTONE_TTL {
                self.retire(token, TicketError::Expired, now);
            }
        }
        while let Some(&(retired, token)) = self.retirement_order.front() {
            if now - retired < TOMBSTONE_TTL {
                break;
            }
            self.retirement_order.pop_front();
            self.retired.remove(&token);
        }
    }

    fn remove_live(&mut self, token: &Token) -> Option<LiveTicket> {
        let ticket = self.live.remove(token)?;
        self.expirations.remove(&(ticket.expiry, *token));
        Some(ticket)
    }

    fn retire(&mut self, token: Token, error: TicketError, now: Instant) {
        self.retired.insert(token, error);
        self.retirement_order.push_back((now, token));
    }
}

/// In-process store shared by the login and world roles.
pub struct TicketStore {
    lifetime_secs: u16,
    capacity: usize,
    entries: Mutex<Entries>,
}

impl fmt::Debug for TicketStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TicketStore")
            .field("lifetime_secs", &self.lifetime_secs)
            .field("capacity", &self.capacity)
            .finish_non_exhaustive()
    }
}

impl TicketStore {
    pub(crate) fn new(lifetime_secs: u16, capacity: usize) -> Self {
        Self {
            lifetime_secs,
            capacity,
            entries: Mutex::default(),
        }
    }

    pub(crate) const fn lifetime_secs(&self) -> u16 {
        self.lifetime_secs
    }

    pub(crate) fn issue(
        &self,
        lease: &SessionLease,
        ip: IpAddr,
        world: WorldId,
    ) -> Result<Token, IssueError> {
        loop {
            let mut token = [0; 32];
            getrandom::fill(&mut token).map_err(|_| IssueError::Random)?;
            let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            let now = Instant::now();
            entries.prune(now);
            if entries.live.len() >= self.capacity {
                let log = entries.next_full_log.is_none_or(|next| now >= next);
                if log {
                    entries.next_full_log = Some(now + FULL_LOG_INTERVAL);
                }
                drop(entries);
                if log {
                    warn!(capacity = self.capacity, %ip, time = super::now(), "world ticket issuance refused at capacity");
                }
                return Err(IssueError::Full);
            }

            if entries.live.contains_key(&token) || entries.retired.contains_key(&token) {
                continue;
            }
            let expiry = now + Duration::from_secs(u64::from(self.lifetime_secs));
            let handoff = lease.handoff(expiry).ok_or(IssueError::SessionEnding)?;
            if entries.live.len() + entries.retired.len() == self.capacity
                && let Some((_, oldest)) = entries.retirement_order.pop_front()
            {
                entries.retired.remove(&oldest);
            }
            entries.live.insert(
                token,
                LiveTicket {
                    handoff,
                    ip: ip.to_canonical(),
                    world,
                    expiry,
                },
            );
            entries.expirations.insert((expiry, token));
            return Ok(token);
        }
    }

    pub(crate) fn revoke(&self, token: &Token) {
        self.entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove_live(token);
    }

    /// Redeem once from the original client IP, releasing the login handoff.
    /// The world role can then claim the account from the session registry.
    /// Recent used and expired records are retained for diagnostics within capacity.
    pub fn consume(&self, ticket: impl AsRef<[u8]>, ip: IpAddr) -> Result<AccountId, TicketError> {
        self.consume_checked(ticket.as_ref(), ip, None, true)
    }

    pub(crate) fn consume_in_world(
        &self,
        ticket: &[u8],
        ip: IpAddr,
        world: WorldId,
    ) -> Result<AccountId, TicketError> {
        self.consume_checked(ticket, ip, Some(world), true)
    }

    /// The account a ticket for `world` from `ip` belongs to, as [`Self::consume_in_world`]
    /// checks it, leaving the ticket unused: a world closed to the account refuses it, and the
    /// ticket stays valid for when the world opens (SES-001, SES-006, Q-1695).
    pub(crate) fn peek_in_world(
        &self,
        ticket: &[u8],
        ip: IpAddr,
        world: WorldId,
    ) -> Result<AccountId, TicketError> {
        self.consume_checked(ticket, ip, Some(world), false)
    }

    /// Whether the ticket `token` was never used (ACC-008): it is still live, or it expired. False
    /// once it was redeemed or revoked, and once the store has forgotten it (TOMBSTONE_TTL, or a
    /// store at capacity).
    pub(crate) fn unused(&self, token: &Token) -> bool {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        entries.prune(Instant::now());
        entries.live.contains_key(token) || entries.retired.get(token) == Some(&TicketError::Expired)
    }

    fn consume_checked(
        &self,
        ticket: &[u8],
        ip: IpAddr,
        world: Option<WorldId>,
        consume: bool,
    ) -> Result<AccountId, TicketError> {
        let key = <&Token>::try_from(ticket).map_err(|_| TicketError::Forged)?;
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        entries.prune(now);
        if let Some(error) = entries.retired.get(key) {
            return Err(*error);
        }
        let live = entries.live.get(key).ok_or(TicketError::Forged)?;
        if ip.to_canonical() != live.ip {
            return Err(TicketError::WrongIp);
        }
        if world.is_some_and(|world| world != live.world) {
            return Err(TicketError::WrongWorld);
        }
        if !consume {
            return Ok(live.handoff.account);
        }
        let ticket = entries.remove_live(key).ok_or(TicketError::Forged)?;
        entries.retire(*key, TicketError::Used, now);
        Ok(ticket.handoff.account)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use std::sync::Arc;

    use super::*;
    use crate::login::sessions::SessionRegistry;

    /// ARCH-001: the login and world roles of one process meet only at the ticket store and the
    /// session registry. The login role issues a ticket for its account's session; the world
    /// role redeems it once, for its own world and the same client address, and learns the
    /// account from nothing else.
    #[tokio::test(start_paused = true)]
    async fn arch_001_login_role_hands_an_account_to_the_world_role_through_the_ticket_store() {
        let registry = Arc::new(SessionRegistry::default());
        let tickets = TicketStore::new(30, 8);
        let client: IpAddr = "203.0.113.20".parse().unwrap();
        let account = AccountId(77);

        // Login role: the authenticated session takes the account's lease and issues a ticket.
        let Ok(lease) = registry.claim(account).await else {
            panic!("the account has no other session");
        };
        lease.activate();
        let ticket = tickets.issue(&lease, client, 2).unwrap();
        assert_eq!(tickets.lifetime_secs(), 30);

        // World role: another world or another address cannot redeem it, and a guess is forged.
        assert_eq!(
            tickets.consume_in_world(&ticket, client, 1),
            Err(TicketError::WrongWorld)
        );
        assert_eq!(
            tickets.consume_in_world(&ticket, "203.0.113.21".parse().unwrap(), 2),
            Err(TicketError::WrongIp)
        );
        assert_eq!(
            tickets.consume_in_world(&[9; 32], client, 2),
            Err(TicketError::Forged)
        );
        // While the ticket is out, it keeps the account reserved: no second session claims it,
        // and the login session cannot hand the account off twice.
        assert!(registry.claim(account).await.is_err());
        assert!(matches!(
            tickets.issue(&lease, client, 2),
            Err(IssueError::SessionEnding)
        ));
        // The right world learns the account, once, and then holds the account's session.
        assert_eq!(tickets.consume_in_world(&ticket, client, 2), Ok(account));
        assert_eq!(
            tickets.consume_in_world(&ticket, client, 2),
            Err(TicketError::Used)
        );
        let Ok(world) = registry.claim_world(account).await else {
            panic!("the redeemed ticket released the account to the world role");
        };
        world.activate();
        drop(lease);
        assert!(registry.claim(account).await.is_err());

        // A ticket not redeemed within its lifetime is gone.
        let Ok(other) = registry.claim(AccountId(78)).await else {
            panic!("the second account has no session");
        };
        other.activate();
        let late = tickets.issue(&other, client, 2).unwrap();
        tokio::time::advance(Duration::from_secs(30)).await;
        assert_eq!(
            tickets.consume_in_world(&late, client, 2),
            Err(TicketError::Expired)
        );
    }

    /// SES-001, SES-006 (Q-1695): a closed world looks at a ticket without using it. The check
    /// refuses what redemption refuses, leaves the ticket and the account's reservation as they
    /// were, and the ticket is still redeemed once afterwards.
    #[tokio::test(start_paused = true)]
    async fn ses_001_a_closed_world_checks_a_ticket_without_using_it() {
        let registry = Arc::new(SessionRegistry::default());
        let tickets = TicketStore::new(30, 8);
        let client: IpAddr = "203.0.113.30".parse().unwrap();
        let account = AccountId(90);
        let Ok(lease) = registry.claim(account).await else {
            panic!("the account has no other session");
        };
        lease.activate();
        let ticket = tickets.issue(&lease, client, 1).unwrap();

        assert_eq!(
            tickets.peek_in_world(&ticket, client, 2),
            Err(TicketError::WrongWorld)
        );
        assert_eq!(
            tickets.peek_in_world(&ticket, "203.0.113.31".parse().unwrap(), 1),
            Err(TicketError::WrongIp)
        );
        assert_eq!(
            tickets.peek_in_world(&[3; 32], client, 1),
            Err(TicketError::Forged)
        );
        for _ in 0..2 {
            assert_eq!(tickets.peek_in_world(&ticket, client, 1), Ok(account));
        }
        // Still out: the account stays reserved for the world.
        assert!(registry.claim(account).await.is_err());
        assert_eq!(tickets.consume_in_world(&ticket, client, 1), Ok(account));
        assert_eq!(tickets.peek_in_world(&ticket, client, 1), Err(TicketError::Used));
    }
}
