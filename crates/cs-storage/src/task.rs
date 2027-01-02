//! Bounded asynchronous storage worker task with per-key FIFO retry ordering, bounded retry
//! backlog, fair interleaving, and per-request panic containment (ARCH-081, ARCH-091, ARCH-121,
//! ARCH-123, SRV-011).

use std::{
    cmp::Ordering as CmpOrdering,
    collections::{BinaryHeap, HashMap, HashSet, VecDeque},
    fmt,
    future::Future,
    panic::AssertUnwindSafe,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, RecvError, RecvTimeoutError, TryRecvError as MpscTryRecvError, TrySendError},
    },
    task::{Context, Poll},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use cs_platform::crash;
use tokio::sync::oneshot::{self, error::TryRecvError};
use tracing::{error, info, warn};

use crate::{ItemHoldings, ItemLogEntry, ItemTransfer, StorageOwner};
use std::ops::Range;

use crate::{
    Account, AccountId, AccountWithHash, CharId, Character, CharacterState, CharacterSummary,
    DeleteCharacterOutcome, EncodedPasswordHash, EnqueueError, GmLevel, NewCharacter, PurgeReport,
    ReplyError, Storage, StorageError, StorageLimits, WorldId, ZoneId, fold_name,
};

#[cfg(test)]
mod handle_tests;
#[cfg(test)]
mod tests;

/// Default cap on pending retries plus per-key waiting requests before write backpressure triggers.
pub const DEFAULT_MAX_PENDING_RETRIES: usize = 256;

/// Configuration for the bounded storage worker task (ARCH-081, SRV-011).
///
/// Input size limits are shared automatically from the underlying [`Storage::limits`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageTaskConfig {
    /// Maximum number of queued requests before callers receive [`EnqueueError::QueueFull`].
    pub queue_capacity: usize,
    /// Maximum number of pending retries plus per-key waiters before new writes receive
    /// [`EnqueueError::QueueFull`] at enqueue time (default: 256).
    pub max_pending_retries: usize,
    /// Number of retry attempts after an initial retryable write failure.
    pub max_write_retries: u32,
    /// Delay before the first retry (doubles each attempt up to `max_retry_backoff`).
    pub initial_retry_backoff: Duration,
    /// Maximum delay between retries.
    pub max_retry_backoff: Duration,
}

impl Default for StorageTaskConfig {
    fn default() -> Self {
        Self {
            queue_capacity: 1024,
            max_pending_retries: DEFAULT_MAX_PENDING_RETRIES,
            max_write_retries: 3,
            initial_retry_backoff: Duration::from_millis(50),
            max_retry_backoff: Duration::from_secs(2),
        }
    }
}

/// Reply handle for a single queued storage request.
///
/// Usable from both async `tokio` code (via [`Self::wait`] or `.await`) and synchronous code
/// (via [`Self::try_recv`] or [`Self::recv_blocking`]). Dropping a reply handle cancels only
/// delivery of the reply; the storage task still executes and retries writes (SRV-011).
#[derive(Debug)]
pub struct StorageReply<T> {
    rx: oneshot::Receiver<Result<T, StorageError>>,
}

impl<T> StorageReply<T> {
    const fn new(rx: oneshot::Receiver<Result<T, StorageError>>) -> Self {
        Self { rx }
    }

    /// Awaits the reply asynchronously from a `tokio` (or any async) task without blocking the executor.
    pub async fn wait(self) -> Result<T, ReplyError> {
        self.await
    }

    /// Checks whether the reply has arrived without blocking.
    ///
    /// Returns `Ok(None)` if the storage task has not completed the request yet.
    pub fn try_recv(&mut self) -> Result<Option<T>, ReplyError> {
        match self.rx.try_recv() {
            Ok(Ok(value)) => Ok(Some(value)),
            Ok(Err(err)) => Err(ReplyError::Storage(err)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Closed) => Err(ReplyError::Canceled),
        }
    }

    /// Blocks the current thread until the storage task completes the request.
    ///
    /// **Non-runtime-only:** do not call this from inside a `tokio` runtime thread (where
    /// `oneshot::Receiver::blocking_recv` panics) or on a simulation tick thread (ARCH-081).
    /// From async code, use [`Self::wait`] or `.await` instead.
    pub fn recv_blocking(self) -> Result<T, ReplyError> {
        match self.rx.blocking_recv() {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(err)) => Err(ReplyError::Storage(err)),
            Err(_) => Err(ReplyError::Canceled),
        }
    }
}

impl<T> Future for StorageReply<T> {
    type Output = Result<T, ReplyError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match Pin::new(&mut self.rx).poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(Ok(value))) => Poll::Ready(Ok(value)),
            Poll::Ready(Ok(Err(err))) => Poll::Ready(Err(ReplyError::Storage(err))),
            Poll::Ready(Err(_)) => Poll::Ready(Err(ReplyError::Canceled)),
        }
    }
}

/// Cloneable, non-blocking client handle for submitting requests to the storage task.
#[derive(Debug, Clone)]
pub struct StorageHandle {
    tx: mpsc::SyncSender<StorageRequest>,
    capacity: usize,
    max_pending_retries: usize,
    queue_len: Arc<AtomicUsize>,
    pending_retries: Arc<AtomicUsize>,
    /// Requests submitted and requests the worker has finished handling, since the task started.
    work: Arc<WorkCounts>,
    limits: StorageLimits,
}

/// How many requests were submitted to the storage task and how many it has finished: a request refused at the
/// queue counts as finished at once; one the worker put back for a retry counts as finished and waits in the retry
/// backlog ([`StorageHandle::pending_retries_len`]), and counts once more, submitted and finished, when the retry runs.
#[derive(Debug, Default)]
struct WorkCounts {
    submitted: AtomicU64,
    finished: AtomicU64,
}

impl StorageHandle {
    /// Maximum inbound queue capacity configured for this storage task.
    #[must_use]
    pub const fn queue_capacity(&self) -> usize {
        self.capacity
    }

    /// Maximum retry-backlog capacity (delayed retries + per-key waiters).
    #[must_use]
    pub const fn max_pending_retries(&self) -> usize {
        self.max_pending_retries
    }

    /// Current number of requests waiting in the bounded inbound queue (SRV-030).
    #[must_use]
    pub fn queue_len(&self) -> usize {
        self.queue_len.load(Ordering::SeqCst)
    }

    /// Current number of failed writes waiting for retry plus per-key queued requests behind them.
    #[must_use]
    pub fn pending_retries_len(&self) -> usize {
        self.pending_retries.load(Ordering::SeqCst)
    }

    /// How many requests were submitted since the task started, refused ones and retry runs included. It only grows,
    /// so a caller that reads it twice learns whether any storage work began in between (a capture replay settling
    /// its server, Q-2023).
    #[must_use]
    pub fn submitted(&self) -> u64 {
        self.work.submitted.load(Ordering::SeqCst)
    }

    /// Whether every request submitted so far has been handled, its reply sent, and no write waits for a retry.
    #[must_use]
    pub fn is_idle(&self) -> bool {
        let finished = self.work.finished.load(Ordering::SeqCst);
        finished >= self.work.submitted.load(Ordering::SeqCst) && self.pending_retries_len() == 0
    }

    /// Input size limits shared with the underlying [`Storage`].
    #[must_use]
    pub const fn limits(&self) -> StorageLimits {
        self.limits
    }

    fn check_len(field: &'static str, actual: usize, max: usize) -> Result<(), EnqueueError> {
        if actual > max {
            return Err(EnqueueError::InputTooLarge { field, actual, max });
        }
        Ok(())
    }

    fn enqueue<T>(
        &self,
        op: StorageOp,
        wrap_sender: impl FnOnce(oneshot::Sender<Result<T, StorageError>>) -> StorageReplySender,
    ) -> Result<StorageReply<T>, EnqueueError> {
        // Restore backpressure when the retry backlog (including per-key waiters) is at cap.
        if op.is_write()
            && self.max_pending_retries > 0
            && self.pending_retries.load(Ordering::SeqCst) >= self.max_pending_retries
        {
            return Err(EnqueueError::QueueFull);
        }

        let (reply_tx, reply_rx) = oneshot::channel();
        let req = StorageRequest {
            op,
            reply: wrap_sender(reply_tx),
        };

        // Increment before try_send so the worker can never observe an underflow when popping.
        self.queue_len.fetch_add(1, Ordering::SeqCst);
        // Counted before the worker can take it, so `is_idle` never sees it finished before it was submitted.
        self.work.submitted.fetch_add(1, Ordering::SeqCst);
        match self.tx.try_send(req) {
            Ok(()) => Ok(StorageReply::new(reply_rx)),
            Err(TrySendError::Full(_)) => {
                self.queue_len.fetch_sub(1, Ordering::SeqCst);
                self.work.finished.fetch_add(1, Ordering::SeqCst);
                Err(EnqueueError::QueueFull)
            }
            Err(TrySendError::Disconnected(_)) => {
                self.queue_len.fetch_sub(1, Ordering::SeqCst);
                self.work.finished.fetch_add(1, Ordering::SeqCst);
                Err(EnqueueError::Closed)
            }
        }
    }

    pub fn create_account(
        &self,
        name: impl Into<String>,
        password_hash: EncodedPasswordHash,
    ) -> Result<StorageReply<Account>, EnqueueError> {
        let name = name.into();
        Self::check_len("name", name.len(), self.limits.max_name_bytes)?;
        Self::check_len(
            "password_hash",
            password_hash.as_phc().len(),
            self.limits.max_password_hash_bytes,
        )?;
        self.enqueue(
            StorageOp::CreateAccount { name, password_hash },
            StorageReplySender::Account,
        )
    }

    pub fn get_account_by_name(
        &self,
        name: impl Into<String>,
    ) -> Result<StorageReply<Option<Account>>, EnqueueError> {
        let name = name.into();
        Self::check_len("name", name.len(), self.limits.max_name_bytes)?;
        self.enqueue(
            StorageOp::GetAccountByName { name },
            StorageReplySender::OptAccount,
        )
    }

    pub fn get_account_with_hash_by_name(
        &self,
        name: impl Into<String>,
    ) -> Result<StorageReply<Option<AccountWithHash>>, EnqueueError> {
        let name = name.into();
        Self::check_len("name", name.len(), self.limits.max_name_bytes)?;
        self.enqueue(
            StorageOp::GetAccountWithHashByName { name },
            StorageReplySender::OptAccountWithHash,
        )
    }

    pub fn get_account_by_id(&self, id: AccountId) -> Result<StorageReply<Option<Account>>, EnqueueError> {
        self.enqueue(StorageOp::GetAccountById { id }, StorageReplySender::OptAccount)
    }

    pub fn get_account_password_hash(
        &self,
        id: AccountId,
    ) -> Result<StorageReply<Option<EncodedPasswordHash>>, EnqueueError> {
        self.enqueue(
            StorageOp::GetAccountPasswordHash { id },
            StorageReplySender::OptPasswordHash,
        )
    }

