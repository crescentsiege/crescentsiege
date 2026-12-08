use crate::social::{
    Contact, ContactChange, ContactList, HoldingsChange, Letter, LetterKind, MailSend, MailboxStatus,
    Refusal, Request, Response,
};
use crate::{ItemInstance, ItemLogEntry, ItemLogKind, ItemParty};

use super::*;

pub(super) const MAILBOX_MAX: u16 = 200;
const DAY: i64 = 86_400;
const LETTER: &str =
    "l.id, l.receiver, l.sender, COALESCE(s.name, l.sender_name), l.kind, l.subject, l.text, l.money,
     l.serial, l.item, l.count, l.durability, l.state, l.item_expires, l.props, l.sent, l.read, l.expires";
const FROM_LETTERS: &str =
    "FROM letters l LEFT JOIN characters s ON s.id = l.sender AND s.deleted_at IS NULL";

pub(super) fn operation(conn: &mut Connection, request: &Request) -> Result<Response, StorageError> {
    match request {
        Request::Contacts(id, list, max) => Ok(Response::Contacts(contacts(conn, *id, *list, *max)?)),
        Request::WhisperPreference(id) => conn
            .query_row(
                "SELECT whisper_block FROM characters WHERE id = ?",
                [raw(*id)?],
                |row| row.get(0),
            )
            .map(Response::WhisperPreference)
            .map_err(map_sqlite_err),
        Request::Mailbox(id) => mailbox(conn, *id).map(Response::Mailbox),
        Request::MailboxCount(id) => mailbox_status(conn, *id).map(Response::MailboxCount),
        Request::Letter(id, letter) => {
            Ok(lookup(conn, *id, *letter)?.map_or(Response::Refused(Refusal::NotFound), Response::Letter))
        }
        Request::Expiring(world, now) => expiring(conn, *world, *now).map(Response::Mailbox),
        _ => {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(map_sqlite_err)?;
            let response = write(&tx, request)?;
            if !matches!(response, Response::Refused(_)) {
                tx.commit().map_err(map_sqlite_err)?;
            }
            Ok(response)
        }
    }
}

fn write(conn: &Connection, request: &Request) -> Result<Response, StorageError> {
    match request {
        Request::ContactChange(change) => change_contact(conn, change),
        Request::SetWhisperPreference(id, blocked) => {
            let updated = conn
                .execute(
                    "UPDATE characters SET whisper_block = ? WHERE id = ? AND deleted_at IS NULL",
                    params![blocked, raw(*id)?],
                )
                .map_err(map_sqlite_err)?;
            Ok(if updated == 1 {
                Response::WhisperPreference(*blocked)
            } else {
                Response::Refused(Refusal::NotFound)
            })
        }
        Request::Send(request) => send(conn, request),
        Request::Read(owner, id, new_expiry) => {
            let Some(mut letter) = lookup(conn, *owner, *id)? else {
                return Ok(Response::Refused(Refusal::NotFound));
            };
            let changed = !letter.read;
            if changed {
                letter.read = true;
                letter.expires = new_expiry.unwrap_or(letter.expires);
                conn.execute(
                    "UPDATE letters SET read = 1, expires = ? WHERE id = ?",
                    params![letter.expires, letter_id(letter.id)?],
                )
                .map_err(map_sqlite_err)?;
            }
            let status = changed.then(|| mailbox_status(conn, *owner)).transpose()?;
            Ok(Response::Read(letter, status))
        }
        Request::Take {
            id,
            expected,
            change,
            delete_when_empty,
        } => {
            let Some(letter) = lookup(conn, change.owner, *id)? else {
                return Ok(Response::Refused(Refusal::NotFound));
            };
            if letter.item != expected.item || letter.money != expected.money {
                return Ok(Response::Refused(Refusal::Stale));
            }
            holdings(conn, change)?;
            let deleted = *delete_when_empty && letter.read;
            let promoted = if deleted {
                remove(conn, letter.id)?;
                promote(conn, letter.receiver)?
            } else {
                conn.execute(
                    "UPDATE letters SET money = zeroblob(8), serial = NULL, item = NULL, count = NULL,
                     durability = NULL, state = NULL, item_expires = NULL, props = NULL WHERE id = ?",
                    [letter_id(letter.id)?],
                )
                .map_err(map_sqlite_err)?;
                false
            };
            Ok(Response::Taken {
                deleted,
                promoted,
                mailbox: mailbox_status(conn, change.owner)?,
            })
        }
        Request::Delete(owner, ids, allow_contents, now) => {
            let mut letters = Vec::with_capacity(ids.len());
            for id in ids {
                let Some(letter) = lookup(conn, *owner, *id)? else {
                    return Ok(Response::Refused(Refusal::NotFound));
                };
                if (letter.money > 0 || letter.item.is_some()) && !allow_contents {
                    return Ok(Response::Refused(Refusal::NotAllowed));
                }
                letters.push(letter);
            }
            for letter in &letters {
                discard(conn, letter, *now)?;
            }
            Ok(Response::Deleted {
                promoted: promote(conn, *owner)?,
                mailbox: mailbox_status(conn, *owner)?,
            })
        }
        Request::Expire {
            letter,
            now,
            returned_until,
            capacity,
        } => expire(conn, letter, *now, *returned_until, *capacity),
        _ => Err(StorageError::non_retryable("unexpected social write")),
    }
}

