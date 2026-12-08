use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::mall::{Adjustment, Balance, Change, Delivery, Play, Request, Response, Snapshot};
use crate::{AccountId, CharId, SqliteStorage, StorageError, StorageOwner};

use super::{i64_from_u64, inventory, map_sqlite_err};

impl SqliteStorage {
    pub(super) fn handle_mall(&self, request: &Request) -> Result<Response, StorageError> {
        let now = self.clock.now_unix_secs();
        let mut conn = self.lock_conn()?;
        if let Request::Snapshot(account) = request {
            let tx = conn.transaction().map_err(map_sqlite_err)?;
            let account = i64_from_u64(account.0, "account")?;
            let balance = Balance {
                points: account_points(&tx, account)?,
                sequence: tx
                    .query_row(
                        "SELECT COALESCE((SELECT seq FROM sqlite_sequence WHERE name = 'mall_log'), 0)",
                        [],
                        |row| row.get::<_, i64>(0),
                    )
                    .map_err(map_sqlite_err)? as u64,
            };
            let mut query = tx
                .prepare("SELECT offer, count FROM mall_purchases WHERE account = ?1")
                .map_err(map_sqlite_err)?;
            let purchases = query
                .query_map([account], |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as u64)))
                .map_err(map_sqlite_err)?
                .collect::<Result<_, _>>()
                .map_err(map_sqlite_err)?;
            return Ok(Response::Snapshot(Snapshot { balance, purchases }));
        }
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        let response = match request {
            Request::Snapshot(_) => return Err(StorageError::non_retryable("invalid mall write")),
            Request::Change(change) => adjust(&tx, now, change)?,
            Request::Play(play) => accrue(&tx, now, play)?,
            Request::Deliver(delivery) => deliver(&tx, now, delivery)?,
            Request::Prune(before) => {
                tx.execute("DELETE FROM mall_log WHERE time < ?1", [before])
                    .map_err(map_sqlite_err)?;
                Response::Pruned
            }
        };
        tx.commit().map_err(map_sqlite_err)?;
        Ok(response)
    }
}

fn account_points(conn: &Connection, account: i64) -> Result<u64, StorageError> {
    conn.query_row(
        "SELECT mall_points FROM accounts WHERE id = ?1",
        [account],
        |row| row.get::<_, i64>(0).map(|points| points as u64),
    )
    .optional()
    .map_err(map_sqlite_err)?
    .ok_or(StorageError::AccountNotFound)
}

fn character_world(conn: &Connection, account: AccountId, character: CharId) -> Result<u16, StorageError> {
    conn.query_row(
        "SELECT world FROM characters WHERE id = ?1 AND account_id = ?2 AND deleted_at IS NULL",
        params![
            i64_from_u64(character.0, "character")?,
            i64_from_u64(account.0, "account")?
        ],
        |row| row.get(0),
    )
    .optional()
    .map_err(map_sqlite_err)?
    .ok_or(StorageError::CharacterNotFound)
}

fn adjust(conn: &Connection, now: i64, change: &Change) -> Result<Response, StorageError> {
    if let Some(character) = change.character {
        character_world(conn, change.account, character)?;
    }
    let account = i64_from_u64(change.account.0, "account")?;
    let old = account_points(conn, account)?;
    let (kind, points) = match change.adjustment {
        Adjustment::Grant(n) => ("grant", old.saturating_add(n).min(change.maximum)),
        Adjustment::Take(n) => ("take", old.saturating_sub(n)),
        Adjustment::Set(n) => ("set", n.min(change.maximum)),
    };
    let balance = write_change(
        conn,
        Audit {
            now,
            account,
            character: change.character,
            kind,
            old,
            points,
            offer: None,
            serials: &[],
            by: &change.by,
            reason: &change.reason,
        },
    )?;
    Ok(Response::Changed(balance))
}

