use crate::moderation::{Action, Detention, ReportRow, Request, Response, Vote};
use rusqlite::OptionalExtension;

use super::*;

fn character(row: &Row<'_>, column: usize) -> rusqlite::Result<CharId> {
    let value: i64 = row.get(column)?;
    u64::try_from(value)
        .map(CharId)
        .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(column, value))
}

pub(super) fn operation(conn: &mut Connection, request: &Request) -> Result<Response, StorageError> {
    let world = request.world;
    match request.action {
        Action::List { page, newer_than } => return list(conn, world, page, newer_than),
        Action::Detentions => return detentions(conn, world),
        _ => {}
    }
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_sqlite_err)?;
    let response = match &request.action {
        Action::File {
            reporter,
            target,
            charge,
            now,
            repeat_after,
        } => file(&tx, world, (*reporter, *target), charge, *now, *repeat_after)?,
        Action::Vote {
            report,
            voter,
            authority,
            vote,
            needed,
            flag_until,
            newer_than,
        } => tally(
            &tx,
            world,
            *report,
            (*voter, *authority, *vote),
            (*needed, *flag_until, *newer_than),
        )?,
        Action::Sweep {
            now,
            newer_than,
            repeat_after,
        } => sweep(&tx, world, *now, *newer_than, *repeat_after)?,
        Action::Detain(record) => {
            let id = i64_from_u64(record.character.0, "character")?;
            let [x, y, z] = record.position;
            tx.execute(
                "INSERT INTO detentions(character, world, zone, x, y, z, heading)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(character) DO UPDATE SET zone = excluded.zone, x = excluded.x,
                     y = excluded.y, z = excluded.z, heading = excluded.heading",
                params![id, world, record.zone, x, y, z, record.heading],
            )
            .map_err(map_sqlite_err)?;
            Response::Ok
        }
        Action::Release(character) => {
            let id = i64_from_u64(character.0, "character")?;
            let deleted = tx
                .execute(
                    "DELETE FROM detentions WHERE world = ? AND character = ?",
                    params![world, id],
                )
                .map_err(map_sqlite_err)?;
            if deleted == 0 {
                Response::NotFound
            } else {
                Response::Ok
            }
        }
        Action::List { .. } | Action::Detentions => {
            return Err(StorageError::CorruptData("unexpected moderation write".into()));
        }
    };
    tx.commit().map_err(map_sqlite_err)?;
    Ok(response)
}

fn file(
    conn: &Connection,
    world: WorldId,
    (reporter, target): (CharId, CharId),
    charge: &str,
    now: i64,
    repeat_after: i64,
) -> Result<Response, StorageError> {
    let reporter = i64_from_u64(reporter.0, "reporter")?;
    let target = i64_from_u64(target.0, "report target")?;
    let same_nation = conn
        .query_row(
            "SELECT a.nation = b.nation FROM characters a, characters b
         WHERE a.id = ?1 AND b.id = ?2 AND a.world = ?3 AND b.world = ?3
           AND a.deleted_at IS NULL AND b.deleted_at IS NULL",
            params![reporter, target, world],
            |row| row.get::<_, bool>(0),
        )
        .optional()
        .map_err(map_sqlite_err)?;
    match same_nation {
        None => return Ok(Response::NotFound),
        Some(false) => return Ok(Response::OtherNation),
        Some(true) => {}
    }
    let repeated = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM report_cooldowns WHERE world = ? AND reporter = ? AND target = ? AND filed > ?)",
        params![world, reporter, target, repeat_after], |row| row.get::<_, bool>(0),
    ).map_err(map_sqlite_err)?;
    if repeated {
        return Ok(Response::Already);
    }
    conn.execute(
        "INSERT INTO reports(world, reporter, target, charge, filed) VALUES (?, ?, ?, ?, ?)",
        params![world, reporter, target, charge, now],
    )
    .map_err(map_sqlite_err)?;
    conn.execute(
        "INSERT INTO report_cooldowns(world, reporter, target, filed) VALUES (?, ?, ?, ?)
         ON CONFLICT(world, reporter, target) DO UPDATE SET filed = excluded.filed",
        params![world, reporter, target, now],
    )
    .map_err(map_sqlite_err)?;
    Ok(Response::Ok)
}

fn list(conn: &Connection, world: WorldId, page: u16, newer_than: i64) -> Result<Response, StorageError> {
    let count: u32 = conn
        .query_row(
            "SELECT count(*) FROM reports WHERE world = ? AND cancelled = 0 AND filed >= ?",
            params![world, newer_than],
            |row| row.get(0),
        )
        .map_err(map_sqlite_err)?;
    let pages = count.div_ceil(8).clamp(1, 1_000) as u16;
    let mut query = conn
        .prepare(
            "SELECT r.id, t.name, p.name, p.id, r.filed, r.charge,
                (SELECT count(*) FROM report_votes v WHERE v.report = r.id AND consent = 1),
                (SELECT count(*) FROM report_votes v WHERE v.report = r.id AND consent = 0)
         FROM reports r JOIN characters t ON t.id = r.target JOIN characters p ON p.id = r.reporter
         WHERE r.world = ? AND r.cancelled = 0 AND r.filed >= ?
         ORDER BY r.filed DESC, r.id DESC LIMIT 8 OFFSET ?",
        )
        .map_err(map_sqlite_err)?;
    let rows = query
        .query_map(
            params![world, newer_than, u32::from(page.saturating_sub(1)) * 8],
            |row| {
                Ok(ReportRow {
                    id: row.get(0)?,
                    target: row.get(1)?,
                    reporter: row.get(2)?,
                    reporter_id: character(row, 3)?,
                    filed: row.get(4)?,
                    charge: row.get(5)?,
                    consents: row.get::<_, u32>(6)?.min(u32::from(u16::MAX)) as u16,
                    objections: row.get::<_, u32>(7)?.min(u32::from(u16::MAX)) as u16,
                })
            },
        )
        .map_err(map_sqlite_err)?
        .collect::<Result<_, _>>()
        .map_err(map_sqlite_err)?;
    Ok(Response::Reports { pages, rows })
}

