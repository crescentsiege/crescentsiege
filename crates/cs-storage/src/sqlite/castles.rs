use rusqlite::{TransactionBehavior, params};

use crate::{
    CharId, StorageError, WorldId,
    castles::{Castle, CastleCommit, SiegeApplicant},
};

use super::{SqliteStorage, deserialize_json, i64_from_u64, map_sqlite_err, serialize_json, u64_from_i64};

impl SqliteStorage {
    pub(super) fn read_castles(&self, world: WorldId) -> Result<Vec<Castle>, StorageError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT castle, owner, rates, fee, collected, cutoff, selected, scheduled_start, roster
             FROM castles WHERE world = ? ORDER BY castle",
            )
            .map_err(map_sqlite_err)?;
        let mut query = stmt.query([world]).map_err(map_sqlite_err)?;
        let mut applications = conn
            .prepare(
                "SELECT clan, payer, fee, chosen FROM siege_applicants
             WHERE world = ? AND castle = ? ORDER BY application",
            )
            .map_err(map_sqlite_err)?;
        let mut castles = Vec::new();
        while let Some(row) = query.next().map_err(map_sqlite_err)? {
            let id: u8 = row.get(0).map_err(map_sqlite_err)?;
            let rates: String = row.get(2).map_err(map_sqlite_err)?;
            let mut rows = applications.query(params![world, id]).map_err(map_sqlite_err)?;
            let mut applicants = Vec::new();
            while let Some(row) = rows.next().map_err(map_sqlite_err)? {
                applicants.push(SiegeApplicant {
                    clan: row.get(0).map_err(map_sqlite_err)?,
                    payer: CharId(u64_from_i64(row.get(1).map_err(map_sqlite_err)?, "siege payer")?),
                    fee: u64_from_i64(row.get(2).map_err(map_sqlite_err)?, "siege registration fee")?,
                    chosen: row.get(3).map_err(map_sqlite_err)?,
                });
            }
            let roster: String = row.get(8).map_err(map_sqlite_err)?;
            castles.push(Castle {
                id,
                owner: row.get(1).map_err(map_sqlite_err)?,
                rates: deserialize_json(&rates, "castle rates")?,
                fee: u64_from_i64(row.get(3).map_err(map_sqlite_err)?, "castle entry fee")?,
                collected: u64_from_i64(row.get(4).map_err(map_sqlite_err)?, "castle collected")?,
                cutoff: row.get(5).map_err(map_sqlite_err)?,
                selected: row.get(6).map_err(map_sqlite_err)?,
                scheduled_start: row.get(7).map_err(map_sqlite_err)?,
                roster: deserialize_json(&roster, "siege roster")?,
                applicants,
            });
        }
        Ok(castles)
    }

    pub(super) fn write_castle(&self, commit: &CastleCommit) -> Result<(), StorageError> {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        for castle in &commit.castles {
            tx.execute(
                "INSERT INTO castles (world, castle, owner, rates, fee, collected, cutoff, selected, scheduled_start, roster)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(world, castle) DO UPDATE SET owner=excluded.owner, rates=excluded.rates,
                    fee=excluded.fee, collected=excluded.collected, cutoff=excluded.cutoff,
                    selected=excluded.selected, scheduled_start=excluded.scheduled_start, roster=excluded.roster",
                params![commit.world, castle.id, castle.owner, serialize_json(&castle.rates, "castle rates")?,
                    i64_from_u64(castle.fee, "castle fee")?, i64_from_u64(castle.collected, "castle collected")?,
                    castle.cutoff, castle.selected, castle.scheduled_start, serialize_json(&castle.roster, "siege roster")?],
            ).map_err(map_sqlite_err)?;
            tx.execute(
                "DELETE FROM siege_applicants WHERE world = ? AND castle = ?",
                params![commit.world, castle.id],
            )
            .map_err(map_sqlite_err)?;
            for (application, applicant) in castle.applicants.iter().enumerate() {
                tx.execute(
                    "INSERT INTO siege_applicants (world, castle, application, clan, payer, fee, chosen) VALUES (?, ?, ?, ?, ?, ?, ?)",
                    params![commit.world, castle.id, i64_from_u64(application as u64, "siege application order")?, applicant.clan,
                        i64_from_u64(applicant.payer.0, "siege payer")?, i64_from_u64(applicant.fee, "siege application fee")?, applicant.chosen],
                ).map_err(map_sqlite_err)?;
            }
        }
        if let Some(change) = &commit.money {
            if let Some(state) = &change.pending {
                super::write_pending_state(
                    &tx,
                    change.character,
                    change.revision,
                    state,
                    self.clock.now_unix_secs(),
                    "castle payer or inventory revision changed",
                )?;
            }
            let (zone, [x, y, z], heading) = change
                .arrival
                .map_or((None, [0.0; 3], 0.0), |(zone, pos, heading)| {
                    (Some(zone), pos, heading)
                });
            let changed = tx
                .execute(
                    "UPDATE characters SET money = ?1, item_revision = item_revision + 1,
                     zone = COALESCE(?5, zone),
                     pos_x = CASE WHEN ?5 IS NULL THEN pos_x ELSE ?6 END,
                     pos_y = CASE WHEN ?5 IS NULL THEN pos_y ELSE ?7 END,
                     pos_z = CASE WHEN ?5 IS NULL THEN pos_z ELSE ?8 END,
                     heading = CASE WHEN ?5 IS NULL THEN heading ELSE ?9 END
                 WHERE world = ?2 AND id = ?3 AND item_revision = ?4 AND deleted_at IS NULL",
                    params![
                        i64_from_u64(change.money, "castle purse")?,
                        commit.world,
                        i64_from_u64(change.character.0, "castle payer")?,
                        i64_from_u64(change.revision, "castle revision")?,
                        zone,
                        x,
                        y,
                        z,
                        heading
                    ],
                )
                .map_err(map_sqlite_err)?;
            if changed != 1 {
                return Err(StorageError::non_retryable(
                    "castle payer or inventory revision changed",
                ));
            }
        }
        for letter in &commit.refunds {
            let exists = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM characters WHERE id = ? AND world = ?)",
                    params![
                        i64_from_u64(letter.receiver.0, "castle refund recipient")?,
                        commit.world
                    ],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(map_sqlite_err)?;
            if exists {
                let pending = super::social::count(&tx, letter.receiver)? >= super::social::MAILBOX_MAX;
                super::social::insert_letter(&tx, letter, pending)?;
            }
        }
        if let Some(change) = &commit.clan {
            super::clans::write_change(&tx, change)?;
        }
        if let Some(log) = commit.cloak {
            tx.execute(
                "INSERT INTO cloak_purchases (world, clan, buyer, cloak, colour, money, clan_points, purchased)
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                params![commit.world, log.clan, i64_from_u64(log.buyer.0, "cloak buyer")?, log.cloak,
                    log.colour, i64_from_u64(log.money, "cloak money")?, i64_from_u64(log.points, "cloak points")?, log.time],
            ).map_err(map_sqlite_err)?;
        }
        if let Some(purchase) = &commit.purchase {
            super::war::apply_payout(&tx, commit.world, purchase, self.clock.now_unix_secs())?;
        }
        super::inventory::insert_log(&tx, &commit.item_log)?;
        tx.commit().map_err(map_sqlite_err)
    }
}
