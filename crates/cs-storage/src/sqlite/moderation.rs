use crate::moderation::{
    Action, BanRecord, DetainedRow, Detention, MAX_REASON_BYTES, MuteRow, ReportRow, Request, Response,
    Stamp, Vote,
};
use rusqlite::OptionalExtension;

use super::*;

fn character(row: &Row<'_>, column: usize) -> rusqlite::Result<CharId> {
    let value: i64 = row.get(column)?;
    u64::try_from(value)
        .map(CharId)
        .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(column, value))
}

/// Runs one moderation request; a ban's reason is held to `ban_reason_limit` bytes (the
/// storage's `max_ban_reason_bytes`, as for `ban_account`), other reasons to [`MAX_REASON_BYTES`].
pub(super) fn operation(
    conn: &mut Connection,
    request: &Request,
    ban_reason_limit: usize,
) -> Result<Response, StorageError> {
    let world = request.world;
    match &request.action {
        Action::List { page, newer_than } => return list(conn, world, *page, *newer_than),
        Action::Detentions => return detentions(conn, world),
        Action::Detained => return detained(conn, world),
        Action::Mutes { now } => return mutes(conn, world, *now),
        Action::BanHistory { limit } => return ban_history(conn, *limit),
        Action::Mute { reason, .. } | Action::Close { reason, .. } => {
            if let Some(reason) = reason {
                check_max_len("reason", reason.len(), MAX_REASON_BYTES)?;
            }
        }
        Action::Ban {
            reason: Some(reason), ..
        } => {
            check_max_len("ban_reason", reason.len(), ban_reason_limit)?;
        }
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
        Action::Detain(record, stamp) => {
            let id = i64_from_u64(record.character.0, "character")?;
            let [x, y, z] = record.position;
            tx.execute(
                "INSERT INTO detentions(character, world, zone, x, y, z, heading, since, author)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(character) DO UPDATE SET zone = excluded.zone, x = excluded.x,
                     y = excluded.y, z = excluded.z, heading = excluded.heading,
                     since = excluded.since, author = excluded.author",
                params![
                    id,
                    world,
                    record.zone,
                    x,
                    y,
                    z,
                    record.heading,
                    stamp.since,
                    stamp.author
                ],
            )
            .map_err(map_sqlite_err)?;
            Response::Ok
        }
        Action::Mute {
            character,
            stamp,
            until,
            reason,
        } => {
            let id = i64_from_u64(character.0, "character")?;
            let stored = tx
                .execute(
                    "INSERT INTO mutes(character, world, since, until, author, reason)
                     SELECT id, world, ?3, ?4, ?5, ?6 FROM characters WHERE id = ?1 AND world = ?2
                     ON CONFLICT(character) DO UPDATE SET since = excluded.since,
                         until = excluded.until, author = excluded.author, reason = excluded.reason",
                    params![id, world, stamp.since, until, stamp.author, reason],
                )
                .map_err(map_sqlite_err)?;
            if stored == 0 {
                Response::NotFound
            } else {
                Response::Ok
            }
        }
        Action::Unmute(character) => {
            let id = i64_from_u64(character.0, "character")?;
            let deleted = tx
                .execute(
                    "DELETE FROM mutes WHERE world = ? AND character = ?",
                    params![world, id],
                )
                .map_err(map_sqlite_err)?;
            if deleted == 0 {
                Response::NotFound
            } else {
                Response::Ok
            }
        }
        Action::Close {
            report,
            stamp,
            reason,
            newer_than,
        } => close(&tx, world, *report, stamp, reason.as_deref(), *newer_than)?,
        Action::Ban {
            account,
            stamp,
            until,
            reason,
        } => {
            let id = i64_from_u64(account.0, "account_id")?;
            let ban = Some((*until, reason.as_deref()));
            if !write_ban(&tx, id, ban, (stamp.since, Some(&stamp.author)))? {
                return Err(StorageError::AccountNotFound);
            }
            Response::Ok
        }
        Action::Unban { account, stamp } => {
            let id = i64_from_u64(account.0, "account_id")?;
            if !write_ban(&tx, id, None, (stamp.since, Some(&stamp.author)))? {
                return Err(StorageError::AccountNotFound);
            }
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
        Action::List { .. }
        | Action::Detentions
        | Action::Detained
        | Action::Mutes { .. }
        | Action::BanHistory { .. } => {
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
    let id: u32 = conn
        .query_row(
            "INSERT INTO reports(world, reporter, target, charge, filed) VALUES (?, ?, ?, ?, ?) RETURNING id",
            params![world, reporter, target, charge, now],
            |row| row.get(0),
        )
        .map_err(map_sqlite_err)?;
    conn.execute(
        "INSERT INTO report_cooldowns(world, reporter, target, filed) VALUES (?, ?, ?, ?)
         ON CONFLICT(world, reporter, target) DO UPDATE SET filed = excluded.filed",
        params![world, reporter, target, now],
    )
    .map_err(map_sqlite_err)?;
    Ok(Response::Filed(id))
}

fn list(conn: &Connection, world: WorldId, page: u16, newer_than: i64) -> Result<Response, StorageError> {
    let count: u32 = conn
        .query_row(
            "SELECT count(*) FROM reports
             WHERE world = ? AND cancelled = 0 AND closed IS NULL AND filed >= ?",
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
         WHERE r.world = ? AND r.cancelled = 0 AND r.closed IS NULL AND r.filed >= ?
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
         WHERE world = ? AND id = ? AND cancelled = 0 AND closed IS NULL AND filed >= ?",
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

/// Writes a ban (`Some((until, reason))`) or an unban (`None`) of account `id` and its history
/// row at `time`, by `author` when known (GM-012). False when the account does not exist.
pub(super) fn write_ban(
    conn: &Connection,
    id: i64,
    ban: Option<(Option<i64>, Option<&str>)>,
    (time, author): (i64, Option<&str>),
) -> Result<bool, StorageError> {
    let updated = match ban {
        Some((until, reason)) => conn.execute(
            "UPDATE accounts SET banned = 1, ban_until = ?1, ban_reason = ?2 WHERE id = ?3",
            params![until, reason, id],
        ),
        None => conn.execute(
            "UPDATE accounts SET banned = 0, ban_until = NULL, ban_reason = NULL WHERE id = ?1",
            params![id],
        ),
    }
    .map_err(map_sqlite_err)?;
    if updated == 0 {
        return Ok(false);
    }
    let (action, until, reason) = match ban {
        Some((until, reason)) => ("ban", until, reason),
        None => ("unban", None, None),
    };
    conn.execute(
        "INSERT INTO ban_history(account, action, time, until, author, reason)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![id, action, time, until, author, reason],
    )
    .map_err(map_sqlite_err)?;
    Ok(true)
}

fn close(
    conn: &Connection,
    world: WorldId,
    report: u32,
    stamp: &Stamp,
    reason: Option<&str>,
    newer_than: i64,
) -> Result<Response, StorageError> {
    let closed = conn
        .execute(
            "UPDATE reports SET closed = ?3, closed_by = ?4, close_reason = ?5
             WHERE world = ?1 AND id = ?2 AND cancelled = 0 AND closed IS NULL AND filed >= ?6",
            params![world, report, stamp.since, stamp.author, reason, newer_than],
        )
        .map_err(map_sqlite_err)?;
    if closed == 0 {
        return Ok(Response::NotFound);
    }
    let row = conn
        .query_row(
            "SELECT r.id, t.name, p.name, p.id, r.filed, r.charge,
                (SELECT count(*) FROM report_votes v WHERE v.report = r.id AND consent = 1),
                (SELECT count(*) FROM report_votes v WHERE v.report = r.id AND consent = 0)
             FROM reports r JOIN characters t ON t.id = r.target JOIN characters p ON p.id = r.reporter
             WHERE r.id = ?",
            [report],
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
        .map_err(map_sqlite_err)?;
    Ok(Response::Closed(row))
}

fn detained(conn: &Connection, world: WorldId) -> Result<Response, StorageError> {
    let mut query = conn
        .prepare(
            "SELECT d.character, c.name, d.since, d.author FROM detentions d
             JOIN characters c ON c.id = d.character
             WHERE d.world = ? ORDER BY d.since IS NULL, d.since, c.name_folded",
        )
        .map_err(map_sqlite_err)?;
    let rows = query
        .query_map([world], |row| {
            Ok(DetainedRow {
                character: character(row, 0)?,
                name: row.get(1)?,
                since: row.get(2)?,
                author: row.get(3)?,
            })
        })
        .map_err(map_sqlite_err)?
        .collect::<Result<_, _>>()
        .map_err(map_sqlite_err)?;
    Ok(Response::Detained(rows))
}

fn mutes(conn: &Connection, world: WorldId, now: i64) -> Result<Response, StorageError> {
    let mut query = conn
        .prepare(
            "SELECT m.character, c.name, m.since, m.until, m.author, m.reason FROM mutes m
             JOIN characters c ON c.id = m.character
             WHERE m.world = ? AND m.until > ? ORDER BY m.until, c.name_folded",
        )
        .map_err(map_sqlite_err)?;
    let rows = query
        .query_map(params![world, now], |row| {
            Ok(MuteRow {
                character: character(row, 0)?,
                name: row.get(1)?,
                since: row.get(2)?,
                until: row.get(3)?,
                author: row.get(4)?,
                reason: row.get(5)?,
            })
        })
        .map_err(map_sqlite_err)?
        .collect::<Result<_, _>>()
        .map_err(map_sqlite_err)?;
    Ok(Response::Mutes(rows))
}

fn ban_history(conn: &Connection, limit: u32) -> Result<Response, StorageError> {
    let mut query = conn
        .prepare(
            "SELECT h.account, a.name, h.action, h.time, h.until, h.author, h.reason
             FROM ban_history h JOIN accounts a ON a.id = h.account
             ORDER BY h.id DESC LIMIT ?",
        )
        .map_err(map_sqlite_err)?;
    let rows = query
        .query_map([limit], |row| {
            let account: i64 = row.get(0)?;
            Ok(BanRecord {
                account: crate::AccountId(
                    u64::try_from(account)
                        .map_err(|_| rusqlite::Error::IntegralValueOutOfRange(0, account))?,
                ),
                name: row.get(1)?,
                banned: row.get::<_, String>(2)? == "ban",
                time: row.get(3)?,
                until: row.get(4)?,
                author: row.get(5)?,
                reason: row.get(6)?,
            })
        })
        .map_err(map_sqlite_err)?
        .collect::<Result<_, _>>()
        .map_err(map_sqlite_err)?;
    Ok(Response::BanHistory(rows))
}
