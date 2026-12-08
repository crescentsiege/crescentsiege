//! Test-only setup for the specs/61 king and command_rank fields.

use cs_storage::{CharId, WorldId};

use crate::zone::{Simulation, ZoneError};

use super::{Adjustment, Context, Wars};

impl Wars {
    pub(super) fn replay_ruler(&self, world: WorldId, nation: u8) -> Option<CharId> {
        self.worlds
            .get(&world)?
            .state()
            .replay_rulers
            .get(&nation)
            .copied()
    }

    pub(crate) async fn set_replay_king(
        &self,
        simulation: &Simulation,
        world: WorldId,
        id: CharId,
        reported: bool,
    ) -> Result<(), ZoneError> {
        let runtime = self.worlds.get(&world).ok_or(ZoneError::Missing)?;
        let _actor = runtime.actor.lock().await;
        let session = simulation
            .session_by_character(world, id)
            .ok_or(ZoneError::Missing)?;
        let host = session
            .resident_zone()
            .and_then(|zone| simulation.zone(world, zone))
            .ok_or(ZoneError::Missing)?;
        if let Some(previous) = self
            .replay_ruler(world, session.nation)
            .filter(|&previous| previous != id)
        {
            if let Some(host) = simulation
                .session_by_character(world, previous)
                .and_then(|peer| peer.resident_zone())
                .and_then(|zone| simulation.zone(world, zone))
            {
                host.war_adjust(previous, None, vec![Adjustment::Title(0)])
                    .await?;
            } else {
                self.adjust_offline(simulation, world, previous, None, &[Adjustment::Title(0)])
                    .await
                    .map_err(|_| ZoneError::InventoryBusy)?;
            }
        }
        host.war_adjust(
            id,
            None,
            vec![Adjustment::ReplayStanding {
                title: self.data.ruler_title,
                flags: u8::from(reported),
            }],
        )
        .await?;
        runtime.state().replay_rulers.insert(session.nation, id);
        Ok(())
    }

    pub(crate) async fn set_replay_commander(
        &self,
        simulation: &Simulation,
        world: WorldId,
        id: CharId,
    ) -> Result<(), ZoneError> {
        let runtime = self.worlds.get(&world).ok_or(ZoneError::Missing)?;
        let _actor = runtime.actor.lock().await;
        let clans = simulation.clans(world).ok_or(ZoneError::WarEntry)?;
        let duty = self.data.command.duty.ok_or(ZoneError::WarEntry)?;
        let session = simulation
            .session_by_character(world, id)
            .filter(|session| session.resident_zone().is_some())
            .ok_or(ZoneError::Missing)?;
        let commander = clans.replay_war_chief(id, duty).ok_or(ZoneError::WarEntry)?;
        let mut instance = {
            let state = runtime.state();
            if state
                .wars
                .instances
                .iter()
                .any(|row| row.progress.commanders.contains_key(&id))
            {
                return Ok(());
            }
            state
                .wars
                .instances
                .iter()
                .filter(|row| row.state == cs_storage::WarPhase::Open)
                .filter(|row| {
                    self.data
                        .definitions
                        .get(&row.war)
                        .is_some_and(|war| self.nations(war).contains(&session.nation))
                })
                .min_by_key(|row| row.war)
                .cloned()
                .ok_or(ZoneError::WarEntry)?
        };
        let ctx = Context {
            world,
            storage: &simulation.storage,
            simulation,
            maps: &Default::default(),
        };
        if self
            .appoint(&ctx, runtime, clans, &mut instance, id, commander)
            .await
            .map_err(|_| ZoneError::InventoryBusy)?
        {
            Ok(())
        } else {
            Err(ZoneError::WarEntry)
        }
    }
}
