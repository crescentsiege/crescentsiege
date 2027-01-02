use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{
    BattleReturn, CharId, RoomReturn, RoomRewardCommit, StorageError, StoredWars, WarCommit, WarInstance,
    WarPayout, WarPhase, WarProgress, WorldId, ZoneId,
};

use super::{
    SqliteStorage, deserialize_json, i64_from_u64, map_sqlite_err, serialize_json, u64_from_i64,
    validate_position_and_heading,
};

impl SqliteStorage {
    pub(super) fn write_battle_returns(
        &self,
        world: WorldId,
        returns: &[BattleReturn],
    ) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        {
            let mut stmt = tx
                .prepare(
                    "INSERT INTO battle_returns
                     (world, character, conflict, arena_zone, origin_zone, pos_x, pos_y, pos_z, heading)
                     VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                )
                .map_err(map_sqlite_err)?;
            for row in returns {
                validate_position_and_heading(row.position, row.heading)?;
                let [x, y, z] = row.position;
                stmt.execute(params![
                    world,
                    i64_from_u64(row.character.0, "char_id")?,
                    i64_from_u64(row.conflict, "conflict")?,
                    row.arena_zone,
                    row.origin_zone,
                    x,
                    y,
                    z,
                    row.heading,
                ])
                .map_err(map_sqlite_err)?;
            }
        }
        tx.commit().map_err(map_sqlite_err)
    }

    pub(super) fn delete_battle_return(
        &self,
        world: WorldId,
        character: CharId,
        conflict: u64,
    ) -> Result<(), StorageError> {
        self.lock_conn()?
            .execute(
                "DELETE FROM battle_returns WHERE world = ? AND character = ? AND conflict = ?",
                params![
                    world,
                    i64_from_u64(character.0, "char_id")?,
                    i64_from_u64(conflict, "conflict")?
                ],
            )
            .map_err(map_sqlite_err)?;
        Ok(())
    }

    /// ROM-005: the row and the return place as the character's location, in one transaction.
    pub(super) fn write_room_return(&self, world: WorldId, row: &RoomReturn) -> Result<(), StorageError> {
        validate_position_and_heading(row.position, row.heading)?;
        let character = i64_from_u64(row.character.0, "char_id")?;
        let [x, y, z] = row.position;
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        let updated = tx
            .execute(
                "UPDATE characters SET zone = ?1, pos_x = ?2, pos_y = ?3, pos_z = ?4, heading = ?5
                 WHERE id = ?6 AND deleted_at IS NULL",
                params![row.zone, x, y, z, row.heading, character],
            )
            .map_err(map_sqlite_err)?;
        if updated == 0 {
            return Err(StorageError::CharacterNotFound);
        }
        tx.execute(
            "INSERT OR REPLACE INTO room_returns
             (world, character, run, event, room_zone, room, zone, pos_x, pos_y, pos_z, heading)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            params![
                world,
                character,
                i64_from_u64(row.run, "run")?,
                row.event,
                row.room_zone,
                row.room,
                row.zone,
                x,
                y,
                z,
                row.heading,
            ],
        )
        .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)
    }

    /// ROM-005: deletes the row and writes `place` as the location, in one transaction.
    pub(super) fn delete_room_return(
        &self,
        world: WorldId,
        character: CharId,
        place: Option<(ZoneId, [f32; 3], f32)>,
    ) -> Result<(), StorageError> {
        let id = i64_from_u64(character.0, "char_id")?;
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        tx.execute(
            "DELETE FROM room_returns WHERE world = ? AND character = ?",
            params![world, id],
        )
        .map_err(map_sqlite_err)?;
        if let Some((zone, position, heading)) = place {
            validate_position_and_heading(position, heading)?;
            let [x, y, z] = position;
            tx.execute(
                "UPDATE characters SET zone = ?1, pos_x = ?2, pos_y = ?3, pos_z = ?4, heading = ?5
                 WHERE id = ?6 AND deleted_at IS NULL",
                params![zone, x, y, z, heading, id],
            )
            .map_err(map_sqlite_err)?;
        }
        tx.commit().map_err(map_sqlite_err)
    }

    /// ROM-005: a server start ends every run of `world`; the stored locations already are the return places.
    pub(super) fn delete_room_returns(&self, world: WorldId) -> Result<u64, StorageError> {
        let deleted = self
            .lock_conn()?
            .execute("DELETE FROM room_returns WHERE world = ?", params![world])
            .map_err(map_sqlite_err)?;
        Ok(u64::try_from(deleted).unwrap_or(u64::MAX))
    }

    pub(super) fn read_battle_returns(&self, world: WorldId) -> Result<Vec<BattleReturn>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT character, conflict, arena_zone, origin_zone, pos_x, pos_y, pos_z, heading
                 FROM battle_returns WHERE world = ? ORDER BY character",
            )
            .map_err(map_sqlite_err)?;
        let mut rows = stmt.query([world]).map_err(map_sqlite_err)?;
        let mut returns = Vec::new();
        while let Some(row) = rows.next().map_err(map_sqlite_err)? {
            returns.push(BattleReturn {
                character: CharId(u64_from_i64(
                    row.get(0).map_err(map_sqlite_err)?,
                    "battle_returns.character",
                )?),
                conflict: u64_from_i64(row.get(1).map_err(map_sqlite_err)?, "battle_returns.conflict")?,
                arena_zone: row.get(2).map_err(map_sqlite_err)?,
                origin_zone: row.get(3).map_err(map_sqlite_err)?,
                position: [
                    row.get(4).map_err(map_sqlite_err)?,
                    row.get(5).map_err(map_sqlite_err)?,
                    row.get(6).map_err(map_sqlite_err)?,
                ],
                heading: row.get(7).map_err(map_sqlite_err)?,
            });
        }
        Ok(returns)
    }

    pub(super) fn read_wars(&self, world: WorldId) -> Result<StoredWars, StorageError> {
        let conn = self.lock_conn()?;
        let tx = conn.unchecked_transaction().map_err(map_sqlite_err)?;
        let mut wars = StoredWars::default();
        {
            let mut stmt = tx
                .prepare(
                    "SELECT war, state, opened, scheduled_end, closing_started, next_step,
                            winner, counts, owners, captures, tallies, progress, commanders
                     FROM war_instances WHERE world = ?1 ORDER BY war",
                )
                .map_err(map_sqlite_err)?;
            let mut rows = stmt.query([world]).map_err(map_sqlite_err)?;
            while let Some(row) = rows.next().map_err(map_sqlite_err)? {
                let state = match row.get::<_, String>(1).map_err(map_sqlite_err)?.as_str() {
                    "open" => WarPhase::Open,
                    "closing" => WarPhase::Closing,
                    "closed" => WarPhase::Closed,
                    _ => return Err(StorageError::CorruptData("invalid war_instances.state".into())),
                };
                let mut progress: WarProgress = deserialize_json(
                    &row.get::<_, String>(11).map_err(map_sqlite_err)?,
                    "war_instances.progress",
                )?;
                progress.commanders = deserialize_json(
                    &row.get::<_, String>(12).map_err(map_sqlite_err)?,
                    "war_instances.commanders",
                )?;
                wars.instances.push(WarInstance {
                    war: row.get(0).map_err(map_sqlite_err)?,
                    state,
                    opened: row.get(2).map_err(map_sqlite_err)?,
                    scheduled_end: row.get(3).map_err(map_sqlite_err)?,
                    closing_started: row.get(4).map_err(map_sqlite_err)?,
                    next_step: row.get(5).map_err(map_sqlite_err)?,
                    winner: row.get(6).map_err(map_sqlite_err)?,
                    counts: deserialize_json(
                        &row.get::<_, String>(7).map_err(map_sqlite_err)?,
                        "war_instances.counts",
                    )?,
                    owners: deserialize_json(
                        &row.get::<_, String>(8).map_err(map_sqlite_err)?,
                        "war_instances.owners",
                    )?,
                    captures: deserialize_json(
                        &row.get::<_, String>(9).map_err(map_sqlite_err)?,
                        "war_instances.captures",
                    )?,
                    progress,
                    tallies: deserialize_json(
                        &row.get::<_, String>(10).map_err(map_sqlite_err)?,
                        "war_instances.tallies",
                    )?,
                });
            }
        }
        {
            let mut stmt = tx
                .prepare(
                    "SELECT r.war, r.winner FROM war_results r
                 WHERE r.world = ?1 AND r.id = (
                    SELECT MAX(id) FROM war_results WHERE world = r.world AND war = r.war
                 )",
                )
                .map_err(map_sqlite_err)?;
            for row in stmt
                .query_map([world], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(map_sqlite_err)?
            {
                let (war, winner) = row.map_err(map_sqlite_err)?;
                wars.last_winners.insert(war, winner);
            }
        }
        wars.realm_last_winner = tx
            .query_row(
                "SELECT winner FROM war_results WHERE world = ?1 ORDER BY closed DESC, id DESC LIMIT 1",
                [world],
                |row| row.get::<_, Option<u8>>(0),
            )
            .optional()
            .map_err(map_sqlite_err)?
            .map(|winner| winner.unwrap_or(0));
        wars.board_results = board_results(&tx, world)?;
        tx.commit().map_err(map_sqlite_err)?;
        Ok(wars)
    }

    pub(super) fn read_war_holding(
        &self,
        world: WorldId,
        character: CharId,
        item: u32,
    ) -> Result<bool, StorageError> {
        let id = i64_from_u64(character.0, "war reward character")?;
        let conn = self.lock_conn()?;
        holds_item(&conn, world, id, item)
    }

    pub(super) fn write_war_month(&self, world: WorldId, period: i32) -> Result<bool, StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        let previous: Option<i32> = tx
            .query_row("SELECT period FROM war_months WHERE world = ?1", [world], |row| {
                row.get(0)
            })
            .optional()
            .map_err(map_sqlite_err)?;
        if previous.is_some_and(|previous| previous >= period) {
            return Ok(false);
        }
        tx.execute(
            "INSERT INTO war_months (world, period) VALUES (?1, ?2)
             ON CONFLICT(world) DO UPDATE SET period=excluded.period",
            params![world, period],
        )
        .map_err(map_sqlite_err)?;
        tx.execute(
            "UPDATE characters SET points_month_period = ?2,
                 points_month = CASE WHEN ?3 THEN 0 ELSE points_month END
             WHERE world = ?1 AND points_month_period < ?2",
            params![world, period, previous.is_some()],
        )
        .map_err(map_sqlite_err)?;
        tx.commit().map_err(map_sqlite_err)?;
        Ok(previous.is_some())
    }

    /// ROM-031: the guard row of the run and character, then the payout, in one transaction; false, with nothing
    /// written, when the row is there already.
    pub(super) fn write_room_reward(&self, commit: &RoomRewardCommit) -> Result<bool, StorageError> {
        let now = self.clock.now_unix_secs();
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        let inserted = tx
            .execute(
                "INSERT OR IGNORE INTO room_rewards (world, run, character, event, paid_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    commit.world,
                    i64_from_u64(commit.run, "room reward run")?,
                    i64_from_u64(commit.payout.character.0, "room reward character")?,
                    commit.event,
                    now
                ],
            )
            .map_err(map_sqlite_err)?;
        if inserted == 0 {
            return Ok(false);
        }
        apply_payout(&tx, commit.world, &commit.payout, now)?;
        tx.commit().map_err(map_sqlite_err)?;
        Ok(true)
    }

    pub(super) fn write_war(&self, commit: &WarCommit) -> Result<(), StorageError> {
        let instance = &commit.instance;
        let state = match instance.state {
            WarPhase::Closed => "closed",
            WarPhase::Open => "open",
            WarPhase::Closing => "closing",
        };
        let counts = serialize_json(&instance.counts, "war counts")?;
        let captures = serialize_json(&instance.captures, "war captures")?;
        let tallies = serialize_json(&instance.tallies, "war tallies")?;
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        if let Some(payout) = &commit.payout {
            let existing: String = tx
                .query_row(
                    "SELECT progress FROM war_instances WHERE world = ?1 AND war = ?2
                  AND opened = ?3 AND state = ?4 AND state IN ('open', 'closing') AND next_step = ?5",
                    params![
                        commit.world,
                        instance.war,
                        instance.opened,
                        state,
                        instance.next_step
                    ],
                    |row| row.get(0),
                )
                .map_err(map_sqlite_err)?;
            let progress: WarProgress = deserialize_json(&existing, "war_instances.progress")?;
            if progress.opening_step != instance.progress.opening_step {
                return Err(StorageError::non_retryable("war reward opening step changed"));
            }
            if progress.reward_cursor >= instance.progress.reward_cursor {
                return Ok(());
            }
            if progress.reward_cursor + 1 != instance.progress.reward_cursor
                || progress
                    .reward_snapshot
                    .as_ref()
                    .and_then(|rows| rows.get(progress.reward_cursor))
                    .is_none_or(|row| row.character != payout.character)
            {
                return Err(StorageError::non_retryable("invalid war reward cursor"));
            }
            apply_payout(&tx, commit.world, payout, self.clock.now_unix_secs())?;
        }
        let already_closed: bool = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM war_instances
             WHERE world = ?1 AND war = ?2 AND opened = ?3 AND state = 'closed')",
                params![commit.world, instance.war, instance.opened],
                |row| row.get(0),
            )
            .map_err(map_sqlite_err)?;
        tx.execute(
            "INSERT INTO war_instances
             (world, war, state, opened, scheduled_end, closing_started, next_step, winner,
              counts, owners, captures, tallies, progress, commanders)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
             ON CONFLICT(world, war) DO UPDATE SET
                state=excluded.state, opened=excluded.opened, scheduled_end=excluded.scheduled_end,
                closing_started=excluded.closing_started, next_step=excluded.next_step,
                winner=excluded.winner, counts=excluded.counts, owners=excluded.owners,
                captures=excluded.captures, tallies=excluded.tallies, progress=excluded.progress,
                commanders=excluded.commanders",
            params![
                commit.world,
                instance.war,
                state,
                instance.opened,
                instance.scheduled_end,
                instance.closing_started,
                instance.next_step,
                instance.winner,
                counts,
                serialize_json(&instance.owners, "war owners")?,
                captures,
                tallies,
                serialize_json(&instance.progress, "war progress")?,
                serialize_json(&instance.progress.commanders, "war commanders")?,
            ],
        )
        .map_err(map_sqlite_err)?;
        if let Some(result) = &commit.result
            && !already_closed
        {
            tx.execute(
                "INSERT INTO war_results
                 (world, war, opened, closed, winner, cleared, counts, captures, scores, top_three, tallies)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    commit.world,
                    instance.war,
                    instance.opened,
                    result.closed,
                    instance.winner,
                    result.cleared,
                    counts,
                    captures,
                    serialize_json(&result.scores, "war scores")?,
                    serialize_json(&result.top_three, "war top characters")?,
                    tallies,
                ],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "DELETE FROM war_results WHERE world = ?1 AND war = ?2 AND id IN (
                    SELECT id FROM war_results WHERE world = ?1 AND war = ?2
                    ORDER BY id DESC LIMIT -1 OFFSET ?3
                 )",
                params![commit.world, instance.war, commit.results_kept],
            )
            .map_err(map_sqlite_err)?;
        }
        tx.commit().map_err(map_sqlite_err)
    }
}

