use cs_formats::zone_server::Warp;
use cs_proto::EntityId;
use cs_script::Value;

use crate::{
    data::skills::{SkillEffect, SkillWarp},
    zone::{Placement, Resident, Zone, npc::combat, npc::placement::disc, respawn::with_view_field, warp},
};

use super::flight::Flight;

impl Zone {
    pub(super) fn skill_warp_destination(
        &self,
        flight: &Flight,
        target: EntityId,
        effect: &SkillEffect<'_>,
    ) -> Option<Placement> {
        let player = self
            .residents
            .get(&target)
            .filter(|player| player.alive() && !player.frozen && !player.inventory.transfer_pending)?;
        let destination = match effect.warp {
            SkillWarp::Home => self.skill_home(player)?,
            SkillWarp::ToCaster | SkillWarp::ToCasterAnyZone => {
                let placement = self.skill_summon_destination(flight)?;
                if effect.warp == SkillWarp::ToCaster && self.target_key(&placement) != self.key() {
                    return None;
                }
                placement
            }
            SkillWarp::Jump => {
                let [x, _, z] = player.spawn.position;
                (0..8).find_map(|_| {
                    let [x, z] = disc([x, z], effect.jump_radius, &self.npcs.rng);
                    let point = self.map.ground_point([x, f32::MIN, z])?;
                    let heading = player.spawn.heading;
                    (self
                        .map
                        .walkable(point, point, self.simulation.movement.height, false)
                        == Some(true)
                        && self.map.correct_arrival(point, heading) == Some(point))
                    .then_some(Placement {
                        room: None,
                        zone: self.map.server.id,
                        position: point,
                        heading,
                    })
                })?
            }
        };
        // ROM-023: a return skill out of a playing room is refused; ROM-004 (Q-2651): it does not enter room 0 of
        // an event zone.
        if self.leaving_refused(player.character.id, &destination) || self.room_zero_closed(&destination) {
            return None;
        }
        let map = self.maps.get(&destination.zone)?;
        let position = map.correct_arrival(destination.position, destination.heading)?;
        let entry = Warp {
            id: 0,
            group: 0,
            trigger: None,
            name: None,
            notice: None,
            price: 0,
            to_zone: destination.zone,
            to_position: position,
            to_heading: Some(destination.heading),
            spread: 0.0,
            nations: Vec::new(),
            min_level: 0,
        };
        (self
            .simulation
            .zone_at(self.world, self.target_key(&destination))
            .is_some_and(|host| host.available())
            && warp::allowed(self, target, &entry, false))
        .then_some(Placement {
            position,
            ..destination
        })
    }

    fn skill_summon_destination(&self, flight: &Flight) -> Option<Placement> {
        if let Some(caster) = self.entity_ref(flight.cast.caster) {
            return Some(Placement {
                room: None,
                zone: self.map.server.id,
                position: caster.position(),
                heading: caster.spawn().heading,
            });
        }
        let session = flight.session.as_ref()?;
        // ROM-001: the caster's own room.
        let key = session.resident_key()?;
        let zone = key.zone;
        let state = session.state.borrow();
        (state.zone == zone).then_some(Placement {
            room: Some(key.room),
            zone,
            position: state.position,
            heading: state.heading,
        })
    }

    fn skill_home(&self, player: &Resident) -> Option<Placement> {
        let scripted = self
            .rules
            .is_scripted("warp_home")
            .then(|| {
                let character = combat::view(self, player.spawn.id)?.value();
                let character = with_view_field(character, "home", self.home_view(player));
                let result = self
                    .rules
                    .call_override("warp_home", &[character, Value::Rng(self.npcs.rng.clone())])?;
                let point = result.field("point")?;
                let coord = |name| Some(point.field(name)?.as_real()? as f32);
                let destination = Placement {
                    room: None,
                    zone: u16::try_from(result.field("zone")?.as_int()?).ok()?,
                    // An x/z home centre has no surface height until arrival is checked.
                    position: [coord("x")?, coord("y").unwrap_or(f32::MIN), coord("z")?],
                    heading: player.spawn.heading,
                };
                Some(destination)
            })
            .flatten();
        if let Some(destination) = scripted {
            return self.checked_arrival(destination).map(|(point, _)| point);
        }
        self.default_home(player).map(|(point, _)| point)
    }
}