    pub fn set_password_hash(
        &self,
        id: AccountId,
        new_hash: EncodedPasswordHash,
    ) -> Result<StorageReply<()>, EnqueueError> {
        Self::check_len(
            "password_hash",
            new_hash.as_phc().len(),
            self.limits.max_password_hash_bytes,
        )?;
        self.enqueue(
            StorageOp::SetPasswordHash { id, new_hash },
            StorageReplySender::Unit,
        )
    }

    pub fn compare_and_set_password_hash(
        &self,
        id: AccountId,
        old_hash: EncodedPasswordHash,
        new_hash: EncodedPasswordHash,
    ) -> Result<StorageReply<bool>, EnqueueError> {
        Self::check_len(
            "password_hash",
            old_hash.as_phc().len(),
            self.limits.max_password_hash_bytes,
        )?;
        Self::check_len(
            "password_hash",
            new_hash.as_phc().len(),
            self.limits.max_password_hash_bytes,
        )?;
        self.enqueue(
            StorageOp::CompareAndSetPasswordHash {
                id,
                old_hash,
                new_hash,
            },
            StorageReplySender::Bool,
        )
    }

    pub fn ban_account(
        &self,
        id: AccountId,
        until: Option<i64>,
        reason: Option<String>,
    ) -> Result<StorageReply<()>, EnqueueError> {
        if let Some(reason_str) = &reason {
            Self::check_len("ban_reason", reason_str.len(), self.limits.max_ban_reason_bytes)?;
        }
        self.enqueue(
            StorageOp::BanAccount { id, until, reason },
            StorageReplySender::Unit,
        )
    }

    pub fn unban_account(&self, id: AccountId) -> Result<StorageReply<()>, EnqueueError> {
        self.enqueue(StorageOp::UnbanAccount { id }, StorageReplySender::Unit)
    }

    pub fn set_gm_level(&self, id: AccountId, level: GmLevel) -> Result<StorageReply<()>, EnqueueError> {
        self.enqueue(StorageOp::SetGmLevel { id, level }, StorageReplySender::Unit)
    }

    pub fn list_accounts(&self) -> Result<StorageReply<Vec<Account>>, EnqueueError> {
        self.enqueue(StorageOp::ListAccounts, StorageReplySender::Accounts)
    }

    pub fn record_last_login(
        &self,
        id: AccountId,
        ip: std::net::IpAddr,
    ) -> Result<StorageReply<i64>, EnqueueError> {
        self.enqueue(StorageOp::RecordLastLogin { id, ip }, StorageReplySender::I64)
    }

    pub fn create_character(&self, character: NewCharacter) -> Result<StorageReply<Character>, EnqueueError> {
        Self::check_len("name", character.name.len(), self.limits.max_name_bytes)?;
        self.enqueue(
            StorageOp::CreateCharacter { character },
            StorageReplySender::Character,
        )
    }

    pub fn list_characters(
        &self,
        account_id: AccountId,
        world: WorldId,
    ) -> Result<StorageReply<Vec<CharacterSummary>>, EnqueueError> {
        self.enqueue(
            StorageOp::ListCharacters { account_id, world },
            StorageReplySender::CharacterSummaries,
        )
    }

    pub fn list_all_characters(
        &self,
        world: Option<WorldId>,
        include_deleted: bool,
        after_id: Option<CharId>,
        limit: u32,
    ) -> Result<StorageReply<Vec<Character>>, EnqueueError> {
        self.enqueue(
            StorageOp::ListAllCharacters {
                world,
                include_deleted,
                after_id,
                limit,
            },
            StorageReplySender::Characters,
        )
    }

    pub fn load_character(&self, id: CharId) -> Result<StorageReply<Option<Character>>, EnqueueError> {
        self.enqueue(StorageOp::LoadCharacter { id }, StorageReplySender::OptCharacter)
    }

    pub fn get_character_by_name(
        &self,
        world: WorldId,
        name: impl Into<String>,
    ) -> Result<StorageReply<Option<Character>>, EnqueueError> {
        let name = name.into();
        Self::check_len("name", name.len(), self.limits.max_name_bytes)?;
        self.enqueue(
            StorageOp::GetCharacterByName { world, name },
            StorageReplySender::OptCharacter,
        )
    }

    pub fn name_available(
        &self,
        world: WorldId,
        name: impl Into<String>,
        now: i64,
    ) -> Result<StorageReply<bool>, EnqueueError> {
        let name = name.into();
        Self::check_len("name", name.len(), self.limits.max_name_bytes)?;
        self.enqueue(
            StorageOp::NameAvailable { world, name, now },
            StorageReplySender::Bool,
        )
    }

    pub fn delete_character(&self, id: CharId) -> Result<StorageReply<DeleteCharacterOutcome>, EnqueueError> {
        self.enqueue(
            StorageOp::DeleteCharacter { id },
            StorageReplySender::DeleteOutcome,
        )
    }

    pub fn restore_character(
        &self,
        id: CharId,
        target_slot: Option<u8>,
    ) -> Result<StorageReply<Character>, EnqueueError> {
        self.enqueue(
            StorageOp::RestoreCharacter { id, target_slot },
            StorageReplySender::Character,
        )
    }

    /// One bounded batch of CHA-004's purge: at most `limit` characters and `limit` name holds
    /// (OPS-033). Send the next batch after the reply, so the writes queued meanwhile run
    /// between batches.
    pub fn purge_expired(&self, limit: u32) -> Result<StorageReply<PurgeReport>, EnqueueError> {
        self.enqueue(StorageOp::PurgeExpired { limit }, StorageReplySender::PurgeReport)
    }

    pub fn rename_character(
        &self,
        id: CharId,
        new_name: impl Into<String>,
    ) -> Result<StorageReply<Character>, EnqueueError> {
        let new_name = new_name.into();
        Self::check_len("name", new_name.len(), self.limits.max_name_bytes)?;
        self.enqueue(
            StorageOp::RenameCharacter { id, new_name },
            StorageReplySender::Character,
        )
    }

    pub fn move_character(
        &self,
        id: CharId,
        zone: ZoneId,
        position: [f32; 3],
        heading: f32,
    ) -> Result<StorageReply<()>, EnqueueError> {
        self.enqueue(
            StorageOp::MoveCharacter {
                id,
                zone,
                position,
                heading,
            },
            StorageReplySender::Unit,
        )
    }

    pub fn save_character_state(
        &self,
        id: CharId,
        state: CharacterState,
    ) -> Result<StorageReply<()>, EnqueueError> {
        self.enqueue(
            StorageOp::SaveCharacterState { id, state },
            StorageReplySender::Unit,
        )
    }

    pub fn load_familiars(
        &self,
        holder: CharId,
    ) -> Result<StorageReply<Vec<crate::FamiliarRecord>>, EnqueueError> {
        self.enqueue(
            StorageOp::LoadFamiliars(holder),
            StorageReplySender::FamiliarRecords,
        )
    }

    pub fn load_familiar_serials(
        &self,
        serials: Vec<u64>,
    ) -> Result<StorageReply<Vec<crate::FamiliarRecord>>, EnqueueError> {
        self.enqueue(
            StorageOp::LoadFamiliarSerials(serials),
            StorageReplySender::FamiliarRecords,
        )
    }

    pub fn load_familiar_places(
        &self,
        serial: u64,
        area: u8,
    ) -> Result<StorageReply<Vec<crate::InventorySlot>>, EnqueueError> {
        self.enqueue(
            StorageOp::LoadFamiliarPlaces(serial, area),
            StorageReplySender::FamiliarPlaces,
        )
    }

    pub fn write_familiar(&self, change: crate::FamiliarWrite) -> Result<StorageReply<()>, EnqueueError> {
        self.enqueue(
            StorageOp::WriteFamiliar(Box::new(change)),
            StorageReplySender::Unit,
        )
    }

    pub fn reserve_item_serials(&self, world: WorldId) -> Result<StorageReply<Range<u64>>, EnqueueError> {
        self.enqueue(
            StorageOp::ReserveItemSerials { world },
            StorageReplySender::Serials,
        )
    }

    pub fn load_item_storage(
        &self,
        owner: StorageOwner,
        area: u8,
    ) -> Result<StorageReply<ItemHoldings>, EnqueueError> {
        self.enqueue(
            StorageOp::LoadItemStorage {
                owner,
                area,
                open_zone: None,
            },
            StorageReplySender::Holdings,
        )
    }

    /// Load storage for an opening window, with expired items removed and audited atomically.
    pub fn open_item_storage(
        &self,
        owner: StorageOwner,
        area: u8,
        zone: ZoneId,
    ) -> Result<StorageReply<ItemHoldings>, EnqueueError> {
        self.enqueue(
            StorageOp::LoadItemStorage {
                owner,
                area,
                open_zone: Some(zone),
            },
            StorageReplySender::Holdings,
        )
    }

    pub fn mall_request(
        &self,
        request: crate::mall::Request,
    ) -> Result<StorageReply<crate::mall::Response>, EnqueueError> {
        self.enqueue(StorageOp::Mall(request), StorageReplySender::Mall)
    }

    pub fn commit_item_transfer(&self, transfer: ItemTransfer) -> Result<StorageReply<()>, EnqueueError> {
        self.enqueue(
            StorageOp::CommitItemTransfer {
                transfer,
                service: None,
                seal: None,
            },
            StorageReplySender::Unit,
        )
    }

    /// Commit a single character's holdings and familiar changes in character save order.
    pub fn commit_character_items(
        &self,
        id: CharId,
        holdings: ItemHoldings,
        log: Vec<ItemLogEntry>,
        familiar: Option<crate::FamiliarWrite>,
    ) -> Result<StorageReply<()>, EnqueueError> {
        self.enqueue(
            StorageOp::CommitCharacterItems(
                id,
                Box::new(ItemTransfer {
                    characters: vec![(id, holdings)],
                    storage: None,
                    quests: Default::default(),
                    log,
                }),
                Box::new(crate::ItemServiceEffects {
                    familiar,
                    ..Default::default()
                }),
            ),
            StorageReplySender::Unit,
        )
    }

    pub fn load_service_secret(
        &self,
        account: AccountId,
        key: String,
    ) -> Result<StorageReply<Option<EncodedPasswordHash>>, EnqueueError> {
        self.enqueue(
            StorageOp::LoadServiceSecret { account, key },
            StorageReplySender::OptPasswordHash,
        )
    }

    pub fn commit_item_service(
        &self,
        transfer: ItemTransfer,
        service: crate::ItemServiceEffects,
    ) -> Result<StorageReply<()>, EnqueueError> {
        self.enqueue(
            StorageOp::CommitItemTransfer {
                transfer,
                service: Some(service),
                seal: None,
            },
            StorageReplySender::Unit,
        )
    }

