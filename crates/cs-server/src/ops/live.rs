//! Live admin commands (SRV-002, SRV-031): the offline command functions, run on a blocking
//! thread against the running server's storage queue.
//!
//! - A ban also tells the sessions, which disconnect an online account with `banned` (ACC-006).
//! - Rename and move hold the character's account in the session registry while they write,
//!   so they refuse an online character and a login waits for them (CHA-008).
//! - `shutdown` starts SRV-003's shutdown, or skips the rest of a running one's countdown.
//! - `world status` sets a hosted world's status in memory until the next restart; only new
//!   selections and entries read it (SRV-031, Q-1695).

use std::sync::Arc;
use std::time::Duration;

use cs_storage::{
    Account, AccountId, AccountWithHash, CharId, Character, CharacterState, CharacterSummary,
    DeleteCharacterOutcome, EncodedPasswordHash, EnqueueError, GmLevel, NewCharacter, PurgeReport,
    ReplyError, Storage, StorageError, StorageHandle, StorageLimits, StorageReply, WorldId, ZoneId,
};
use tokio::runtime::Handle;
use tokio::sync::{Mutex, OwnedSemaphorePermit, broadcast};
use tokio::time::timeout;
use tracing::instrument::WithSubscriber as _;

use super::protocol::{Request, Response};
use super::{CLAIM_WAIT, LoginHooks};
use crate::admin::{self, AdminCommand, AdminContext, AdminError, OnlineGuard};
use crate::config::{ServerConfig, WorldStatus};
use crate::login::{AccountLockouts, BanEvent, SessionRegistry};
use crate::net::{HostedWorld, OperatorShutdown, ShutdownControl};
use crate::ops::shutdown::MAX_COUNTDOWN;
use crate::zone::{Simulation, ZoneMaps};

/// Runs live admin commands for the status socket.
pub(crate) struct LiveAdmin {
    config: Arc<ServerConfig>,
    storage: StorageHandle,
    sessions: Arc<SessionRegistry>,
    bans: broadcast::Sender<BanEvent>,
    lockouts: AccountLockouts,
    simulation: Arc<Simulation>,
    maps: Arc<ZoneMaps>,
    gm_writes: Arc<Mutex<()>>,
    reload: Arc<crate::server::ProfileReload>,
    shutdown: ShutdownControl,
    worlds: Vec<Arc<HostedWorld>>,
}

impl LiveAdmin {
    pub(crate) fn new(
        config: Arc<ServerConfig>,
        storage: StorageHandle,
        login: LoginHooks,
        worlds: Vec<Arc<HostedWorld>>,
    ) -> Self {
        Self {
            config,
            storage,
            worlds,
            sessions: login.sessions,
            bans: login.bans,
            lockouts: login.lockouts,
            simulation: login.simulation,
            maps: login.maps,
            gm_writes: Arc::default(),
            reload: login.reload,
            shutdown: login.shutdown,
        }
    }

    /// `cs-server shutdown [--countdown <duration>]` (SRV-002): starts SRV-003's shutdown with
    /// the given countdown or the configured one. While a shutdown runs, a second request
    /// skips the rest of its countdown, as a second signal or stop file does (Q-1651).
    fn shutdown(&self, countdown_secs: Option<u64>) -> Response {
        let countdown = countdown_secs.map_or(self.config.server.shutdown_countdown, Duration::from_secs);
        if countdown > MAX_COUNTDOWN {
            return Response::error(format!(
                "a shutdown countdown is at most {}s",
                MAX_COUNTDOWN.as_secs()
            ));
        }
        match self.shutdown.request(countdown) {
            OperatorShutdown::Scheduled(countdown) => Response::output(format!(
                "shutdown scheduled in {}s\n",
                countdown.as_secs() + u64::from(countdown.subsec_nanos() > 0)
            )),
            OperatorShutdown::Skipped(left) => Response::output(format!(
                "shutdown already in progress ({left}s left); skipping the rest of the countdown\n"
            )),
        }
    }

