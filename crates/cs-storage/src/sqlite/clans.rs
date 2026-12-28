use rusqlite::Transaction;

use crate::clans::{
    Change, Clan, ClanSymbol, Conflict, ConflictEnd, CounterChange, CounterWrite, Member, Outcome, Payment,
    Pending, PendingKind, Request, Response,
};

use super::*;

const CLANS: &str = "id, nation, name, chief, tier, grade, ranking, points, method, created,
    notice, notice_setter, notice_time, symbol_version, symbol_width, symbol_height, symbol_pixels,
    symbol_setter, symbol_time, alliance, cloak, cloak_colour, wins, losses, last_transfer,
    coalesce((SELECT a.notice FROM alliances a WHERE a.clan = clans.id AND a.alliance = clans.id
        AND clans.alliance = clans.id), '')";

fn character(row: &Row<'_>, column: usize) -> rusqlite::Result<CharId> {
    let value: i64 = row.get(column)?;
    u64::try_from(value)
        .map(CharId)
        .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(column, value))
}

fn optional_character(row: &Row<'_>, column: usize) -> rusqlite::Result<Option<CharId>> {
    if row.get::<_, Option<i64>>(column)?.is_none() {
        return Ok(None);
    }
    character(row, column).map(Some)
}

fn amount(row: &Row<'_>, column: usize) -> rusqlite::Result<u64> {
    row.get::<_, [u8; 8]>(column).map(u64::from_be_bytes)
}

fn clan_row(row: &Row<'_>) -> rusqlite::Result<Clan> {
    Ok(Clan {
        id: row.get(0)?,
        nation: row.get(1)?,
        name: row.get(2)?,
        chief: character(row, 3)?,
        tier: row.get(4)?,
        grade: row.get(5)?,
        ranking: row.get(6)?,
        points: amount(row, 7)?,
        automatic: row.get(8)?,
        created: row.get(9)?,
        notice: row.get(10)?,
        notice_setter: optional_character(row, 11)?,
        notice_time: row.get(12)?,
        symbol: ClanSymbol {
            version: row.get(13)?,
            width: row.get(14)?,
            height: row.get(15)?,
            pixels: row.get(16)?,
            setter: optional_character(row, 17)?,
            time: row.get(18)?,
        },
        alliance: row.get(19)?,
        cloak: row.get(20)?,
        cloak_colour: row.get(21)?,
        wins: row.get(22)?,
        losses: row.get(23)?,
        last_transfer: row.get(24)?,
        alliance_notice: row.get(25)?,
    })
}

fn member_row(row: &Row<'_>) -> rusqlite::Result<Member> {
    Ok(Member {
        character: character(row, 0)?,
        clan: row.get(1)?,
        name: row.get(2)?,
        level: row.get(3)?,
        class: row.get(4)?,
        duty: row.get(5)?,
        joined: row.get(6)?,
        donated: amount(row, 7)?,
        last_online: row.get(8)?,
        note: row.get(9)?,
    })
}

