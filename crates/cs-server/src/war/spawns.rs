//! Zone-side lifecycle for WAR-003 file spawns and BLS-032 wave copies. Compiled inside zone::npc.

use std::ops::Range;

use cs_formats::zone_server::SpawnHeading;
use cs_proto::{EntityDespawnReason, EntityId, SkillInterruptedReason};

use crate::war::Wave;

use super::{Npc, Origin, Zone, ZoneError, placement};

impl Zone {
    pub(super) fn restore_war_spawns(&mut self) -> Result<(), ZoneError> {
        let data = self.simulation.data.clone();
        let zone = self.map.server.id;
        let spawns = self.map.server.data.clone();
        let simulation = self.simulation.clone();
        let world = self.world;
        self.spawn_file_npcs(spawns.spawns.iter().enumerate().filter_map(|(index, row)| {
            let war = row.war?;
            simulation
                .wars
                .spawn_enabled(world, war, zone)
                .then(|| data.spawn(zone, index))
                .flatten()
        }))?;
        self.refresh_war_flags();
        Ok(())
    }

    pub(in crate::zone) fn war_spawns(&mut self, war: u16, spawn: bool) -> Result<(), ZoneError> {
        let data = self.simulation.data.clone();
        let zone = self.map.server.id;
        let file = self.map.server.data.clone();
        let indexes = file
            .spawns
            .iter()
            .enumerate()
            .filter(|(_, row)| row.war == Some(war))
            .map(|(index, _)| index);
        let active = |npc: &super::Npc| {
            npc.spawn_index
                .is_some_and(|index| file.spawns.get(index).is_some_and(|row| row.war == Some(war)))
        };
        if spawn {
            let existing = self
                .npcs
                .entities
                .values()
                .filter(|npc| active(npc))
                .filter_map(|npc| npc.spawn_index)
                .collect::<std::collections::BTreeSet<_>>();
            self.spawn_file_npcs(
                indexes
                    .filter(|index| !existing.contains(index))
                    .filter_map(|index| data.spawn(zone, index)),
            )?;
            self.refresh_war_flags();
            return Ok(());
        }

        let ids: Vec<_> = self
            .npcs
            .entities
            .values()
            .filter(|npc| active(npc))
            .map(|npc| npc.id)
            .collect();
        for id in ids {
            self.remove_war_npc(id);
        }
        self.refresh_war_flags();
        Ok(())
    }

    pub(in crate::zone) fn prepare_wave_spawn(
        &self,
        template: u32,
        count: u16,
    ) -> Result<Range<EntityId>, ZoneError> {
        self.simulation.data.npc(template).ok_or(ZoneError::NpcTemplate)?;
        self.population
            .allocate_entities(u32::from(count))
            .ok_or(ZoneError::EntityIds)
    }

    pub(in crate::zone) fn spawn_wave(
        &mut self,
        war: u16,
        wave: Wave,
        ids: Range<EntityId>,
    ) -> Result<(), ZoneError> {
        let data = self.simulation.data.clone();
        let definition = data.npc(wave.template).ok_or(ZoneError::NpcTemplate)?;
        for id in ids {
            let heading = placement::heading(SpawnHeading::Random, &self.npcs.rng);
            let position = self.wave_position(wave, heading);
            // A transient NPC has no file origin, so the normal death path never respawns it.
            let mut npc = Npc::new(
                id,
                definition,
                Origin::default(),
                position,
                heading,
                self.tick,
                self.hz,
            );
            npc.wave = Some(war);
            self.insert_npc(npc);
        }
        Ok(())
    }

    fn wave_position(&self, wave: Wave, heading: f32) -> [f32; 3] {
        let reference_y = self.map.server.data.start.position[1];
        for _ in 0..=8 {
            let [x, z] = placement::disc(wave.centre, wave.range, &self.npcs.rng);
            if self.simulation.data.is_npc_walkable(self.map.server.id, [x, z])
                && let Some(ground) = self.map.ground_point([x, reference_y, z])
                && self.map.correct_arrival(ground, heading) == Some(ground)
            {
                return ground;
            }
        }
        let [x, z] = wave.centre;
        let centre = [x, reference_y, z];
        self.map.ground_point(centre).unwrap_or(centre)
    }

    pub(in crate::zone) async fn despawn_waves(&mut self, war: u16) {
        let ids: Vec<_> = self
            .npcs
            .entities
            .values()
            .filter_map(|npc| (npc.wave == Some(war)).then_some(npc.id))
            .collect();
        // A wave NPC whose death waits for its removal checkpoint keeps its kill: the clearing kill's checkpoint
        // can close the war and despawn its waves before FinishWaveRemoval reaches this zone.
        for id in ids {
            self.finish_wave_removal(id).await;
        }
    }

    #[cfg(feature = "test-hooks")]
    pub(in crate::zone) fn queue_wave_despawn(&mut self, id: EntityId) -> bool {
        let Some(npc) = self.npcs.entities.get_mut(&id) else {
            return false;
        };
        let Some(war) = npc.wave else {
            return false;
        };
        if npc.state != super::State::Dead {
            npc.transition(super::State::Dead, 0, self.tick);
            self.npcs.pending_moves.remove(&id);
            self.simulation
                .wars
                .queue_wave_removal(self.world, war, self.map.server.id, id);
        }
        true
    }

    pub(in crate::zone) async fn finish_wave_removal(&mut self, id: EntityId) {
        if !super::death::finish_wave_death(id, self).await {
            self.remove_war_npc(id);
        }
    }

    fn remove_war_npc(&mut self, id: EntityId) {
        self.interrupt_all_casts(id, SkillInterruptedReason::Zone);
        super::combat::despawned(id, self);
        if let Some(npc) = self.npcs.entities.remove(&id) {
            if !self.npcs.hidden_corpse(id) {
                self.remove_interest(id, npc.position, false, EntityDespawnReason::Left);
            }
            self.war_npc_links.remove(&id);
            self.npcs.deaths.remove(&id);
            self.npcs.status_owners.remove(&id);
            self.npcs.pending_moves.remove(&id);
        }
    }
}

impl Zone {
    pub(super) fn project_war_spawn(&mut self, npc: &mut super::Npc) {
        let Some(link) = npc
            .spawn_index
            .and_then(|index| self.map.server.data.spawns.get(index))
            .and_then(|spawn| spawn.objective)
        else {
            return;
        };
        self.war_npc_links
            .retain(|id, _| self.npcs.entities.contains_key(id));
        self.war_npc_links.insert(npc.id, link);
        if let Some(nation) = self
            .simulation
            .wars
            .monument_nation(self.world, self.map.server.id, link)
        {
            npc.nation = nation;
        }
    }
}