fn raw(id: CharId) -> Result<i64, StorageError> {
    i64_from_u64(id.0, "social character")
}

fn row_id(row: &Row<'_>, column: usize) -> rusqlite::Result<u64> {
    let value: i64 = row.get(column)?;
    u64::try_from(value).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(column, value))
}

fn letter_id(id: u64) -> Result<i64, StorageError> {
    i64_from_u64(id, "letter id")
}

fn contact(row: &Row<'_>) -> rusqlite::Result<Contact> {
    Ok(Contact {
        id: CharId(row_id(row, 0)?),
        name: row.get(1)?,
        nation: row.get(2)?,
    })
}

fn list_table(list: ContactList) -> &'static str {
    match list {
        ContactList::Friends => "friends",
        ContactList::Blocks => "blocks",
    }
}

fn contacts(
    conn: &Connection,
    id: CharId,
    list: ContactList,
    max: u16,
) -> Result<Vec<Contact>, StorageError> {
    let table = list_table(list);
    let id = raw(id)?;
    conn.prepare(&format!(
        "SELECT c.id, c.name, c.nation FROM {table} l JOIN characters c ON c.id = l.other
         WHERE l.character = ? AND c.deleted_at IS NULL ORDER BY l.added, c.id LIMIT ?"
    ))
    .and_then(|mut statement| statement.query_map(params![id, max], contact)?.collect())
    .map_err(map_sqlite_err)
}

fn change_contact(conn: &Connection, change: &ContactChange) -> Result<Response, StorageError> {
    if change.max == 0 {
        return Ok(Response::Refused(Refusal::Unavailable));
    }
    let table = list_table(change.list);
    let owner = raw(change.owner)?;
    let other = conn.query_row(
        "SELECT id, name, nation FROM characters WHERE world = ? AND name_folded = ? AND deleted_at IS NULL",
        params![change.world, fold_name(&change.name)], contact
    ).optional().map_err(map_sqlite_err)?;
    let Some(other) = other else {
        return Ok(Response::Refused(Refusal::NotFound));
    };
    if change.add {
        if other.id == change.owner {
            return Ok(Response::Refused(Refusal::SelfTarget));
        }
        let listed: bool = conn
            .query_row(
                &format!("SELECT EXISTS(SELECT 1 FROM {table} WHERE character = ? AND other = ?)"),
                params![owner, raw(other.id)?],
                |row| row.get(0),
            )
            .map_err(map_sqlite_err)?;
        if listed {
            return Ok(Response::Refused(Refusal::Duplicate));
        }
        let nation: Option<u8> = conn
            .query_row(
                "SELECT nation FROM characters WHERE id = ? AND world = ? AND deleted_at IS NULL",
                params![owner, change.world],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?;
        let Some(nation) = nation else {
            return Ok(Response::Refused(Refusal::NotFound));
        };
        if !change.cross_nation && nation != other.nation {
            return Ok(Response::Refused(Refusal::OtherNation));
        }
        let count: u32 = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE character = ?"),
                [owner],
                |row| row.get(0),
            )
            .map_err(map_sqlite_err)?;
        if count >= u32::from(change.max) {
            return Ok(Response::Refused(Refusal::Limit));
        }
        conn.execute(
            &format!("INSERT INTO {table} (character, other, added) VALUES (?, ?, ?)"),
            params![owner, raw(other.id)?, change.now],
        )
        .map_err(map_sqlite_err)?;
    } else if conn
        .execute(
            &format!("DELETE FROM {table} WHERE character = ? AND other = ?"),
            params![owner, raw(other.id)?],
        )
        .map_err(map_sqlite_err)?
        == 0
    {
        return Ok(Response::Refused(Refusal::NotFound));
    }
    Ok(Response::ContactChanged(
        other,
        contacts(conn, change.owner, change.list, change.max)?,
    ))
}

