//! Account authentication and the handoff to world sessions (SES-003 to SES-006).

mod audit;
mod hash_pool;
mod rates;
mod returning;
mod sessions;
mod tickets;

use std::io;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use cs_proto::{CreateAccountReason, LoginFail, LoginFailReason};
use cs_storage::{
    Account, AccountId, AccountWithHash, Clock, EncodedPasswordHash, EnqueueError, ReplyError, StorageError,
    StorageHandle, SystemClock, WorldId, fold_name, password,
};
use tokio::sync::broadcast;
use tracing::{info, warn};
use zeroize::Zeroizing;

use self::audit::LoginAudit;
use self::hash_pool::{HashError, HashPool, Source};
use self::rates::Rates;
use self::returning::{RETURNING_CAPACITY, RETURNING_WINDOW, ReturningSources};
use crate::config::LoginConfig;

#[cfg(feature = "test-hooks")]
pub(crate) use self::hash_pool::FilledSlots;
pub use self::sessions::{ExistingSession, SessionLease, SessionRegistry};
pub(crate) use self::tickets::IssueError;
pub use self::tickets::{TicketError, TicketStore};

const BAN_EVENT_CAPACITY: usize = 256;

pub(crate) struct LoginService {
    config: LoginConfig,
    storage: StorageHandle,
    pub(crate) sessions: Arc<SessionRegistry>,
    pub(crate) tickets: Arc<TicketStore>,
    maintenance: AtomicBool,
    pool: HashPool,
    /// Sources with a successful login in the last 24 h, which may take the reserved hash slots.
    returning: ReturningSources,
    rates: Arc<Rates>,
    audit: LoginAudit,
    pub(crate) bans: broadcast::Sender<BanEvent>,
}

/// The failed-login counts of accounts (ACC-004) as the live `account set-password` clears
/// them: a new password set by the operator ends the account's lockout, as a restart does
/// after an offline reset. The address counts stay.
#[derive(Clone)]
pub(crate) struct AccountLockouts(Arc<Rates>);

