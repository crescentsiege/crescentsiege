//! The server's daily maintenance of what it keeps (ISV-110, CHA-004, OPS-033), in bounded
//! batches:
//!
//! - `item_log` rows older than `items.log_days` (ISV-110);
//! - characters deleted more than `characters.purge_days` ago, with their items, and expired
//!   name holds (CHA-004, through [`cs_storage::Storage::purge_expired`]);
//! - `social_pending` rows older than `social.pending_days` (OPS-033); 0 keeps them forever
//!   (Q-1702);
//! - audit files that have had no line for `[log] audit_days` ([`crate::logging::prune_audit_files`]).
//!
//! A realm whose tables were never pruned, or whose retention was just lowered, can hold
//! millions of rows past the cut-off. One `DELETE` of all of them would hold the storage thread
//! for as long as it takes, and every save, trade and login queued behind it would wait. Instead
//! each batch is one storage operation of a bounded number of rows, and the next batch is sent
//! only after the reply, so whatever was queued meanwhile runs between two batches. The pass
//! runs on its own task, never on a zone's or a connection's, and is aborted at shutdown.

use cs_storage::{EnqueueError, ReplyError, StorageHandle, StorageReply};
use thiserror::Error;
use tracing::{info, warn};

use crate::logging::AuditFiles;

/// The most `item_log` rows one storage operation deletes. Each row also leaves four indexes,
/// at scattered pages: measured on a 640 MiB realm database (5 million rows, WAL,
/// `synchronous = FULL`), a batch of 1,000 took about 0.1 s and rarely up to 0.9 s, where 5,000
/// took 0.3 to 1.2 s and one statement for 900,000 rows held the database for 54 s.
pub(crate) const ITEM_LOG_PRUNE_BATCH: u32 = 1_000;

/// The most characters (and, separately, expired name holds) one storage operation purges. A
/// character's row takes its inventory, skills, quests, friends and the other per-character
/// rows with it, tens to hundreds of rows in all, so the batch is a tenth of the item log's.
pub(crate) const CHARACTER_PURGE_BATCH: u32 = 100;

/// The most `social_pending` rows one storage operation deletes: small rows with one index,
/// like the item log's.
pub(crate) const SOCIAL_PENDING_PRUNE_BATCH: u32 = 1_000;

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