    /// `cs-server world status <id> open | locked | maintenance` (SRV-031, Q-1695).
    pub(crate) fn world_status(
        &self,
        world: WorldId,
        status: WorldStatus,
    ) -> Result<WorldStatusChange, String> {
        set_world_status(&self.worlds, world, status)
    }

    /// Runs one admin request (never `status`) from `caller` and answers with what it printed.
    /// `permit` is the client's slot on the status socket; it is released when the blocking
    /// work ends, not when the caller stops waiting, so at most `MAX_CLIENTS` commands ever run
    /// at once.
    pub(crate) async fn run(
        self: &Arc<Self>,
        request: Request,
        caller: Caller,
        permit: OwnedSemaphorePermit,
    ) -> Response {
        if let Request::Shutdown { countdown_secs } = request {
            drop(permit);
            return self.shutdown(countdown_secs);
        }
        if let Request::WorldStatus { world, status } = request {
            drop(permit);
            return match self.world_status(world, status) {
                Ok(change) => Response::output(format!("{change}\n")),
                Err(error) => Response::error(error),
            };
        }
        if matches!(request, Request::Reload {}) {
            let reload = self.reload.clone();
            // Preserve the operation and its socket slot if the caller times out.
            return match tokio::spawn(crate::panics::handled(async move {
                let _permit = permit;
                reload.run().await
            }))
            .with_current_subscriber()
            .await
            {
                Ok(Ok(report)) => Response::output(report.to_string()),
                Ok(Err(error)) => Response::error(error),
                Err(error) => Response::error(format!("profile reload task failed: {error}")),
            };
        }
        if matches!(
            request,
            Request::ReloadNotices {}
                | Request::Notice { .. }
                | Request::WarOpen { .. }
                | Request::WarClose { .. }
                | Request::WarList { .. }
        ) {
            let live = self.clone();
            return match tokio::spawn(crate::panics::handled(async move {
                let _permit = permit;
                live.run_world(request).await
            }))
            .with_current_subscriber()
            .await
            {
                Ok(Ok(output)) => Response::output(output),
                Ok(Err(error)) => Response::error(error),
                Err(error) => Response::error(format!("the command failed: {error}")),
            };
        }
        let config = self.config.clone();
        let storage = self.storage.clone();
        let guard = SessionGuard {
            sessions: self.sessions.clone(),
            runtime: Handle::current(),
        };
        // Keep live updates in the same order as their committed account writes, even if
        // an admin client gives up waiting for the blocking operation.
        let gm_write = if matches!(request, Request::AccountSetGm { .. }) {
            Some(self.gm_writes.clone().lock_owned().await)
        } else {
            None
        };
        let simulation = self.simulation.clone();
        let bans = self.bans.clone();
        // ACC-004: the operator's new password ends the account's failed-login lockout, which
        // the old password's failures started.
        let reset = match &request {
            Request::AccountSetPassword { name, .. } => Some(name.clone()),
            _ => None,
        };
        let task = tokio::task::spawn_blocking(move || {
            // A panic fails this command only, handled (ENG-049).
            let _handled = cs_platform::crash::PanicsHandled::enter();
            let result = execute(&config, storage, guard, &bans, simulation, request, caller);
            drop(gm_write);
            drop(permit);
            result
        });
        match task.await {
            Ok(Ok(output)) => {
                if let Some(name) = reset {
                    self.lockouts.clear(&name);
                }
                Response::output(output)
            }
            Ok(Err(error)) => Response::error(error),
            Err(error) => Response::error(format!("the command failed: {error}")),
        }
    }

    async fn run_world(&self, request: Request) -> Result<String, String> {
        let worlds: Vec<_> = self.config.worlds.iter().map(|world| world.id).collect();
        run_world(&worlds, &self.storage, &self.simulation, &self.maps, request).await
    }
}