impl AccountLockouts {
    pub(crate) fn clear(&self, name: &str) {
        self.0.reset_account(&fold_name(name));
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct BanEvent {
    pub(crate) account: AccountId,
    pub(crate) until: Option<i64>,
}

impl BanEvent {
    fn active(self) -> bool {
        self.until.is_none_or(|until| now() < until)
    }
}

struct VerifiedPassword {
    account: Account,
    rehash: Option<(EncodedPasswordHash, EncodedPasswordHash)>,
}

impl LoginService {
    pub(crate) fn new(config: LoginConfig, storage: StorageHandle) -> io::Result<Self> {
        let lifetime = u16::try_from(config.ticket_lifetime.as_secs())
            .ok()
            .filter(|&secs| secs != 0)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid ticket lifetime"))?;
        if config.ticket_capacity == 0 || config.ipv6_prefix_len > 128 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid login limit"));
        }
        let pool = HashPool::new(
            config.hash_threads,
            config.hash_queue_capacity,
            config.hash_reserved,
            config.hash_jobs_per_ip,
        )?;
        let tickets = Arc::new(TicketStore::new(lifetime, config.ticket_capacity));
        Ok(Self {
            maintenance: AtomicBool::new(config.maintenance),
            rates: Arc::new(Rates::new(&config)),
            config,
            storage,
            sessions: Arc::default(),
            tickets,
            audit: LoginAudit::default(),
            bans: broadcast::channel(BAN_EVENT_CAPACITY).0,
            pool,
            returning: ReturningSources::new(RETURNING_WINDOW, RETURNING_CAPACITY),
        })
    }

    /// The IP group that `ip` hashes under, and whether it may take a reserved slot (ACC-003).
    fn hash_source(&self, ip: IpAddr) -> (IpAddr, Source) {
        let group = self.rates.ip_group(ip);
        (group, self.returning.source(group, Instant::now()))
    }

    /// Hold or release the password hashing threads (ACC-003 tests).
    #[cfg(feature = "test-hooks")]
    pub(crate) fn hold_hashing_for_test(&self, held: bool) {
        self.pool.hold_for_test(held);
    }

    /// Password jobs admitted and not yet finished (ACC-003 tests).
    #[cfg(feature = "test-hooks")]
    pub(crate) fn hash_jobs_for_test(&self) -> usize {
        self.pool.jobs_for_test()
    }

    /// Fills the hashing slots new sources may take (ACC-003 tests); see [`HashPool`].
    #[cfg(feature = "test-hooks")]
    pub(crate) fn fill_new_source_hash_slots_for_test(&self) -> FilledSlots {
        self.pool.fill_new_source_slots_for_test()
    }

    /// Forgets the ACC-004 failure counts and lockouts, the registration charges and the
    /// returning sources, as a restart does, and writes the failed-login audit (ACC-008) now
    /// rather than at the next minute.
    #[cfg(feature = "test-hooks")]
    pub(crate) fn forget_limits_for_test(&self) {
        self.rates.forget_for_test();
        self.returning.forget_for_test();
        self.audit.flush();
    }

    pub(crate) fn set_maintenance(&self, active: bool) {
        self.maintenance.store(active, Ordering::Relaxed);
    }

    pub(crate) fn maintenance(&self) -> bool {
        self.maintenance.load(Ordering::Relaxed)
    }

    pub(crate) async fn authenticate(
        &self,
        name: &str,
        password: Zeroizing<String>,
        ip: IpAddr,
    ) -> Result<Account, LoginFail> {
        if self.maintenance() {
            return Err(login_failure(LoginFailReason::Maintenance));
        }
        let attempt = self.rates.login(fold_name(name), ip).map_err(rate_limited)?;
        let stored = match self.storage.get_account_with_hash_by_name(name) {
            Ok(reply) => reply.await.map_err(storage_read_failure)?,
            Err(EnqueueError::InputTooLarge { .. }) => None,
            Err(error) => return Err(storage_enqueue_failure(error)),
        };

        if stored.is_none() && self.config.auto_register {
            let result = self.auto_register(name, password, ip).await;
            if result
                .as_ref()
                .is_err_and(|failure| failure.reason == LoginFailReason::BadCredentials)
            {
                attempt.fail();
            }
            return result;
        }
        let config = self.config.password_hash;
        let (group, source) = self.hash_source(ip);
        let (verified, password) = self
            .pool
            .submit(group, source, move || {
                Ok((verify(stored, &password, &config)?, password))
            })
            .map_err(hash_failure)?
            .await
            .map_err(hash_failure)?;
        let Some(verified) = verified else {
            attempt.fail();
            return Err(login_failure(LoginFailReason::BadCredentials));
        };

        if let Some(failure) = active_ban(&verified.account) {
            return Err(failure);
        }
        if let Some((old_hash, new_hash)) = verified.rehash {
            let update = self
                .storage
                .compare_and_set_password_hash(verified.account.id, old_hash, new_hash)
                .map_err(storage_enqueue_failure)?;
            if !update.await.map_err(storage_read_failure)? {
                // Another login may have upgraded the same password, or an admin may
                // have changed it. Verify against the replacement before proceeding.
                let latest = self
                    .storage
                    .get_account_password_hash(verified.account.id)
                    .map_err(storage_enqueue_failure)?
                    .await
                    .map_err(storage_read_failure)?;
                let still_valid = self
                    .pool
                    .submit(group, source, move || {
                        latest
                            .as_ref()
                            .map_or(Ok(false), |hash| password::verify(&password, hash))
                    })
                    .map_err(hash_failure)?
                    .await
                    .map_err(hash_failure)?;
                if !still_valid {
                    attempt.fail();
                    return Err(login_failure(LoginFailReason::BadCredentials));
                }
            }
        }
        Ok(verified.account)
    }

    /// ACC-005A: with `accounts.auto_register` (loopback-only playtests), a login whose account name does not exist
    /// creates the account under SES-004's name and password rules, without the per-IP registration limit, and
    /// logs in. An invalid name or password fails as bad credentials, as any unknown login would.
    async fn auto_register(
        &self,
        name: &str,
        password: Zeroizing<String>,
        ip: IpAddr,
    ) -> Result<Account, LoginFail> {
        let rules = &self.config.account_rules;
        let max_name_bytes = self.storage.limits().max_name_bytes;
        let refused = match (rules.validate_name(name), rules.validate_password(&password)) {
            (Err(error), _) => Some(format!("name not allowed: {error}")),
            _ if name.len() > max_name_bytes => Some(format!("name longer than {max_name_bytes} bytes")),
            // The rule error names lengths and character classes only, never the password (ARCH-123).
            (_, Err(error)) => Some(format!("password not allowed: {error}")),
            _ => None,
        };
        if let Some(reason) = refused {
            // The wire reply stays bad credentials; the log says which rule refused it.
            info!(event = "auto_register_refused", account = ?name, %ip, %reason, time = now(),
                "auto-register refused: {reason}");
            return Err(login_failure(LoginFailReason::BadCredentials));
        }
        let config = self.config.password_hash;
        let (group, source) = self.hash_source(ip);
        let hash = self
            .pool
            .submit(group, source, move || password::hash(&password, &config))
            .map_err(hash_failure)?
            .await
            .map_err(hash_failure)?;
        let reply = self
            .storage
            .create_account(name.to_owned(), hash)
            .map_err(storage_enqueue_failure)?;
        match reply.await {
            Ok(account) => {
                info!(event = "account_created", account = ?account.name, account_id = %account.id,
                    %ip, time = now(), "account created by auto-register login (ACC-005A)");
                Ok(account)
            }
            // A concurrent login created the same name first; its password decides, so refuse this one.
            Err(ReplyError::Storage(StorageError::AccountNameTaken)) => {
                Err(login_failure(LoginFailReason::BadCredentials))
            }
            Err(error) => Err(storage_read_failure(error)),
        }
    }

    pub(crate) fn reset_failures(&self, name: &str) {
        self.rates.reset_account(&fold_name(name));
    }

    /// The account failure counts, for an operator's password reset (SRV-002, ACC-004).
    pub(crate) fn lockouts(&self) -> AccountLockouts {
        AccountLockouts(self.rates.clone())
    }

    pub(crate) fn audit_failure(&self, ip: IpAddr, name: &str, failure: &LoginFail) {
        self.audit
            .failure(self.rates.ip_group(ip), ip, name, failure, now());
    }

    pub(crate) fn flush_audit(&self) {
        self.audit.flush();
    }

    /// Records a successful login from `ip` (ACC-008) and returns the account and its time.
    pub(crate) async fn record_login(&self, id: AccountId, ip: IpAddr) -> Result<(Account, i64), LoginFail> {
        let current = self
            .storage
            .get_account_by_id(id)
            .map_err(storage_enqueue_failure)?
            .await
            .map_err(storage_read_failure)?
            .ok_or_else(|| login_failure(LoginFailReason::BadCredentials))?;
        if let Some(failure) = active_ban(&current) {
            return Err(failure);
        }
        let time = self
            .storage
            .record_last_login(id, ip)
            .map_err(storage_enqueue_failure)?
            .await
            .map_err(storage_read_failure)?;
        // ACC-003 (Q-1685): the source may now take the reserved hash slots for 24 h.
        self.returning.record(self.rates.ip_group(ip), Instant::now());
        Ok((current, time))
    }

    pub(crate) async fn character_count(&self, account: AccountId, world: WorldId) -> Result<u8, LoginFail> {
        let characters = self
            .storage
            .list_characters(account, world)
            .map_err(storage_enqueue_failure)?
            .await
            .map_err(storage_read_failure)?;
        Ok(u8::try_from(characters.len()).unwrap_or(u8::MAX))
    }

    /// Check storage only when a ban notification matches or the receiver lags.
    /// A failed reconciliation closes the connection instead of overlooking a ban.
    pub(crate) async fn check_ban(
        &self,
        account: AccountId,
        event: Result<BanEvent, broadcast::error::RecvError>,
    ) -> Result<Option<BanEvent>, ()> {
        let notification = match event {
            Ok(event) if event.account == account && event.active() => Some(event),
            Ok(_) => return Ok(None),
            Err(broadcast::error::RecvError::Lagged(skipped)) => {
                warn!(%account, skipped, "ban subscriber lagged, checking storage");
                None
            }
            Err(broadcast::error::RecvError::Closed) => {
                warn!(%account, "ban subscriber closed");
                return Err(());
            }
        };

        // A ban may have been lifted while its notification was queued.
        match self.current_ban(account).await {
            Ok(ban) => Ok(ban),
            Err(()) => notification.filter(|event| event.active()).map(Some).ok_or(()),
        }
    }

    async fn current_ban(&self, account: AccountId) -> Result<Option<BanEvent>, ()> {
        let reply = self.storage.get_account_by_id(account).map_err(|error| {
            warn!(%account, %error, "could not queue the ban check");
        })?;
        let current = reply
            .await
            .map_err(|error| {
                warn!(%account, %error, "could not read the current ban");
            })?
            .ok_or_else(|| {
                warn!(%account, "account missing during ban check");
            })?;
        Ok(current
            .ban
            .map(|ban| BanEvent {
                account,
                until: ban.until,
            })
            .filter(|event| event.active()))
    }

    /// Whether clients may register accounts themselves (`login.open_registration`), as
    /// `HelloOk.registration` tells the login role (SES-004, GST-041, Q-1666).
    pub(crate) fn open_registration(&self) -> bool {
        self.config.open_registration
    }

    pub(crate) async fn register(
        &self,
        name: String,
        password: Zeroizing<String>,
        ip: IpAddr,
    ) -> CreateAccountReason {
        use CreateAccountReason as Reason;

        if !self.config.open_registration || self.maintenance() {
            return Reason::Disabled;
        }
        if self.config.account_rules.validate_name(&name).is_err()
            || name.len() > self.storage.limits().max_name_bytes
        {
            return Reason::NameInvalid;
        }
        let existing = match self.storage.get_account_by_name(name.as_str()) {
            Ok(reply) => reply.await.map_err(storage_read_failure),
            Err(error) => Err(storage_enqueue_failure(error)),
        };
        match existing {
            Ok(Some(_)) => return Reason::NameTaken,
            Err(_) => return Reason::RateLimited,
            Ok(None) => {}
        }
        if self.config.account_rules.validate_password(&password).is_err() {
            return Reason::PasswordWeak;
        }
        let Some(slot) = self.rates.registration(ip, now()) else {
            return Reason::RateLimited;
        };
        let config = self.config.password_hash;
        let (group, source) = self.hash_source(ip);
        let result = match self
            .pool
            .submit(group, source, move || password::hash(&password, &config))
        {
            Ok(result) => result,
            Err(error) => {
                if !matches!(error, HashError::Busy) {
                    warn!(%error, "account registration hashing unavailable");
                }
                return Reason::RateLimited;
            }
        };
        // Charge admitted hashing even if the write later fails or finds a competing registration.
        slot.charge();
        let hash = match result.await {
            Ok(hash) => hash,
            Err(error) => {
                warn!(%error, "account registration hashing failed");
                return Reason::RateLimited;
            }
        };
        let reply = match self.storage.create_account(name, hash) {
            Ok(reply) => reply,
            Err(error) => {
                warn!(%error, "account registration storage request failed");
                return Reason::RateLimited;
            }
        };
        match reply.await {
            Ok(account) => {
                info!(event = "account_created", account = ?account.name, account_id = %account.id,
                    %ip, time = now(), "account created by registration");
                Reason::Ok
            }
            Err(ReplyError::Storage(StorageError::AccountNameTaken)) => Reason::NameTaken,
            Err(error) => {
                warn!(%error, "account registration write failed");
                Reason::RateLimited
            }
        }
    }
}

fn verify(
    stored: Option<AccountWithHash>,
    secret: &str,
    config: &cs_storage::PasswordHashConfig,
) -> Result<Option<VerifiedPassword>, cs_storage::PasswordHashError> {
    let Some(AccountWithHash {
        account,
        password_hash,
    }) = stored
    else {
        // Unknown names use the current parameters. Immediately after a parameter change,
        // older stored hashes can still take a slightly different amount of time to verify.
        password::verify_dummy(secret, config)?;
        return Ok(None);
    };
    if !password::verify(secret, &password_hash)? {
        return Ok(None);
    }
    let rehash = if !account.is_banned_at(now()) && password::needs_rehash(&password_hash, config)? {
        Some((password_hash, password::hash(secret, config)?))
    } else {
        None
    };
    Ok(Some(VerifiedPassword { account, rehash }))
}

pub(crate) fn now() -> i64 {
    SystemClock.now_unix_secs()
}

fn active_ban(account: &Account) -> Option<LoginFail> {
    let ban = account.ban.as_ref().filter(|ban| ban.is_active_at(now()))?;
    Some(LoginFail {
        reason: LoginFailReason::Banned,
        until: ban.until.and_then(|until| u64::try_from(until).ok()),
        retry_after: None,
    })
}

pub(crate) fn login_failure(reason: LoginFailReason) -> LoginFail {
    LoginFail {
        reason,
        until: None,
        retry_after: None,
    }
}

fn rate_limited(duration: Duration) -> LoginFail {
    let remaining = duration.as_secs() + u64::from(duration.subsec_nanos() != 0);
    LoginFail {
        retry_after: Some(u32::try_from(remaining).unwrap_or(u32::MAX)),
        ..login_failure(LoginFailReason::RateLimited)
    }
}

fn storage_enqueue_failure(error: EnqueueError) -> LoginFail {
    if matches!(error, EnqueueError::QueueFull) {
        return rate_limited(Duration::from_secs(1));
    }
    warn!(%error, "login storage request failed");
    login_failure(LoginFailReason::Maintenance)
}

fn storage_read_failure(error: ReplyError) -> LoginFail {
    warn!(%error, "login storage operation failed");
    login_failure(LoginFailReason::Maintenance)
}

fn hash_failure(error: HashError) -> LoginFail {
    if matches!(error, HashError::Busy) {
        return rate_limited(Duration::from_secs(1));
    }
    warn!(%error, "login password verification failed");
    login_failure(LoginFailReason::Maintenance)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::BTreeMap;

    use cs_storage::{SqliteStorage, Storage, StorageConfig, StorageTaskConfig, spawn_storage_task};

    use super::*;
    use crate::config::ServerConfig;

    #[test]
    fn unknown_accounts_use_current_dummy_hash_parameters() {
        let cfg = cs_storage::PasswordHashConfig {
            memory_kib: 0,
            ..cs_storage::PasswordHashConfig::default()
        };
        assert!(matches!(
            verify(None, "synthetic password", &cfg),
            Err(cs_storage::PasswordHashError::InvalidParams(_))
        ));
    }

    #[tokio::test]
    async fn registration_hash_is_charged_when_storage_rejects_the_write() {
        let mut login = ServerConfig::load_with_env(None, &BTreeMap::new(), &[])
            .unwrap()
            .login;
        login.open_registration = true;
        login.registration_per_ip_per_day = 1;
        login.password_hash.memory_kib = 19_456;
        login.password_hash.iterations = 1;
        let cfg = StorageConfig {
            limits: cs_storage::StorageLimits {
                max_password_hash_bytes: 1,
                ..cs_storage::StorageLimits::default()
            },
            ..StorageConfig::default()
        };
        let db = SqliteStorage::open_in_memory(cfg, Arc::new(SystemClock)).unwrap();
        let (storage, worker) = spawn_storage_task(db, StorageTaskConfig::default()).unwrap();
        let service = LoginService::new(login, storage).unwrap();
        let ip = "127.0.0.1".parse().unwrap();

        assert_eq!(
            service
                .register(
                    "NewPlayer".into(),
                    Zeroizing::new("synthetic password".into()),
                    ip
                )
                .await,
            CreateAccountReason::RateLimited,
        );
        assert!(service.rates.registration(ip, now()).is_none());
        assert!(
            service
                .storage
                .get_account_by_name("NewPlayer")
                .unwrap()
                .await
                .unwrap()
                .is_none()
        );

        drop(service);
        worker.join().unwrap();
    }

    #[tokio::test]
    async fn lagged_ban_subscriber_rechecks_the_committed_ban() {
        let config = ServerConfig::load_with_env(None, &BTreeMap::new(), &[]).unwrap();
        let db = SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(SystemClock)).unwrap();
        let hash_config = cs_storage::PasswordHashConfig {
            memory_kib: 19_456,
            iterations: 1,
            ..cs_storage::PasswordHashConfig::default()
        };
        let hash = password::hash("synthetic password", &hash_config).unwrap();
        let account = db.create_account("Target", &hash).unwrap();
        let (storage, worker) = spawn_storage_task(db, StorageTaskConfig::default()).unwrap();
        let service = LoginService::new(config.login, storage.clone()).unwrap();
        let mut events = service.bans.subscribe();

        let event = BanEvent {
            account: account.id,
            until: None,
        };
        storage
            .ban_account(event.account, event.until, None)
            .unwrap()
            .await
            .unwrap();
        service.bans.send(event).unwrap();
        for _ in 0..BAN_EVENT_CAPACITY {
            service
                .bans
                .send(BanEvent {
                    account: AccountId(999),
                    until: None,
                })
                .unwrap();
        }
        let lag = events.recv().await.unwrap_err();
        assert!(matches!(lag, broadcast::error::RecvError::Lagged(1)));
        let ban = service.check_ban(account.id, Err(lag)).await.unwrap().unwrap();
        assert_eq!(ban.account, account.id);
        assert_eq!(ban.until, None);

        assert!(
            service
                .check_ban(AccountId(999), Err(broadcast::error::RecvError::Lagged(1)))
                .await
                .is_err()
        );
        storage.unban_account(account.id).unwrap().await.unwrap();
        assert!(service.check_ban(account.id, Ok(event)).await.unwrap().is_none());
        drop(service);
        drop(storage);
        worker.join().unwrap();
    }
}
