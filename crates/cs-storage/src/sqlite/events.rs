use std::collections::BTreeMap;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::{
    CharId, CharacterEvents, EventCommit, QuestRecord, QuestStatus, StorageError, UpdateQuestRecords, WorldId,
};

use super::{SqliteStorage, i64_from_u64, inventory, map_sqlite_err, serialize_json, skills, u64_from_i64};

pub(super) fn attach(conn: &Connection, id: i64) -> Result<CharacterEvents, StorageError> {
    let (zone, bind): (Option<u16>, Option<u16>) = conn
        .query_row(
            "SELECT bind_zone, bind_id FROM characters WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(map_sqlite_err)?;
    Ok(CharacterEvents {
        vars: variables(
            conn,
            "SELECT name, value FROM character_vars WHERE character = ?1",
            id,
        )?,
        bind: zone.zip(bind),
        quests: read_quests(conn, id)?,
    })
}

fn read_quests(conn: &Connection, id: i64) -> Result<BTreeMap<u32, QuestRecord>, StorageError> {
    let mut query = conn
        .prepare_cached(&format!(
            "SELECT {} FROM character_quests WHERE character = ?1 ORDER BY quest LIMIT 16385",
            super::world::QUEST_FIELDS,
        ))
        .map_err(map_sqlite_err)?;
    let mut result = BTreeMap::new();
    for record in query
        .query_map([id], super::world::read_quest)
        .map_err(map_sqlite_err)?
    {
        let record = record.map_err(map_sqlite_err)?;
        let status = QuestStatus::parse(&record.status)
            .ok_or_else(|| StorageError::CorruptData("invalid quest status".to_owned()))?;
        let timestamp = |value: Option<i64>| {
            value
                .map(|time| {
                    u64::try_from(time)
                        .map_err(|_| StorageError::CorruptData("invalid quest timestamp".to_owned()))
                })
                .transpose()
        };
        result.insert(
            record.quest,
            QuestRecord {
                status,
                step: record.step,
                variant: record.variant,
                counters: record.counters,
                completions: record.completions,
                started_at: timestamp(record.started_at)?,
                completed_at: timestamp(record.completed_at)?,
            },
        );
    }
    if result.len() > 16_384 {
        return Err(StorageError::CorruptData(
            "character quest record limit exceeded".to_owned(),
        ));
    }
    Ok(result)
}

pub(super) fn write_quests(
    tx: &Connection,
    id: i64,
    records: &BTreeMap<u32, QuestRecord>,
) -> Result<(), StorageError> {
    if records.len() > 16_384 {
        return Err(StorageError::non_retryable(
            "character quest record limit exceeded",
        ));
    }
    tx.execute("DELETE FROM character_quests WHERE character = ?1", [id])
        .map_err(map_sqlite_err)?;
    if records.is_empty() {
        return Ok(());
    }
    let mut insert = tx
        .prepare_cached(
            "INSERT INTO character_quests (character, quest, status, step, variant,
            counters, completions, started_at, completed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )
        .map_err(map_sqlite_err)?;
    for (&quest, record) in records {
        insert
            .execute(params![
                id,
                quest,
                record.status.name(),
                record.step,
                record.variant,
                serialize_json(&record.counters, "quest counters")?,
                record.completions,
                record
                    .started_at
                    .map(|value| i64_from_u64(value, "quest started_at"))
                    .transpose()?,
                record
                    .completed_at
                    .map(|value| i64_from_u64(value, "quest completed_at"))
                    .transpose()?,
            ])
            .map_err(map_sqlite_err)?;
    }
    Ok(())
}

fn variables(conn: &Connection, sql: &str, id: i64) -> Result<BTreeMap<String, i64>, StorageError> {
    let mut query = conn.prepare_cached(sql).map_err(map_sqlite_err)?;
    query
        .query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(map_sqlite_err)?
        .collect::<Result<_, _>>()
        .map_err(map_sqlite_err)
}

impl SqliteStorage {
    pub(super) fn write_quest_progress(
        &self,
        id: CharId,
        world: WorldId,
        update: &UpdateQuestRecords,
    ) -> Result<(), StorageError> {
        let id = i64_from_u64(id.0, "character")?;
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        let money: Option<i64> = tx
            .query_row(
                "SELECT money FROM characters WHERE id = ?1 AND world = ?2 AND deleted_at IS NULL",
                params![id, world],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?;
        if let Some(money) = money {
            let mut records = read_quests(&tx, id)?;
            if !records.is_empty()
                && update(
                    &inventory::read_inventory(&tx, id)?,
                    u64_from_i64(money, "money")?,
                    &mut records,
                )
            {
                write_quests(&tx, id, &records)?;
            }
        }
        tx.commit().map_err(map_sqlite_err)
    }

    pub(super) fn read_world_variables(&self, world: WorldId) -> Result<BTreeMap<String, i64>, StorageError> {
        let conn = self.lock_conn()?;
        variables(
            &conn,
            "SELECT name, value FROM world_vars WHERE world = ?1",
            world.into(),
        )
    }

    pub(super) fn write_event(&self, event: &EventCommit) -> Result<(), StorageError> {
        let state = &event.state;
        if state.events.vars.len() > 256 {
            return Err(StorageError::non_retryable("character variable limit exceeded"));
        }
        let id = i64_from_u64(event.character.0, "character")?;
        let now = self.clock.now_unix_secs();
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        let (bind_zone, bind_id) = state.events.bind.unzip();
        let updated = tx
            .execute(
                // NQS-047: national points (WAR-042) are part of the run's state. Every other writer of
                // `points` advances `item_revision`, so the revision check keeps this write current. A
                // monthly reset (WAR-042) written after the run started is kept, as in `apply_payout`.
                "UPDATE characters SET money = ?1, level = ?2, experience = ?3, stats = ?4, class = ?5,
                bind_zone = ?6, bind_id = ?7, item_revision = item_revision + 1, hp = ?11, mp = ?12,
                points = ?13,
                points_month = CASE WHEN points_month_period <= ?14 THEN ?15 ELSE points_month END,
                points_month_period = MAX(points_month_period, ?14)
             WHERE id = ?8 AND world = ?9 AND item_revision = ?10 AND deleted_at IS NULL",
                params![
                    i64_from_u64(state.money, "money")?,
                    state.level,
                    i64_from_u64(state.experience, "experience")?,
                    serialize_json(&state.stats, "stats")?,
                    event.class,
                    bind_zone,
                    bind_id,
                    id,
                    event.world,
                    i64_from_u64(state.item_revision, "inventory revision")?,
                    state.hp,
                    state.mp,
                    state.standing.points,
                    state.standing.month_period,
                    state.standing.points_month
                ],
            )
            .map_err(map_sqlite_err)?;
        if updated != 1 {
            return Err(StorageError::non_retryable("stale event character revision"));
        }
        tx.execute("DELETE FROM inventory WHERE character = ?1", [id])
            .map_err(map_sqlite_err)?;
        inventory::insert_inventory(&tx, id, &state.inventory)?;
        super::familiars::prune(&tx, id)?;
        skills::write_points(&tx, id, &state.skill_points)?;
        write_quests(&tx, id, &state.events.quests)?;
        tx.execute("DELETE FROM character_vars WHERE character = ?1", [id])
            .map_err(map_sqlite_err)?;
        for (name, value) in &state.events.vars {
            tx.execute(
                "INSERT INTO character_vars (character, name, value) VALUES (?1, ?2, ?3)",
                params![id, name, value],
            )
            .map_err(map_sqlite_err)?;
        }
        write_world_variables(&tx, event.world, &event.world_vars)?;
        if let Some(change) = &event.clan_change {
            // As the `WarPoints` request applies a payout's share (`war::apply_payout`).
            super::clans::write_change(&tx, change)?;
        }
        inventory::insert_log(&tx, &event.item_log)?;
        if !event.script_log.is_empty() {
            tx.execute(
                "DELETE FROM script_log WHERE time < ?1",
                [now.saturating_sub(i64::from(event.log_days) * 86_400)],
            )
            .map_err(map_sqlite_err)?;
            for log in &event.script_log {
                tx.execute(
                    "INSERT INTO script_log (time, character, event, tag, \"values\") VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![now, id, log.event, log.tag, serialize_json(&log.values, "script log values")?],
                ).map_err(map_sqlite_err)?;
            }
        }
        tx.commit().map_err(map_sqlite_err)
    }
}

pub(super) fn write_world_variables(
    tx: &rusqlite::Transaction<'_>,
    world: WorldId,
    changes: &crate::world::VariableChanges,
) -> Result<(), StorageError> {
    for (name, (before, after)) in changes {
        let actual: Option<i64> = tx
            .query_row(
                "SELECT value FROM world_vars WHERE world = ?1 AND name = ?2",
                params![world, name],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?;
        if actual != *before {
            return Err(StorageError::non_retryable("stale event world variable"));
        }
        tx.execute(
            "INSERT INTO world_vars (world, name, value) VALUES (?1, ?2, ?3)
                    ON CONFLICT(world, name) DO UPDATE SET value = excluded.value",
            params![world, name, after],
        )
        .map_err(map_sqlite_err)?;
    }
    if !changes.is_empty() {
        let count: u32 = tx
            .query_row(
                "SELECT COUNT(*) FROM world_vars WHERE world = ?1",
                [world],
                |row| row.get(0),
            )
            .map_err(map_sqlite_err)?;
        if count > 1024 {
            return Err(StorageError::non_retryable("world variable limit exceeded"));
        }
    }
    Ok(())
}
