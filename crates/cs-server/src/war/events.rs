//! Joining, gathering, and marking participants in event wars (WAR-080).

use cs_proto::{EntityId, EventMarks, ServerMessage};
use cs_script::Value;
use cs_storage::WarPhase;

use super::{
    Clock, Context, Wars, World,
    data::{Definition, Kind},
    state::war_view,
};

impl Wars {
    pub(super) async fn gather(
        ctx: &Context<'_>,
        world: &World,
        clock: &mut Clock,
        war: &Definition,
        step: bool,
    ) {
        let Some(zone) = war.zones.first().copied() else {
            return;
        };
        let Some(map) = ctx.maps.get(&zone) else {
            return;
        };
        let start = &map.server.data.start;
        let mut pending = clock.pending_gather.remove(&war.id).unwrap_or_default();
        let joined = world.state().joined.get(&war.id).cloned().unwrap_or_default();
        if step {
            pending.extend(joined);
        }
        for id in pending {
            let Some(player) = ctx.simulation.session_by_character(ctx.world, id) else {
                continue;
            };
            if !player.online()
                || player.state.borrow().hp == 0
                || !world
                    .state()
                    .joined
                    .get(&war.id)
                    .is_some_and(|joined| joined.contains(&id))
            {
                continue;
            }
            let destination = crate::zone::Placement {
                zone,
                position: start.position,
                heading: start.heading,
            };
            if player.summon_after_loading(destination) {
                continue;
            }
            if let Some(host) = player
                .resident_zone()
                .and_then(|zone| ctx.simulation.zone(ctx.world, zone))
                && let Err(error) = host.place(id, zone, start.position, start.heading).await
                && !player.summon_after_loading(destination)
            {
                if matches!(error, crate::zone::ZoneError::InventoryBusy) {
                    clock.pending_gather.entry(war.id).or_default().insert(id);
                } else {
                    tracing::warn!(war = war.id, character = %id, %error, "event gather placement failed");
                }
            }
        }
    }

    pub(super) async fn refresh_event_marks(
        &self,
        ctx: &Context<'_>,
        world: &World,
        war: &Definition,
    ) -> bool {
        let (war, view) = {
            let state = world.state();
            let Some(instance) = state.instance(war.id).filter(|row| row.state == WarPhase::Open) else {
                return false;
            };
            let war = self.active_definition(war, instance);
            (war, war_view(war.id, Some(instance), self.wall_time()))
        };
        let result = self.call_rule("event_marks", &[view]).await;
        let entity = |value: &Value| EntityId::try_from(value.as_int()?).ok().filter(|id| *id != 0);
        let npcs = match result.as_ref().and_then(|value| value.field("npcs")) {
            Some(Value::List(ids)) => ids.iter().filter_map(entity).take(4).collect(),
            _ => Vec::new(),
        };
        let player = result.and_then(|value| entity(&value.field("player")?));
        let marks = EventMarks {
            war: war.id,
            npcs,
            player,
        };
        world.state().event_marks.insert(war.id, marks.clone());
        self.broadcast(ctx, ServerMessage::EventMarks(marks), |player| {
            war.zones.contains(&player.state.borrow().zone)
        });
        true
    }

    pub(super) fn clear_event_marks(&self, ctx: &Context<'_>, world: &World, war: &Definition) {
        if world.state().event_marks.remove(&war.id).is_some() {
            self.broadcast(ctx, empty_marks(war.id), |player| {
                war.zones.contains(&player.state.borrow().zone)
            });
        }
    }

    pub(crate) async fn gm_event_marks(&self, ctx: &Context<'_>, id: u16) -> Result<(), &'static str> {
        let world = self.worlds.get(&ctx.world).ok_or("not_found")?;
        let war = self.data.definitions.get(&id).ok_or("not_found")?;
        if war.kind != Kind::Event {
            return Err("not_allowed");
        }
        let _actor = world.actor.lock().await;
        self.refresh_event_marks(ctx, world, war)
            .await
            .then_some(())
            .ok_or("not_open")
    }
}

pub(super) fn empty_marks(war: u16) -> ServerMessage {
    ServerMessage::EventMarks(EventMarks {
        war,
        npcs: Vec::new(),
        player: None,
    })
}