/// Who sent a request, as far as the transport tells. A Unix socket reports the peer's uid and
/// (on Linux) pid; a named pipe reports neither without `unsafe` system calls, so both are
/// `None` there and the log line has no `uid` field.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Caller {
    pub(crate) uid: Option<u32>,
    pub(crate) pid: Option<i32>,
}

/// A world's status change by `cs-server world status` (SRV-031): what the audit line carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WorldStatusChange {
    pub(crate) world: WorldId,
    pub(crate) old: WorldStatus,
    pub(crate) new: WorldStatus,
}

impl std::fmt::Display for WorldStatusChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "world {} status {} (was {})",
            self.world,
            self.new.as_str(),
            self.old.as_str()
        )
    }
}

/// Sets the status of hosted world `world` until the next restart, which reads the configured
/// one again (SRV-031, Q-1695). New selections (SES-006) and world entries (SES-001) follow it;
/// characters already in the world stay. An unknown world changes nothing.
pub(crate) fn set_world_status(
    worlds: &[Arc<HostedWorld>],
    world: WorldId,
    status: WorldStatus,
) -> Result<WorldStatusChange, String> {
    let Some(hosted) = worlds.iter().find(|hosted| hosted.config.id == world) else {
        let ids: Vec<String> = worlds.iter().map(|hosted| hosted.config.id.to_string()).collect();
        let plural = if ids.len() == 1 { "" } else { "s" };
        return Err(format!(
            "unknown world {world}; this server hosts world{plural} {}",
            ids.join(", ")
        ));
    };
    let old = hosted.set_status(status);
    Ok(WorldStatusChange {
        world,
        old,
        new: status,
    })
}

/// Runs a world-path operator command (`reload-notices`, `notice`, `war list|open|close`) on
/// the running worlds (`worlds`, the first the default) and answers with what it printed; other
/// requests are refused.
pub(crate) async fn run_world(
    worlds: &[WorldId],
    storage: &StorageHandle,
    simulation: &Arc<Simulation>,
    maps: &ZoneMaps,
    request: Request,
) -> Result<String, String> {
    let default_world = || worlds.first().copied().unwrap_or(1);
    let change_war = |op: &'static str, war: u16, minutes: Option<u32>, world: WorldId| async move {
        let ctx = crate::war::Context {
            world,
            storage,
            simulation,
            maps,
        };
        let (ok, result) = simulation.wars.change_command(&ctx, op, war, minutes).await;
        if ok { Ok(result + "\n") } else { Err(result) }
    };
    match request {
        Request::ReloadNotices {} => {
            let simulation = simulation.clone();
            tokio::task::spawn_blocking(move || {
                let _handled = cs_platform::crash::PanicsHandled::enter();
                simulation.wars.reload_notices()
            })
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
            Ok("entry notices reloaded\n".into())
        }
        Request::Notice { text } => {
            crate::gm::broadcast_notice(simulation, worlds.iter().copied(), &text, None)?;
            Ok("notice sent\n".into())
        }
        Request::WarList { world } => simulation
            .wars
            .list(simulation, world.unwrap_or_else(default_world))
            .map(|lines| lines.join("\n") + "\n"),
        Request::WarOpen { war, minutes, world } => {
            change_war("open", war, minutes, world.unwrap_or_else(default_world)).await
        }
        Request::WarClose { war, world } => {
            change_war("close", war, None, world.unwrap_or_else(default_world)).await
        }
        _ => Err("request does not use the world command path".into()),
    }
}

fn command_kind(request: &Request) -> AdminCommand {
    match request {
        Request::CharacterRename { .. } => AdminCommand::Rename,
        Request::CharacterMove { zone, .. } => AdminCommand::Move(*zone),
        Request::CharacterRestore { .. } => AdminCommand::Restore,
        _ => AdminCommand::AccountWrite,
    }
}