/// `now` (Unix seconds) is the save time of the payout's pending character state.
pub(super) fn apply_payout(
    tx: &Transaction<'_>,
    world: WorldId,
    payout: &WarPayout,
    now: i64,
) -> Result<(), StorageError> {
    const STALE: &str = "war reward character or revision changed";
    if let Some(state) = &payout.pending {
        super::write_pending_state(tx, payout.character, payout.previous_revision, state, now, STALE)?;
    }
    let id = i64_from_u64(payout.character.0, "war reward character")?;
    for &item in &payout.requires_absent {
        if holds_item(tx, world, id, item)? {
            return Err(StorageError::non_retryable("war reward holdings changed"));
        }
    }
    let changed = tx
        .execute(
            "UPDATE characters SET money = ?1, points = ?2,
           points_month = CASE WHEN points_month_period <= ?3 THEN ?4 ELSE points_month END,
           points_month_period = MAX(points_month_period, ?3), item_revision = item_revision + 1,
           title = CASE WHEN ?9 THEN ?10 ELSE title END,
           standing_flags = CASE
             WHEN ?9 AND EXISTS (SELECT 1 FROM report_flags WHERE character = characters.id)
               THEN ((?11 & ~1) | (standing_flags & 1))
             WHEN ?9 THEN ?11 ELSE standing_flags END
         WHERE id = ?5 AND world = ?6 AND item_revision = ?7 AND points = ?8
           AND deleted_at IS NULL AND slot IS NOT NULL",
            params![
                i64_from_u64(payout.money, "war reward money")?,
                payout.standing.points,
                payout.standing.month_period,
                payout.standing.points_month,
                id,
                world,
                i64_from_u64(payout.previous_revision, "war reward inventory revision")?,
                payout.previous_points,
                payout.title_changed,
                payout.standing.title,
                payout.standing.standing_flags,
            ],
        )
        .map_err(map_sqlite_err)?;
    if changed == 0 {
        return Err(StorageError::non_retryable(STALE));
    }
    if let Some(change) = &payout.clan_change {
        super::clans::write_change(tx, change)?;
    }
    if let Some(slots) = &payout.inventory {
        tx.execute("DELETE FROM inventory WHERE character = ?1", [id])
            .map_err(map_sqlite_err)?;
        super::inventory::insert_inventory(tx, id, slots)?;
    }
    Ok(())
}