    pub fn commit_item_seal(
        &self,
        transfer: ItemTransfer,
        seal: crate::seals::Change,
    ) -> Result<StorageReply<()>, EnqueueError> {
        self.enqueue(
            StorageOp::CommitItemTransfer {
                transfer,
                service: None,
                seal: Some(Box::new(seal)),
            },
            StorageReplySender::Unit,
        )
    }

    pub fn war_item_held(
        &self,
        world: WorldId,
        id: CharId,
        item: u32,
    ) -> Result<StorageReply<bool>, EnqueueError> {
        self.enqueue(StorageOp::WarItemHeld(world, id, item), StorageReplySender::Bool)
    }

    pub fn reset_war_month(&self, world: WorldId, period: i32) -> Result<StorageReply<bool>, EnqueueError> {
        self.enqueue(StorageOp::ResetWarMonth(world, period), StorageReplySender::Bool)
    }

    pub fn castles(&self, world: WorldId) -> Result<StorageReply<Vec<crate::castles::Castle>>, EnqueueError> {
        self.enqueue(StorageOp::Castles(world), StorageReplySender::Castles)
    }

    pub fn commit_castle(
        &self,
        commit: crate::castles::CastleCommit,
    ) -> Result<StorageReply<()>, EnqueueError> {
        self.enqueue(
            StorageOp::CommitCastle(Box::new(commit)),
            StorageReplySender::Unit,
        )
    }

    pub fn stored_wars(&self, world: WorldId) -> Result<StorageReply<crate::StoredWars>, EnqueueError> {
        self.enqueue(StorageOp::StoredWars(world), StorageReplySender::StoredWars)
    }

    pub fn commit_war(&self, commit: crate::WarCommit) -> Result<StorageReply<()>, EnqueueError> {
        self.enqueue(StorageOp::CommitWar(Box::new(commit)), StorageReplySender::Unit)
    }

    pub fn store_battle_returns(
        &self,
        world: WorldId,
        returns: Vec<crate::BattleReturn>,
    ) -> Result<StorageReply<()>, EnqueueError> {
        self.enqueue(
            StorageOp::StoreBattleReturns(world, returns),
            StorageReplySender::Unit,
        )
    }

    pub fn remove_battle_return(
        &self,
        world: WorldId,
        character: CharId,
        conflict: u64,
    ) -> Result<StorageReply<()>, EnqueueError> {
        self.enqueue(
            StorageOp::RemoveBattleReturn(world, character, conflict),
            StorageReplySender::Unit,
        )
    }

    /// ROM-005: stores a character's room return and writes its return place as the location.
    pub fn store_room_return(
        &self,
        world: WorldId,
        row: crate::RoomReturn,
    ) -> Result<StorageReply<()>, EnqueueError> {
        self.enqueue(StorageOp::StoreRoomReturn(world, row), StorageReplySender::Unit)
    }

    /// ROM-005: deletes a character's room return, writing `place` as its location when given.
    pub fn clear_room_return(
        &self,
        world: WorldId,
        character: CharId,
        place: Option<(ZoneId, [f32; 3], f32)>,
    ) -> Result<StorageReply<()>, EnqueueError> {
        self.enqueue(
            StorageOp::ClearRoomReturn(world, character, place),
            StorageReplySender::Unit,
        )
    }

    /// ROM-031: one player's room reward with its run's guard row; true when paid now, false when already paid.
    pub fn commit_room_reward(
        &self,
        commit: crate::RoomRewardCommit,
    ) -> Result<StorageReply<bool>, EnqueueError> {
        self.enqueue(
            StorageOp::CommitRoomReward(Box::new(commit)),
            StorageReplySender::Bool,
        )
    }

    /// ROM-005: deletes every room return of `world` at a server start; how many there were.
    pub fn end_room_returns(&self, world: WorldId) -> Result<StorageReply<i64>, EnqueueError> {
        self.enqueue(StorageOp::EndRoomReturns(world), StorageReplySender::I64)
    }

    pub fn load_battle_returns(
        &self,
        world: WorldId,
    ) -> Result<StorageReply<Vec<crate::BattleReturn>>, EnqueueError> {
        self.enqueue(
            StorageOp::LoadBattleReturns(world),
            StorageReplySender::BattleReturns,
        )
    }

    pub fn commit_event(&self, event: crate::EventCommit) -> Result<StorageReply<()>, EnqueueError> {
        self.enqueue(StorageOp::CommitEvent(Box::new(event)), StorageReplySender::Unit)
    }

    pub fn update_quest_records(
        &self,
        id: CharId,
        world: WorldId,
        update: Box<crate::UpdateQuestRecords>,
    ) -> Result<StorageReply<()>, EnqueueError> {
        self.enqueue(
            StorageOp::UpdateQuestRecords { id, world, update },
            StorageReplySender::Unit,
        )
    }

    pub fn world_variables(&self, world: WorldId) -> Result<StorageReply<WorldVariables>, EnqueueError> {
        self.enqueue(
            StorageOp::WorldVariables(world),
            StorageReplySender::WorldVariables,
        )
    }

    pub fn append_item_log(&self, entries: Vec<ItemLogEntry>) -> Result<StorageReply<()>, EnqueueError> {
        self.enqueue(StorageOp::AppendItemLog { entries }, StorageReplySender::Unit)
    }

    /// Deletes at most `limit` `item_log` rows older than `before` in one storage operation;
    /// the reply is how many went (ISV-110). Send the next batch after the reply, so the
    /// writes queued meanwhile run between batches.
    pub fn prune_item_log(&self, before: i64, limit: u32) -> Result<StorageReply<i64>, EnqueueError> {
        self.enqueue(StorageOp::PruneItemLog { before, limit }, StorageReplySender::I64)
    }

    /// Deletes at most `limit` `social_pending` rows older than `before` in one storage
    /// operation; the reply is how many went (`social.pending_days`, OPS-033).
    pub fn prune_social_pending(&self, before: i64, limit: u32) -> Result<StorageReply<i64>, EnqueueError> {
        self.enqueue(
            StorageOp::PruneSocialPending { before, limit },
            StorageReplySender::I64,
        )
    }

    pub fn world_request(
        &self,
        request: crate::world::WorldRequest,
    ) -> Result<StorageReply<crate::world::WorldResponse>, EnqueueError> {
        match &request {
            crate::world::WorldRequest::ReadState(key) | crate::world::WorldRequest::WriteState(key, _) => {
                Self::check_len("key", key.len(), self.limits.max_kv_key_bytes)?;
            }
            crate::world::WorldRequest::Variable(_, name, _) => Self::check_len("variable", name.len(), 32)?,
            _ => {}
        }
        if let crate::world::WorldRequest::WriteState(_, value) = &request {
            Self::check_len("value", value.len(), self.limits.max_kv_value_bytes)?;
        }
        self.enqueue(StorageOp::World(request), StorageReplySender::World)
    }

    pub fn kv_get(&self, key: impl Into<String>) -> Result<StorageReply<Option<String>>, EnqueueError> {
        let key = key.into();
        Self::check_len("kv_key", key.len(), self.limits.max_kv_key_bytes)?;
        self.enqueue(StorageOp::KvGet { key }, StorageReplySender::OptString)
    }

    pub fn kv_set(
        &self,
        key: impl Into<String>,
        value: impl Into<String>,
    ) -> Result<StorageReply<()>, EnqueueError> {
        let key = key.into();
        let value = value.into();
        Self::check_len("kv_key", key.len(), self.limits.max_kv_key_bytes)?;
        Self::check_len("kv_value", value.len(), self.limits.max_kv_value_bytes)?;
        self.enqueue(StorageOp::KvSet { key, value }, StorageReplySender::Unit)
    }

    pub fn kv_delete(&self, key: impl Into<String>) -> Result<StorageReply<bool>, EnqueueError> {
        let key = key.into();
        Self::check_len("kv_key", key.len(), self.limits.max_kv_key_bytes)?;
        self.enqueue(StorageOp::KvDelete { key }, StorageReplySender::Bool)
    }
}

/// Owned handle to the background storage worker thread.
///
/// Drop all [`StorageHandle`] clones and call [`Self::join`] during graceful shutdown (SRV-003)
/// to ensure every queued write and scheduled retry drains cleanly before process exit.
pub struct StorageWorker {
    join_handle: JoinHandle<()>,
}

impl fmt::Debug for StorageWorker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StorageWorker").finish_non_exhaustive()
    }
}

impl StorageWorker {
    /// Waits for the storage thread to drain all queued requests and pending retries and exit.
    pub fn join(self) -> Result<(), StorageError> {
        self.join_handle
            .join()
            .map_err(|_| StorageError::non_retryable("storage worker thread panicked"))
    }
}

/// Spawns the dedicated storage worker thread behind a bounded queue (ARCH-081, SRV-011).
pub fn spawn_storage_task<S>(
    storage: S,
    config: StorageTaskConfig,
) -> Result<(StorageHandle, StorageWorker), StorageError>
where
    S: Storage + 'static,
{
    if config.queue_capacity == 0 {
        return Err(StorageError::InvalidInput(
            "storage queue_capacity must be at least 1".to_owned(),
        ));
    }
    let capacity = config.queue_capacity;
    let max_pending_retries = config.max_pending_retries;
    let limits = storage.limits();
    let queue_len = Arc::new(AtomicUsize::new(0));
    let pending_retries = Arc::new(AtomicUsize::new(0));
    let (tx, rx) = mpsc::sync_channel(capacity);

    let work = Arc::new(WorkCounts::default());
    let worker_queue_len = queue_len.clone();
    let worker_pending_retries = pending_retries.clone();
    let worker_work = work.clone();
    let join_handle = thread::Builder::new()
        .name("cs-storage".to_owned())
        .spawn(move || {
            run_worker_loop(
                storage,
                rx,
                config,
                worker_queue_len,
                worker_pending_retries,
                &worker_work,
            );
        })
        .map_err(|err| StorageError::non_retryable(format!("failed to spawn storage thread: {err}")))?;

    Ok((
        StorageHandle {
            tx,
            capacity,
            max_pending_retries,
            queue_len,
            pending_retries,
            work,
            limits,
        },
        StorageWorker { join_handle },
    ))
}

/// Ordering key ensuring per-entity FIFO semantics while a write is waiting for retry.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum OrderKey {
    ItemTransfer,
    Wars(WorldId),
    Character(CharId),
    CharacterName(WorldId, String),
    Account(AccountId),
    AccountName(String),
    Kv(String),
    Global,
}

struct PendingRetry {
    due_at: Instant,
    seq: u64,
    attempt: u32,
    next_backoff: Duration,
    /// `true` when this entry currently owns the head slot in `per_key_waiters` for its key.
    /// `false` for `ListCharacters` waiters released from `account_list_waiters` once their
    /// account's retrying character writes finish and no `OrderKey::Account` retry is active.
    holds_key_slot: bool,
    request: StorageRequest,
}

