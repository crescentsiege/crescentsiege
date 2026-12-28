use rusqlite::OptionalExtension;

use crate::world::{QuestEdit, QuestRecord, VariableScope, WorldRequest, WorldResponse, valid_variable_name};

use super::*;

impl SqliteStorage {
    fn rename_world_subject(
        &self,
        conn: &mut Connection,
        request: &crate::world::Rename,
    ) -> Result<WorldResponse, StorageError> {
        use crate::world::NameSubject;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        let old = match request.subject {
            NameSubject::Character(id) => {
                let raw = i64_from_u64(id.0, "character")?;
                let old = tx
                    .query_row(
                        "SELECT name FROM characters WHERE id = ? AND world = ? AND deleted_at IS NULL",
                        params![raw, request.world],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()
                    .map_err(map_sqlite_err)?;
                let Some(old) = old else {
                    return Ok(WorldResponse::NameSubjectMissing);
                };
                match self.rename_character_in(&tx, id, &request.name, request.source) {
                    Ok(_) => old,
                    Err(StorageError::CharacterNameTaken { .. } | StorageError::CharacterNameHeld { .. }) => {
                        return Ok(WorldResponse::NameTaken);
                    }
                    Err(error) => return Err(error),
                }
            }
            NameSubject::Clan(id) => {
                let old = tx
                    .query_row(
                        "SELECT name FROM clans WHERE id = ? AND world = ? AND disbanded IS NULL",
                        params![id, request.world],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()
                    .map_err(map_sqlite_err)?;
                let Some(old) = old else {
                    return Ok(WorldResponse::NameSubjectMissing);
                };
                let old_folded = fold_name(&old);
                let folded = fold_name(&request.name);
                let now = self.clock.now_unix_secs();
                if old_folded != folded {
                    let taken: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM clans WHERE world = ?1 AND name_folded = ?2 AND disbanded IS NULL
                         UNION ALL SELECT 1 FROM clan_name_holds WHERE world = ?1 AND name_folded = ?2 AND held_until > ?3)",
                        params![request.world, folded, now],
                        |row| row.get(0),
                    ).map_err(map_sqlite_err)?;
                    if taken {
                        return Ok(WorldResponse::NameTaken);
                    }
                    if request.clan_hold_seconds > 0 {
                        tx.execute(
                            "INSERT INTO clan_name_holds (world, name_folded, held_until) VALUES (?, ?, ?)
                             ON CONFLICT (world, name_folded) DO UPDATE SET held_until = excluded.held_until",
                            params![
                                request.world,
                                old_folded,
                                now.saturating_add(request.clan_hold_seconds)
                            ],
                        )
                        .map_err(map_sqlite_err)?;
                    }
                }
                tx.execute(
                    "UPDATE clans SET name = ?, name_folded = ? WHERE id = ?",
                    params![request.name, folded, id],
                )
                .map_err(map_sqlite_err)?;
                super::names::record(
                    &tx,
                    request.world,
                    request.subject,
                    &old,
                    &request.name,
                    now,
                    request.source,
                )?;
                old
            }
        };
        if let Some(payment) = &request.payment {
            super::social::holdings(&tx, payment)?;
        }
        tx.commit().map_err(map_sqlite_err)?;
        Ok(WorldResponse::Renamed(old))
    }

