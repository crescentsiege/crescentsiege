//! Zone object services and saved binds (NQS-100 to NQS-103).

use std::{collections::BTreeMap, time::Duration};

use cs_formats::zone_server::{Bind, Object, ObjectService, Switch, SwitchKind};
use cs_proto::{EntityId, ObjectCode, ObjectResult, Role, ServerMessage};
use cs_storage::world::{SavedBind, VariableScope, WorldRequest, WorldResponse};
use tracing::warn;

use super::{Resident, Zone, ZoneError, npc::navigation::distance, warp};

#[derive(Default)]
pub(super) struct SwitchLink {
    open: bool,
    is_gate: bool,
    flag: Option<u32>,
}

pub(super) fn switch_links(switches: &[Switch]) -> BTreeMap<u32, SwitchLink> {
    let mut links = BTreeMap::<_, SwitchLink>::new();
    for switch in switches {
        for link in std::iter::once(switch.object).chain(switch.gate) {
            let state = links.entry(link).or_default();
            let is_gate = switch.gate == Some(link);
            // A link used in both roles takes its gate default for WAR-054.
            if is_gate || !state.is_gate {
                state.open = switch.open;
            }
            state.is_gate |= is_gate;
            // Match refresh_war_flags' file order when flags share a gate.
            if switch.kind == SwitchKind::Flag {
                state.flag = Some(switch.object);
            }
        }
    }
    links
}

#[derive(Debug)]
pub(super) struct Settings {
    pub(super) range: f32,
    pub(super) always_list: bool,
    pub(super) list_all: bool,
    pub(super) price: warp::Price,
    pub(super) warp_timeout: Duration,
}

impl Settings {
    pub(super) fn load(profile: &cs_profile::Profile) -> Self {
        Self {
            range: profile.float("object.range").unwrap_or(5.0) as f32,
            always_list: profile.bool("warp.always_list").unwrap_or(false),
            list_all: profile.bool("warp.list_all").unwrap_or(false),
            price: match profile.str("warp.price_mode") {
                Some("shown") => warp::Price::Shown,
                Some("required") => warp::Price::Required,
                _ => warp::Price::Charged,
            },
            warp_timeout: warp::timeout(profile),
        }
    }
}

impl Zone {
    pub(super) fn saved_bind(&self, id: u16, nation: u8) -> Option<&Bind> {
        self.map
            .server
            .data
            .binds
            .iter()
            .filter(|bind| bind.id == id)
            .min_by_key(|bind| {
                if bind.nation == nation {
                    0
                } else if bind.nation == 0 {
                    1
                } else {
                    2
                }
            })
    }

    pub(super) async fn save_bind(&mut self, entity: EntityId, id: u16) -> Result<SavedBind, ZoneError> {
        let player = self.residents.get(&entity).ok_or(ZoneError::Missing)?;
        if player.inventory.transfer_pending {
            return Err(ZoneError::InventoryBusy);
        }
        // ROM-004 (Q-2651): no binding in an event room.
        if self.room != 0 {
            return Err(ZoneError::Placement);
        }
        let bind = SavedBind {
            zone: self.map.server.id,
            id,
        };
        if self.saved_bind(id, player.character.nation).is_none() {
            return Err(ZoneError::Placement);
        }
        let result = match self
            .simulation
            .storage
            .world_request(WorldRequest::SaveBind(player.character.id, bind))
        {
            Ok(reply) => reply.await.map(|_| ()).map_err(|error| error.to_string()),
            Err(error) => Err(error.to_string()),
        };
        if let Err(error) = result {
            warn!(%entity, %error, "saved bind update failed");
            return Err(ZoneError::Placement);
        }
        if let Some(player) = self.residents.get_mut(&entity) {
            player.character.state.events.bind = Some((bind.zone, bind.id));
            player.publish_snapshot();
        }
        Ok(bind)
    }