fn load(conn: &Connection, world: WorldId) -> Result<Response, StorageError> {
    let clans = conn
        .prepare(&format!(
            "SELECT {CLANS} FROM clans WHERE world = ? AND disbanded IS NULL"
        ))
        .and_then(|mut stmt| {
            stmt.query_map([world], clan_row)?
                .collect::<rusqlite::Result<_>>()
        })
        .map_err(map_sqlite_err)?;
    let members = conn
        .prepare(
            "SELECT m.character, m.clan, p.name, p.level, p.class, m.duty, m.joined, m.donated, m.last_online, m.note
         FROM clan_members m JOIN clans c ON c.id = m.clan JOIN characters p ON p.id = m.character
         WHERE c.world = ? AND c.disbanded IS NULL",
        )
        .and_then(|mut stmt| {
            stmt.query_map([world], member_row)?
                .collect::<rusqlite::Result<_>>()
        })
        .map_err(map_sqlite_err)?;
    let holds = conn
        .prepare("SELECT name_folded, held_until FROM clan_name_holds WHERE world = ?")
        .and_then(|mut stmt| {
            stmt.query_map([world], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<rusqlite::Result<_>>()
        })
        .map_err(map_sqlite_err)?;
    let active_wars = wars(conn, world, true)?;
    let finished_wars = wars(conn, world, false)?;
    let rankings = super::rankings::load(conn, world)?;
    Ok(Response::Snapshot {
        clans,
        members,
        holds,
        active_wars,
        finished_wars,
        rankings,
    })
}

fn wars(conn: &Connection, world: WorldId, active: bool) -> Result<Vec<Conflict>, StorageError> {
    let query = if active {
        "SELECT w.id, w.kind, w.clan_a, w.clan_b, a.name, b.name, w.started, w.ended, w.result, w.by_surrender
         FROM clan_wars w JOIN clans a ON a.id = w.clan_a JOIN clans b ON b.id = w.clan_b
         WHERE a.world = ? AND w.ended IS NULL ORDER BY w.id"
    } else {
        "WITH latest AS (
             SELECT clan, max(id) AS id FROM (
                 SELECT clan_a AS clan, id FROM clan_wars WHERE ended IS NOT NULL
                 UNION ALL
                 SELECT clan_b AS clan, id FROM clan_wars WHERE ended IS NOT NULL
             ) GROUP BY clan
         )
         SELECT DISTINCT w.id, w.kind, w.clan_a, w.clan_b, a.name, b.name, w.started, w.ended, w.result, w.by_surrender
         FROM latest JOIN clan_wars w ON w.id = latest.id
         JOIN clans a ON a.id = w.clan_a JOIN clans b ON b.id = w.clan_b
         WHERE a.world = ? ORDER BY w.ended, w.id"
    };
    conn.prepare(query)
        .and_then(|mut stmt| {
            stmt.query_map([world], |row| {
                let id = character(row, 0)?.0;
                let clans = [row.get(2)?, row.get(3)?];
                let end = match row.get::<_, Option<i64>>(7)? {
                    Some(time) => Some(ConflictEnd {
                        id,
                        clans,
                        time,
                        outcome: match row.get::<_, u8>(8)? {
                            0 => Outcome::WinA,
                            1 => Outcome::WinB,
                            2 => Outcome::Draw,
                            _ => return Err(rusqlite::Error::InvalidQuery),
                        },
                        by_surrender: row.get(9)?,
                    }),
                    None => None,
                };
                Ok(Conflict {
                    id,
                    clans,
                    end,
                    battle: row.get(1)?,
                    names: [row.get(4)?, row.get(5)?],
                    started: row.get(6)?,
                })
            })?
            .collect()
        })
        .map_err(map_sqlite_err)
}

fn start_conflict(
    tx: &Transaction<'_>,
    world: WorldId,
    conflict: &Conflict,
) -> Result<Response, StorageError> {
    let [a, b] = conflict.clans;
    let active: bool = tx
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM clan_wars
           WHERE ended IS NULL AND (clan_a IN (?1, ?2) OR clan_b IN (?1, ?2)))",
            params![a, b],
            |row| row.get(0),
        )
        .map_err(map_sqlite_err)?;
    if active {
        return Ok(Response::InProgress);
    }
    let id = tx
        .query_row(
            "INSERT INTO clan_wars (kind, clan_a, clan_b, started)
         SELECT ?1, a.id, b.id, ?4 FROM clans a JOIN clans b ON a.world = b.world
         WHERE a.id = ?2 AND b.id = ?3 AND a.world = ?5
           AND a.disbanded IS NULL AND b.disbanded IS NULL
         RETURNING id",
            params![conflict.battle, a, b, conflict.started, world],
            |row| character(row, 0).map(|id| id.0),
        )
        .map_err(map_sqlite_err)?;
    Ok(Response::ConflictStarted(id))
}