/// Runs on a blocking thread: the admin functions and the storage adapter block.
fn execute(
    config: &ServerConfig,
    storage: StorageHandle,
    guard: SessionGuard,
    bans: &broadcast::Sender<BanEvent>,
    simulation: Arc<Simulation>,
    request: Request,
    caller: Caller,
) -> Result<String, AdminError> {
    let runtime = guard.runtime.clone();
    let ctx = AdminContext::live(
        Box::new(LiveStorage(storage, simulation.clone(), runtime.clone())),
        config,
        command_kind(&request),
        Box::new(guard),
        (caller.uid, caller.pid),
    )?;
    let mut out = Vec::new();
    match request {
        Request::Mall {
            account,
            adjustment,
            reason,
        } => {
            let (account, balance) = crate::mall::admin::apply(
                ctx.storage.as_ref(),
                &account,
                adjustment,
                reason,
                simulation.mall.maximum,
            )?;
            if adjustment.is_some() {
                simulation.publish_mall_balance(account.id, balance);
            }
            return Ok(crate::mall::admin::render(&account, balance));
        }
        Request::Clan { action, world } => {
            let clans = simulation
                .clans(world)
                .ok_or_else(|| AdminError::InvalidArgument(format!("unknown world {world}")))?;
            let rows = runtime.block_on(admin::social::running_clan(clans, &simulation, world, action))?;
            return Ok(rows.join("\n") + "\n");
        }
        Request::MailPurge { world } => {
            let social = simulation
                .social(world)
                .ok_or_else(|| AdminError::InvalidArgument(format!("unknown world {world}")))?;
            let count = runtime
                .block_on(social.expire(crate::login::now()))
                .map_err(admin::social::refused)?;
            return Ok(format!("processed {count} expired letters\n"));
        }
        Request::Status {}
        | Request::Shutdown { .. }
        | Request::Reload {}
        | Request::ReloadNotices {}
        | Request::Notice { .. }
        | Request::WarOpen { .. }
        | Request::WarClose { .. }
        | Request::WarList { .. }
        | Request::WorldStatus { .. } => {
            return Err(AdminError::InvalidArgument(
                "request does not use the database admin path".to_owned(),
            ));
        }
        Request::Moderation(request) => {
            let worlds = LiveWorlds(simulation);
            admin::moderation::run(&ctx, &config.storage.path, &request, Some(&worlds), &mut out)?;
        }
        Request::AccountCreate { name, password } => {
            admin::account::create_with_password(&ctx, &name, password.into_inner(), &mut out)?;
        }
        Request::AccountSetPassword { name, password } => {
            admin::account::set_password_to(&ctx, &name, password.into_inner(), &mut out)?;
        }
        Request::AccountBan { name, until, reason } => {
            let (account, until) =
                admin::account::ban(&ctx, &name, until.as_deref(), reason.as_deref(), &mut out)?;
            // ACC-006: the stored ban is committed; online sessions of the account check it and
            // disconnect with `banned`. No receiver means no session is listening.
            let _ = bans.send(BanEvent {
                account: account.id,
                until,
            });
        }
        Request::AccountUnban { name } => admin::account::unban(&ctx, &name, &mut out)?,
        Request::AccountSetGm { name, level } => admin::account::set_gm(&ctx, &name, level, &mut out)?,
        Request::CharacterRename {
            character,
            new_name,
            world,
            by_id,
        } => {
            admin::character::rename(&ctx, &character, &new_name, world, by_id, &mut out)?;
        }
        Request::CharacterMove {
            character,
            zone,
            position,
            heading,
            world,
            by_id,
        } => {
            admin::character::move_character(
                &ctx, &character, zone, position, heading, world, by_id, &mut out,
            )?;
        }
        Request::CharacterRestore {
            character,
            slot,
            world,
            by_id,
        } => {
            admin::character::restore(&ctx, &character, slot, world, by_id, &mut out)?;
        }
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// Tells the running worlds of an operator's mute or release (GM-012), after its write.
struct LiveWorlds(Arc<Simulation>);

impl admin::moderation::Live for LiveWorlds {
    fn muted(&self, world: WorldId, character: CharId, until: Option<i64>) {
        self.0.wars.noted_mute(world, character, until);
    }

    fn released(&self, world: WorldId, character: CharId) {
        self.0.wars.forget_detention(world, character);
    }
}

/// Reserves an account in the session registry so that it cannot log in while a live rename
/// or move writes its character.
struct SessionGuard {
    sessions: Arc<SessionRegistry>,
    runtime: Handle,
}

impl OnlineGuard for SessionGuard {
    fn hold(&self, account: AccountId, name: &str) -> Result<Box<dyn Send>, AdminError> {
        let sessions = self.sessions.clone();
        // A login of the same account that is still authenticating resolves first.
        let claim = self
            .runtime
            .block_on(async move { timeout(CLAIM_WAIT, sessions.claim(account)).await });
        match claim {
            // The lease stays pending and is never activated; dropping it frees the account.
            Ok(Ok(lease)) => Ok(Box::new(lease)),
            Ok(Err(_)) | Err(_) => Err(AdminError::CharacterOnline {
                name: name.to_owned(),
            }),
        }
    }
}

/// The [`Storage`] interface over the running server's storage queue, for the admin
/// functions. Each call queues one request and blocks the calling thread until it is
/// answered, so it must run on a blocking thread, never on a runtime worker (ARCH-081).
struct LiveStorage(StorageHandle, Arc<Simulation>, Handle);

fn wait<T>(reply: Result<StorageReply<T>, EnqueueError>) -> Result<T, StorageError> {
    let reply = reply.map_err(|error| match error {
        EnqueueError::QueueFull => StorageError::retryable("the storage queue is full; try again"),
        EnqueueError::Closed => StorageError::non_retryable("storage has shut down"),
        EnqueueError::InputTooLarge { field, actual, max } => {
            StorageError::InputTooLarge { field, actual, max }
        }
    })?;
    reply.recv_blocking().map_err(|error| match error {
        ReplyError::Storage(error) => error,
        ReplyError::Canceled => StorageError::non_retryable("storage stopped before answering"),
    })
}

impl Storage for LiveStorage {
    fn mall_request(
        &self,
        request: &cs_storage::mall::Request,
    ) -> Result<cs_storage::mall::Response, StorageError> {
        wait(self.0.mall_request(request.clone()))
    }

    fn create_account(
        &self,
        name: &str,
        password_hash: &EncodedPasswordHash,
    ) -> Result<Account, StorageError> {
        wait(self.0.create_account(name, password_hash.clone()))
    }

    fn get_account_by_name(&self, name: &str) -> Result<Option<Account>, StorageError> {
        wait(self.0.get_account_by_name(name))
    }

    fn get_account_with_hash_by_name(&self, name: &str) -> Result<Option<AccountWithHash>, StorageError> {
        wait(self.0.get_account_with_hash_by_name(name))
    }

    fn get_account_by_id(&self, id: AccountId) -> Result<Option<Account>, StorageError> {
        wait(self.0.get_account_by_id(id))
    }

    fn get_account_password_hash(&self, id: AccountId) -> Result<Option<EncodedPasswordHash>, StorageError> {
        wait(self.0.get_account_password_hash(id))
    }

    fn set_password_hash(&self, id: AccountId, new_hash: &EncodedPasswordHash) -> Result<(), StorageError> {
        wait(self.0.set_password_hash(id, new_hash.clone()))
    }

    fn compare_and_set_password_hash(
        &self,
        id: AccountId,
        old_hash: &EncodedPasswordHash,
        new_hash: &EncodedPasswordHash,
    ) -> Result<bool, StorageError> {
        wait(
            self.0
                .compare_and_set_password_hash(id, old_hash.clone(), new_hash.clone()),
        )
    }

    fn ban_account(
        &self,
        id: AccountId,
        until: Option<i64>,
        reason: Option<&str>,
    ) -> Result<(), StorageError> {
        wait(self.0.ban_account(id, until, reason.map(str::to_owned)))
    }

    fn unban_account(&self, id: AccountId) -> Result<(), StorageError> {
        wait(self.0.unban_account(id))
    }

    fn set_gm_level(&self, id: AccountId, level: GmLevel) -> Result<(), StorageError> {
        wait(self.0.set_gm_level(id, level))?;
        self.2.block_on(self.1.set_account_gm_level(id, level));
        Ok(())
    }

    fn list_accounts(&self) -> Result<Vec<Account>, StorageError> {
        wait(self.0.list_accounts())
    }

    fn record_last_login(&self, id: AccountId, ip: std::net::IpAddr) -> Result<i64, StorageError> {
        wait(self.0.record_last_login(id, ip))
    }

    fn create_character(&self, character: &NewCharacter) -> Result<Character, StorageError> {
        wait(self.0.create_character(character.clone()))
    }

    fn list_characters(
        &self,
        account_id: AccountId,
        world: WorldId,
    ) -> Result<Vec<CharacterSummary>, StorageError> {
        wait(self.0.list_characters(account_id, world))
    }

    fn list_all_characters(
        &self,
        world: Option<WorldId>,
        include_deleted: bool,
        after_id: Option<CharId>,
        limit: u32,
    ) -> Result<Vec<Character>, StorageError> {
        wait(
            self.0
                .list_all_characters(world, include_deleted, after_id, limit),
        )
    }

    fn load_character(&self, id: CharId) -> Result<Option<Character>, StorageError> {
        wait(self.0.load_character(id))
    }

    fn get_character_by_name(&self, world: WorldId, name: &str) -> Result<Option<Character>, StorageError> {
        wait(self.0.get_character_by_name(world, name))
    }

    fn name_available(&self, world: WorldId, name: &str, now: i64) -> Result<bool, StorageError> {
        wait(self.0.name_available(world, name, now))
    }

    fn delete_character(&self, id: CharId) -> Result<DeleteCharacterOutcome, StorageError> {
        let character = wait(self.0.load_character(id))?.ok_or(StorageError::CharacterNotFound)?;
        if let Some(clans) = self.1.clans(character.world)
            && let Some(outcome) = self.2.block_on(clans.delete_member(id))
        {
            return outcome.map_err(|error| StorageError::non_retryable(error.to_string()));
        }
        wait(self.0.delete_character(id))
    }

    fn restore_character(&self, id: CharId, target_slot: Option<u8>) -> Result<Character, StorageError> {
        wait(self.0.restore_character(id, target_slot))
    }

    fn purge_expired(&self, limit: u32) -> Result<PurgeReport, StorageError> {
        wait(self.0.purge_expired(limit))
    }

    fn rename_character(&self, id: CharId, new_name: &str) -> Result<Character, StorageError> {
        let character = wait(self.0.rename_character(id, new_name))?;
        if let Some(clans) = self.1.clans(character.world) {
            clans.update_offline_character_name(id, &character.name);
        }
        self.1
            .publish_contact_rename(character.world, id, &character.name);
        Ok(character)
    }

    fn move_character(
        &self,
        id: CharId,
        zone: ZoneId,
        position: [f32; 3],
        heading: f32,
    ) -> Result<(), StorageError> {
        wait(self.0.move_character(id, zone, position, heading))
    }

    fn save_character_state(&self, id: CharId, state: &CharacterState) -> Result<(), StorageError> {
        wait(self.0.save_character_state(id, state.clone()))
    }

    fn world_request(
        &self,
        request: &cs_storage::world::WorldRequest,
    ) -> Result<cs_storage::world::WorldResponse, StorageError> {
        wait(self.0.world_request(request.clone()))
    }

    fn kv_get(&self, key: &str) -> Result<Option<String>, StorageError> {
        wait(self.0.kv_get(key))
    }

    fn kv_set(&self, key: &str, value: &str) -> Result<(), StorageError> {
        wait(self.0.kv_set(key, value))
    }

    fn kv_delete(&self, key: &str) -> Result<bool, StorageError> {
        wait(self.0.kv_delete(key))
    }

    fn limits(&self) -> StorageLimits {
        self.0.limits()
    }
}
