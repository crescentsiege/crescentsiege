//! One notification per confirmed zone death.

use cs_proto::EntityId;
use cs_storage::{CharId, ZoneId};

use super::{
    Zone,
    entity::EntityRef,
    rules::{EntityView, ExperienceInput},
};

#[derive(Debug)]
pub(super) struct KillEvent {
    pub zone: ZoneId,
    pub tick: u64,
    pub position: [f32; 3],
    pub victim: Victim,
    pub killer: Option<Killer>,
    /// The owner of the damage, even when it has no entity in this zone.
    pub last_striker: Option<CharId>,
    /// Source view retained by a skill or status for use after departure.
    pub striker_view: Option<EntityView>,
    pub damage_list: Vec<(CharId, u64)>,
    pub cause: KillCause,
    pub duel: bool,
    pub experience_input: Option<ExperienceInput>,
}

#[derive(Debug)]
#[allow(
    dead_code,
    reason = "complete victim facts are part of the M12 listener contract"
)]
pub(super) enum Victim {
    Npc {
        entity: EntityId,
        template: u32,
        nation: u8,
    },
    Player {
        entity: EntityId,
        character: CharId,
        nation: u8,
    },
}

#[derive(Debug)]
#[allow(
    dead_code,
    reason = "complete killer facts are part of the M12 listener contract"
)]
pub(super) enum Killer {
    Player {
        entity: EntityId,
        character: CharId,
        nation: u8,
        party: Option<u32>,
        position: [f32; 3],
    },
    Npc {
        entity: EntityId,
        template: u32,
    },
}

#[derive(Debug, Clone, Copy)]
#[allow(
    dead_code,
    reason = "the M12 listener consumes the cause and its identifying fields"
)]
pub(super) enum KillCause {
    Strike,
    Skill { skill: u32 },
    OverTime { status: u16 },
    Gm,
    Other,
}

/// Listeners run in death order within the tick that processed the death,
/// before the next tick's deaths. They receive a read-only event and may queue
/// zone actions. They must never re-enter death processing.
const KILL_LISTENERS: &[fn(&mut Zone, &KillEvent)] = &[
    Zone::quest_kill_event,
    Zone::war_kill_event,
    Zone::room_kill_event,
];

impl Zone {
    pub(super) fn record_last_striker(&mut self, target: EntityId, striker: Option<CharId>, lost: u32) {
        if lost == 0 {
            return;
        }
        if let Some(player) = self.residents.get_mut(&target) {
            player.last_striker = striker;
        } else if let Some(npc) = self.npcs.entities.get_mut(&target) {
            npc.last_striker = striker;
        }
    }

    pub(super) fn capture_kill(
        &mut self,
        victim: EntityId,
        killer: Option<EntityId>,
        cause: KillCause,
    ) -> Option<KillEvent> {
        let last_striker = if let Some(player) = self.residents.get_mut(&victim) {
            player.last_striker.take()
        } else {
            self.npcs.entities.get_mut(&victim)?.last_striker.take()
        };
        let entity = self.entity_ref(victim)?;
        let position = entity.position();
        let (victim, damage_list) = match entity {
            EntityRef::Player(player) => (
                Victim::Player {
                    entity: victim,
                    character: player.character.id,
                    nation: player.character.nation,
                },
                Vec::new(),
            ),
            EntityRef::Npc(npc) => (
                Victim::Npc {
                    entity: victim,
                    template: npc.template,
                    nation: npc.nation,
                },
                npc.damage_order
                    .iter()
                    .filter_map(|id| Some((*id, *npc.damage.get(id)?)))
                    .collect(),
            ),
        };
        let killer = killer.map(|id| self.companion_owner(id).unwrap_or(id));
        let killer = killer.and_then(|id| match self.entity_ref(id)? {
            EntityRef::Player(player) => Some(Killer::Player {
                entity: id,
                character: player.character.id,
                nation: player.character.nation,
                party: self
                    .simulation
                    .parties(self.world)
                    .and_then(|parties| parties.party_id(player.character.id)),
                position: player.spawn.position,
            }),
            EntityRef::Npc(npc) => Some(Killer::Npc {
                entity: id,
                template: npc.template,
            }),
        });
        Some(KillEvent {
            zone: self.map.server.id,
            tick: self.tick,
            position,
            victim,
            killer,
            last_striker: match cause {
                KillCause::Strike | KillCause::Skill { .. } | KillCause::OverTime { .. } => last_striker,
                KillCause::Gm | KillCause::Other => None,
            },
            striker_view: None,
            damage_list,
            cause,
            duel: false,
            experience_input: None,
        })
    }

    // Persisted periodic effects retain the source's character id between sessions.
    pub(super) async fn stored_striker_view(&mut self, id: CharId) -> Option<EntityView> {
        let simulation = &self.simulation;
        let mut character = simulation.storage.load_character(id).ok()?.await.ok()??;
        if character.world != self.world || character.deleted_at.is_some() {
            return None;
        }
        let session = simulation.session_by_character(self.world, id);
        if let Some(session) = &session {
            character.state = session.state.borrow().clone();
        }
        let entity = session.as_ref().map_or(0, |session| session.entity);
        let gm = session
            .as_ref()
            .map_or(cs_storage::GmLevel::Player, |session| session.gm_level());
        let projection = simulation.stats.view(&character, entity).await.ok()?;
        let view = super::rules::player_view(
            &character,
            &projection.spawn,
            &projection.rule_stats,
            gm,
            "standing",
        );
        EntityView::from_value(simulation.wars.decorate_rule_value(
            self.world,
            character.state.zone,
            view.value(),
        ))
    }

    pub(super) fn publish_kill(&mut self, event: KillEvent) {
        tracing::trace!(zone = event.zone, tick = event.tick, ?event.victim, ?event.killer, ?event.last_striker, ?event.cause, "zone kill");
        for listener in KILL_LISTENERS {
            listener(self, &event);
        }
    }
}