    pub(super) fn world_operation(&self, request: &WorldRequest) -> Result<WorldResponse, StorageError> {
        let mut conn = self.lock_conn()?;
        match request {
            WorldRequest::Rulers(request) => {
                super::rulers::operation(&mut conn, request, self.clock.now_unix_secs())
            }
            WorldRequest::Arena(request) => {
                super::arena::operation(&mut conn, request).map(|()| WorldResponse::Done)
            }
            WorldRequest::Seal(request) => {
                super::seals::operation(&mut conn, request, self.clock.now_unix_secs())
                    .map(WorldResponse::Seal)
            }
            WorldRequest::Rename(request) => self.rename_world_subject(&mut conn, request),
            WorldRequest::NameHistory(world, subject, limit) => {
                super::names::history(&conn, *world, *subject, *limit).map(WorldResponse::NameHistory)
            }
            WorldRequest::Social(request) => {
                super::social::operation(&mut conn, request).map(WorldResponse::Social)
            }
            WorldRequest::Moderation(request) => {
                super::moderation::operation(&mut conn, request, self.config.limits.max_ban_reason_bytes)
                    .map(WorldResponse::Moderation)
            }
            WorldRequest::Clan(request) => {
                super::clans::operation(&mut conn, request, self.clock.now_unix_secs())
                    .map(WorldResponse::Clan)
            }
            WorldRequest::ReadState(key) => conn
                .query_row("SELECT value FROM world_state WHERE key = ?1", [key], |row| {
                    row.get(0)
                })
                .optional()
                .map(WorldResponse::State)
                .map_err(map_sqlite_err),
            WorldRequest::WriteState(key, value) => {
                conn.execute(
                    "INSERT INTO world_state VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![key, value],
                )
                .map_err(map_sqlite_err)?;
                Ok(WorldResponse::Done)
            }
            WorldRequest::SaveBind(id, bind) => {
                let changed = conn.execute(
                    "UPDATE characters SET bind_zone = ?2, bind_id = ?3 WHERE id = ?1 AND deleted_at IS NULL",
                    params![i64_from_u64(id.0, "character")?, bind.zone, bind.id],
                ).map_err(map_sqlite_err)?;
                if changed == 0 {
                    return Err(StorageError::CharacterNotFound);
                }
                Ok(WorldResponse::Done)
            }
            WorldRequest::Variable(scope, name, value) => variable(&mut conn, *scope, name, *value),
            WorldRequest::CommitVariables(world, changes) => {
                let tx = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(map_sqlite_err)?;
                super::events::write_world_variables(&tx, *world, changes)?;
                tx.commit().map_err(map_sqlite_err)?;
                Ok(WorldResponse::Done)
            }
            WorldRequest::PruneScriptLog(before) => {
                conn.execute("DELETE FROM script_log WHERE time < ?1", [before])
                    .map_err(map_sqlite_err)?;
                Ok(WorldResponse::Done)
            }
            WorldRequest::FortuneCount(id, day) => conn
                .query_row(
                    "SELECT count FROM fortune_draws WHERE character = ? AND day = ?",
                    params![i64_from_u64(id.0, "character")?, day],
                    |row| row.get(0),
                )
                .optional()
                .map(|count| WorldResponse::FortuneCount(count.unwrap_or_default()))
                .map_err(map_sqlite_err),
            WorldRequest::RecordFortune {
                character,
                time,
                fortune,
                limit,
            } => {
                let tx = conn
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(map_sqlite_err)?;
                let count = tx.query_row(
                    "INSERT INTO fortune_draws (character, day, count, last_fortune, last_draw) VALUES (?, ?, 1, ?, ?)
                     ON CONFLICT (character, day) DO UPDATE SET
                         count = count + 1, last_fortune = excluded.last_fortune, last_draw = excluded.last_draw
                     WHERE ? = 0 OR count < ? RETURNING count",
                    params![i64_from_u64(character.0, "character")?, time.div_euclid(SECS_PER_DAY), fortune, time, limit, limit],
                    |row| row.get(0),
                ).optional().map_err(map_sqlite_err)?;
                tx.commit().map_err(map_sqlite_err)?;
                Ok(count.map_or(WorldResponse::FortuneLimit, WorldResponse::FortuneCount))
            }
            WorldRequest::ResetFortune(id, day) => {
                conn.execute(
                    "DELETE FROM fortune_draws WHERE character = ? AND day = ?",
                    params![i64_from_u64(id.0, "character")?, day],
                )
                .map_err(map_sqlite_err)?;
                Ok(WorldResponse::Done)
            }
            WorldRequest::PruneFortunes(before) => {
                conn.execute("DELETE FROM fortune_draws WHERE day < ?", [before])
                    .map_err(map_sqlite_err)?;
                Ok(WorldResponse::Done)
            }
            WorldRequest::Quests(id) => quests(&conn, *id),
            WorldRequest::SetQuest(id, record) => {
                conn.execute(
                    "INSERT INTO character_quests
                     (character, quest, status, step, variant, counters, completions, started_at, completed_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                     ON CONFLICT (character, quest) DO UPDATE SET
                     status = excluded.status, step = excluded.step, variant = excluded.variant,
                     counters = excluded.counters, completions = excluded.completions,
                     started_at = excluded.started_at, completed_at = excluded.completed_at",
                    params![i64_from_u64(id.0, "character")?, record.quest, record.status, record.step,
                        record.variant, serialize_json(&record.counters, "quest counters")?,
                        record.completions, record.started_at, record.completed_at],
                ).map_err(map_sqlite_err)?;
                Ok(WorldResponse::Done)
            }
            WorldRequest::EditQuest(id, quest, edit) => edit_quest(&mut conn, *id, *quest, *edit),
        }
    }
}

fn variable(
    conn: &mut Connection,
    scope: VariableScope,
    name: &str,
    value: Option<i64>,
) -> Result<WorldResponse, StorageError> {
    if !valid_variable_name(name) {
        return Err(StorageError::non_retryable("invalid variable name"));
    }
    let (table, column, owner) = match scope {
        VariableScope::Character(id) => ("character_vars", "character", i64_from_u64(id.0, "character")?),
        VariableScope::World(id) => ("world_vars", "world", i64::from(id)),
    };
    let select = format!("SELECT value FROM {table} WHERE {column} = ?1 AND name = ?2");
    let Some(value) = value else {
        return conn
            .query_row(&select, params![owner, name], |row| row.get(0))
            .optional()
            .map(WorldResponse::Variable)
            .map_err(map_sqlite_err);
    };
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_sqlite_err)?;
    let limit = match scope {
        VariableScope::Character(_) => 256,
        VariableScope::World(_) => 1024,
    };
    let size: u32 = tx
        .query_row(
            &format!("SELECT COUNT(*) FROM {table} WHERE {column} = ?1"),
            [owner],
            |row| row.get(0),
        )
        .map_err(map_sqlite_err)?;
    if size >= limit
        && tx
            .query_row(&select, params![owner, name], |row| row.get::<_, i64>(0))
            .optional()
            .map_err(map_sqlite_err)?
            .is_none()
    {
        return Err(StorageError::non_retryable("variable limit reached"));
    }
    tx.execute(
        &format!(
            "INSERT INTO {table} ({column}, name, value) VALUES (?1, ?2, ?3)
                  ON CONFLICT ({column}, name) DO UPDATE SET value = excluded.value"
        ),
        params![owner, name, value],
    )
    .map_err(map_sqlite_err)?;
    tx.commit().map_err(map_sqlite_err)?;
    Ok(WorldResponse::Variable(Some(value)))
}