fn tally(
    conn: &Connection,
    world: WorldId,
    report: u32,
    (voter, authority, vote): (CharId, bool, Vote),
    (needed, flag_until, newer_than): (u16, i64, i64),
) -> Result<Response, StorageError> {
    if !authority && !matches!(vote, Vote::Cancel) {
        return Ok(Response::NotAllowed);
    }
    let voter = i64_from_u64(voter.0, "voter")?;
    let report_row = conn
        .query_row(
            "SELECT reporter, target, flag_until FROM reports
         WHERE world = ? AND id = ? AND cancelled = 0 AND filed >= ?",
            params![world, report, newer_than],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            },
        )
        .optional()
        .map_err(map_sqlite_err)?;
    let Some((reporter, target, previous_flag)) = report_row else {
        return Ok(Response::NotFound);
    };
    if matches!(vote, Vote::Cancel) {
        if reporter != voter {
            return Ok(Response::NotAllowed);
        }
        conn.execute("UPDATE reports SET cancelled = 1 WHERE id = ?", [report])
            .map_err(map_sqlite_err)?;
        return Ok(Response::Ok);
    }
    let inserted = conn
        .execute(
            "INSERT INTO report_votes(report, voter, consent) VALUES (?, ?, ?)
         ON CONFLICT(report, voter) DO NOTHING",
            params![report, voter, matches!(vote, Vote::Consent)],
        )
        .map_err(map_sqlite_err)?;
    if inserted == 0 {
        return Ok(Response::Already);
    }
    let reached = conn
        .query_row(
            "SELECT coalesce(sum(consent), 0) >= ?2 AND sum(consent) > count(*) - sum(consent)
         FROM report_votes WHERE report = ?1",
            params![report, needed],
            |row| row.get::<_, bool>(0),
        )
        .map_err(map_sqlite_err)?;
    if reached && previous_flag.is_none() {
        conn.execute(
            "UPDATE reports SET flag_until = ? WHERE id = ?",
            params![flag_until, report],
        )
        .map_err(map_sqlite_err)?;
        conn.execute(
            "INSERT INTO report_flags(character, world, until) VALUES (?1, ?2, ?3)
             ON CONFLICT(character) DO UPDATE SET until = max(coalesce(until, excluded.until), excluded.until)",
            params![target, world, flag_until],
        ).map_err(map_sqlite_err)?;
        conn.execute(
            "UPDATE characters SET standing_flags = standing_flags | 1 WHERE id = ?",
            [target],
        )
        .map_err(map_sqlite_err)?;
        return Ok(Response::Flagged(CharId(u64_from_i64(target, "report target")?)));
    }
    Ok(Response::Ok)
}

fn sweep(
    conn: &Connection,
    world: WorldId,
    now: i64,
    newer_than: i64,
    repeat_after: i64,
) -> Result<Response, StorageError> {
    conn.execute(
        "DELETE FROM reports WHERE world = ? AND filed < ?",
        params![world, newer_than],
    )
    .map_err(map_sqlite_err)?;
    conn.execute(
        "DELETE FROM report_cooldowns WHERE world = ? AND filed <= ?",
        params![world, repeat_after],
    )
    .map_err(map_sqlite_err)?;
    conn.execute(
        "UPDATE characters SET standing_flags = standing_flags & ~1 WHERE id IN
          (SELECT character FROM report_flags WHERE world = ? AND until <= ?)",
        params![world, now],
    )
    .map_err(map_sqlite_err)?;
    let mut query = conn
        .prepare("UPDATE report_flags SET until = NULL WHERE world = ? AND until <= ? RETURNING character")
        .map_err(map_sqlite_err)?;
    let expired = query
        .query_map(params![world, now], |row| character(row, 0))
        .map_err(map_sqlite_err)?
        .collect::<Result<_, _>>()
        .map_err(map_sqlite_err)?;
    Ok(Response::Expired(expired))
}

fn detentions(conn: &Connection, world: WorldId) -> Result<Response, StorageError> {
    let mut query = conn
        .prepare("SELECT character, zone, x, y, z, heading FROM detentions WHERE world = ?")
        .map_err(map_sqlite_err)?;
    let rows = query
        .query_map([world], |row| {
            Ok(Detention {
                character: character(row, 0)?,
                zone: row.get(1)?,
                position: [row.get(2)?, row.get(3)?, row.get(4)?],
                heading: row.get(5)?,
            })
        })
        .map_err(map_sqlite_err)?
        .collect::<Result<_, _>>()
        .map_err(map_sqlite_err)?;
    Ok(Response::Detentions(rows))
}