impl PartialEq for PendingRetry {
    fn eq(&self, other: &Self) -> bool {
        self.due_at == other.due_at && self.seq == other.seq
    }
}

impl Eq for PendingRetry {}

impl PartialOrd for PendingRetry {
    fn partial_cmp(&self, other: &Self) -> Option<CmpOrdering> {
        Some(self.cmp(other))
    }
}

/// Min-heap ordering: earliest `due_at` pops first; FIFO by `seq` on ties.
impl Ord for PendingRetry {
    fn cmp(&self, other: &Self) -> CmpOrdering {
        other
            .due_at
            .cmp(&self.due_at)
            .then_with(|| other.seq.cmp(&self.seq))
    }
}

struct RetryQueue {
    heap: BinaryHeap<PendingRetry>,
    /// Present for every key that currently has a head request in `heap`.
    /// Holds later requests (reads and writes) waiting strictly in FIFO order behind it.
    per_key_waiters: HashMap<OrderKey, VecDeque<StorageRequest>>,
    /// Maps each retrying character ID to its owning account (`Some(account_id)`), or `None` if
    /// looking up the owner failed transiently (treated conservatively as blocking `ListCharacters`).
    retrying_char_accounts: HashMap<CharId, Option<AccountId>>,
    /// Reverse map from account ID to the set of its characters currently retrying (or draining
    /// per-key waiters behind a retry).
    account_retrying_chars: HashMap<AccountId, HashSet<CharId>>,
    /// Retrying character IDs whose owning account could not be resolved on initial failure.
    unknown_account_retrying_chars: HashSet<CharId>,
    /// `ListCharacters` requests waiting behind pending character retries for their account.
    account_list_waiters: HashMap<AccountId, VecDeque<StorageRequest>>,
    total_waiters: usize,
    next_seq: u64,
    metric: Arc<AtomicUsize>,
}

impl RetryQueue {
    fn new(metric: Arc<AtomicUsize>) -> Self {
        Self {
            heap: BinaryHeap::new(),
            per_key_waiters: HashMap::new(),
            retrying_char_accounts: HashMap::new(),
            account_retrying_chars: HashMap::new(),
            unknown_account_retrying_chars: HashSet::new(),
            account_list_waiters: HashMap::new(),
            total_waiters: 0,
            next_seq: 0,
            metric,
        }
    }

    fn backlog_len(&self) -> usize {
        self.heap.len().saturating_add(self.total_waiters)
    }

    fn sync_metric(&self) {
        self.metric.store(self.backlog_len(), Ordering::SeqCst);
    }

    fn is_empty(&self) -> bool {
        self.heap.is_empty()
    }

    fn next_due(&self) -> Option<Instant> {
        self.heap.peek().map(|pending| pending.due_at)
    }

    fn pop_due(&mut self, now: Instant) -> Option<PendingRetry> {
        if self.heap.peek().is_some_and(|pending| pending.due_at <= now) {
            let popped = self.heap.pop();
            self.sync_metric();
            popped
        } else {
            None
        }
    }

    fn has_retrying_chars_for_account(&self, account_id: AccountId) -> bool {
        !self.unknown_account_retrying_chars.is_empty()
            || self
                .account_retrying_chars
                .get(&account_id)
                .is_some_and(|chars| !chars.is_empty())
    }

    /// Parks `request` if its key is retrying, or if it is a `ListCharacters` whose account has
    /// any pending character retry; otherwise returns `Some(request)` to run immediately.
    fn park_if_blocked(&mut self, key: &OrderKey, request: StorageRequest) -> Option<StorageRequest> {
        if let StorageOp::ListCharacters { account_id, .. } = &request.op
            && self.has_retrying_chars_for_account(*account_id)
        {
            self.account_list_waiters
                .entry(*account_id)
                .or_default()
                .push_back(request);
            self.total_waiters = self.total_waiters.saturating_add(1);
            self.sync_metric();
            return None;
        }
        if let Some(waiters) = self.per_key_waiters.get_mut(key) {
            waiters.push_back(request);
            self.total_waiters = self.total_waiters.saturating_add(1);
            self.sync_metric();
            None
        } else {
            Some(request)
        }
    }

    fn register_retrying_character<S: Storage>(&mut self, storage: &S, char_id: CharId) {
        if self.retrying_char_accounts.contains_key(&char_id) {
            return;
        }
        match crash::catch_panic(AssertUnwindSafe(|| storage.load_character(char_id))) {
            Ok(Ok(Some(ch))) => {
                if let Some(account_id) = ch.account_id {
                    self.retrying_char_accounts.insert(char_id, Some(account_id));
                    self.account_retrying_chars
                        .entry(account_id)
                        .or_default()
                        .insert(char_id);
                }
            }
            Ok(Ok(None)) => {}
            Ok(Err(_)) | Err(_) => {
                self.retrying_char_accounts.insert(char_id, None);
                self.unknown_account_retrying_chars.insert(char_id);
            }
        }
    }

    /// Schedules a failed write into the heap (creating its per-key waiter list if new, and
    /// tracking its owning account when the key is a character).
    fn schedule_retry<S: Storage>(
        &mut self,
        storage: &S,
        key: OrderKey,
        request: StorageRequest,
        due_at: Instant,
        attempt: u32,
        next_backoff: Duration,
    ) {
        if let OrderKey::Character(char_id) = key {
            self.register_retrying_character(storage, char_id);
        }
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.per_key_waiters.entry(key).or_default();
        self.heap.push(PendingRetry {
            due_at,
            seq,
            attempt,
            next_backoff,
            holds_key_slot: true,
            request,
        });
        self.sync_metric();
    }

    /// Called after the head request for `key` finishes (succeeded, permanently failed, or panicked).
    /// Promotes the next queued waiter for `key` to run immediately on the next retry slot, or
    /// unblocks `key` (and any `ListCharacters` waiting on that character's account) if no waiters remain.
    fn finish_key_head(&mut self, key: &OrderKey, initial_backoff: Duration) {
        let next_waiter = self.per_key_waiters.get_mut(key).and_then(VecDeque::pop_front);
        if let Some(waiter) = next_waiter {
            self.total_waiters = self.total_waiters.saturating_sub(1);
            let seq = self.next_seq;
            self.next_seq = self.next_seq.wrapping_add(1);
            self.heap.push(PendingRetry {
                due_at: Instant::now(),
                seq,
                attempt: 0,
                next_backoff: initial_backoff,
                holds_key_slot: true,
                request: waiter,
            });
        } else {
            self.per_key_waiters.remove(key);
            if let OrderKey::Character(char_id) = *key {
                self.unregister_retrying_character(char_id, initial_backoff);
            }
        }
        self.sync_metric();
    }

    fn unregister_retrying_character(&mut self, char_id: CharId, initial_backoff: Duration) {
        match self.retrying_char_accounts.remove(&char_id) {
            Some(Some(account_id)) => {
                if let Some(chars) = self.account_retrying_chars.get_mut(&account_id) {
                    chars.remove(&char_id);
                    if chars.is_empty() {
                        self.account_retrying_chars.remove(&account_id);
                    }
                }
                if !self.has_retrying_chars_for_account(account_id) {
                    self.release_account_list_waiters(account_id, initial_backoff);
                }
            }
            Some(None) => {
                self.unknown_account_retrying_chars.remove(&char_id);
                if self.unknown_account_retrying_chars.is_empty() {
                    let ready_accounts: Vec<AccountId> = self
                        .account_list_waiters
                        .keys()
                        .copied()
                        .filter(|acct| !self.has_retrying_chars_for_account(*acct))
                        .collect();
                    for account_id in ready_accounts {
                        self.release_account_list_waiters(account_id, initial_backoff);
                    }
                }
            }
            None => {}
        }
    }

    fn release_account_list_waiters(&mut self, account_id: AccountId, initial_backoff: Duration) {
        let Some(mut waiters) = self.account_list_waiters.remove(&account_id) else {
            return;
        };
        if let Some(acct_key_waiters) = self.per_key_waiters.get_mut(&OrderKey::Account(account_id)) {
            acct_key_waiters.append(&mut waiters);
        } else {
            while let Some(waiter) = waiters.pop_front() {
                self.total_waiters = self.total_waiters.saturating_sub(1);
                let seq = self.next_seq;
                self.next_seq = self.next_seq.wrapping_add(1);
                self.heap.push(PendingRetry {
                    due_at: Instant::now(),
                    seq,
                    attempt: 0,
                    next_backoff: initial_backoff,
                    holds_key_slot: false,
                    request: waiter,
                });
            }
        }
    }
}

fn run_worker_loop<S: Storage>(
    storage: S,
    rx: mpsc::Receiver<StorageRequest>,
    config: StorageTaskConfig,
    queue_len: Arc<AtomicUsize>,
    pending_retries: Arc<AtomicUsize>,
    work: &WorkCounts,
) {
    let mut retries = RetryQueue::new(pending_retries);
    let mut disconnected = false;

    loop {
        let mut did_work = false;

        // 1. Interleave fairly: run AT MOST ONE due retry (or promoted per-key waiter).
        let now = Instant::now();
        // A retry counts as submitted work again while it runs, so `is_idle` never finds it between the backlog
        // and its reply.
        let retrying = retries.next_due().is_some_and(|due| due <= now);
        if retrying {
            work.submitted.fetch_add(1, Ordering::SeqCst);
        }
        if let Some(pending) = retries.pop_due(now) {
            did_work = true;
            execute_head_request(
                &storage,
                pending.request,
                pending.attempt,
                pending.next_backoff,
                pending.holds_key_slot,
                &config,
                &mut retries,
            );
        }
        if retrying {
            work.finished.fetch_add(1, Ordering::SeqCst);
        }

        // 2. Serve AT MOST ONE waiting incoming request so due retries cannot starve new work.
        if !disconnected {
            match rx.try_recv() {
                Ok(request) => {
                    queue_len.fetch_sub(1, Ordering::SeqCst);
                    did_work = true;
                    handle_incoming(&storage, request, &config, &mut retries);
                    work.finished.fetch_add(1, Ordering::SeqCst);
                }
                Err(MpscTryRecvError::Empty) => {}
                Err(MpscTryRecvError::Disconnected) => {
                    disconnected = true;
                }
            }
        }

        if did_work {
            continue;
        }

        // 3. Exit once all handles are dropped and every pending retry + waiter has drained.
        if disconnected && retries.is_empty() {
            break;
        }

        // 4. Block until either a new request arrives or the earliest pending retry becomes due.
        if disconnected {
            if let Some(next_due) = retries.next_due() {
                let wait = next_due.saturating_duration_since(Instant::now());
                if !wait.is_zero() {
                    thread::sleep(wait);
                }
            }
            continue;
        }

        match retries.next_due() {
            None => match rx.recv() {
                Ok(request) => {
                    queue_len.fetch_sub(1, Ordering::SeqCst);
                    handle_incoming(&storage, request, &config, &mut retries);
                    work.finished.fetch_add(1, Ordering::SeqCst);
                }
                Err(RecvError) => {
                    disconnected = true;
                }
            },
            Some(next_due) => {
                let timeout = next_due.saturating_duration_since(Instant::now());
                match rx.recv_timeout(timeout) {
                    Ok(request) => {
                        queue_len.fetch_sub(1, Ordering::SeqCst);
                        handle_incoming(&storage, request, &config, &mut retries);
                        work.finished.fetch_add(1, Ordering::SeqCst);
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        disconnected = true;
                    }
                }
            }
        }
    }
}