pub(super) const QUEST_FIELDS: &str =
    "quest, status, step, variant, counters, completions, started_at, completed_at";

fn edit_quest(
    conn: &mut Connection,
    character: CharId,
    quest: u32,
    edit: QuestEdit,
) -> Result<WorldResponse, StorageError> {
    let character = i64_from_u64(character.0, "character")?;
    let record = match edit {
        QuestEdit::Status { status, step } => conn.query_row(
            &format!("INSERT INTO character_quests (character, quest, status, step, variant, counters, completions)
                      VALUES (?1, ?2, ?3, coalesce(?4, 1), 0, '[0,0,0,0]', 0)
                      ON CONFLICT(character, quest) DO UPDATE SET status = ?3, step = coalesce(?4, step)
                      RETURNING {QUEST_FIELDS}"),
            params![character, quest, status, step], read_quest,
        ).optional(),
        QuestEdit::Remove => conn.query_row(
            &format!("DELETE FROM character_quests WHERE character = ?1 AND quest = ?2 RETURNING {QUEST_FIELDS}"),
            params![character, quest], read_quest,
        ).optional(),
        QuestEdit::Counter { index, value } => {
            if index > 3 {
                return Err(StorageError::non_retryable("invalid quest counter"));
            }
            conn.query_row(
                &format!("UPDATE character_quests SET counters = json_set(counters, ?3, ?4)
                         WHERE character = ?1 AND quest = ?2 RETURNING {QUEST_FIELDS}"),
                params![character, quest, format!("$[{index}]"), value], read_quest,
            ).optional()
        }
    }.map_err(map_sqlite_err)?;
    Ok(WorldResponse::Quest(record))
}

fn quests(conn: &Connection, character: CharId) -> Result<WorldResponse, StorageError> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {QUEST_FIELDS} FROM character_quests WHERE character = ?1 ORDER BY quest",
        ))
        .map_err(map_sqlite_err)?;
    let rows = stmt
        .query_map([i64_from_u64(character.0, "character")?], read_quest)
        .map_err(map_sqlite_err)?;
    Ok(WorldResponse::Quests(
        rows.collect::<Result<_, _>>().map_err(map_sqlite_err)?,
    ))
}

pub(super) fn read_quest(row: &Row<'_>) -> rusqlite::Result<QuestRecord> {
    let raw: String = row.get(4)?;
    let counters = serde_json::from_str(&raw).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(4, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(QuestRecord {
        quest: row.get(0)?,
        status: row.get(1)?,
        step: row.get(2)?,
        variant: row.get(3)?,
        counters,
        completions: row.get(5)?,
        started_at: row.get(6)?,
        completed_at: row.get(7)?,
    })
}
