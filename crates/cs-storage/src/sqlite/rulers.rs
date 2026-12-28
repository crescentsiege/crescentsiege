use std::collections::BTreeMap;

use rusqlite::{Connection, TransactionBehavior, params};
use serde::de::DeserializeOwned;

use crate::{
    StorageError, WorldId,
    rulers::{Change, Request, Snapshot},
    world::WorldResponse,
};

use super::{deserialize_json, map_sqlite_err, serialize_json};

/// `now` (Unix seconds) is the save time of a pending character state a ruler payout carries.
pub(super) fn operation(
    conn: &mut Connection,
    request: &Request,
    now: i64,
) -> Result<WorldResponse, StorageError> {
    match request {
        Request::Load(world) => load(conn, *world).map(WorldResponse::Rulers),
        Request::Commit(world, change) => {
            commit(conn, *world, change, now)?;
            Ok(WorldResponse::Done)
        }
    }
}

fn rows<K: Ord + rusqlite::types::FromSql, V: DeserializeOwned>(
    conn: &Connection,
    world: WorldId,
    sql: &str,
) -> Result<BTreeMap<K, V>, StorageError> {
    let mut stmt = conn.prepare(sql).map_err(map_sqlite_err)?;
    let mut rows = stmt.query([world]).map_err(map_sqlite_err)?;
    let mut result = BTreeMap::new();
    while let Some(row) = rows.next().map_err(map_sqlite_err)? {
        let key = row.get(0).map_err(map_sqlite_err)?;
        let json: String = row.get(1).map_err(map_sqlite_err)?;
        result.insert(key, deserialize_json(&json, "ruler state")?);
    }
    Ok(result)
}

fn load(conn: &mut Connection, world: WorldId) -> Result<Snapshot, StorageError> {
    let tx = conn.transaction().map_err(map_sqlite_err)?;
    let mut snapshot = Snapshot::default();
    for (nation, state) in rows(
        &tx,
        world,
        "SELECT nation, state FROM nation_state WHERE world = ?",
    )? {
        snapshot.nations.entry(nation).or_default().nation = state;
    }
    for (nation, state) in rows(&tx, world, "SELECT nation, state FROM elections WHERE world = ?")? {
        snapshot.nations.entry(nation).or_default().election = Some(state);
    }
    for (nation, state) in rows(
        &tx,
        world,
        "SELECT nation, state FROM impeachments WHERE world = ?",
    )? {
        snapshot.nations.entry(nation).or_default().impeachment = Some(state);
    }
    snapshot.maps = rows(&tx, world, "SELECT war, state FROM map_votes WHERE world = ?")?;
    tx.commit().map_err(map_sqlite_err)?;
    Ok(snapshot)
}

fn commit(conn: &mut Connection, world: WorldId, change: &Change, now: i64) -> Result<(), StorageError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(map_sqlite_err)?;
    if let Some((nation, rows)) = &change.nation {
        tx.execute(
            "INSERT INTO nation_state VALUES (?, ?, ?)
             ON CONFLICT(world, nation) DO UPDATE SET state = excluded.state",
            params![world, nation, serialize_json(&rows.nation, "nation state")?],
        )
        .map_err(map_sqlite_err)?;
        if let Some(election) = &rows.election {
            tx.execute(
                "INSERT INTO elections VALUES (?, ?, ?)
                 ON CONFLICT(world, nation) DO UPDATE SET state = excluded.state",
                params![world, nation, serialize_json(election, "election")?],
            )
            .map_err(map_sqlite_err)?;
        } else {
            tx.execute(
                "DELETE FROM elections WHERE world = ? AND nation = ?",
                params![world, nation],
            )
            .map_err(map_sqlite_err)?;
        }
        if let Some(impeachment) = &rows.impeachment {
            tx.execute(
                "INSERT INTO impeachments VALUES (?, ?, ?)
                 ON CONFLICT(world, nation) DO UPDATE SET state = excluded.state",
                params![world, nation, serialize_json(impeachment, "impeachment")?],
            )
            .map_err(map_sqlite_err)?;
        } else {
            tx.execute(
                "DELETE FROM impeachments WHERE world = ? AND nation = ?",
                params![world, nation],
            )
            .map_err(map_sqlite_err)?;
        }
    }
    if let Some((war, vote)) = &change.map {
        tx.execute(
            "INSERT INTO map_votes VALUES (?, ?, ?)
             ON CONFLICT(world, war) DO UPDATE SET state = excluded.state",
            params![world, war, serialize_json(vote, "map vote")?],
        )
        .map_err(map_sqlite_err)?;
    }
    if let Some(payout) = &change.payout {
        super::war::apply_payout(&tx, world, payout, now)?;
    }
    super::inventory::insert_log(&tx, &change.audit)?;
    tx.commit().map_err(map_sqlite_err)
}
