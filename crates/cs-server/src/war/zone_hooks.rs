//! War admission at the zone actor's shared placement and respawn entry points.

use cs_proto::{EntityDespawnReason, EntityId, EntitySpawn, ServerMessage, entity_state_bits::PROTECTED};
use cs_script::Value;
use cs_storage::Character;

use super::rules::{CharacterRuleInput, PlayerRuleStats};
use super::{Placement, Resident, Zone, ZoneError, ZoneHandle};

impl ZoneHandle {
    pub(crate) async fn refresh_siege_standings(&self, war: u16, clear: bool) -> Result<(), ZoneError> {
        self.request(|reply| super::Command::SiegeStandings(war, clear, reply))
            .await
    }
}

impl Zone {
    pub(super) fn siege_standing_on_spawn(
        &self,
        entity: EntityId,
        viewer: &Character,
    ) -> Option<ServerMessage> {
        let link = self.war_npc_links.get(&entity)?;
        let opposed = self.simulation.wars.castle_monument_opposed(
            viewer,
            self.map.server.id,
            *link,
            self.simulation.clans(self.world),
        )?;
        Some(crate::war::monument_standing(entity, Some(opposed)))
    }

    pub(super) fn refresh_siege_standings(&self, war: u16, clear: bool) {
        let wars = &self.simulation.wars;
        let Some((zone, link)) = wars.castle_monument_location(war) else {
            return;
        };
        if zone != self.map.server.id {
            return;
        }
        let monuments: Vec<_> = self
            .war_npc_links
            .iter()
            .filter_map(|(&id, &objective)| {
                (objective == link && self.npcs.entities.contains_key(&id)).then_some(id)
            })
            .collect();
        if !monuments.is_empty() {
            wars.broadcast_siege_standings(&self.simulation, self.world, war, &monuments, clear);
        }
    }

    pub(super) fn set_report_flag(&mut self, id: cs_storage::CharId, value: bool) -> bool {
        let Ok(player) = self.resident_mut(id) else {
            return false;
        };
        let standing = &mut player.character.state.standing;
        if (standing.standing_flags & 1 != 0) == value {
            return true;
        }
        standing.standing_flags = (standing.standing_flags & !1) | u8::from(value);
        player.publish_snapshot();
        self.refresh_war_standing(id);
        true
    }

    pub(super) fn refresh_war_standing(&mut self, id: cs_storage::CharId) {
        let wars = self.simulation.wars.clone();
        let zone = self.map.server.id;
        let Ok(player) = self.resident_mut(id) else {
            return;
        };
        let entity = player.spawn.id;
        let standing = wars.player_standing(&player.character, zone);
        player.spawn.standing = Some(standing.clone());
        let message = crate::war::standing_message(entity, standing);
        player.output.send(cs_proto::Role::World, message.clone());
        self.send_entity_update(entity, &self.neighbours(entity), &message);
    }

    pub(super) fn protect_war_teleport(&mut self, entity: EntityId) {
        let duration = self
            .simulation
            .wars
            .arrival_protection(self.world, self.map.server.id);
        let Some(until) = super::respawn::protected_until(self.protection_clock(), duration) else {
            return;
        };
        let Some(player) = self.residents.get_mut(&entity).filter(|player| player.alive()) else {
            return;
        };
        player.protected_until = player.protected_until.max(Some(until));
        if player.spawn.state & PROTECTED == 0 {
            player.spawn.state |= PROTECTED;
            let position = player.spawn.position;
            self.publish_state_at(entity, position);
        }
    }

    pub(super) fn war_rules_message(
        &self,
        provider: &dyn super::rules_provider::ZoneRulesProvider,
        player: &super::rules_provider::PlayerView,
        view: impl FnOnce() -> Value,
    ) -> ServerMessage {
        let zone = self.map.server.id;
        let mut message = super::rules_provider::message(provider, zone, player);
        // ROM-010: in an event room the event's row replaces the zone's own, as strikes and casts use it.
        if let ServerMessage::ZoneRules(rules) = &mut message
            && let Some(row) = self.room_hostility()
        {
            rules.hostility = self.simulation.wars.room_hostility(self.world, zone, row);
        }
        if let ServerMessage::ZoneRules(rules) = &mut message
            && self.rules.is_scripted("zone_flags")
        {
            let flags = self
                .rules
                .call_override("zone_flags", &[view(), Value::Int(i64::from(zone))])
                .and_then(|value| value.as_int())
                .and_then(|flags| u16::try_from(flags).ok())
                .unwrap_or_default();
            rules.flags = u32::from(flags) << 16;
        }
        message
    }