fn end_conflict(tx: &Transaction<'_>, end: &ConflictEnd) -> Result<bool, StorageError> {
    let [a, b] = end.clans;
    let result = match end.outcome {
        Outcome::WinA => 0,
        Outcome::WinB => 1,
        Outcome::Draw => 2,
    };
    let rows = tx
        .execute(
            "UPDATE clan_wars SET ended = ?1, result = ?2, by_surrender = ?3
         WHERE id = ?4 AND clan_a = ?5 AND clan_b = ?6 AND ended IS NULL",
            params![
                end.time,
                result,
                end.by_surrender,
                i64_from_u64(end.id, "conflict id")?,
                a,
                b
            ],
        )
        .map_err(map_sqlite_err)?;
    if rows == 0 {
        return Ok(false);
    }
    if let Some(winner) = end.outcome.winner(end.clans) {
        let loser = if winner == a { b } else { a };
        tx.execute(
            "UPDATE clans SET wins = min(wins + 1, 4294967295) WHERE id = ?",
            [winner],
        )
        .map_err(map_sqlite_err)?;
        tx.execute(
            "UPDATE clans SET losses = min(losses + 1, 4294967295) WHERE id = ?",
            [loser],
        )
        .map_err(map_sqlite_err)?;
    }
    Ok(true)
}

fn upsert(conn: &Connection, clan: u32, member: &Member) -> Result<(), StorageError> {
    let rows = conn
        .execute(
            "INSERT INTO clan_members (character, clan, duty, joined, donated, last_online, note)
         SELECT p.id, c.id, ?3, ?4, ?5, ?6, ?7 FROM characters p JOIN clans c
           ON p.world = c.world AND p.nation = c.nation
         WHERE p.id = ?1 AND c.id = ?2 AND p.deleted_at IS NULL AND c.disbanded IS NULL
         ON CONFLICT (character) DO UPDATE SET duty = excluded.duty, donated = excluded.donated,
            last_online = max(clan_members.last_online, excluded.last_online), note = excluded.note
         WHERE clan_members.clan = excluded.clan",
            params![
                i64_from_u64(member.character.0, "clan field")?,
                clan,
                member.duty,
                member.joined,
                member.donated.to_be_bytes(),
                member.last_online,
                member.note
            ],
        )
        .map_err(map_sqlite_err)?;
    if rows != 1 {
        return Err(StorageError::non_retryable("clan membership changed"));
    }
    Ok(())
}

fn create(
    tx: &Transaction<'_>,
    world: WorldId,
    clan: &Clan,
    chief: &Member,
    payment: Option<&Payment>,
    now: i64,
) -> Result<Response, StorageError> {
    let name = fold_name(&clan.name);
    let taken: bool = tx
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM clans WHERE world = ?1 AND name_folded = ?2 AND disbanded IS NULL
         UNION ALL SELECT 1 FROM clan_name_holds WHERE world = ?1 AND name_folded = ?2 AND held_until > ?3)",
            params![world, name, clan.created],
            |row| row.get(0),
        )
        .map_err(map_sqlite_err)?;
    if taken {
        return Ok(Response::NameTaken);
    }
    let count: u32 = tx
        .query_row(
            "SELECT count(*) FROM clans WHERE world = ? AND disbanded IS NULL",
            [world],
            |row| row.get(0),
        )
        .map_err(map_sqlite_err)?;
    if count >= 1_000_000 {
        return Ok(Response::Limit);
    }
    let id: u32 = tx
        .query_row(
            "INSERT INTO clans (world, nation, name, name_folded, chief, tier, grade, created)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) RETURNING id",
            params![
                world,
                clan.nation,
                clan.name,
                name,
                i64_from_u64(clan.chief.0, "clan field")?,
                clan.tier,
                clan.grade,
                clan.created
            ],
            |row| row.get(0),
        )
        .map_err(map_sqlite_err)?;
    upsert(tx, id, chief)?;
    if let Some(payment) = payment {
        charge(tx, chief.character, payment, now)?;
    }
    Ok(Response::Created(id))
}