fn handle_incoming<S: Storage>(
    storage: &S,
    request: StorageRequest,
    config: &StorageTaskConfig,
    retries: &mut RetryQueue,
) {
    // A pending save must never run after this transfer and restore its old inventory.
    // The zone holds both endpoints until the first transaction attempt replies.
    if let StorageOp::CommitItemTransfer { transfer, .. } = &request.op
        && transfer
            .characters
            .iter()
            .any(|(id, _)| retries.per_key_waiters.contains_key(&OrderKey::Character(*id)))
    {
        request.reply.send_err(StorageError::non_retryable(
            "item transfer conflicts with a pending character save",
        ));
        return;
    }
    if let StorageOp::World(crate::world::WorldRequest::Clan(clan)) = &request.op
        && clan.is_write()
        && clan.changes_character(|id| {
            Some(id) != clan.actor() && retries.per_key_waiters.contains_key(&OrderKey::Character(id))
        })
    {
        request.reply.send_err(StorageError::non_retryable(
            "clan write conflicts with a pending character save",
        ));
        return;
    }
    let key = request.op.order_key();
    let Some(request) = retries.park_if_blocked(&key, request) else {
        return;
    };
    execute_head_request(
        storage,
        request,
        0,
        config.initial_retry_backoff,
        false,
        config,
        retries,
    );
}

fn execute_head_request<S: Storage>(
    storage: &S,
    request: StorageRequest,
    attempt: u32,
    backoff: Duration,
    from_retry_queue: bool,
    config: &StorageTaskConfig,
    retries: &mut RetryQueue,
) {
    let key = request.op.order_key();
    let op_name = request.op.name();
    let is_write = request.op.is_write();

    let caught = crash::catch_panic(AssertUnwindSafe(|| execute_op(storage, &request.op)));
    match caught {
        Err(_) => {
            error!(op = op_name, "storage backend panicked while handling request");
            request.reply.send_err(StorageError::non_retryable(format!(
                "storage backend panicked during {op_name}"
            )));
            if from_retry_queue {
                retries.finish_key_head(&key, config.initial_retry_backoff);
            }
        }
        Ok(Ok(output)) => {
            if attempt > 0 {
                info!(
                    op = op_name,
                    attempts = attempt + 1,
                    "storage write succeeded after retry"
                );
            }
            request.reply.send_ok(output);
            if from_retry_queue {
                retries.finish_key_head(&key, config.initial_retry_backoff);
            }
        }
        Ok(Err(err)) => {
            if is_write && err.is_retryable() {
                let has_capacity = from_retry_queue
                    || (config.max_pending_retries > 0 && retries.backlog_len() < config.max_pending_retries);
                if attempt < config.max_write_retries && has_capacity {
                    let due_at = Instant::now() + backoff;
                    let next_backoff = backoff.saturating_mul(2).min(config.max_retry_backoff);
                    warn!(
                        op = op_name,
                        attempt = attempt + 1,
                        max_retries = config.max_write_retries,
                        backoff_ms = u64::try_from(backoff.as_millis()).unwrap_or(u64::MAX),
                        error = %err,
                        "storage write failed; scheduling delayed retry"
                    );
                    retries.schedule_retry(
                        storage,
                        key,
                        request,
                        due_at,
                        attempt.saturating_add(1),
                        next_backoff,
                    );
                    return;
                }
                error!(
                    op = op_name,
                    attempts = attempt + 1,
                    error = %err,
                    "storage write failed after exhausting retries"
                );
            }
            request.reply.send_err(err);
            if from_retry_queue {
                retries.finish_key_head(&key, config.initial_retry_backoff);
            }
        }
    }
}

fn execute_op<S: Storage>(storage: &S, op: &StorageOp) -> Result<StorageOutput, StorageError> {
    match op {
        StorageOp::CreateAccount { name, password_hash } => storage
            .create_account(name, password_hash)
            .map(StorageOutput::Account),
        StorageOp::GetAccountByName { name } => {
            storage.get_account_by_name(name).map(StorageOutput::OptAccount)
        }
        StorageOp::GetAccountWithHashByName { name } => storage
            .get_account_with_hash_by_name(name)
            .map(StorageOutput::OptAccountWithHash),
        StorageOp::GetAccountById { id } => storage.get_account_by_id(*id).map(StorageOutput::OptAccount),
        StorageOp::GetAccountPasswordHash { id } => storage
            .get_account_password_hash(*id)
            .map(StorageOutput::OptPasswordHash),
        StorageOp::SetPasswordHash { id, new_hash } => storage
            .set_password_hash(*id, new_hash)
            .map(|()| StorageOutput::Unit),
        StorageOp::CompareAndSetPasswordHash {
            id,
            old_hash,
            new_hash,
        } => storage
            .compare_and_set_password_hash(*id, old_hash, new_hash)
            .map(StorageOutput::Bool),
        StorageOp::BanAccount { id, until, reason } => storage
            .ban_account(*id, *until, reason.as_deref())
            .map(|()| StorageOutput::Unit),
        StorageOp::UnbanAccount { id } => storage.unban_account(*id).map(|()| StorageOutput::Unit),
        StorageOp::SetGmLevel { id, level } => {
            storage.set_gm_level(*id, *level).map(|()| StorageOutput::Unit)
        }
        StorageOp::ListAccounts => storage.list_accounts().map(StorageOutput::Accounts),
        StorageOp::RecordLastLogin { id, ip } => storage.record_last_login(*id, *ip).map(StorageOutput::I64),
        StorageOp::CreateCharacter { character } => {
            storage.create_character(character).map(StorageOutput::Character)
        }
        StorageOp::ListCharacters { account_id, world } => storage
            .list_characters(*account_id, *world)
            .map(StorageOutput::CharacterSummaries),
        StorageOp::ListAllCharacters {
            world,
            include_deleted,
            after_id,
            limit,
        } => storage
            .list_all_characters(*world, *include_deleted, *after_id, *limit)
            .map(StorageOutput::Characters),
        StorageOp::LoadCharacter { id } => storage.load_character(*id).map(StorageOutput::OptCharacter),
        StorageOp::GetCharacterByName { world, name } => storage
            .get_character_by_name(*world, name)
            .map(StorageOutput::OptCharacter),
        StorageOp::NameAvailable { world, name, now } => storage
            .name_available(*world, name, *now)
            .map(StorageOutput::Bool),
        StorageOp::DeleteCharacter { id } => storage.delete_character(*id).map(StorageOutput::DeleteOutcome),
        StorageOp::RestoreCharacter { id, target_slot } => storage
            .restore_character(*id, *target_slot)
            .map(StorageOutput::Character),
        StorageOp::PurgeExpired { limit } => storage.purge_expired(*limit).map(StorageOutput::PurgeReport),
        StorageOp::RenameCharacter { id, new_name } => storage
            .rename_character(*id, new_name)
            .map(StorageOutput::Character),
        StorageOp::MoveCharacter {
            id,
            zone,
            position,
            heading,
        } => storage
            .move_character(*id, *zone, *position, *heading)
            .map(|()| StorageOutput::Unit),
        StorageOp::SaveCharacterState { id, state } => storage
            .save_character_state(*id, state)
            .map(|()| StorageOutput::Unit),
        StorageOp::LoadFamiliars(holder) => storage
            .load_familiars(*holder)
            .map(StorageOutput::FamiliarRecords),
        StorageOp::LoadFamiliarSerials(serials) => storage
            .load_familiar_serials(serials)
            .map(StorageOutput::FamiliarRecords),
        StorageOp::LoadFamiliarPlaces(serial, area) => storage
            .load_familiar_places(*serial, *area)
            .map(StorageOutput::FamiliarPlaces),
        StorageOp::WriteFamiliar(change) => storage.write_familiar(change).map(|()| StorageOutput::Unit),
        StorageOp::ReserveItemSerials { world } => {
            storage.reserve_item_serials(*world).map(StorageOutput::Serials)
        }
        StorageOp::LoadItemStorage {
            owner,
            area,
            open_zone,
        } => match open_zone {
            Some(zone) => storage.open_item_storage(*owner, *area, *zone),
            None => storage.load_item_storage(*owner, *area),
        }
        .map(StorageOutput::Holdings),
        StorageOp::LoadServiceSecret { account, key } => storage
            .load_service_secret(*account, key)
            .map(StorageOutput::OptPasswordHash),
        StorageOp::CommitCharacterItems(_, transfer, service) => storage
            .commit_item_service(transfer, service)
            .map(|()| StorageOutput::Unit),
        StorageOp::CommitItemTransfer {
            transfer,
            service,
            seal,
        } => match (service, seal) {
            (Some(service), _) => storage.commit_item_service(transfer, service),
            (_, Some(seal)) => storage.commit_item_seal(transfer, seal),
            _ => storage.commit_item_transfer(transfer),
        }
        .map(|()| StorageOutput::Unit),
        StorageOp::WarItemHeld(world, id, item) => {
            storage.war_item_held(*world, *id, *item).map(StorageOutput::Bool)
        }
        StorageOp::ResetWarMonth(world, period) => {
            storage.reset_war_month(*world, *period).map(StorageOutput::Bool)
        }
        StorageOp::Mall(request) => storage.mall_request(request).map(StorageOutput::Mall),
        StorageOp::Castles(world) => storage.castles(*world).map(StorageOutput::Castles),
        StorageOp::CommitCastle(commit) => storage.commit_castle(commit).map(|()| StorageOutput::Unit),
        StorageOp::StoredWars(world) => storage.stored_wars(*world).map(StorageOutput::StoredWars),
        StorageOp::CommitWar(commit) => storage.commit_war(commit).map(|()| StorageOutput::Unit),
        StorageOp::CommitRoomReward(commit) => storage.commit_room_reward(commit).map(StorageOutput::Bool),
        StorageOp::StoreBattleReturns(world, returns) => storage
            .store_battle_returns(*world, returns)
            .map(|()| StorageOutput::Unit),
        StorageOp::RemoveBattleReturn(world, character, conflict) => storage
            .remove_battle_return(*world, *character, *conflict)
            .map(|()| StorageOutput::Unit),
        StorageOp::LoadBattleReturns(world) => storage
            .load_battle_returns(*world)
            .map(StorageOutput::BattleReturns),
        StorageOp::StoreRoomReturn(world, row) => storage
            .store_room_return(*world, row)
            .map(|()| StorageOutput::Unit),
        StorageOp::ClearRoomReturn(world, character, place) => storage
            .clear_room_return(*world, *character, *place)
            .map(|()| StorageOutput::Unit),
        StorageOp::EndRoomReturns(world) => storage
            .end_room_returns(*world)
            .map(|count| StorageOutput::I64(i64::try_from(count).unwrap_or(i64::MAX))),
        StorageOp::CommitEvent(event) => storage.commit_event(event).map(|()| StorageOutput::Unit),
        StorageOp::UpdateQuestRecords { id, world, update } => storage
            .update_quest_records(*id, *world, update.as_ref())
            .map(|()| StorageOutput::Unit),
        StorageOp::WorldVariables(world) => {
            storage.world_variables(*world).map(StorageOutput::WorldVariables)
        }
        StorageOp::AppendItemLog { entries } => {
            storage.append_item_log(entries).map(|()| StorageOutput::Unit)
        }
        StorageOp::PruneItemLog { before, limit } => storage
            .prune_item_log(*before, *limit)
            .map(|deleted| StorageOutput::I64(i64::try_from(deleted).unwrap_or(i64::MAX))),
        StorageOp::PruneSocialPending { before, limit } => storage
            .prune_social_pending(*before, *limit)
            .map(|deleted| StorageOutput::I64(i64::try_from(deleted).unwrap_or(i64::MAX))),
        StorageOp::World(request) => storage.world_request(request).map(StorageOutput::World),
        StorageOp::KvGet { key } => storage.kv_get(key).map(StorageOutput::OptString),
        StorageOp::KvSet { key, value } => storage.kv_set(key, value).map(|()| StorageOutput::Unit),
        StorageOp::KvDelete { key } => storage.kv_delete(key).map(StorageOutput::Bool),
    }
}