    pub(super) fn war_flags_view(
        &self,
        character: &Character,
        spawn: &EntitySpawn,
        stats: &PlayerRuleStats,
    ) -> Value {
        let view = CharacterRuleInput::live(
            character,
            &stats.base,
            spawn.form,
            spawn.state,
            stats.equipment.clone(),
            stats.inventory_profile.as_deref(),
        )
        .for_player_rule(stats)
        .into_value();
        self.simulation.wars.character_rule_view(character, view)
    }

    /// A zone change the war rules admit (WAR-020); `entry`, the caller's, says whether it pays
    /// the castle entry fee: a walked-into warp area does, a return to town, a skill's landing
    /// and a replay's arrival do not (WAR-103, Q-2410).
    pub(super) async fn transfer_with_war_admission(
        &mut self,
        entity: EntityId,
        destination: Placement,
        reply: Option<super::PlacementReply>,
        entry: super::ZoneEntry,
    ) -> Result<(), ZoneError> {
        let player = self.residents.get(&entity).ok_or(ZoneError::Missing)?;
        let place = self.war_reserve(player, destination.zone).map_err(|refusal| {
            refusal.send(&player.output);
            ZoneError::WarEntry
        })?;
        self.transfer_admitted(
            entity,
            destination,
            EntityDespawnReason::Zone,
            entry,
            reply,
            place,
        )
        .await
    }

    pub(super) async fn finish_event_placements(&mut self) {
        self.finish_queued_warps().await;
        for (entity, destination, place) in std::mem::take(&mut self.event_placements) {
            if let Err(error) = self.place_from_event(entity, destination, place).await {
                tracing::warn!(entity, %error, "committed event placement became unavailable");
            }
        }
    }

    pub(super) async fn place_from_event(
        &mut self,
        entity: EntityId,
        destination: Placement,
        place: Option<std::sync::Arc<crate::war::Place>>,
    ) -> Result<(), ZoneError> {
        if !self.residents.get(&entity).is_some_and(|player| !player.frozen) {
            return Err(ZoneError::Missing);
        }
        if self.target_key(&destination) == self.key() {
            return self
                .place_arrival(entity, destination, None, super::ZoneEntry::Free)
                .await;
        }
        if !self
            .simulation
            .zone_at(self.world, self.target_key(&destination))
            .is_some_and(|zone| zone.available())
        {
            return Err(ZoneError::Placement);
        }
        // WAR-103 (Q-2410): a script's placement is no warp and pays no fee.
        self.transfer_admitted(
            entity,
            destination,
            EntityDespawnReason::Zone,
            super::ZoneEntry::Free,
            None,
            place,
        )
        .await
    }

    pub(super) fn war_traveller(&self, player: &Resident) -> crate::war::Traveller<'_> {
        crate::war::Traveller {
            clans: self.simulation.clans(self.world),
            ..crate::war::Traveller::of(&player.character, player.session.gm_level())
        }
    }

    pub(super) fn war_reserve(
        &self,
        player: &Resident,
        zone: cs_storage::ZoneId,
    ) -> Result<Option<std::sync::Arc<crate::war::Place>>, crate::war::EntryRefusal> {
        self.simulation.wars.reserve_entry(
            self.world,
            self.war_traveller(player),
            zone,
            &self.simulation.world_sessions(self.world),
        )
    }

    pub(super) fn war_respawn_destination(&self, player: &Resident) -> Option<(Placement, ZoneHandle, bool)> {
        let wars = &self.simulation.wars;
        if wars.battle_protects_dead(self.world, player.character.id)
            || wars.duel_protects_dead(self.world, player.character.id)
            || wars.arena_protects_dead(self.world, player.character.id)
        {
            return None;
        }
        if let Some(detain) = wars.detention(self.world, player.character.id) {
            return Some((detain, self.simulation.zone(self.world, detain.zone)?, true));
        }
        let traveler = self.war_traveller(player);
        let original = self.respawn_destination(player);
        if wars.releases_to_home(self.world, traveler, traveler.from)
            || original
                .as_ref()
                .is_some_and(|(point, _)| wars.releases_to_home(self.world, traveler, point.zone))
        {
            let home = wars.home(self.world, traveler.nation, traveler.from, &self.maps)?;
            return Some((home, self.simulation.zone(self.world, home.zone)?, true));
        }
        original.map(|(point, host)| (point, host, false))
    }
}

