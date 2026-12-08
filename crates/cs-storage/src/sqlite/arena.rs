use super::*;
use crate::{
    ItemTransfer,
    arena::{Action, Asset, Delivery, Entry, Request},
    social::{Letter, LetterKind},
};

pub(super) fn operation(conn: &mut Connection, request: &Request) -> Result<(), StorageError> {
    let world = request.world;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_sqlite_err)?;
    match &request.action {
        Action::Take {
            room,
            entries,
            transfer,
        } => {
            for entry in entries {
                let owner = i64_from_u64(entry.owner.0, "escrow owner")?;
                let (slot, money, serial, item) = match &entry.asset {
                    Asset::Stake(money) => (-1, i64_from_u64(*money, "stake")?, None, None),
                    Asset::Bet(slot, item) => (
                        i64::from(*slot),
                        0,
                        Some(item.serial as i64),
                        Some(serialize_json(item, "arena bet")?),
                    ),
                };
                tx.execute(
                    "INSERT INTO arena_escrow(world, room, character, slot, money, serial, item)
                     VALUES (?, ?, ?, ?, ?, ?, ?)",
                    params![world, room, owner, slot, money, serial, item],
                )
                .map_err(map_sqlite_err)?;
            }
            apply_transfer(&tx, world, transfer)?;
        }
        Action::Settle {
            room,
            slot,
            expected,
            transfer,
            mail,
            now,
            expires,
        } => {
            let rows = entries(&tx, world, Some(*room), *slot)?;
            if rows.len() != expected.len() || rows.iter().any(|row| !expected.contains(row)) {
                return Err(StorageError::non_retryable(
                    "arena escrow changed during settlement",
                ));
            }
            tx.execute(
                "DELETE FROM arena_escrow WHERE world = ?1 AND room = ?2 AND (?3 IS NULL OR slot = ?3)",
                params![world, room, slot],
            )
            .map_err(map_sqlite_err)?;
            for delivery in mail {
                send_mail(&tx, world, delivery, *now, *expires)?;
            }
            apply_transfer(&tx, world, transfer)?;
        }
        Action::Recover { now, expires } => {
            for entry in entries(&tx, world, None, None)? {
                let (money, item) = match entry.asset {
                    Asset::Stake(money) => (money, None),
                    Asset::Bet(_, item) => (0, Some(item)),
                };
                send_mail(
                    &tx,
                    world,
                    &Delivery {
                        receiver: entry.owner,
                        money,
                        item,
                    },
                    *now,
                    *expires,
                )?;
            }
            tx.execute("DELETE FROM arena_escrow WHERE world = ?", [world])
                .map_err(map_sqlite_err)?;
        }
    }
    tx.commit().map_err(map_sqlite_err)
}

fn entries(
    conn: &Connection,
    world: WorldId,
    room: Option<u16>,
    slot: Option<u8>,
) -> Result<Vec<Entry>, StorageError> {
    let mut query = conn
        .prepare(
            "SELECT character, slot, money, item FROM arena_escrow
         WHERE world = ?1 AND (?2 IS NULL OR room = ?2) AND (?3 IS NULL OR slot = ?3)
         ORDER BY room, slot, character",
        )
        .map_err(map_sqlite_err)?;
    let mut rows = query.query(params![world, room, slot]).map_err(map_sqlite_err)?;
    let mut entries = Vec::new();
    while let Some(row) = rows.next().map_err(map_sqlite_err)? {
        let owner = CharId(u64_from_i64(row.get(0).map_err(map_sqlite_err)?, "escrow owner")?);
        let slot: i64 = row.get(1).map_err(map_sqlite_err)?;
        let asset = if slot == -1 {
            Asset::Stake(u64_from_i64(row.get(2).map_err(map_sqlite_err)?, "stake")?)
        } else {
            let slot =
                u8::try_from(slot).map_err(|_| StorageError::non_retryable("invalid arena bet slot"))?;
            let raw: String = row.get(3).map_err(map_sqlite_err)?;
            Asset::Bet(
                slot,
                serde_json::from_str(&raw).map_err(|error| StorageError::non_retryable(error.to_string()))?,
            )
        };
        entries.push(Entry { owner, asset });
    }
    Ok(entries)
}

fn send_mail(
    conn: &Connection,
    world: WorldId,
    delivery: &Delivery,
    now: i64,
    expires: i64,
) -> Result<(), StorageError> {
    super::social::arena_letter(
        conn,
        &Letter {
            id: 0,
            receiver: delivery.receiver,
            sender: None,
            sender_name: String::new(),
            kind: LetterKind::System,
            subject: "Arena settlement".into(),
            text: String::new(),
            money: delivery.money,
            item: delivery.item.clone(),
            sent: now,
            read: false,
            expires,
        },
        world,
    )
}

fn apply_transfer(conn: &Connection, world: WorldId, transfer: &ItemTransfer) -> Result<(), StorageError> {
    if transfer.storage.is_some()
        || transfer
            .quests
            .keys()
            .any(|id| !transfer.characters.iter().any(|(peer, _)| peer == id))
    {
        return Err(StorageError::non_retryable("invalid arena transfer endpoints"));
    }
    let mut ids = Vec::with_capacity(transfer.characters.len());
    for (char_id, holdings) in &transfer.characters {
        let id = i64_from_u64(char_id.0, "arena character")?;
        let active = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM characters WHERE id = ? AND world = ? AND deleted_at IS NULL)",
                params![id, world],
                |row| row.get::<_, bool>(0),
            )
            .map_err(map_sqlite_err)?;
        if !active {
            return Err(StorageError::CharacterNotFound);
        }
        super::inventory::update_holdings(conn, id, holdings)?;
        ids.push(id);
    }
    for (id, (character, holdings)) in ids.into_iter().zip(&transfer.characters) {
        super::inventory::insert_inventory(conn, id, &holdings.slots)?;
        if let Some(quests) = transfer.quests.get(character) {
            super::events::write_quests(conn, id, quests)?;
        }
        super::familiars::prune(conn, id)?;
    }
    super::inventory::insert_log(conn, &transfer.log)
}