fn charge(tx: &Transaction<'_>, actor: CharId, payment: &Payment, now: i64) -> Result<(), StorageError> {
    const STALE: &str = "stale clan payment";
    if let Some(state) = &payment.pending {
        super::write_pending_state(tx, actor, payment.revision, state, now, STALE)?;
    }
    let rows = tx
        .execute(
            "UPDATE characters SET money = money - ?1, item_revision = item_revision + 1
             WHERE id = ?2 AND item_revision = ?3 AND money >= ?1 AND deleted_at IS NULL",
            params![
                i64_from_u64(payment.log.money, "clan field")?,
                i64_from_u64(actor.0, "clan field")?,
                i64_from_u64(payment.revision, "clan field")?
            ],
        )
        .map_err(map_sqlite_err)?;
    if rows != 1 {
        return Err(StorageError::non_retryable(STALE));
    }
    super::inventory::insert_log(tx, std::slice::from_ref(&payment.log))?;
    Ok(())
}

fn write_counter(tx: &Transaction<'_>, counter: &CounterWrite, now: i64) -> Result<(), StorageError> {
    if let Some(state) = &counter.pending {
        super::write_pending_state(
            tx,
            counter.character,
            counter.revision,
            state,
            now,
            "stale clan counter",
        )?;
    }
    let id = i64_from_u64(counter.character.0, "character id")?;
    let revision = i64_from_u64(counter.revision, "counter revision")?;
    let (stat_id, before, after) = match counter.change {
        CounterChange::NationalPoints { before, after } => {
            let rows = tx.execute(
                "UPDATE characters SET points = ?4, item_revision = item_revision + 1
                 WHERE id = ?1 AND item_revision = ?2 AND points = ?3 AND deleted_at IS NULL AND slot IS NOT NULL",
                params![id, revision, before, after],
            ).map_err(map_sqlite_err)?;
            return if rows == 1 {
                Ok(())
            } else {
                Err(StorageError::StaleClanNationalPoints)
            };
        }
        CounterChange::Stat { id, before, after } => (id, before, after),
    };
    let encoded: String = tx.query_row(
        "SELECT stats FROM characters WHERE id = ?1 AND item_revision = ?2 AND deleted_at IS NULL AND slot IS NOT NULL",
        params![id, revision], |row| row.get(0),
    ).map_err(map_sqlite_err)?;
    let mut stats: Vec<crate::StatValue> = deserialize_json(&encoded, "stats")?;
    if let Some(stat) = stats.iter_mut().find(|stat| stat.id == stat_id) {
        if stat.value != before {
            return Err(StorageError::non_retryable("stale clan counter"));
        }
        stat.value = after;
    } else {
        if before != 0 {
            return Err(StorageError::non_retryable("stale clan counter"));
        }
        stats.push(crate::StatValue {
            id: stat_id,
            value: after,
        });
    }
    tx.execute(
        "UPDATE characters SET stats = ?2, item_revision = item_revision + 1 WHERE id = ?1",
        params![id, serialize_json(&stats, "stats")?],
    )
    .map_err(map_sqlite_err)?;
    Ok(())
}

