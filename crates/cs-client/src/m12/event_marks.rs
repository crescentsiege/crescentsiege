//! Replacement sets for event effects and the player mark (WKC-065).

use std::collections::BTreeMap;

use cs_world::entities::{EntityStore, Kind, Life};

use crate::session::messages::ServerMessage;

#[derive(Default)]
pub(crate) struct Marks {
    npcs: BTreeMap<u32, u64>,
    player: Option<u32>,
    revision: u64,
}

impl Marks {
    pub fn observe(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::EventMarks { npcs, player, .. } => {
                self.revision = self.revision.wrapping_add(1);
                let previous = std::mem::take(&mut self.npcs);
                self.npcs = npcs
                    .iter()
                    .map(|&id| (id, previous.get(&id).copied().unwrap_or(self.revision)))
                    .collect();
                self.player = *player;
            }
            ServerMessage::ZoneChange { .. } => {
                self.npcs.clear();
                self.player = None;
            }
            _ => {}
        }
    }

    pub fn player(&self) -> Option<u32> {
        self.player
    }

    pub fn present<'a>(&'a self, store: &'a EntityStore) -> impl Iterator<Item = (u32, (u64, u64))> + 'a {
        self.npcs.iter().filter_map(|(&id, &revision)| {
            let entity = store.get(id)?;
            (entity.kind == Kind::Npc && entity.life != Life::Removing)
                .then_some((id, (revision, entity.generation)))
        })
    }
}

/// One presentation effect per mark and entity generation, including completed effects.
#[derive(Debug, Default)]
pub(crate) struct MarkerEffects(BTreeMap<u32, ((u64, u64), u64)>);

impl MarkerEffects {
    pub(crate) fn advance(
        &mut self,
        marks: &Marks,
        store: Option<&EntityStore>,
        profile: &cs_profile::Profile,
        entities: &mut cs_engine::scene::entities::EntityScene,
        assets: &mut cs_engine::assets::Assets,
        effects: &mut cs_engine::scene::WorldEffects,
    ) -> cs_engine::assets::Result<()> {
        let marker = profile.int("wkc.event.marker").unwrap_or(0) as u32;
        let mut desired = std::collections::BTreeMap::new();
        if marker != 0
            && let Some(store) = store
        {
            for (id, key) in marks.present(store) {
                if let Some(entity) = store.get(id) {
                    let position = entities
                        .joint_world_position(id, 0)
                        .unwrap_or(entity.motion.displayed.position);
                    desired.insert(id, (key, position));
                }
            }
        }
        self.sync(desired, |update| {
            match update {
                MarkerUpdate::Start(position) => {
                    if let Some(asset) = effects.load_point_effect(assets, marker)? {
                        return effects.place_point_effect(&asset, position).map(Some);
                    }
                }
                MarkerUpdate::Move(serial, position) => {
                    effects.move_point_effect(serial, Some(position));
                }
                MarkerUpdate::Stop(serial) => effects.stop_point_effect(serial),
            }
            Ok(None)
        })
    }

    pub fn sync(
        &mut self,
        desired: BTreeMap<u32, ((u64, u64), cs_world::movement::Vec3)>,
        mut update: impl FnMut(MarkerUpdate) -> cs_engine::assets::Result<Option<u64>>,
    ) -> cs_engine::assets::Result<()> {
        self.0.retain(|id, (key, serial)| {
            if let Some((expected, position)) = desired.get(id)
                && expected == key
            {
                let _ = update(MarkerUpdate::Move(*serial, *position));
                true
            } else {
                let _ = update(MarkerUpdate::Stop(*serial));
                false
            }
        });
        for (id, (key, position)) in desired {
            if let std::collections::btree_map::Entry::Vacant(entry) = self.0.entry(id)
                && let Some(serial) = update(MarkerUpdate::Start(position))?
            {
                entry.insert((key, serial));
            }
        }
        Ok(())
    }
}

pub(crate) enum MarkerUpdate {
    Start(cs_world::movement::Vec3),
    Move(u64, cs_world::movement::Vec3),
    Stop(u64),
}

#[cfg(test)]
mod tests {
    use super::*;
    use cs_world::movement::Vec3;

    #[test]
    fn t_wkc_07_repeated_marker_starts_once_and_clear_stops_it() {
        let mut active = MarkerEffects::default();
        let mut calls = Vec::new();
        let mut update = |update| {
            calls.push(match update {
                MarkerUpdate::Start(_) => "start",
                MarkerUpdate::Move(77, _) => "move",
                MarkerUpdate::Stop(77) => "stop",
                _ => unreachable!(),
            });
            Ok(Some(77))
        };
        let marked = || BTreeMap::from([(10, ((1, 2), Vec3::Y))]);
        active.sync(marked(), &mut update).unwrap();
        active.sync(marked(), &mut update).unwrap();
        active.sync(BTreeMap::new(), &mut update).unwrap();
        active.sync(BTreeMap::new(), &mut update).unwrap();
        assert_eq!(calls, ["start", "move", "stop"]);
    }
}
