use rusqlite::{Transaction, params};

use crate::{
    CharacterState, Cooldown, CooldownKey, SkillPoints, SkillTimers, StatusInstance, StatusTime, StorageError,
};

use super::{i64_from_u64, map_sqlite_err};

pub(super) fn write_points(tx: &Transaction<'_>, id: i64, points: &SkillPoints) -> Result<(), StorageError> {
    tx.execute("DELETE FROM skill_points WHERE character = ?1", [id])
        .map_err(map_sqlite_err)?;
    if !points.is_empty() {
        let mut insert = tx
            .prepare_cached("INSERT INTO skill_points (character, page, points) VALUES (?1, ?2, ?3)")
            .map_err(map_sqlite_err)?;
        for (&page, &points) in points {
            insert
                .execute(params![id, page, points])
                .map_err(map_sqlite_err)?;
        }
    }
    Ok(())
}

pub(super) fn write_timers(tx: &Transaction<'_>, id: i64, timers: &SkillTimers) -> Result<(), StorageError> {
    for sql in [
        "DELETE FROM statuses WHERE character = ?1",
        "DELETE FROM cooldowns WHERE character = ?1",
    ] {
        tx.execute(sql, [id]).map_err(map_sqlite_err)?;
    }
    if !timers.statuses.is_empty() {
        let mut insert = tx
            .prepare_cached(
                "INSERT INTO statuses (character, ordinal, status, skill, item, beneficial,
                    remaining_ms, end_utc, mods, form, source_name, extended)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            )
            .map_err(map_sqlite_err)?;
        for (ordinal, status) in timers.statuses.iter().enumerate() {
            let (remaining, end) = match status.time {
                StatusTime::Untimed => (None, None),
                StatusTime::RemainingMillis(millis) => {
                    (Some(i64_from_u64(millis, "statuses.remaining_ms")?), None)
                }
                StatusTime::EndUtc(end) => (None, Some(end)),
            };
            insert
                .execute(params![
                    id,
                    ordinal as i64,
                    status.status,
                    status.skill,
                    status.item,
                    status.beneficial,
                    remaining,
                    end,
                    status.mods,
                    status.form,
                    status.source_name,
                    status.extended,
                ])
                .map_err(map_sqlite_err)?;
        }
    }
    if !timers.cooldowns.is_empty() {
        let mut insert = tx
            .prepare_cached(
                "INSERT INTO cooldowns (character, ordinal, kind, id, end_utc) VALUES (?1, ?2, ?3, ?4, ?5)",
            )
            .map_err(map_sqlite_err)?;
        for (ordinal, cooldown) in timers.cooldowns.iter().enumerate() {
            let (kind, key) = match cooldown.key {
                CooldownKey::Skill(skill) => (0, skill),
                CooldownKey::Group(group) => (1, u32::from(group)),
            };
            insert
                .execute(params![id, ordinal as i64, kind, key, cooldown.end_utc])
                .map_err(map_sqlite_err)?;
        }
    }
    Ok(())
}