fn row_letter(row: &Row<'_>) -> rusqlite::Result<Letter> {
    let kind: String = row.get(4)?;
    let kind = match kind.as_str() {
        "player" => LetterKind::Player,
        "system" => LetterKind::System,
        "notice" => LetterKind::Notice,
        "returned" => LetterKind::Returned,
        _ => return Err(rusqlite::Error::InvalidQuery),
    };
    let item = if let Some(serial) = row.get::<_, Option<i64>>(8)? {
        let props: Vec<u8> = row.get(14)?;
        Some(ItemInstance {
            serial: serial as u64,
            item: row.get(9)?,
            count: row.get(10)?,
            durability: row.get(11)?,
            state: row.get(12)?,
            expires: row.get::<_, Option<i64>>(13)?.map(|v| v as u64),
            props: serde_json::from_slice(&props).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(14, rusqlite::types::Type::Blob, Box::new(error))
            })?,
        })
    } else {
        None
    };
    Ok(Letter {
        id: row_id(row, 0)?,
        receiver: CharId(row_id(row, 1)?),
        sender: row.get::<_, Option<i64>>(2)?.map(|id| CharId(id as u64)),
        sender_name: row.get(3)?,
        kind,
        subject: row.get(5)?,
        text: row.get(6)?,
        money: u64::from_be_bytes(row.get(7)?),
        item,
        sent: row.get(15)?,
        read: row.get(16)?,
        expires: row.get(17)?,
    })
}

fn lookup(conn: &Connection, owner: CharId, id: u64) -> Result<Option<Letter>, StorageError> {
    let Ok(id) = i64::try_from(id) else {
        return Ok(None);
    };
    conn.query_row(
        &format!("SELECT {LETTER} {FROM_LETTERS} WHERE l.receiver = ? AND l.id = ? AND l.pending = 0"),
        params![raw(owner)?, id],
        row_letter,
    )
    .optional()
    .map_err(map_sqlite_err)
}

fn mailbox(conn: &Connection, owner: CharId) -> Result<Vec<Letter>, StorageError> {
    let id = raw(owner)?;
    conn.prepare(&format!(
        "SELECT {LETTER} {FROM_LETTERS} WHERE l.receiver = ? AND l.pending = 0
        ORDER BY l.sent DESC, l.id DESC LIMIT 200"
    ))
    .and_then(|mut statement| statement.query_map([id], row_letter)?.collect())
    .map_err(map_sqlite_err)
}

fn mailbox_status(conn: &Connection, owner: CharId) -> Result<MailboxStatus, StorageError> {
    conn.query_row(
        "SELECT COUNT(*), COUNT(CASE WHEN read = 0 THEN 1 END)
        FROM letters WHERE receiver = ? AND pending = 0",
        [raw(owner)?],
        |row| {
            Ok(MailboxStatus {
                letters: row.get(0)?,
                unread: row.get(1)?,
            })
        },
    )
    .map_err(map_sqlite_err)
}

pub(super) fn count(conn: &Connection, owner: CharId) -> Result<u16, StorageError> {
    conn.query_row(
        "SELECT COUNT(*) FROM letters WHERE receiver = ? AND pending = 0",
        [raw(owner)?],
        |row| row.get(0),
    )
    .map_err(map_sqlite_err)
}