struct StorageRequest {
    op: StorageOp,
    reply: StorageReplySender,
}

enum StorageOp {
    CreateAccount {
        name: String,
        password_hash: EncodedPasswordHash,
    },
    GetAccountByName {
        name: String,
    },
    GetAccountWithHashByName {
        name: String,
    },
    GetAccountById {
        id: AccountId,
    },
    GetAccountPasswordHash {
        id: AccountId,
    },
    SetPasswordHash {
        id: AccountId,
        new_hash: EncodedPasswordHash,
    },
    CompareAndSetPasswordHash {
        id: AccountId,
        old_hash: EncodedPasswordHash,
        new_hash: EncodedPasswordHash,
    },
    BanAccount {
        id: AccountId,
        until: Option<i64>,
        reason: Option<String>,
    },
    UnbanAccount {
        id: AccountId,
    },
    SetGmLevel {
        id: AccountId,
        level: GmLevel,
    },
    ListAccounts,
    RecordLastLogin {
        id: AccountId,
        ip: std::net::IpAddr,
    },
    CreateCharacter {
        character: NewCharacter,
    },
    ListCharacters {
        account_id: AccountId,
        world: WorldId,
    },
    ListAllCharacters {
        world: Option<WorldId>,
        include_deleted: bool,
        after_id: Option<CharId>,
        limit: u32,
    },
    LoadCharacter {
        id: CharId,
    },
    GetCharacterByName {
        world: WorldId,
        name: String,
    },
    NameAvailable {
        world: WorldId,
        name: String,
        now: i64,
    },
    DeleteCharacter {
        id: CharId,
    },
    RestoreCharacter {
        id: CharId,
        target_slot: Option<u8>,
    },
    PurgeExpired {
        limit: u32,
    },
    RenameCharacter {
        id: CharId,
        new_name: String,
    },
    MoveCharacter {
        id: CharId,
        zone: ZoneId,
        position: [f32; 3],
        heading: f32,
    },
    SaveCharacterState {
        id: CharId,
        state: CharacterState,
    },
    LoadFamiliars(CharId),
    LoadFamiliarSerials(Vec<u64>),
    LoadFamiliarPlaces(u64, u8),
    WriteFamiliar(Box<crate::FamiliarWrite>),
    ReserveItemSerials {
        world: WorldId,
    },
    LoadItemStorage {
        owner: StorageOwner,
        area: u8,
        open_zone: Option<ZoneId>,
    },
    LoadServiceSecret {
        account: AccountId,
        key: String,
    },
    CommitCharacterItems(CharId, Box<ItemTransfer>, Box<crate::ItemServiceEffects>),
    CommitItemTransfer {
        transfer: ItemTransfer,
        service: Option<crate::ItemServiceEffects>,
        seal: Option<Box<crate::seals::Change>>,
    },
    WarItemHeld(WorldId, CharId, u32),
    ResetWarMonth(WorldId, i32),
    Mall(crate::mall::Request),
    Castles(WorldId),
    CommitCastle(Box<crate::castles::CastleCommit>),
    StoredWars(WorldId),
    CommitWar(Box<crate::WarCommit>),
    CommitRoomReward(Box<crate::RoomRewardCommit>),
    StoreBattleReturns(WorldId, Vec<crate::BattleReturn>),
    RemoveBattleReturn(WorldId, CharId, u64),
    LoadBattleReturns(WorldId),
    StoreRoomReturn(WorldId, crate::RoomReturn),
    ClearRoomReturn(WorldId, CharId, Option<(ZoneId, [f32; 3], f32)>),
    EndRoomReturns(WorldId),
    CommitEvent(Box<crate::EventCommit>),
    UpdateQuestRecords {
        id: CharId,
        world: WorldId,
        update: Box<crate::UpdateQuestRecords>,
    },
    WorldVariables(WorldId),
    AppendItemLog {
        entries: Vec<ItemLogEntry>,
    },
    PruneItemLog {
        before: i64,
        limit: u32,
    },
    PruneSocialPending {
        before: i64,
        limit: u32,
    },
    World(crate::world::WorldRequest),
    KvGet {
        key: String,
    },
    KvSet {
        key: String,
        value: String,
    },
    KvDelete {
        key: String,
    },
}

impl StorageOp {
    fn order_key(&self) -> OrderKey {
        match self {
            Self::LoadCharacter { id }
            | Self::DeleteCharacter { id }
            | Self::RestoreCharacter { id, .. }
            | Self::RenameCharacter { id, .. }
            | Self::MoveCharacter { id, .. }
            | Self::UpdateQuestRecords { id, .. }
            | Self::SaveCharacterState { id, .. }
            | Self::LoadFamiliars(id)
            | Self::CommitCharacterItems(id, ..) => OrderKey::Character(*id),
            Self::WriteFamiliar(change) => change.record.holder.map_or(OrderKey::Global, OrderKey::Character),
            Self::LoadFamiliarSerials(_) | Self::LoadFamiliarPlaces(..) => OrderKey::Global,

            Self::GetCharacterByName { world, name } | Self::NameAvailable { world, name, .. } => {
                OrderKey::CharacterName(*world, fold_name(name))
            }

            Self::GetAccountById { id }
            | Self::GetAccountPasswordHash { id }
            | Self::SetPasswordHash { id, .. }
            | Self::CompareAndSetPasswordHash { id, .. }
            | Self::BanAccount { id, .. }
            | Self::UnbanAccount { id }
            | Self::SetGmLevel { id, .. }
            | Self::RecordLastLogin { id, .. } => OrderKey::Account(*id),

            Self::CreateCharacter { character } => OrderKey::Account(character.account_id),
            Self::ListCharacters { account_id, .. } => OrderKey::Account(*account_id),

            Self::CreateAccount { name, .. }
            | Self::GetAccountByName { name }
            | Self::GetAccountWithHashByName { name } => OrderKey::AccountName(fold_name(name)),

            Self::ReserveItemSerials { .. } => OrderKey::Global,
            Self::LoadItemStorage { .. } => OrderKey::Global,
            Self::Mall(request) => match request {
                crate::mall::Request::Snapshot(account) => OrderKey::Account(*account),
                crate::mall::Request::Change(change) => OrderKey::Account(change.account),
                crate::mall::Request::Play(play) => OrderKey::Account(play.account),
                crate::mall::Request::Deliver(_) => OrderKey::ItemTransfer,
                crate::mall::Request::Prune(_) => OrderKey::Global,
            },
            Self::LoadServiceSecret { account, .. } => OrderKey::Account(*account),
            Self::WarItemHeld(_, id, _) => OrderKey::Character(*id),
            Self::ResetWarMonth(world, _)
            | Self::Castles(world)
            | Self::StoredWars(world)
            | Self::StoreBattleReturns(world, _)
            | Self::RemoveBattleReturn(world, ..)
            | Self::LoadBattleReturns(world) => OrderKey::Wars(*world),
            // ROM-005: ordered with the character's saves, which the row guards.
            Self::StoreRoomReturn(_, row) => OrderKey::Character(row.character),
            Self::ClearRoomReturn(_, character, _) => OrderKey::Character(*character),
            Self::EndRoomReturns(_) => OrderKey::Global,
            Self::CommitCastle(commit) => commit
                .money
                .as_ref()
                .map_or(OrderKey::Wars(commit.world), |money| {
                    OrderKey::Character(money.character)
                }),
            Self::CommitWar(commit) => OrderKey::Wars(commit.world),
            Self::CommitRoomReward(commit) => OrderKey::Character(commit.payout.character),
            Self::CommitEvent(event) => OrderKey::Character(event.character),
            Self::CommitItemTransfer { .. } => OrderKey::ItemTransfer,
            Self::WorldVariables(_) => OrderKey::Global,
            Self::AppendItemLog { .. } => OrderKey::Global,
            Self::PruneItemLog { .. } | Self::PruneSocialPending { .. } => OrderKey::Global,
            Self::World(request) => match request {
                crate::world::WorldRequest::Rename(rename) => rename
                    .payment
                    .as_ref()
                    .map_or(OrderKey::Global, |payment| OrderKey::Character(payment.owner)),
                crate::world::WorldRequest::Social(request) => {
                    request.actor().map_or(OrderKey::Global, OrderKey::Character)
                }
                crate::world::WorldRequest::Clan(request) => {
                    request.actor().map_or(OrderKey::Global, OrderKey::Character)
                }
                crate::world::WorldRequest::Moderation(request) => OrderKey::Wars(request.world),
                crate::world::WorldRequest::Arena(request) => OrderKey::Wars(request.world),
                crate::world::WorldRequest::ReadState(key)
                | crate::world::WorldRequest::WriteState(key, _) => OrderKey::Kv(key.clone()),
                crate::world::WorldRequest::SaveBind(id, _)
                | crate::world::WorldRequest::Variable(crate::world::VariableScope::Character(id), ..)
                | crate::world::WorldRequest::FortuneCount(id, _)
                | crate::world::WorldRequest::RecordFortune { character: id, .. }
                | crate::world::WorldRequest::ResetFortune(id, _)
                | crate::world::WorldRequest::Quests(id)
                | crate::world::WorldRequest::SetQuest(id, _)
                | crate::world::WorldRequest::EditQuest(id, ..) => OrderKey::Character(*id),
                _ => OrderKey::Global,
            },
            Self::KvGet { key } | Self::KvSet { key, .. } | Self::KvDelete { key } => {
                OrderKey::Kv(key.clone())
            }

            Self::ListAccounts | Self::ListAllCharacters { .. } | Self::PurgeExpired { .. } => {
                OrderKey::Global
            }
        }
    }