fn holds_item(conn: &rusqlite::Connection, world: WorldId, id: i64, item: u32) -> Result<bool, StorageError> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM inventory WHERE character = ?1 AND item = ?3)
             OR EXISTS(SELECT 1 FROM storage s JOIN characters c ON c.id = ?1
                WHERE s.item = ?3 AND ((s.owner_kind = 1 AND s.owner = c.id)
                    OR (s.owner_kind = 0 AND s.world = ?2 AND s.owner = c.account_id)))
             OR EXISTS(SELECT 1 FROM letters WHERE receiver = ?1 AND item = ?3)",
        params![id, world, item],
        |row| row.get(0),
    )
    .map_err(map_sqlite_err)
}

fn board_results(
    tx: &Transaction<'_>,
    world: WorldId,
) -> Result<std::collections::BTreeMap<u16, Vec<crate::WarBoardResult>>, StorageError> {
    use crate::{WarBoardEntry, WarBoardResult, WarTally};
    use std::{cmp::Reverse, collections::BTreeMap};

    let mut rows = tx
        .prepare(
            "SELECT war, tallies FROM (
            SELECT war, tallies, ROW_NUMBER() OVER (PARTITION BY war ORDER BY id DESC) AS position
            FROM war_results WHERE world = ?1
         ) WHERE position <= 3 ORDER BY war, position",
        )
        .map_err(map_sqlite_err)?;
    let mut rows = rows.query([world]).map_err(map_sqlite_err)?;
    let mut names = tx
        .prepare("SELECT name FROM characters WHERE world = ?1 AND id = ?2")
        .map_err(map_sqlite_err)?;
    let mut history = BTreeMap::<_, Vec<_>>::new();
    while let Some(row) = rows.next().map_err(map_sqlite_err)? {
        let war = row.get(0).map_err(map_sqlite_err)?;
        let tallies: BTreeMap<CharId, WarTally> = deserialize_json(
            &row.get::<_, String>(1).map_err(map_sqlite_err)?,
            "war_results.tallies",
        )?;
        let mut top = |score: fn(WarTally) -> i64| -> Result<BTreeMap<_, Vec<WarBoardEntry>>, StorageError> {
            let mut sorted: Vec<_> = tallies.iter().collect();
            sorted.sort_unstable_by_key(|(id, tally)| (Reverse(score(**tally)), **id));
            let mut result = BTreeMap::<_, Vec<_>>::new();
            for (&character, &tally) in sorted {
                let nation = result.entry(tally.nation).or_default();
                if nation.len() == 3 {
                    continue;
                }
                let id = i64_from_u64(character.0, "war board character")?;
                if let Some(name) = names
                    .query_row(params![world, id], |row| row.get(0))
                    .optional()
                    .map_err(map_sqlite_err)?
                {
                    nation.push(WarBoardEntry {
                        character,
                        name,
                        value: score(tally),
                    });
                }
            }
            Ok(result)
        };
        history.entry(war).or_default().push(WarBoardResult {
            kills: top(|tally| i64::from(tally.kills))?,
            heroes: top(|tally| tally.points)?,
        });
    }
    Ok(history)
}