fn send(conn: &Connection, request: &MailSend) -> Result<Response, StorageError> {
    let letter = &request.letter;
    let receiver = raw(letter.receiver)?;
    let active: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM characters WHERE id = ? AND world = ? AND deleted_at IS NULL)",
            params![receiver, request.world],
            |row| row.get(0),
        )
        .map_err(map_sqlite_err)?;
    if !active {
        return Ok(Response::Refused(Refusal::NotFound));
    }
    let count = count(conn, letter.receiver)?;
    if count >= request.capacity && !request.system_over_capacity {
        return Ok(Response::Refused(Refusal::MailboxFull));
    }
    if let Some(sender) = letter.sender {
        let sender = raw(sender)?;
        if request.blocks_max > 0 && conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM (SELECT other FROM blocks WHERE character = ? ORDER BY added, other LIMIT ?) WHERE other = ?)",
            params![receiver, request.blocks_max, sender], |row| row.get::<_, bool>(0)
        ).map_err(map_sqlite_err)? {
            return Ok(Response::Refused(Refusal::NotAllowed));
        }
        let day = letter.sent.div_euclid(DAY);
        let sent: u16 = conn
            .query_row(
                "SELECT sent FROM mail_daily WHERE character = ? AND day = ?",
                params![sender, day],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sqlite_err)?
            .unwrap_or_default();
        if sent >= request.daily_max {
            return Ok(Response::Refused(Refusal::TooSoon));
        }
        conn.execute(
            "INSERT INTO mail_daily (character, day, sent) VALUES (?, ?, ?)
            ON CONFLICT (character) DO UPDATE SET day = excluded.day, sent = excluded.sent",
            params![sender, day, sent + 1],
        )
        .map_err(map_sqlite_err)?;
    }
    if let Some(change) = &request.payment {
        holdings(conn, change)?;
    }
    let pending = count >= MAILBOX_MAX;
    let id = insert_letter(conn, letter, pending)?;
    if letter.sender.is_none() {
        audit_letter(conn, letter, letter.sent, None, Some(ItemParty::Letter(id)))?;
    }
    Ok(Response::Sent(
        id,
        !pending,
        mailbox_status(conn, letter.receiver)?,
    ))
}

pub(super) fn insert_letter(conn: &Connection, letter: &Letter, pending: bool) -> Result<u64, StorageError> {
    let item = letter.item.as_ref();
    if let Some(item) = item {
        inventory::validate_slots(&[crate::InventorySlot {
            place: crate::ItemPlace { area: 0, index: 0 },
            item: item.clone(),
        }])?;
    }
    let props = item
        .map(|item| serde_json::to_vec(&item.props))
        .transpose()
        .map_err(|error| StorageError::non_retryable(error.to_string()))?;
    conn.execute(
        "INSERT INTO letters (receiver, sender, sender_name, kind, subject, text, money,
         serial, item, count, durability, state, item_expires, props, sent, read, expires, returned, pending)
         VALUES (?1, ?2, COALESCE((SELECT name FROM characters WHERE id = ?2), ?3), ?4, ?5, ?6, ?7,
                 ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
        params![
            raw(letter.receiver)?,
            letter.sender.map(raw).transpose()?,
            letter.sender_name,
            match letter.kind {
                LetterKind::Player => "player",
                LetterKind::System => "system",
                LetterKind::Notice => "notice",
                LetterKind::Returned => "returned",
            },
            letter.subject,
            letter.text,
            letter.money.to_be_bytes(),
            item.map(|item| item.serial as i64),
            item.map(|item| item.item),
            item.map(|item| item.count),
            item.map(|item| item.durability),
            item.map(|item| item.state),
            item.and_then(|item| item.expires).map(|v| v as i64),
            props,
            letter.sent,
            letter.read,
            letter.expires,
            letter.kind == LetterKind::Returned,
            pending
        ],
    )
    .map_err(map_sqlite_err)?;
    u64_from_i64(conn.last_insert_rowid(), "letter id")
}

pub(super) fn arena_letter(
    conn: &Connection,
    letter: &Letter,
    world: crate::WorldId,
) -> Result<(), StorageError> {
    let exists = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM characters WHERE id = ? AND world = ?)",
            params![raw(letter.receiver)?, world],
            |row| row.get::<_, bool>(0),
        )
        .map_err(map_sqlite_err)?;
    if !exists {
        return Err(StorageError::CharacterNotFound);
    }
    let id = insert_letter(conn, letter, count(conn, letter.receiver)? >= MAILBOX_MAX)?;
    audit_letter(conn, letter, letter.sent, None, Some(ItemParty::Letter(id)))
}

pub(super) fn holdings(conn: &Connection, change: &HoldingsChange) -> Result<(), StorageError> {
    let id = raw(change.owner)?;
    inventory::update_holdings(conn, id, &change.holdings)?;
    inventory::insert_inventory(conn, id, &change.holdings.slots)?;
    inventory::insert_log(conn, &change.log)?;
    Ok(())
}