fn accrue(conn: &Connection, now: i64, play: &Play) -> Result<Response, StorageError> {
    if play.interval == 0 || play.minutes > 1440 {
        return Err(StorageError::non_retryable("invalid mall play time"));
    }
    character_world(conn, play.account, play.character)?;
    let account = i64_from_u64(play.account.0, "account")?;
    let character = i64_from_u64(play.character.0, "character")?;
    let (points, day, today): (i64, u32, i64) = conn
        .query_row(
            "SELECT mall_points, mall_play_day, mall_play_today FROM accounts WHERE id = ?1",
            [account],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(map_sqlite_err)?;
    let unfinished: u32 = conn
        .query_row(
            "SELECT mall_play_minutes FROM characters WHERE id = ?1",
            [character],
            |row| row.get(0),
        )
        .map_err(map_sqlite_err)?;
    let minutes = u64::from(unfinished) + u64::from(play.minutes);
    let interval = u64::from(play.interval);
    conn.execute(
        "UPDATE characters SET mall_play_minutes = ?1 WHERE id = ?2",
        params![(minutes % interval) as i64, character],
    )
    .map_err(map_sqlite_err)?;
    let mut balance = points as u64;
    let mut granted_today = if day == play.day { today as u64 } else { 0 };
    let mut changes = Vec::new();
    for _ in 0..minutes / interval {
        let remaining = if play.daily_maximum == 0 {
            u64::MAX - granted_today
        } else {
            play.daily_maximum.saturating_sub(granted_today)
        };
        let grant = u64::from(play.points)
            .min(remaining)
            .min(play.maximum.saturating_sub(balance));
        if grant == 0 {
            break;
        }
        let points = balance + grant;
        changes.push(write_change(
            conn,
            Audit {
                now,
                account,
                character: Some(play.character),
                kind: "play",
                old: balance,
                points,
                offer: None,
                serials: &[],
                by: "play",
                reason: "",
            },
        )?);
        balance = points;
        granted_today += grant;
    }
    if !changes.is_empty() {
        conn.execute(
            "UPDATE accounts SET mall_play_day = ?1, mall_play_today = ?2 WHERE id = ?3",
            params![play.day, granted_today as i64, account],
        )
        .map_err(map_sqlite_err)?;
    }
    Ok(Response::Played(changes))
}

fn deliver(conn: &Connection, now: i64, delivery: &Delivery) -> Result<Response, StorageError> {
    let world = character_world(conn, delivery.account, delivery.character)?;
    let account = i64_from_u64(delivery.account.0, "account")?;
    let old = account_points(conn, account)?;
    let (kind, points) = if let Some(charge) = delivery.charge {
        let count: i64 = conn
            .query_row(
                "SELECT count FROM mall_purchases WHERE account = ?1 AND offer = ?2",
                params![account, delivery.offer],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?
            .unwrap_or_default();
        if charge.limit != 0 && count >= i64::from(charge.limit) {
            return Ok(Response::Limit);
        }
        let Some(points) = old.checked_sub(charge.price) else {
            return Ok(Response::NoPoints);
        };
        conn.execute(
            "INSERT INTO mall_purchases (account, offer, count) VALUES (?1, ?2, ?3)
             ON CONFLICT (account, offer) DO UPDATE SET count = excluded.count",
            params![account, delivery.offer, count.saturating_add(1)],
        )
        .map_err(map_sqlite_err)?;
        ("buy", points)
    } else {
        ("refund", old)
    };
    let transfer = &delivery.transfer;
    match (transfer.characters.as_slice(), &transfer.storage) {
        ([(character, holdings)], None) if *character == delivery.character => {
            let id = i64_from_u64(character.0, "character")?;
            inventory::update_holdings(conn, id, holdings)?;
            inventory::insert_inventory(conn, id, &holdings.slots)?;
            if let Some(quests) = transfer.quests.get(character) {
                super::events::write_quests(conn, id, quests)?;
            }
        }
        ([], Some((owner, holdings)))
            if *owner == StorageOwner::Character(delivery.character)
                || *owner == StorageOwner::Account(world, delivery.account) =>
        {
            inventory::write_storage(conn, *owner, holdings)?;
        }
        _ => return Err(StorageError::non_retryable("invalid mall delivery endpoint")),
    }
    inventory::insert_log(conn, &transfer.log)?;
    let serials = transfer
        .log
        .iter()
        .filter_map(|row| Some(row.item.as_ref()?.serial))
        .collect::<Vec<_>>();
    let balance = write_change(
        conn,
        Audit {
            now,
            account,
            character: Some(delivery.character),
            kind,
            old,
            points,
            offer: Some(delivery.offer),
            serials: &serials,
            by: &delivery.by,
            reason: "",
        },
    )?;
    Ok(Response::Delivered(balance))
}

struct Audit<'a> {
    now: i64,
    account: i64,
    character: Option<CharId>,
    kind: &'a str,
    old: u64,
    points: u64,
    offer: Option<u32>,
    serials: &'a [u64],
    by: &'a str,
    reason: &'a str,
}

fn write_change(conn: &Connection, audit: Audit<'_>) -> Result<Balance, StorageError> {
    let amount = i64::try_from(i128::from(audit.points) - i128::from(audit.old))
        .map_err(|_| StorageError::non_retryable("mall change exceeds the audit amount range"))?;
    let character = audit
        .character
        .map(|id| i64_from_u64(id.0, "character"))
        .transpose()?;
    let serials = super::serialize_json(&audit.serials, "mall serials")?;
    // SQLite stores the u64 bit pattern in its signed INTEGER. Point arithmetic stays in Rust.
    conn.execute(
        "UPDATE accounts SET mall_points = ?1 WHERE id = ?2",
        params![audit.points as i64, audit.account],
    )
    .map_err(map_sqlite_err)?;
    conn.execute(
        "INSERT INTO mall_log (time, account, character, kind, amount, balance, offer, serials, \"by\", reason)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![audit.now, audit.account, character, audit.kind, amount, audit.points as i64,
            audit.offer, serials, audit.by, audit.reason],
    ).map_err(map_sqlite_err)?;
    Ok(Balance {
        points: audit.points,
        sequence: conn.last_insert_rowid() as u64,
    })
}