pub(super) fn write_change(tx: &Transaction<'_>, change: &Change) -> Result<Vec<Pending>, StorageError> {
    let clan = &change.clan;
    if let Some(end) = &change.conflict_end
        && !end_conflict(tx, end)?
    {
        return Err(StorageError::non_retryable("clan conflict is no longer active"));
    }
    let unset = change.disband.map(|disband| disband.time);
    let affected = tx
        .execute(
            "UPDATE clans SET chief = ?2, tier = ?3, grade = ?4, points = ?5, method = ?6, notice = ?7,
          notice_setter = ?8, notice_time = ?9, cloak = ?10, cloak_colour = ?11, last_transfer = ?12,
          disbanded = ?13, alliance = CASE WHEN ?13 IS NULL THEN alliance ELSE 0 END,
          symbol_version = ?14, symbol_width = ?15, symbol_height = ?16, symbol_pixels = ?17,
          symbol_setter = ?18, symbol_time = ?19, ranking = ?20
         WHERE id = ?1 AND disbanded IS NULL",
            params![
                clan.id,
                i64_from_u64(clan.chief.0, "clan field")?,
                clan.tier,
                clan.grade,
                clan.points.to_be_bytes(),
                clan.automatic,
                clan.notice,
                clan.notice_setter
                    .map(|id| i64_from_u64(id.0, "notice setter"))
                    .transpose()?,
                clan.notice_time,
                clan.cloak,
                clan.cloak_colour,
                clan.last_transfer,
                unset,
                clan.symbol.version,
                clan.symbol.width,
                clan.symbol.height,
                clan.symbol.pixels,
                clan.symbol
                    .setter
                    .map(|id| i64_from_u64(id.0, "symbol setter"))
                    .transpose()?,
                clan.symbol.time,
                clan.ranking,
            ],
        )
        .map_err(map_sqlite_err)?;
    if affected != 1 {
        return Err(StorageError::non_retryable("clan is no longer active"));
    }
    if let Some(disband) = change.disband {
        tx.execute("DELETE FROM clan_members WHERE clan = ?", [clan.id])
            .map_err(map_sqlite_err)?;
        tx.execute(
            "INSERT INTO clan_name_holds (world, name_folded, held_until)
             SELECT world, name_folded, ?2 FROM clans WHERE id = ?1
             ON CONFLICT (world, name_folded) DO UPDATE SET held_until = excluded.held_until",
            params![clan.id, disband.hold_until],
        )
        .map_err(map_sqlite_err)?;
    } else {
        for id in &change.remove {
            tx.execute(
                "DELETE FROM clan_members WHERE character = ? AND clan = ?",
                params![i64_from_u64(id.0, "clan field")?, clan.id],
            )
            .map_err(map_sqlite_err)?;
        }
        for member in &change.upsert {
            upsert(tx, clan.id, member)?;
        }
    }
    for &(clan, alliance) in &change.alliances {
        tx.execute(
            "UPDATE clans SET alliance = ?2 WHERE id = ?1",
            params![clan, alliance],
        )
        .map_err(map_sqlite_err)?;
        if alliance == 0 {
            tx.execute("DELETE FROM alliances WHERE clan = ?", [clan])
                .map_err(map_sqlite_err)?;
        } else {
            tx.execute(
                "INSERT INTO alliances (clan, alliance, joined) VALUES (?1, ?2, unixepoch())
                 ON CONFLICT (clan) DO UPDATE SET alliance = excluded.alliance, joined = excluded.joined",
                params![clan, alliance],
            )
            .map_err(map_sqlite_err)?;
        }
    }
    // CSS-072A: the notice of the alliance the clan leads goes on its own alliance row; a clan that leads
    // none (or whose alliance this change ended, its rows deleted above) has no such row.
    tx.execute(
        "UPDATE alliances SET notice = ?2 WHERE clan = ?1 AND alliance = ?1",
        params![clan.id, clan.alliance_notice],
    )
    .map_err(map_sqlite_err)?;
    let mut entries = Vec::with_capacity(change.pending.len());
    for pending in &change.pending {
        let id = tx.query_row(
            "INSERT INTO social_pending (character, kind, clan_name, time) VALUES (?, ?, ?, ?) RETURNING id",
            params![
                i64_from_u64(pending.character.0, "clan field")?,
                pending.kind.name(),
                pending.clan_name,
                pending.time
            ],
            |row| row.get(0),
        )
        .map_err(map_sqlite_err)?;
        tx.execute("DELETE FROM social_pending WHERE id IN (
            SELECT id FROM social_pending WHERE character = ? ORDER BY time DESC, id DESC LIMIT -1 OFFSET 32)",
            [i64_from_u64(pending.character.0, "clan field")?],
        ).map_err(map_sqlite_err)?;
        entries.push(Pending {
            id,
            ..pending.clone()
        });
    }
    Ok(entries)
}