    const fn name(&self) -> &'static str {
        match self {
            Self::CreateAccount { .. } => "create_account",
            Self::GetAccountByName { .. } => "get_account_by_name",
            Self::GetAccountWithHashByName { .. } => "get_account_with_hash_by_name",
            Self::GetAccountById { .. } => "get_account_by_id",
            Self::GetAccountPasswordHash { .. } => "get_account_password_hash",
            Self::SetPasswordHash { .. } => "set_password_hash",
            Self::CompareAndSetPasswordHash { .. } => "compare_and_set_password_hash",
            Self::BanAccount { .. } => "ban_account",
            Self::UnbanAccount { .. } => "unban_account",
            Self::SetGmLevel { .. } => "set_gm_level",
            Self::ListAccounts => "list_accounts",
            Self::RecordLastLogin { .. } => "record_last_login",
            Self::CreateCharacter { .. } => "create_character",
            Self::ListCharacters { .. } => "list_characters",
            Self::ListAllCharacters { .. } => "list_all_characters",
            Self::LoadCharacter { .. } => "load_character",
            Self::GetCharacterByName { .. } => "get_character_by_name",
            Self::NameAvailable { .. } => "name_available",
            Self::DeleteCharacter { .. } => "delete_character",
            Self::RestoreCharacter { .. } => "restore_character",
            Self::PurgeExpired { .. } => "purge_expired",
            Self::RenameCharacter { .. } => "rename_character",
            Self::MoveCharacter { .. } => "move_character",
            Self::SaveCharacterState { .. } => "save_character_state",
            Self::LoadFamiliars(_) => "load_familiars",
            Self::LoadFamiliarSerials(_) => "load_familiar_serials",
            Self::LoadFamiliarPlaces(..) => "load_familiar_places",
            Self::WriteFamiliar(_) => "write_familiar",
            Self::ReserveItemSerials { .. } => "reserve_item_serials",
            Self::LoadItemStorage { .. } => "load_item_storage",
            Self::LoadServiceSecret { .. } => "load_service_secret",
            Self::WarItemHeld(..) => "war_item_held",
            Self::ResetWarMonth(..) => "reset_war_month",
            Self::Mall(_) => "mall_request",
            Self::Castles(_) => "castles",
            Self::CommitCastle(_) => "commit_castle",
            Self::StoredWars(_) => "stored_wars",
            Self::CommitWar(_) => "commit_war",
            Self::CommitRoomReward(_) => "commit_room_reward",
            Self::StoreBattleReturns(..) => "store_battle_returns",
            Self::RemoveBattleReturn(..) => "remove_battle_return",
            Self::LoadBattleReturns(_) => "load_battle_returns",
            Self::StoreRoomReturn(..) => "store_room_return",
            Self::ClearRoomReturn(..) => "clear_room_return",
            Self::EndRoomReturns(_) => "end_room_returns",
            Self::CommitEvent(_) => "commit_event",
            Self::UpdateQuestRecords { .. } => "update_quest_records",
            Self::WorldVariables(_) => "world_variables",
            Self::CommitCharacterItems(..) => "commit_character_items",
            Self::CommitItemTransfer { .. } => "commit_item_transfer",
            Self::AppendItemLog { .. } => "append_item_log",
            Self::PruneItemLog { .. } => "prune_item_log",
            Self::PruneSocialPending { .. } => "prune_social_pending",
            Self::World(_) => "world_request",
            Self::KvGet { .. } => "kv_get",
            Self::KvSet { .. } => "kv_set",
            Self::KvDelete { .. } => "kv_delete",
        }
    }

    const fn is_write(&self) -> bool {
        match self {
            Self::ReserveItemSerials { .. }
            | Self::UpdateQuestRecords { .. }
            | Self::CommitCastle(_)
            | Self::CommitWar(_)
            | Self::CommitRoomReward(_)
            | Self::StoreBattleReturns(..)
            | Self::RemoveBattleReturn(..)
            | Self::StoreRoomReturn(..)
            | Self::ClearRoomReturn(..)
            | Self::EndRoomReturns(_)
            | Self::ResetWarMonth(..) => true,
            Self::Castles(_) | Self::StoredWars(_) | Self::WarItemHeld(..) | Self::LoadBattleReturns(_) => {
                false
            }
            Self::Mall(request) => !matches!(
                request,
                crate::mall::Request::Snapshot(_) | crate::mall::Request::Deliver(_)
            ),
            Self::LoadFamiliars(_) | Self::LoadFamiliarSerials(_) | Self::LoadFamiliarPlaces(..) => false,
            Self::WriteFamiliar(_) | Self::CommitCharacterItems(..) => true,
            Self::LoadItemStorage { open_zone, .. } => open_zone.is_some(),
            Self::CommitEvent(_)
            | Self::WorldVariables(_)
            | Self::CommitItemTransfer { .. }
            | Self::LoadServiceSecret { .. } => false,
            Self::AppendItemLog { .. } => true,
            Self::PruneItemLog { .. } | Self::PruneSocialPending { .. } => true,
            Self::World(request) => request.is_write(),
            Self::GetAccountByName { .. }
            | Self::GetAccountWithHashByName { .. }
            | Self::GetAccountById { .. }
            | Self::GetAccountPasswordHash { .. }
            | Self::ListAccounts
            | Self::ListCharacters { .. }
            | Self::ListAllCharacters { .. }
            | Self::LoadCharacter { .. }
            | Self::GetCharacterByName { .. }
            | Self::NameAvailable { .. }
            | Self::KvGet { .. } => false,
            Self::CreateAccount { .. }
            | Self::SetPasswordHash { .. }
            | Self::CompareAndSetPasswordHash { .. }
            | Self::BanAccount { .. }
            | Self::UnbanAccount { .. }
            | Self::SetGmLevel { .. }
            | Self::RecordLastLogin { .. }
            | Self::CreateCharacter { .. }
            | Self::DeleteCharacter { .. }
            | Self::RestoreCharacter { .. }
            | Self::PurgeExpired { .. }
            | Self::RenameCharacter { .. }
            | Self::MoveCharacter { .. }
            | Self::SaveCharacterState { .. }
            | Self::KvSet { .. }
            | Self::KvDelete { .. } => true,
        }
    }
}

/// Custom [`fmt::Debug`] that redacts all password hashes (ARCH-123).
impl fmt::Debug for StorageOp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::CreateAccount { name, .. } => f
                .debug_struct("CreateAccount")
                .field("name", name)
                .field("password_hash", &"[REDACTED]")
                .finish(),
            Self::GetAccountByName { name } => {
                f.debug_struct("GetAccountByName").field("name", name).finish()
            }
            Self::GetAccountWithHashByName { name } => f
                .debug_struct("GetAccountWithHashByName")
                .field("name", name)
                .finish(),
            Self::GetAccountById { id } => f.debug_struct("GetAccountById").field("id", id).finish(),
            Self::GetAccountPasswordHash { id } => {
                f.debug_struct("GetAccountPasswordHash").field("id", id).finish()
            }
            Self::SetPasswordHash { id, .. } => f
                .debug_struct("SetPasswordHash")
                .field("id", id)
                .field("new_hash", &"[REDACTED]")
                .finish(),
            Self::CompareAndSetPasswordHash { id, .. } => f
                .debug_struct("CompareAndSetPasswordHash")
                .field("id", id)
                .field("old_hash", &"[REDACTED]")
                .field("new_hash", &"[REDACTED]")
                .finish(),
            Self::BanAccount { id, until, .. } => f
                .debug_struct("BanAccount")
                .field("id", id)
                .field("until", until)
                .finish(),
            Self::UnbanAccount { id } => f.debug_struct("UnbanAccount").field("id", id).finish(),
            Self::SetGmLevel { id, level } => f
                .debug_struct("SetGmLevel")
                .field("id", id)
                .field("level", level)
                .finish(),
            Self::ListAccounts => f.write_str("ListAccounts"),
            Self::RecordLastLogin { id, .. } => f
                .debug_struct("RecordLastLogin")
                .field("id", id)
                .finish_non_exhaustive(),
            Self::CreateCharacter { character } => f
                .debug_struct("CreateCharacter")
                .field("account_id", &character.account_id)
                .field("world", &character.world)
                .field("slot", &character.slot)
                .finish(),
            Self::ListCharacters { account_id, world } => f
                .debug_struct("ListCharacters")
                .field("account_id", account_id)
                .field("world", world)
                .finish(),
            Self::ListAllCharacters {
                world,
                include_deleted,
                after_id,
                limit,
            } => f
                .debug_struct("ListAllCharacters")
                .field("world", world)
                .field("include_deleted", include_deleted)
                .field("after_id", after_id)
                .field("limit", limit)
                .finish(),
            Self::LoadCharacter { id } => f.debug_struct("LoadCharacter").field("id", id).finish(),
            Self::GetCharacterByName { world, name } => f
                .debug_struct("GetCharacterByName")
                .field("world", world)
                .field("name", name)
                .finish(),
            Self::NameAvailable { world, name, now } => f
                .debug_struct("NameAvailable")
                .field("world", world)
                .field("name", name)
                .field("now", now)
                .finish(),
            Self::DeleteCharacter { id } => f.debug_struct("DeleteCharacter").field("id", id).finish(),
            Self::RestoreCharacter { id, target_slot } => f
                .debug_struct("RestoreCharacter")
                .field("id", id)
                .field("target_slot", target_slot)
                .finish(),
            Self::PurgeExpired { .. } => f.write_str("PurgeExpired"),
            Self::RenameCharacter { id, new_name } => f
                .debug_struct("RenameCharacter")
                .field("id", id)
                .field("new_name", new_name)
                .finish(),
            Self::MoveCharacter { id, zone, .. } => f
                .debug_struct("MoveCharacter")
                .field("id", id)
                .field("zone", zone)
                .finish(),
            Self::SaveCharacterState { id, .. } => {
                f.debug_struct("SaveCharacterState").field("id", id).finish()
            }
            Self::LoadFamiliars(_) => f.write_str("LoadFamiliars"),
            Self::LoadFamiliarSerials(_) => f.write_str("LoadFamiliarSerials"),
            Self::LoadFamiliarPlaces(..) => f.write_str("LoadFamiliarPlaces"),
            Self::WriteFamiliar(_) => f.write_str("WriteFamiliar"),
            Self::ReserveItemSerials { .. } => f.write_str("ReserveItemSerials"),
            Self::LoadItemStorage { .. } => f.write_str("LoadItemStorage"),
            Self::LoadServiceSecret { .. } => f.write_str("LoadServiceSecret"),
            Self::CommitEvent(_) => f.write_str("CommitEvent"),
            Self::UpdateQuestRecords { id, world, .. } => f
                .debug_struct("UpdateQuestRecords")
                .field("id", id)
                .field("world", world)
                .finish(),
            Self::WorldVariables(_) => f.write_str("WorldVariables"),
            Self::Mall(_) => f.write_str("Mall"),
            Self::CommitCharacterItems(..) => f.write_str("CommitCharacterItems"),
            Self::CommitItemTransfer { .. } => f.write_str("CommitItemTransfer"),
            Self::AppendItemLog { .. } => f.write_str("AppendItemLog"),
            Self::PruneItemLog { .. } => f.write_str("PruneItemLog"),
            Self::PruneSocialPending { .. } => f.write_str("PruneSocialPending"),
            Self::World(_) => f.write_str("World"),
            Self::KvGet { key } => f.debug_struct("KvGet").field("key", key).finish(),
            Self::KvSet { key, .. } => f.debug_struct("KvSet").field("key", key).finish(),
            Self::WarItemHeld(world, id, item) => f
                .debug_tuple("WarItemHeld")
                .field(world)
                .field(id)
                .field(item)
                .finish(),
            Self::ResetWarMonth(world, period) => {
                f.debug_tuple("ResetWarMonth").field(world).field(period).finish()
            }
            Self::Castles(world) => f.debug_tuple("Castles").field(world).finish(),
            Self::CommitCastle(commit) => f.debug_tuple("CommitCastle").field(&commit.world).finish(),
            Self::StoredWars(world) => f.debug_tuple("StoredWars").field(world).finish(),
            Self::StoreBattleReturns(world, returns) => f
                .debug_tuple("StoreBattleReturns")
                .field(world)
                .field(&returns.len())
                .finish(),
            Self::RemoveBattleReturn(world, character, conflict) => f
                .debug_tuple("RemoveBattleReturn")
                .field(world)
                .field(character)
                .field(conflict)
                .finish(),
            Self::LoadBattleReturns(world) => f.debug_tuple("LoadBattleReturns").field(world).finish(),
            Self::StoreRoomReturn(world, row) => {
                f.debug_tuple("StoreRoomReturn").field(world).field(row).finish()
            }
            Self::ClearRoomReturn(world, character, place) => f
                .debug_tuple("ClearRoomReturn")
                .field(world)
                .field(character)
                .field(place)
                .finish(),
            Self::EndRoomReturns(world) => f.debug_tuple("EndRoomReturns").field(world).finish(),
            Self::CommitWar(commit) => f
                .debug_struct("CommitWar")
                .field("world", &commit.world)
                .field("war", &commit.instance.war)
                .finish(),
            Self::CommitRoomReward(commit) => f
                .debug_struct("CommitRoomReward")
                .field("world", &commit.world)
                .field("run", &commit.run)
                .field("character", &commit.payout.character)
                .finish(),
            Self::KvDelete { key } => f.debug_struct("KvDelete").field("key", key).finish(),
        }
    }
}