/// Sends `send(batch)` one operation at a time, each deleting at most `batch` rows, until one
/// comes back short.
async fn in_batches(
    batch: u32,
    mut send: impl FnMut(u32) -> Result<StorageReply<i64>, EnqueueError>,
) -> Result<Pruned, PruneError> {
    let batch = batch.max(1);
    let mut pruned = Pruned { rows: 0, batches: 0 };
    loop {
        let deleted = send(batch)?.await?;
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

/// Deletes every `item_log` row older than `before`, `batch` rows per storage operation, one
/// operation at a time, until a batch comes back short.
pub(crate) async fn prune_item_log(
    storage: &StorageHandle,
    before: i64,
    batch: u32,
) -> Result<Pruned, PruneError> {
    in_batches(batch, |batch| storage.prune_item_log(before, batch)).await
}

/// Deletes every `social_pending` row older than `before` (OPS-033), as [`prune_item_log`].
pub(crate) async fn prune_social_pending(
    storage: &StorageHandle,
    before: i64,
    batch: u32,
) -> Result<Pruned, PruneError> {
    in_batches(batch, |batch| storage.prune_social_pending(before, batch)).await
}

/// The outcome of a character purge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Purged {
    pub(crate) characters: u64,
    pub(crate) name_holds: u64,
    /// Storage operations sent.
    pub(crate) batches: u64,
}

/// Purges every character deleted more than `characters.purge_days` ago and every expired name
/// hold (CHA-004), at most `batch` of each per storage operation, one at a time, until both come
/// back short.
pub(crate) async fn purge_characters(storage: &StorageHandle, batch: u32) -> Result<Purged, PruneError> {
    let batch = batch.max(1);
    let mut purged = Purged {
        characters: 0,
        name_holds: 0,
        batches: 0,
    };
    loop {
        let report = storage.purge_expired(batch)?.await?;
        purged.batches += 1;
        purged.characters += report.purged_characters;
        purged.name_holds += report.purged_name_holds;
        if report.purged_characters < u64::from(batch) && report.purged_name_holds < u64::from(batch) {
            return Ok(purged);
        }
        tokio::task::yield_now().await;
    }
}

/// The `social_pending` cut-off of a daily pass at `now` for `social.pending_days` = `days`:
/// rows older than it go. `None` for 0, which keeps every row (OPS-033, Q-1702).
pub(crate) fn social_pending_cutoff(now: i64, days: i64) -> Option<i64> {
    (days > 0).then(|| now.saturating_sub(days.saturating_mul(cs_storage::SECS_PER_DAY)))
}

/// The cut-offs of one daily pass (UTC seconds) and the audit files to prune.
#[derive(Debug, Clone)]
pub(crate) struct DailyPass {
    /// `item_log` rows older than this go (`items.log_days`).
    pub(crate) item_log_before: i64,
    /// `social_pending` rows older than this go (`social.pending_days`); `None` keeps them all
    /// ([`social_pending_cutoff`]).
    pub(crate) social_pending_before: Option<i64>,
    /// With `[log] dir`: the audit files, kept `[log] audit_days`.
    pub(crate) audit: Option<AuditFiles>,
}

/// One daily pass, each part logged: what went, or why it stopped. A part that stops leaves the
/// others to run; the next daily pass carries on where it stopped.
pub(crate) async fn daily_pass(storage: StorageHandle, pass: DailyPass) {
    let before = pass.item_log_before;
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
    match purge_characters(&storage, CHARACTER_PURGE_BATCH).await {
        Ok(purged) => info!(
            event = "characters_purged",
            characters = purged.characters,
            name_holds = purged.name_holds,
            batches = purged.batches,
            "purged characters deleted more than characters.purge_days ago, and expired name holds"
        ),
        Err(error) => warn!(
            event = "character_purge_failed",
            %error,
            "the character purge stopped; the next daily pass carries on"
        ),
    }
    let pruned = match pass.social_pending_before {
        Some(before) => Some((
            before,
            prune_social_pending(&storage, before, SOCIAL_PENDING_PRUNE_BATCH).await,
        )),
        None => None,
    };
    match pruned {
        None => {}
        Some((before, Ok(pruned))) => info!(
            event = "social_pending_pruned",
            rows = pruned.rows,
            batches = pruned.batches,
            before,
            "deleted pending clan entries past social.pending_days"
        ),
        Some((before, Err(error))) => warn!(
            event = "social_pending_prune_failed",
            %error,
            before,
            "pending clan entry pruning stopped; the next daily pass carries on"
        ),
    }
    if let Some(files) = pass.audit {
        let pruned = tokio::task::spawn_blocking(move || {
            crate::logging::prune_audit_files(&files, std::time::SystemTime::now())
        })
        .await;
        match pruned {
            Ok(Ok(files)) => info!(
                event = "audit_files_pruned",
                files, "deleted audit files past log.audit_days"
            ),
            Ok(Err(error)) => {
                warn!(event = "audit_file_prune_failed", %error, "audit files could not be pruned")
            }
            Err(error) => warn!(event = "audit_file_prune_failed", %error, "audit files could not be pruned"),
        }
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

    /// A file database with one account, for a test that also reads it through SQL.
    fn realm(
        dir: &std::path::Path,
        clock: &ManualClock,
    ) -> (SqliteStorage, cs_storage::AccountId, rusqlite::Connection) {
        let path = dir.join("realm.sqlite");
        let storage = SqliteStorage::open(&path, StorageConfig::default(), Arc::new(clock.clone())).unwrap();
        let hash = cs_storage::password::hash(
            "synthetic password",
            &cs_storage::PasswordHashConfig {
                memory_kib: 64,
                iterations: 1,
                ..cs_storage::PasswordHashConfig::default()
            },
        )
        .unwrap();
        let account = storage.create_account("Keeper", &hash).unwrap().id;
        (storage, account, rusqlite::Connection::open(&path).unwrap())
    }

    /// A character created and deleted at the clock's time, with one item in its inventory.
    fn deleted(
        storage: &SqliteStorage,
        sql: &rusqlite::Connection,
        account: cs_storage::AccountId,
        name: &str,
    ) -> i64 {
        let made = storage
            .create_character(&cs_storage::NewCharacter {
                account_id: account,
                world: 1,
                slot: 0,
                name: name.to_owned(),
                nation: 1,
                race: 1,
                class: 1,
                appearance: Vec::new(),
                state: cs_storage::CharacterState::default(),
            })
            .unwrap();
        let id = i64::try_from(made.id.0).unwrap();
        sql.execute(
            "INSERT INTO inventory (character, area, \"index\", serial, item, count, durability, state, expires, props)
             VALUES (?1, 1, 0, ?1 + 10000, 5, 1, 0, 0, NULL, x'5b5d')",
            [id],
        )
        .unwrap();
        storage.delete_character(made.id).unwrap();
        id
    }

    fn count(sql: &rusqlite::Connection, query: &str) -> i64 {
        sql.query_row(query, [], |row| row.get(0)).unwrap()
    }

    /// CHA-004, OPS-033 (Q-1698): a backlog of 250 characters deleted 40 days ago (past the
    /// default `characters.purge_days` of 30) goes in batches of at most 100, three storage
    /// operations, with their inventory rows and their expired name holds; the character deleted
    /// 5 days ago stays with its item and its name hold. `social_pending` rows past the cut-off
    /// go in batches the same way, and the younger ones stay. The daily pass then finds
    /// nothing more to do. (The backlog is written in one SQL transaction, as an old realm's
    /// would have accumulated it.)
    #[tokio::test]
    async fn ops_033_the_daily_purge_goes_in_bounded_batches_and_keeps_what_is_younger() {
        let dir = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(NOW - 5 * cs_storage::SECS_PER_DAY);
        let (storage, account, sql) = realm(dir.path(), &clock);
        let recent = deleted(&storage, &sql, account, "Recent");
        clock.advance_days(5);
        let long_ago = NOW - 40 * cs_storage::SECS_PER_DAY;
        let account = i64::try_from(account.0).unwrap();
        sql.execute_batch("BEGIN").unwrap();
        for index in 0..250 {
            sql.execute(
                "INSERT INTO characters (world, account_id, slot, name, name_folded, nation, race, class,
                                         deleted_at, created_at, last_saved_at)
                 VALUES (1, ?1, NULL, ?2, lower(?2), 1, 1, 1, ?3, ?3, ?3)",
                rusqlite::params![account, format!("Old{index}"), long_ago],
            )
            .unwrap();
            let id = sql.last_insert_rowid();
            sql.execute(
                "INSERT INTO inventory (character, area, \"index\", serial, item, count, durability, state, expires, props)
                 VALUES (?1, 1, 0, ?1 + 10000, 5, 1, 0, 0, NULL, x'5b5d')",
                [id],
            )
            .unwrap();
            sql.execute(
                "INSERT INTO character_name_holds (world, name_folded, held_until, character_id)
                 VALUES (1, ?1, ?2, ?3)",
                rusqlite::params![format!("old{index}"), long_ago + 7 * cs_storage::SECS_PER_DAY, id],
            )
            .unwrap();
        }
        for age in 0..1_234 {
            sql.execute(
                "INSERT INTO social_pending (character, kind, clan_name, time) VALUES (?1, 'clan_chief', 'Old', ?2)",
                [recent, NOW - 31 * cs_storage::SECS_PER_DAY - age],
            )
            .unwrap();
        }
        sql.execute(
            "INSERT INTO social_pending (character, kind, clan_name, time) VALUES (?1, 'clan_chief', 'New', ?2)",
            [recent, NOW - cs_storage::SECS_PER_DAY],
        )
        .unwrap();
        sql.execute_batch("COMMIT").unwrap();
        assert_eq!(count(&sql, "SELECT count(*) FROM characters"), 251);
        let (handle, worker) = spawn_storage_task(storage, StorageTaskConfig::default()).unwrap();

        let purged = purge_characters(&handle, 100).await.unwrap();
        assert_eq!(
            purged,
            Purged {
                characters: 250,
                name_holds: 250,
                batches: 3
            }
        );
        assert_eq!(count(&sql, "SELECT count(*) FROM characters"), 1);
        assert_eq!(
            sql.query_row("SELECT id FROM characters", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            recent
        );
        assert_eq!(count(&sql, "SELECT count(*) FROM inventory"), 1);
        assert_eq!(count(&sql, "SELECT count(*) FROM character_name_holds"), 1);

        let cutoff = NOW - 30 * cs_storage::SECS_PER_DAY;
        let pruned = prune_social_pending(&handle, cutoff, 500).await.unwrap();
        assert_eq!(
            pruned,
            Pruned {
                rows: 1_234,
                batches: 3
            }
        );
        assert_eq!(count(&sql, "SELECT count(*) FROM social_pending"), 1);

        // The whole daily pass: nothing older is left, and nothing younger goes.
        daily_pass(
            handle.clone(),
            DailyPass {
                item_log_before: cutoff,
                social_pending_before: Some(cutoff),
                audit: None,
            },
        )
        .await;
        assert_eq!(count(&sql, "SELECT count(*) FROM characters"), 1);
        assert_eq!(count(&sql, "SELECT count(*) FROM social_pending"), 1);
        drop(handle);
        worker.join().unwrap();
    }

    /// OPS-033 (Q-1702): `social.pending_days` 0 keeps `social_pending` rows forever: the daily
    /// pass deletes none, however old. Any other value cuts off that many days before now.
    #[tokio::test]
    async fn ops_033_q_1702_pending_days_0_keeps_every_social_pending_row() {
        assert_eq!(social_pending_cutoff(NOW, 0), None);
        assert_eq!(
            social_pending_cutoff(NOW, 30),
            Some(NOW - 30 * cs_storage::SECS_PER_DAY)
        );
        assert_eq!(
            social_pending_cutoff(NOW, 65_535),
            Some(NOW - 65_535 * cs_storage::SECS_PER_DAY)
        );
        let dir = tempfile::tempdir().unwrap();
        let clock = ManualClock::new(NOW);
        let (storage, account, sql) = realm(dir.path(), &clock);
        let character = deleted(&storage, &sql, account, "Waiting");
        for time in [
            0,
            NOW - 70_000 * cs_storage::SECS_PER_DAY,
            NOW - 31 * cs_storage::SECS_PER_DAY,
        ] {
            sql.execute(
                "INSERT INTO social_pending (character, kind, clan_name, time) VALUES (?1, 'clan_chief', 'Old', ?2)",
                [character, time],
            )
            .unwrap();
        }
        let (handle, worker) = spawn_storage_task(storage, StorageTaskConfig::default()).unwrap();
        daily_pass(
            handle.clone(),
            DailyPass {
                item_log_before: NOW - 90 * cs_storage::SECS_PER_DAY,
                social_pending_before: social_pending_cutoff(NOW, 0),
                audit: None,
            },
        )
        .await;
        assert_eq!(count(&sql, "SELECT count(*) FROM social_pending"), 3);
        // With the default 30 days, the same pass takes all three.
        daily_pass(
            handle.clone(),
            DailyPass {
                item_log_before: NOW - 90 * cs_storage::SECS_PER_DAY,
                social_pending_before: social_pending_cutoff(NOW, 30),
                audit: None,
            },
        )
        .await;
        assert_eq!(count(&sql, "SELECT count(*) FROM social_pending"), 0);
        drop(handle);
        worker.join().unwrap();
    }
}