fn pending(conn: &Connection, id: CharId) -> Result<Response, StorageError> {
    let mut query = conn.prepare(
        "SELECT id, kind, clan_name, time FROM social_pending WHERE character = ? ORDER BY time, id LIMIT 32",
    ).map_err(map_sqlite_err)?;
    let entries = query
        .query_map([i64_from_u64(id.0, "clan field")?], |row| {
            let kind = match row.get_ref(1)?.as_str()? {
                "clan_removed" => PendingKind::Removed,
                "clan_disbanded" => PendingKind::Disbanded,
                "clan_chief" => PendingKind::Chief,
                _ => return Err(rusqlite::Error::InvalidQuery),
            };
            Ok(Pending {
                id: row.get(0)?,
                character: id,
                kind,
                clan_name: row.get(2)?,
                time: row.get(3)?,
            })
        })
        .map_err(map_sqlite_err)?
        .collect::<rusqlite::Result<_>>()
        .map_err(map_sqlite_err)?;
    Ok(Response::Pending(entries))
}

fn inactive(conn: &Connection, world: WorldId, name: &str) -> Result<Response, StorageError> {
    let sql = format!(
        "SELECT {CLANS} FROM clans WHERE world = ? AND name_folded = ? AND disbanded IS NOT NULL
                       ORDER BY disbanded DESC, id DESC LIMIT 1"
    );
    conn.query_row(&sql, params![world, fold_name(name)], clan_row)
        .optional()
        .map(|clan| Response::Inactive(clan.map(Box::new)))
        .map_err(map_sqlite_err)
}

fn restore(tx: &Transaction<'_>, request: &Request) -> Result<Response, StorageError> {
    let Request::Restore {
        world,
        clan: id,
        chief,
        duty,
        now,
        before,
        hold_seconds,
    } = *request
    else {
        return Err(StorageError::non_retryable("unexpected restore request"));
    };
    let clan = tx
        .query_row(
            &format!("SELECT {CLANS} FROM clans WHERE world = ? AND id = ? AND chief = ? AND disbanded > ?"),
            params![world, id, i64_from_u64(chief.0, "chief")?, before],
            clan_row,
        )
        .optional()
        .map_err(map_sqlite_err)?;
    let Some(clan) = clan else {
        return Ok(Response::NotFound);
    };
    let raw_chief = i64_from_u64(chief.0, "chief")?;
    let member = tx
        .query_row(
            "SELECT id, ?, name, level, class, ?, ?, X'0000000000000000', ?, ''
         FROM characters WHERE id = ? AND world = ? AND nation = ? AND deleted_at IS NULL",
            params![id, duty, now, now, raw_chief, world, clan.nation],
            member_row,
        )
        .optional()
        .map_err(map_sqlite_err)?;
    let Some(member) = member else {
        return Ok(Response::NotFound);
    };
    let in_clan: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM clan_members WHERE character = ?)",
            [raw_chief],
            |row| row.get(0),
        )
        .map_err(map_sqlite_err)?;
    if in_clan {
        return Ok(Response::AlreadyInClan);
    }
    let folded = fold_name(&clan.name);
    let taken: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM clans WHERE world = ?1 AND name_folded = ?2 AND disbanded IS NULL
         UNION ALL SELECT 1 FROM clan_name_holds
           WHERE world = ?1 AND name_folded = ?2 AND held_until > ?3
           AND held_until > (SELECT disbanded FROM clans WHERE id = ?4) + ?5)",
            params![world, folded, now, id, hold_seconds],
            |row| row.get(0),
        )
        .map_err(map_sqlite_err)?;
    if taken {
        return Ok(Response::NameTaken);
    }
    let full: bool = tx
        .query_row(
            "SELECT count(*) >= 1000000 FROM clans WHERE world = ? AND disbanded IS NULL",
            [world],
            |row| row.get(0),
        )
        .map_err(map_sqlite_err)?;
    if full {
        return Ok(Response::Limit);
    }
    tx.execute("UPDATE clans SET disbanded = NULL WHERE id = ?", [id])
        .map_err(map_sqlite_err)?;
    tx.execute(
        "DELETE FROM clan_name_holds WHERE world = ? AND name_folded = ?",
        params![world, folded],
    )
    .map_err(map_sqlite_err)?;
    upsert(tx, id, &member)?;
    tx.execute(
        "DELETE FROM social_pending WHERE character = ? AND kind = 'clan_disbanded' AND clan_name = ?",
        params![raw_chief, clan.name],
    )
    .map_err(map_sqlite_err)?;
    Ok(Response::Restored(Box::new(clan), member))
}