    pub(super) async fn gm_event_variable(
        &mut self,
        scope: VariableScope,
        name: String,
        value: Option<i64>,
    ) -> Result<Option<i64>, String> {
        let entity = match scope {
            VariableScope::Character(character) => {
                Some(self.entity(character).map_err(|error| error.to_string())?)
            }
            VariableScope::World(_) => None,
        };
        if value.is_some()
            && entity
                .and_then(|entity| self.residents.get(&entity))
                .is_some_and(|player| player.inventory.transfer_pending)
        {
            return Err("character has a pending transaction".into());
        }
        if let Some(entity) = entity
            && super::events::is_session_var(&name)
        {
            return self.gm_session_variable(entity, name, value);
        }
        let WorldResponse::Variable(stored) = self
            .simulation
            .storage
            .world_request(WorldRequest::Variable(scope, name.clone(), value))
            .map_err(|error| error.to_string())?
            .await
            .map_err(|error| error.to_string())?
        else {
            return Err("invalid variable response".into());
        };
        if let Some(value) = value {
            match entity {
                Some(entity) => {
                    if let Some(player) = self.residents.get_mut(&entity) {
                        player.character.state.events.vars.insert(name, value);
                        player.publish_snapshot();
                    }
                }
                None => {
                    self.time
                        .event_vars
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(name, value);
                }
            }
        }
        Ok(stored)
    }

    /// GM-002 `var` with a `session.` name (specs/48 NQS-021; Q-2075): reads or writes the character's
    /// session variable (`LiveSession`), never storage, under the stored names' rules and the 256 limit.
    fn gm_session_variable(
        &mut self,
        entity: EntityId,
        name: String,
        value: Option<i64>,
    ) -> Result<Option<i64>, String> {
        if !cs_storage::world::valid_variable_name(&name) {
            return Err("invalid variable name".into());
        }
        let player = self.residents.get(&entity).ok_or("character is unavailable")?;
        let mut live = player.session.live();
        let vars = &mut live.event_session_vars;
        let Some(value) = value else {
            return Ok(vars.get(&name).copied());
        };
        if !vars.contains_key(&name) && vars.len() >= 256 {
            return Err("variable limit reached".into());
        }
        vars.insert(name, value);
        Ok(Some(value))
    }

    pub(super) fn object_in_range(&self, player: &Resident, event_id: u32) -> bool {
        self.object(event_id).is_some_and(|object| {
            distance(player.spawn.position, object.position)
                <= f64::from(object.range.unwrap_or(self.simulation.objects.range))
        })
    }

    fn object(&self, event_id: u32) -> Option<&Object> {
        self.map
            .server
            .data
            .objects
            .iter()
            .find(|object| object.event_id == event_id)
    }

    pub(super) fn npc_zone_object(&self, npc: EntityId) -> Option<u32> {
        let npc = self.npcs.entities.get(&npc)?;
        npc.zone_object_override
            .or(self.simulation.data.npc(npc.template)?.template.zone_object)
    }

    /// NQS-002 case 1 (Q-1610): the NPC's linked zone object when the zone has an `[[object]]`
    /// row for it (a `[[switch]]` link acts earlier, by WAR-052). A linked NPC without either
    /// goes on to the other cases.
    pub(super) fn npc_object_row(&self, npc: EntityId) -> Option<u32> {
        self.npc_zone_object(npc)
            .filter(|&event_id| self.object(event_id).is_some())
    }

    pub(super) fn initialize_switch_copy(&mut self, id: EntityId) {
        let Some(link) = self.npc_zone_object(id) else {
            return;
        };
        let Some(state) = self.switch_links.get(&link) else {
            return;
        };
        let open = state.flag.map_or(state.open, |flag| {
            self.simulation
                .wars
                .flag_open(self.world, self.map.server.id, flag)
        });
        if let Some(npc) = self.npcs.entities.get_mut(&id) {
            npc.open = open;
        }
        if state.is_gate {
            self.set_gate_open(link, open);
        }
    }

    pub(super) fn set_gate_open(&mut self, gate: u32, open: bool) {
        if open {
            self.closed_gates.remove(&gate);
        } else {
            self.closed_gates.insert(gate);
        }
    }

