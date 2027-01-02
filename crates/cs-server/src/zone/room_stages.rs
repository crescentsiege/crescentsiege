//! ROM-024 (Q-2659, Q-2672): an event room's stages, run by the room's zone. A stage is due when the first of its
//! `after` (seconds of play), `cleared` (no living NPC of those templates) and `team_kills` (NPCs killed by a team's
//! players since the room's start, by last strike) holds; it then opens or closes a zone object, makes the spawn rows
//! whose `marks.stage` is its `spawn` appear, sets the `open` bit of the living NPCs whose row's `marks.stage` is its
//! `opens` (a bridge is lowered, ENT-084, ZON-105), and replaces a team's respawn point (ROM-022). Each stage fires
//! once per room; rows a stage's `spawn` names wait for it, the others are there from the start.

use std::collections::{BTreeMap, BTreeSet};

use cs_storage::CharId;
use tracing::{debug, warn};

use super::Zone;
use crate::event_rooms::events::{Definition, Stage, StageRespawn};

/// The spawn row mark that names a row's stage.
const STAGE_MARK: &str = "stage";

/// A room's progress through its stages.
#[derive(Debug, Default)]
pub(super) struct RoomStages {
    /// The stages (by index) that have fired.
    fired: BTreeSet<usize>,
    /// NPCs killed by each team's players (by seat nation) since the start of play, by last strike.
    team_kills: BTreeMap<u8, u32>,
    /// Each team's respawn point from its latest stage's `respawn` (ROM-022).
    respawns: BTreeMap<u8, StageRespawn>,
    /// The NPC templates that have been in this room (Q-2696): a stage's `cleared` needs one of its own to have been.
    seen: BTreeSet<u32>,
}

impl Zone {
    /// The event this room plays, with whether it scores now (play started, no result).
    fn room_play(&self) -> Option<(Definition, Option<tokio::time::Instant>, bool)> {
        if self.room == 0 {
            return None;
        }
        let rooms = self.simulation.rooms(self.world)?;
        let (event, started, scoring) = {
            let signups = rooms.signups();
            let play = signups.plays.get(&self.key())?;
            (play.event, play.started, play.scoring())
        };
        Some((rooms.definition(event)?.clone(), started, scoring))
    }