fn remove(conn: &Connection, id: u64) -> Result<(), StorageError> {
    conn.execute("DELETE FROM letters WHERE id = ?", [letter_id(id)?])
        .map_err(map_sqlite_err)?;
    Ok(())
}

fn audit_letter(
    conn: &Connection,
    letter: &Letter,
    now: i64,
    from: Option<ItemParty>,
    to: Option<ItemParty>,
) -> Result<(), StorageError> {
    let mut money = letter.money;
    let limit = i64::MAX as u64;
    let mut item = letter.item.clone();
    while money != 0 || item.is_some() {
        let part = money.min(limit);
        inventory::insert_log(
            conn,
            &[ItemLogEntry {
                time: now,
                kind: ItemLogKind::Mail,
                item: item.take(),
                related_serial: None,
                from: from.clone(),
                to: to.clone(),
                zone: 0,
                money: part,
            }],
        )?;
        money -= part;
    }
    Ok(())
}

fn discard(conn: &Connection, letter: &Letter, now: i64) -> Result<(), StorageError> {
    audit_letter(
        conn,
        letter,
        now,
        Some(ItemParty::Letter(letter.id)),
        Some(ItemParty::Discarded),
    )?;
    remove(conn, letter.id)
}

fn promote(conn: &Connection, owner: CharId) -> Result<bool, StorageError> {
    let available = MAILBOX_MAX.saturating_sub(count(conn, owner)?);
    conn.execute(
        "UPDATE letters SET pending = 0 WHERE id IN (
        SELECT id FROM letters WHERE receiver = ? AND pending = 1 ORDER BY id LIMIT ?
    )",
        params![raw(owner)?, available],
    )
    .map(|rows| rows != 0)
    .map_err(map_sqlite_err)
}

fn expiring(conn: &Connection, world: WorldId, now: i64) -> Result<Vec<Letter>, StorageError> {
    conn.prepare(&format!(
        "SELECT {LETTER} {FROM_LETTERS}
        JOIN characters r ON r.id = l.receiver
        WHERE r.world = ? AND l.expires <= ? ORDER BY l.expires, l.id LIMIT 200"
    ))
    .and_then(|mut statement| statement.query_map(params![world, now], row_letter)?.collect())
    .map_err(map_sqlite_err)
}

fn expire(
    conn: &Connection,
    expected: &Letter,
    now: i64,
    returned_until: i64,
    capacity: u16,
) -> Result<Response, StorageError> {
    let current = conn
        .query_row(
            &format!("SELECT {LETTER} {FROM_LETTERS} WHERE l.id = ? AND l.expires <= ?"),
            params![letter_id(expected.id)?, now],
            row_letter,
        )
        .optional()
        .map_err(map_sqlite_err)?;
    let Some(letter) = current else {
        return Ok(Response::Expired(Vec::new()));
    };
    let mut changed = Vec::new();
    let target = if let Some(sender) = letter
        .sender
        .filter(|_| !letter.read && letter.kind == LetterKind::Player)
    {
        let active: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM characters WHERE id = ? AND deleted_at IS NULL)",
                [raw(sender)?],
                |row| row.get(0),
            )
            .map_err(map_sqlite_err)?;
        (active && count(conn, sender)? < capacity).then_some(sender)
    } else {
        None
    };
    if let Some(receiver) = target {
        let original_receiver = conn
            .query_row(
                "SELECT name FROM characters WHERE id = ?",
                [raw(letter.receiver)?],
                |row| row.get::<_, String>(0),
            )
            .map_err(map_sqlite_err)?;
        conn.execute(
            "UPDATE letters SET receiver = ?, sender = ?, sender_name = ?, kind = 'returned',
            expires = ?, sent = ?, read = 0, returned = 1, pending = 0 WHERE id = ?",
            params![
                raw(receiver)?,
                raw(letter.receiver)?,
                original_receiver,
                returned_until,
                now,
                letter_id(letter.id)?
            ],
        )
        .map_err(map_sqlite_err)?;
        audit_letter(
            conn,
            &letter,
            now,
            Some(ItemParty::Letter(letter.id)),
            Some(ItemParty::Character {
                id: receiver,
                name: letter.sender_name.clone(),
            }),
        )?;
        changed.push((receiver, true));
    } else {
        discard(conn, &letter, now)?;
    }
    changed.push((letter.receiver, promote(conn, letter.receiver)?));
    Ok(Response::Expired(changed))
}