#[derive(Default)]
pub(super) struct RankingScores(
    std::collections::BTreeMap<u16, std::collections::BTreeMap<CharId, crate::WarTally>>,
);

impl RankingScores {
    pub(super) fn load(tx: &Transaction<'_>, query: &crate::rankings::Compute) -> Result<Self, StorageError> {
        use crate::rankings::Metric;
        let mut scores = Self::default();
        for metric in [Some(query.definition.score), query.definition.tiebreak]
            .into_iter()
            .flatten()
        {
            let (Metric::WarKills(war) | Metric::WarPoints(war)) = metric else {
                continue;
            };
            if scores.0.contains_key(&war) {
                continue;
            }
            let tallies: Option<String> = tx
                .query_row(
                    "SELECT tallies FROM war_results WHERE world = ?1 AND war = ?2 ORDER BY id DESC LIMIT 1",
                    params![query.world, war],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_sqlite_err)?;
            if let Some(tallies) = tallies {
                scores
                    .0
                    .insert(war, deserialize_json(&tallies, "war_results.tallies")?);
            }
        }
        Ok(scores)
    }

    pub(super) fn character(&self, id: CharId) -> impl Fn(crate::rankings::Metric) -> i64 + '_ {
        use crate::rankings::Metric;
        let tally = move |war| {
            self.0
                .get(&war)
                .and_then(|tallies| tallies.get(&id))
                .copied()
                .unwrap_or_default()
        };
        move |metric| match metric {
            Metric::WarKills(war) => i64::from(tally(war).kills),
            Metric::WarPoints(war) => tally(war).points,
            _ => 0,
        }
    }
}