type WorldVariables = std::collections::BTreeMap<String, i64>;

enum StorageOutput {
    Mall(crate::mall::Response),
    Castles(Vec<crate::castles::Castle>),
    StoredWars(crate::StoredWars),
    BattleReturns(Vec<crate::BattleReturn>),
    World(crate::world::WorldResponse),
    WorldVariables(WorldVariables),
    Holdings(ItemHoldings),
    FamiliarRecords(Vec<crate::FamiliarRecord>),
    FamiliarPlaces(Vec<crate::InventorySlot>),
    Serials(Range<u64>),
    Unit,
    Bool(bool),
    I64(i64),
    OptString(Option<String>),
    Account(Account),
    OptAccount(Option<Account>),
    OptAccountWithHash(Option<AccountWithHash>),
    OptPasswordHash(Option<EncodedPasswordHash>),
    Accounts(Vec<Account>),
    Character(Character),
    OptCharacter(Option<Character>),
    CharacterSummaries(Vec<CharacterSummary>),
    Characters(Vec<Character>),
    DeleteOutcome(DeleteCharacterOutcome),
    PurgeReport(PurgeReport),
}

enum StorageReplySender {
    Mall(oneshot::Sender<Result<crate::mall::Response, StorageError>>),
    Castles(oneshot::Sender<Result<Vec<crate::castles::Castle>, StorageError>>),
    StoredWars(oneshot::Sender<Result<crate::StoredWars, StorageError>>),
    BattleReturns(oneshot::Sender<Result<Vec<crate::BattleReturn>, StorageError>>),
    World(oneshot::Sender<Result<crate::world::WorldResponse, StorageError>>),
    WorldVariables(oneshot::Sender<Result<WorldVariables, StorageError>>),
    Holdings(oneshot::Sender<Result<ItemHoldings, StorageError>>),
    FamiliarRecords(oneshot::Sender<Result<Vec<crate::FamiliarRecord>, StorageError>>),
    FamiliarPlaces(oneshot::Sender<Result<Vec<crate::InventorySlot>, StorageError>>),
    Serials(oneshot::Sender<Result<Range<u64>, StorageError>>),
    Unit(oneshot::Sender<Result<(), StorageError>>),
    Bool(oneshot::Sender<Result<bool, StorageError>>),
    I64(oneshot::Sender<Result<i64, StorageError>>),
    OptString(oneshot::Sender<Result<Option<String>, StorageError>>),
    Account(oneshot::Sender<Result<Account, StorageError>>),
    OptAccount(oneshot::Sender<Result<Option<Account>, StorageError>>),
    OptAccountWithHash(oneshot::Sender<Result<Option<AccountWithHash>, StorageError>>),
    OptPasswordHash(oneshot::Sender<Result<Option<EncodedPasswordHash>, StorageError>>),
    Accounts(oneshot::Sender<Result<Vec<Account>, StorageError>>),
    Character(oneshot::Sender<Result<Character, StorageError>>),
    OptCharacter(oneshot::Sender<Result<Option<Character>, StorageError>>),
    CharacterSummaries(oneshot::Sender<Result<Vec<CharacterSummary>, StorageError>>),
    Characters(oneshot::Sender<Result<Vec<Character>, StorageError>>),
    DeleteOutcome(oneshot::Sender<Result<DeleteCharacterOutcome, StorageError>>),
    PurgeReport(oneshot::Sender<Result<PurgeReport, StorageError>>),
}

impl StorageReplySender {
    fn send_ok(self, output: StorageOutput) {
        match (self, output) {
            (Self::Mall(tx), StorageOutput::Mall(value)) => {
                let _ = tx.send(Ok(value));
            }
            (Self::Castles(tx), StorageOutput::Castles(value)) => {
                let _ = tx.send(Ok(value));
            }
            (Self::StoredWars(tx), StorageOutput::StoredWars(value)) => {
                let _ = tx.send(Ok(value));
            }
            (Self::BattleReturns(tx), StorageOutput::BattleReturns(value)) => {
                let _ = tx.send(Ok(value));
            }
            (Self::World(tx), StorageOutput::World(value)) => {
                let _ = tx.send(Ok(value));
            }
            (Self::Serials(tx), StorageOutput::Serials(value)) => {
                let _ = tx.send(Ok(value));
            }
            (Self::WorldVariables(tx), StorageOutput::WorldVariables(value)) => {
                let _ = tx.send(Ok(value));
            }
            (Self::FamiliarRecords(tx), StorageOutput::FamiliarRecords(value)) => {
                let _ = tx.send(Ok(value));
            }
            (Self::FamiliarPlaces(tx), StorageOutput::FamiliarPlaces(value)) => {
                let _ = tx.send(Ok(value));
            }
            (Self::Holdings(tx), StorageOutput::Holdings(value)) => {
                let _ = tx.send(Ok(value));
            }
            (Self::Unit(tx), StorageOutput::Unit) => {
                let _ = tx.send(Ok(()));
            }
            (Self::Bool(tx), StorageOutput::Bool(v)) => {
                let _ = tx.send(Ok(v));
            }
            (Self::I64(tx), StorageOutput::I64(v)) => {
                let _ = tx.send(Ok(v));
            }
            (Self::OptString(tx), StorageOutput::OptString(v)) => {
                let _ = tx.send(Ok(v));
            }
            (Self::Account(tx), StorageOutput::Account(v)) => {
                let _ = tx.send(Ok(v));
            }
            (Self::OptAccount(tx), StorageOutput::OptAccount(v)) => {
                let _ = tx.send(Ok(v));
            }
            (Self::OptAccountWithHash(tx), StorageOutput::OptAccountWithHash(v)) => {
                let _ = tx.send(Ok(v));
            }
            (Self::OptPasswordHash(tx), StorageOutput::OptPasswordHash(v)) => {
                let _ = tx.send(Ok(v));
            }
            (Self::Accounts(tx), StorageOutput::Accounts(v)) => {
                let _ = tx.send(Ok(v));
            }
            (Self::Character(tx), StorageOutput::Character(v)) => {
                let _ = tx.send(Ok(v));
            }
            (Self::OptCharacter(tx), StorageOutput::OptCharacter(v)) => {
                let _ = tx.send(Ok(v));
            }
            (Self::CharacterSummaries(tx), StorageOutput::CharacterSummaries(v)) => {
                let _ = tx.send(Ok(v));
            }
            (Self::Characters(tx), StorageOutput::Characters(v)) => {
                let _ = tx.send(Ok(v));
            }
            (Self::DeleteOutcome(tx), StorageOutput::DeleteOutcome(v)) => {
                let _ = tx.send(Ok(v));
            }
            (Self::PurgeReport(tx), StorageOutput::PurgeReport(v)) => {
                let _ = tx.send(Ok(v));
            }
            (sender, _) => {
                sender.send_err(StorageError::non_retryable(
                    "internal storage reply variant mismatch",
                ));
            }
        }
    }

    fn send_err(self, err: StorageError) {
        match self {
            Self::Mall(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::Castles(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::StoredWars(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::BattleReturns(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::World(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::Serials(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::WorldVariables(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::FamiliarRecords(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::FamiliarPlaces(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::Holdings(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::Unit(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::Bool(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::I64(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::OptString(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::Account(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::OptAccount(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::OptAccountWithHash(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::OptPasswordHash(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::Accounts(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::Character(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::OptCharacter(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::CharacterSummaries(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::Characters(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::DeleteOutcome(tx) => {
                let _ = tx.send(Err(err));
            }
            Self::PurgeReport(tx) => {
                let _ = tx.send(Err(err));
            }
        }
    }
}