    pub(super) async fn use_object(&mut self, entity: EntityId, event_id: u32, npc: Option<EntityId>) {
        use ObjectCode as Code;
        if self.use_war_object(entity, event_id, npc) {
            return;
        }
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        let object = self.object(event_id).cloned();
        let service = object
            .as_ref()
            .map_or(cs_proto::ObjectService::None, |object| match object.service {
                ObjectService::Bind => cs_proto::ObjectService::Bind,
                ObjectService::Warp => cs_proto::ObjectService::Warp,
                ObjectService::Event => cs_proto::ObjectService::Event,
                ObjectService::Service => cs_proto::ObjectService::Service,
                ObjectService::None => cs_proto::ObjectService::None,
            });
        let code = if !player.alive() || player.inventory.trading() {
            Code::Failed
        } else if let Some(object) = object {
            if !self.object_in_range(player, event_id) {
                Code::TooFar
            } else {
                match object.service {
                    ObjectService::None => return,
                    ObjectService::Warp => {
                        if object.nation != 0 && object.nation != player.character.nation {
                            Code::Nation
                        } else if self.offer_warps(entity, warp::Source::Object(event_id)) {
                            return;
                        } else {
                            Code::Failed
                        }
                    }
                    ObjectService::Bind => {
                        if object.nation != 0 && object.nation != player.character.nation {
                            Code::Nation
                        } else if self.room != 0 {
                            // ROM-004 (Q-2651): no binding in an event room.
                            Code::NotAllowed
                        } else if let Some(id) = object.bind
                            && self.save_bind(entity, id).await.is_ok()
                        {
                            if let Some(event) = object.event {
                                self.run_event_set(entity, npc, event);
                            }
                            Code::Ok
                        } else {
                            Code::Failed
                        }
                    }
                    ObjectService::Event => {
                        if let Some(event) = object.event {
                            self.run_event_set(entity, npc, event);
                            Code::Ok
                        } else {
                            Code::Failed
                        }
                    }
                    ObjectService::Service => {
                        if let Some(service) = object.item_service
                            && self.open_object_service(entity, npc, event_id, service).is_ok()
                        {
                            Code::Ok
                        } else {
                            Code::Failed
                        }
                    }
                }
            }
        } else {
            Code::Failed
        };
        if let Some(player) = self.residents.get(&entity) {
            player.output.send(
                Role::World,
                ServerMessage::ObjectResult(ObjectResult {
                    event_id,
                    service,
                    code,
                }),
            );
        }
    }

    pub(super) fn linked_entities(&self, event_id: u32) -> impl Iterator<Item = EntityId> + '_ {
        self.npcs
            .entities
            .values()
            .filter(move |npc| npc.alive() && self.npc_zone_object(npc.id) == Some(event_id))
            .map(|npc| npc.id)
    }

    pub(super) fn use_switch(&mut self, entity: EntityId, switch: &Switch, npc: Option<EntityId>) {
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        // WAR-052 requires a living player within interaction range for every switch.
        // NQS-101 routes ObjectUse through the same interaction, including NQS-002's trade check.
        let npc = npc.or_else(|| {
            self.linked_entities(switch.object)
                .find(|&npc| self.npc_in_range(player, npc))
        });
        let lever = npc
            .filter(|&id| self.npc_in_range(player, id))
            .and_then(|id| self.npcs.entities.get(&id))
            .filter(|npc| npc.alive());
        if !player.alive() || player.inventory.trading() {
            self.refuse_war_switch(entity, switch.object);
            return;
        }
        if let Some(lever) = lever
            && switch.kind == SwitchKind::Lever
            && (lever.open || switch.nation == 0 || switch.nation == player.character.nation)
        {
            self.war_switch_state(switch, !lever.open);
            return;
        }
        if lever.is_some_and(|lever| lever.open)
            && switch.kind == SwitchKind::Flag
            && self.simulation.wars.capture_flag(
                self.world,
                self.map.server.id,
                switch.object,
                player.character.nation,
                player.character.name.clone(),
            )
        {
            return;
        }
        self.refuse_war_switch(entity, switch.object);
    }

    pub(super) fn run_event_set(&mut self, entity: EntityId, npc: Option<EntityId>, event: u32) {
        if let Some(npc) = npc {
            self.open_event_session(entity, npc);
        } else if let Some(player) = self.residents.get_mut(&entity) {
            player.close_dialogue_session(Some(cs_proto::DialogCloseReason::Closed));
            player.close_npc_window(None);
        }
        self.start_event(entity, npc, event, super::events::Trigger::Object);
    }
}

#[cfg(test)]
#[path = "objects_checks.rs"]
mod checks;