/// `now` (Unix seconds) is the save time of a pending character state a paid write carries.
pub(super) fn operation(
    conn: &mut Connection,
    request: &Request,
    now: i64,
) -> Result<Response, StorageError> {
    match request {
        Request::Load(world) => return load(conn, *world),
        Request::Inactive(world, name) => return inactive(conn, *world, name),
        Request::Pending(id) => return pending(conn, *id),
        Request::ComputeRanking(query) => {
            return super::rankings::compute(conn, query).map(Response::Ranking);
        }
        _ => {}
    }
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_sqlite_err)?;
    let result = match request {
        Request::Create {
            world,
            clan,
            chief,
            payment,
        } => create(&tx, *world, clan, chief, payment.as_ref(), now)?,
        Request::Restore { .. } => restore(&tx, request)?,
        Request::Change { change, .. } => Response::Changed(write_change(&tx, change)?),
        Request::Donate { counter, change } => {
            write_counter(&tx, counter, now)?;
            Response::Changed(write_change(&tx, change)?)
        }
        Request::Refund { counters, change, .. } => {
            for counter in counters {
                write_counter(&tx, counter, now)?;
            }
            Response::Changed(write_change(&tx, change)?)
        }
        Request::WarPoints(world, payout) => {
            super::war::apply_payout(&tx, *world, payout, now)?;
            Response::Changed(Vec::new())
        }
        Request::Symbol {
            actor,
            change,
            payment,
        } => {
            charge(&tx, *actor, payment, now)?;
            Response::Changed(write_change(&tx, change)?)
        }
        Request::StartConflict { world, conflict } => start_conflict(&tx, *world, conflict)?,
        Request::EndConflict(end) => {
            if end_conflict(&tx, end)? {
                Response::Done
            } else {
                Response::NotInProgress
            }
        }
        Request::CommitRanking {
            world,
            ranking,
            snapshot,
            clan_changes,
        } => {
            super::rankings::replace(&tx, *world, *ranking, snapshot)?;
            for change in clan_changes {
                write_change(&tx, change)?;
            }
            Response::Done
        }
        Request::LastOnline(id, now) => {
            tx.execute(
                "UPDATE clan_members SET last_online = max(last_online, ?) WHERE character = ?",
                params![now, i64_from_u64(id.0, "clan field")?],
            )
            .map_err(map_sqlite_err)?;
            Response::Done
        }
        Request::AckPending(id, entries) => {
            for entry in entries {
                tx.execute(
                    "DELETE FROM social_pending WHERE id = ? AND character = ?",
                    params![entry, i64_from_u64(id.0, "clan field")?],
                )
                .map_err(map_sqlite_err)?;
            }
            Response::Done
        }
        Request::Purge { world, now, before } => {
            tx.execute(
                "DELETE FROM clan_name_holds WHERE world = ? AND held_until <= ?",
                params![world, now],
            )
            .map_err(map_sqlite_err)?;
            tx.execute(
                "DELETE FROM clans WHERE world = ? AND disbanded <= ?",
                params![world, before],
            )
            .map_err(map_sqlite_err)?;
            Response::Done
        }
        Request::Load(_)
        | Request::Inactive(..)
        | Request::Pending(_)
        | Request::DeleteCharacter { .. }
        | Request::ComputeRanking(_) => {
            return Err(StorageError::non_retryable("unexpected clan read"));
        }
    };
    tx.commit().map_err(map_sqlite_err)?;
    Ok(result)
}