pub(super) fn attach(tx: &Transaction<'_>, id: i64, state: &mut CharacterState) -> Result<(), StorageError> {
    state.skill_points = tx
        .prepare_cached("SELECT page, points FROM skill_points WHERE character = ?1")
        .map_err(map_sqlite_err)?
        .query_map([id], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(map_sqlite_err)?
        .collect::<Result<_, _>>()
        .map_err(map_sqlite_err)?;
    let statuses = tx
        .prepare_cached(
            "SELECT status, skill, item, beneficial, remaining_ms, end_utc, mods, form, source_name, extended
             FROM statuses WHERE character = ?1 ORDER BY ordinal",
        )
        .map_err(map_sqlite_err)?
        .query_map([id], |row| {
            let time = match (row.get::<_, Option<u32>>(4)?, row.get(5)?) {
                (Some(millis), None) => StatusTime::RemainingMillis(u64::from(millis)),
                (None, Some(end)) => StatusTime::EndUtc(end),
                (None, None) => StatusTime::Untimed,
                (Some(_), Some(_)) => return Err(rusqlite::Error::InvalidQuery),
            };
            Ok(StatusInstance {
                status: row.get(0)?,
                skill: row.get(1)?,
                item: row.get(2)?,
                beneficial: row.get(3)?,
                time,
                mods: row.get(6)?,
                form: row.get(7)?,
                source_name: row.get(8)?,
                extended: row.get(9)?,
            })
        })
        .map_err(map_sqlite_err)?
        .collect::<Result<_, _>>()
        .map_err(map_sqlite_err)?;
    let cooldowns = tx
        .prepare_cached("SELECT kind, id, end_utc FROM cooldowns WHERE character = ?1 ORDER BY ordinal")
        .map_err(map_sqlite_err)?
        .query_map([id], |row| {
            let key = match row.get::<_, u8>(0)? {
                0 => CooldownKey::Skill(row.get(1)?),
                1 => CooldownKey::Group(row.get(1)?),
                _ => return Err(rusqlite::Error::InvalidQuery),
            };
            Ok(Cooldown {
                key,
                end_utc: row.get(2)?,
            })
        })
        .map_err(map_sqlite_err)?
        .collect::<Result<_, _>>()
        .map_err(map_sqlite_err)?;
    state.skill_timers = SkillTimers { statuses, cooldowns };
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::super::SqliteStorage;
    use crate::password::{self, PasswordHashConfig};
    use crate::{
        CharacterState, Cooldown, CooldownKey, NewCharacter, SkillTimers, StatValue, StatusInstance,
        StatusTime, Storage,
    };

    /// SKS-093: the skill tables (`skill_points`, `statuses`, `cooldowns`) and the character row's
    /// `last_death_loss` and `last_killer_player` are written with the character in one save, read back
    /// whole, replaced by the next save, and left untouched by a save that fails; the free pool is a stat.
    #[test]
    fn sks_093_skill_state_is_written_with_the_character() {
        let storage = SqliteStorage::open_in_memory_default().unwrap();
        let hash = password::hash(
            "synthetic password",
            &PasswordHashConfig {
                memory_kib: 1024,
                iterations: 1,
                parallelism: 1,
                salt_len: 16,
                output_len: 32,
            },
        )
        .unwrap();
        let account = storage.create_account("SkillOwner", &hash).unwrap();
        let timed = StatusInstance {
            status: 42,
            skill: Some(u32::MAX),
            item: Some(12),
            beneficial: false,
            time: StatusTime::RemainingMillis(StatusTime::MAX_REMAINING_MS),
            mods: vec![0, 13, 255, 0],
            form: Some(6),
            source_name: Some("Source".into()),
            extended: true,
        };
        let state = CharacterState {
            zone: 1,
            level: 1,
            hp: 100,
            // The free pool.
            stats: vec![StatValue { id: 7, value: 12 }],
            skill_points: [(2, 6), (15, u16::MAX)].into(),
            last_death_loss: u64::MAX,
            last_killer_player: true,
            skill_timers: SkillTimers {
                statuses: vec![
                    timed.clone(),
                    StatusInstance {
                        time: StatusTime::EndUtc(1_700_000_000_050),
                        ..timed.clone()
                    },
                    StatusInstance {
                        status: 1023,
                        skill: None,
                        item: None,
                        beneficial: true,
                        time: StatusTime::Untimed,
                        mods: Vec::new(),
                        form: None,
                        source_name: None,
                        extended: false,
                    },
                ],
                cooldowns: vec![
                    Cooldown {
                        key: CooldownKey::Group(6),
                        end_utc: 1_700_000_000_100,
                    },
                    Cooldown {
                        key: CooldownKey::Skill(6),
                        end_utc: 1_700_000_000_050,
                    },
                ],
            },
            ..CharacterState::default()
        };
        let created = storage
            .create_character(&NewCharacter {
                account_id: account.id,
                world: 1,
                slot: 0,
                name: "SkillCharacter".to_owned(),
                nation: 1,
                race: 1,
                class: 1,
                appearance: Vec::new(),
                state: state.clone(),
            })
            .unwrap();
        let load = || storage.load_character(created.id).unwrap().unwrap().state;
        assert_eq!(load(), state);

        let mut saved = state;
        saved.skill_points = [(2, 7)].into();
        saved.stats[0].value = 11;
        saved.skill_timers.statuses = vec![timed];
        saved.skill_timers.cooldowns.truncate(1);
        saved.last_death_loss = 9;
        saved.last_killer_player = false;
        storage.save_character_state(created.id, &saved).unwrap();
        assert_eq!(load(), saved);

        // A save whose skill state cannot be written writes nothing of the character.
        let mut rejected = saved.clone();
        rejected.skill_timers.statuses[0].time =
            StatusTime::RemainingMillis(StatusTime::MAX_REMAINING_MS + 1);
        rejected.last_death_loss = 50;
        rejected.hp = 1;
        assert!(storage.save_character_state(created.id, &rejected).is_err());
        assert_eq!(load(), saved);

        saved.skill_points.clear();
        saved.skill_timers = SkillTimers::default();
        storage.save_character_state(created.id, &saved).unwrap();
        assert_eq!(load(), saved);
    }
}