    /// ROM-024: the `marks.stage` values a stage's `spawn` names, over the events of this zone: those rows wait in a
    /// room until their stage fires.
    pub(super) fn held_stage_marks(&self) -> BTreeSet<i32> {
        let zone = self.map.server.id;
        self.simulation
            .rooms(self.world)
            .map(|rooms| {
                rooms
                    .definitions()
                    .values()
                    .filter(|definition| definition.zone == zone)
                    .flat_map(|definition| definition.stages.iter().filter_map(|stage| stage.spawn))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Whether a spawn row waits for a stage in a room (ROM-024).
    pub(super) fn held_by_stage(spawn: &cs_formats::zone_server::Spawn, held: &BTreeSet<i32>) -> bool {
        spawn
            .marks
            .get(STAGE_MARK)
            .is_some_and(|mark| held.contains(mark))
    }

    /// ROM-024 (Q-2696): an NPC of `template` has been in this room.
    pub(super) fn saw_stage_template(&mut self, template: u32) {
        if self.room != 0 {
            self.room_stages.seen.insert(template);
        }
    }

    /// ROM-024 `team_kills`: an NPC of this room killed during play by `striker`, a player seated here.
    pub(super) fn count_stage_kill(&mut self, striker: CharId) {
        let Some((definition, _, true)) = self.room_play() else {
            return;
        };
        let Some(seat) = self
            .simulation
            .rooms(self.world)
            .and_then(|rooms| rooms.seat(striker))
            .filter(|seat| seat.key == self.key() && seat.event == definition.id)
        else {
            return;
        };
        let kills = self.room_stages.team_kills.entry(seat.nation).or_default();
        *kills = kills.saturating_add(1);
    }

    /// ROM-030 `cleared`: whether a stage of the room's event has yet to fire.
    pub(super) fn stages_left(&self) -> bool {
        self.room_play()
            .is_some_and(|(definition, _, _)| definition.stages.len() > self.room_stages.fired.len())
    }

    /// ROM-022: the respawn point of `nation`'s team from its latest stage, within its `spread`.
    pub(super) fn stage_respawn(&self, nation: u8) -> Option<[f32; 3]> {
        let respawn = self.room_stages.respawns.get(&nation)?;
        let [x, y, z] = respawn.position;
        if respawn.spread <= 0.0 {
            return Some([x, y, z]);
        }
        let angle = self.npcs.rng.real() * std::f64::consts::TAU;
        let distance = f64::from(respawn.spread) * self.npcs.rng.real().sqrt();
        let at = [
            x + (distance * angle.cos()) as f32,
            y,
            z + (distance * angle.sin()) as f32,
        ];
        Some(if self.map.contains(at) { at } else { [x, y, z] })
    }

    /// ROM-024: fires each stage of the room's event that has become due, in order, while the room plays.
    pub(super) fn tick_room_stages(&mut self) {
        let Some((definition, Some(started), true)) = self.room_play() else {
            return;
        };
        let played = self.simulation.wars.instant().saturating_duration_since(started);
        let living: Vec<u32> = self
            .npcs
            .entities
            .values()
            .filter(|npc| npc.alive() && self.companion_owner(npc.id).is_none())
            .map(|npc| npc.template)
            .collect();
        self.room_stages.seen.extend(living);
        for (index, stage) in definition.stages.iter().enumerate() {
            if self.room_stages.fired.contains(&index) || !self.stage_due(stage, played) {
                continue;
            }
            self.room_stages.fired.insert(index);
            debug!(room = %self.key(), event = definition.id, stage = index, "event room stage fired");
            self.fire_stage(stage);
        }
    }

    fn stage_due(&self, stage: &Stage, played: std::time::Duration) -> bool {
        let after = stage.after.is_some_and(|after| played >= after);
        // Q-2696: not before one of its templates has been in this room, so a wave a later stage brings can't count.
        let cleared = stage
            .cleared
            .iter()
            .any(|template| self.room_stages.seen.contains(template))
            && !self.npcs.entities.values().any(|npc| {
                npc.alive() && stage.cleared.contains(&npc.template) && self.companion_owner(npc.id).is_none()
            });
        let team_kills = stage.team_kills.is_some_and(|(nation, count)| {
            self.room_stages.team_kills.get(&nation).copied().unwrap_or(0) >= count
        });
        after || cleared || team_kills
    }

    fn fire_stage(&mut self, stage: &Stage) {
        if let Some(object) = stage.object {
            let mut linked: Vec<_> = self.linked_entities(object).collect();
            linked.sort_unstable();
            linked.dedup();
            self.set_gate_open(object, stage.open);
            for id in linked {
                self.set_npc_open(id, stage.open);
            }
        }
        if let Some(mark) = stage.spawn {
            let data = self.simulation.data.clone();
            let rows = data
                .spawns_in(self.map.server.id, self.room)
                .filter(|resolved| resolved.spawn.marks.get(STAGE_MARK) == Some(&mark));
            if let Err(error) = self.spawn_file_npcs(rows, false) {
                warn!(room = %self.key(), mark, %error, "a stage's spawn rows could not appear");
            }
        }
        if let Some(mark) = stage.opens {
            let data = self.simulation.data.clone();
            let zone = self.map.server.id;
            let marked: Vec<_> = self
                .npcs
                .entities
                .values()
                .filter(|npc| npc.alive())
                .filter(|npc| {
                    npc.spawn_index
                        .and_then(|index| data.spawn(zone, index))
                        .is_some_and(|resolved| resolved.spawn.marks.get(STAGE_MARK) == Some(&mark))
                })
                .map(|npc| npc.id)
                .collect();
            for id in marked {
                self.set_npc_open(id, true);
            }
        }
        if let Some(respawn) = stage.respawn {
            self.room_stages.respawns.insert(respawn.nation, respawn);
        }
    }

    fn set_npc_open(&mut self, id: cs_proto::EntityId, open: bool) {
        if let Some(npc) = self.npcs.entities.get_mut(&id) {
            npc.open = open;
            let position = npc.position;
            self.publish_state_at(id, position);
        }
    }
}