impl ZoneHandle {
    pub(crate) async fn arena_standing(&self, id: cs_storage::CharId) {
        let _ = self
            .request(|reply| super::Command::ArenaStanding(id, reply))
            .await;
    }

    pub(crate) async fn finish_duel(&self, id: cs_storage::CharId, origin: Placement) -> bool {
        self.request(|reply| super::Command::FinishDuel(id, origin, reply))
            .await
            .unwrap_or(false)
    }

    pub(crate) async fn report_flag(&self, id: cs_storage::CharId, value: bool) -> bool {
        self.request(|reply| super::Command::ReportFlag(id, value, reply))
            .await
            .unwrap_or(false)
    }
}

#[path = "kills.rs"]
mod kills;

pub(super) use kills::{HeldWarAward, award_offline};

impl Zone {
    pub(in crate::zone) fn interact_war_switch(&mut self, player: EntityId, target: EntityId) -> bool {
        self.npc_zone_object(target)
            .is_some_and(|link| self.use_war_object(player, link, Some(target)))
    }

    pub(in crate::zone) fn use_war_object(
        &mut self,
        player: EntityId,
        link: u32,
        target: Option<EntityId>,
    ) -> bool {
        let switches = &self.map.server.data.switches;
        if let Some(switch) = switches.iter().find(|switch| switch.object == link).cloned() {
            self.use_switch(player, &switch, target);
        } else if let Some(switch) = switches.iter().find(|switch| switch.gate == Some(link)) {
            self.refuse_war_switch(player, switch.object);
        } else {
            return false;
        }
        true
    }

    pub(in crate::zone) fn refuse_war_switch(&self, entity: EntityId, event_id: u32) {
        if let Some(player) = self.residents.get(&entity) {
            player.output.send(
                cs_proto::Role::World,
                ServerMessage::ObjectResult(cs_proto::ObjectResult {
                    event_id,
                    service: cs_proto::ObjectService::Switch,
                    code: cs_proto::ObjectCode::NotAllowed,
                }),
            );
        }
    }

    pub(in crate::zone) fn war_switch_state(&mut self, switch: &cs_formats::zone_server::Switch, open: bool) {
        let mut linked: Vec<_> = self.linked_entities(switch.object).collect();
        if let Some(gate) = switch.gate {
            linked.extend(self.linked_entities(gate));
            self.set_gate_open(gate, open);
        }
        linked.sort_unstable();
        linked.dedup();
        for id in linked {
            if let Some(npc) = self.npcs.entities.get_mut(&id) {
                npc.open = open;
                let position = npc.position;
                self.publish_state_at(id, position);
            }
        }
    }

    pub(in crate::zone) fn refresh_war_flags(&mut self) {
        use cs_formats::zone_server::SwitchKind;
        let map = self.map.clone();
        for switch in map
            .server
            .data
            .switches
            .iter()
            .filter(|switch| switch.kind == SwitchKind::Flag)
        {
            let open = self
                .simulation
                .wars
                .flag_open(self.world, map.server.id, switch.object);
            self.war_switch_state(switch, open);
        }
    }
}

impl Zone {
    pub(in crate::zone) fn apply_closed_flag(&mut self, link: u32) {
        if let Some(switch) = self
            .map
            .server
            .data
            .switches
            .iter()
            .find(|switch| switch.object == link)
            .cloned()
        {
            self.war_switch_state(&switch, false);
        }
    }
}

impl ZoneHandle {
    pub(crate) async fn war_flag_closed(&self, link: u32) -> Result<(), ZoneError> {
        self.request(|reply| super::Command::WarFlagClosed(link, reply))
            .await
    }
}

impl Zone {
    pub(in crate::zone) fn open_war_board(&mut self, entity: EntityId, npc: EntityId) {
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        let message = self
            .simulation
            .wars
            .board(self.world, player.character.nation, npc);
        self.set_npc_window(entity, npc, super::inventory::windows::Window::War, 0, message);
    }
}
