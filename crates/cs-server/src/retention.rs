//! The daily deletion of `item_log` rows older than `items.log_days` (ISV-110), in bounded
//! batches.
//!
//! A realm whose log was never pruned, or whose `log_days` was just lowered, can hold millions
//! of rows past the cut-off. One `DELETE` of all of them would hold the storage thread for as
//! long as it takes, and every save, trade and login queued behind it would wait. Instead each
//! batch is one storage operation of at most [`ITEM_LOG_PRUNE_BATCH`] rows, and the next batch is
//! sent only after the reply, so whatever was queued meanwhile runs between two batches. The
//! batches run on their own task, never on a zone's or a connection's.

use cs_storage::{EnqueueError, ReplyError, StorageHandle};
use thiserror::Error;
use tracing::{info, warn};

/// The most `item_log` rows one storage operation deletes. Each row also leaves four indexes,
/// at scattered pages: measured on a 640 MiB realm database (5 million rows, WAL,
/// `synchronous = FULL`), a batch of 1,000 took about 0.1 s and rarely up to 0.9 s, where 5,000
/// took 0.3 to 1.2 s and one statement for 900,000 rows held the database for 54 s.
pub(crate) const ITEM_LOG_PRUNE_BATCH: u32 = 1_000;

/// Why a prune pass stopped early; the next daily pass carries on where it stopped.
#[derive(Debug, Error)]
pub(crate) enum PruneError {
    #[error(transparent)]
    Enqueue(#[from] EnqueueError),
    #[error(transparent)]
    Reply(#[from] ReplyError),
}

/// The outcome of one pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Pruned {
    /// Rows deleted.
    pub(crate) rows: u64,
    /// Storage operations sent, each of at most the batch size.
    pub(crate) batches: u64,
}

/// Deletes every `item_log` row older than `before`, `batch` rows per storage operation, one
/// operation at a time, until a batch comes back short.
pub(crate) async fn prune_item_log(
    storage: &StorageHandle,
    before: i64,
    batch: u32,
) -> Result<Pruned, PruneError> {
    let batch = batch.max(1);
    let mut pruned = Pruned { rows: 0, batches: 0 };
    loop {
        let deleted = storage.prune_item_log(before, batch)?.await?;
        pruned.batches += 1;
        let deleted = u64::try_from(deleted).unwrap_or(0);
        pruned.rows += deleted;
        if deleted < u64::from(batch) {
            return Ok(pruned);
        }
        // Let the rest of the runtime in before the next batch is queued.
        tokio::task::yield_now().await;
    }
}

/// One daily pass, logged: what went, or why it stopped.
pub(crate) async fn daily_item_log_pass(storage: StorageHandle, before: i64) {
    match prune_item_log(&storage, before, ITEM_LOG_PRUNE_BATCH).await {
        Ok(pruned) => info!(
            event = "item_log_pruned",
            rows = pruned.rows,
            batches = pruned.batches,
            before,
            "deleted item log rows past items.log_days"
        ),
        Err(error) => warn!(
            event = "item_log_prune_failed",
            %error,
            before,
            "item log pruning stopped; the next daily pass carries on"
        ),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::Arc;

    use cs_storage::{
        ItemLogEntry, ItemLogKind, ItemParty, ManualClock, SqliteStorage, Storage, StorageConfig,
        StorageTaskConfig, spawn_storage_task,
    };

    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn row(time: i64) -> ItemLogEntry {
        ItemLogEntry {
            time,
            kind: ItemLogKind::Gm,
            item: None,
            related_serial: None,
            from: None,
            to: Some(ItemParty::Npc(1)),
            zone: 1,
            money: 0,
        }
    }

    /// ISV-110: a backlog of 2,345 rows past the cut-off goes in batches of at most 500 (five
    /// storage operations, the last one short), the 7 younger rows stay, and a second pass
    /// sends one operation that deletes nothing.
    #[tokio::test]
    async fn isv_110_a_prune_pass_sends_bounded_batches_until_one_comes_back_short() {
        let storage =
            SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(ManualClock::new(NOW))).unwrap();
        let cutoff = NOW - 90 * cs_storage::SECS_PER_DAY;
        let old: Vec<_> = (1..=2_345).map(|age| row(cutoff - age)).collect();
        let young: Vec<_> = (0..7).map(|age| row(NOW - age)).collect();
        storage.append_item_log(&old).unwrap();
        storage.append_item_log(&young).unwrap();
        let (handle, worker) = spawn_storage_task(storage, StorageTaskConfig::default()).unwrap();

        let pruned = prune_item_log(&handle, cutoff, 500).await.unwrap();
        assert_eq!(
            pruned,
            Pruned {
                rows: 2_345,
                batches: 5
            }
        );
        let again = prune_item_log(&handle, cutoff, 500).await.unwrap();
        assert_eq!(again, Pruned { rows: 0, batches: 1 });
        // The younger rows are all still there: an unbounded cut-off removes exactly them.
        assert_eq!(handle.prune_item_log(i64::MAX, 1_000).unwrap().await.unwrap(), 7);
        drop(handle);
        worker.join().unwrap();
    }

    /// An exact multiple of the batch size needs one more, empty, batch to know it is done.
    #[tokio::test]
    async fn isv_110_a_backlog_of_whole_batches_ends_with_an_empty_one() {
        let storage =
            SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(ManualClock::new(NOW))).unwrap();
        let old: Vec<_> = (1..=1_000).map(|age| row(NOW - age)).collect();
        storage.append_item_log(&old).unwrap();
        let (handle, worker) = spawn_storage_task(storage, StorageTaskConfig::default()).unwrap();
        let pruned = prune_item_log(&handle, NOW, 250).await.unwrap();
        assert_eq!(
            pruned,
            Pruned {
                rows: 1_000,
                batches: 5
            }
        );
        drop(handle);
        worker.join().unwrap();
    }
}
