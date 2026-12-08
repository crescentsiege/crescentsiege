//! Speech balloons and spawn-based NPC shout timers (HUD-085 to HUD-087).

use std::collections::BTreeMap;

use cs_formats::table::{Table, Value as Column};
use cs_profile::{
    Profile,
    engine::hud::{self, ChatRoute, HudSettings, TextStyle, TextStyleRole},
};
use cs_render::hud::world_text::Line as WorldLine;
use cs_world::entities::{Entity, Kind, Life};

use super::{Line, WorldTextContext, chat::Chat, plates};
use crate::session::messages::EntityId;

#[derive(Debug)]
struct Balloon {
    generation: u64,
    line: Line,
    expires: f64,
}

#[derive(Debug)]
pub(super) struct Balloons {
    active: BTreeMap<u32, Balloon>,
    shouts: BTreeMap<(u32, u64), f64>,
    style: TextStyle,
    width: f32,
    range: f32,
    per_byte: f64,
    interval: f64,
}

impl Balloons {
    pub(super) fn new(profile: &Profile, settings: &HudSettings) -> Self {
        Self {
            active: BTreeMap::new(),
            shouts: BTreeMap::new(),
            style: TextStyleRole::Balloon.style(profile),
            width: settings.balloon_width,
            range: settings.balloon_range,
            per_byte: f64::from(settings.balloon_per_byte),
            interval: f64::from(settings.npc_shout_interval),
        }
    }

    pub(super) fn clear(&mut self) {
        self.active.clear();
        self.shouts.clear();
    }

    pub(super) fn line(&self, entity: &Entity, now: f64) -> Option<WorldLine> {
        let balloon = self.active.get(&entity.id)?;
        (balloon.generation == entity.generation && now < balloon.expires).then(|| WorldLine {
            text: balloon.line.text.clone(),
            style: self.style.clone(),
            colour: balloon.line.colour,
            wrap: Some(self.width),
        })
    }

    pub(super) fn receive(&mut self, frame: WorldTextContext<'_>, id: EntityId, line: &Line) {
        if let (Some(own), Some(speaker)) = (frame.entities.own_entity(), frame.entities.get(id)) {
            self.replace(own, speaker, line, frame.now);
        }
    }

    pub(super) fn advance(
        &mut self,
        frame: WorldTextContext<'_>,
        tables: &BTreeMap<String, Table>,
        chat: &mut Chat,
    ) -> Vec<(ChatRoute, Line)> {
        self.active.retain(|&id, balloon| {
            frame.now < balloon.expires
                && frame.entities.get(id).is_some_and(|entity| {
                    entity.generation == balloon.generation
                        && plates::eligible(entity, false)
                        && !entity.hidden_enemy()
                })
        });
        self.shouts.retain(|&(id, generation), _| {
            frame
                .entities
                .get(id)
                .is_some_and(|entity| entity.generation == generation && entity.life == Life::Alive)
        });
        let due: Vec<_> = self
            .shouts
            .iter()
            .filter_map(|(&(id, _), &deadline)| (frame.now >= deadline).then_some(id))
            .collect();
        due.into_iter()
            .filter_map(|id| self.shout(frame, tables, chat, id))
            .collect()
    }

    pub(super) fn shout(
        &mut self,
        frame: WorldTextContext<'_>,
        tables: &BTreeMap<String, Table>,
        chat: &mut Chat,
        id: u32,
    ) -> Option<(ChatRoute, Line)> {
        let own = frame.entities.own_entity()?;
        let entity = frame.entities.get(id)?;
        if !matches!(entity.kind, Kind::Npc | Kind::Monster) || entity.life != Life::Alive {
            return None;
        }
        let Some(Column::Text(value)) = plates::npc_type(entity, tables)
            .and_then(|npc_type| tables.get(hud::NPC_SHOUTS)?.get(u32::from(npc_type)))
            .and_then(|row| row.get("text"))
        else {
            return None;
        };
        let key = (id, entity.generation);
        let deadline = self.shouts.get(&key).copied().unwrap_or(frame.now);
        if frame.now < deadline {
            return None;
        }
        let interval = self.interval;
        let next = deadline
            + ((frame.now - deadline) / interval)
                .floor()
                .mul_add(interval, interval);
        self.shouts.insert(key, next);

        let (route, line, balloon) = chat.npc_shout(
            frame.text,
            &frame
                .text
                .entity_name(entity, tables.get(cs_profile::engine::npcs::NPC_TEMPLATES)),
            frame.text.format(value, &[]),
        )?;
        self.replace(own, entity, &balloon, frame.now);
        Some((route, line))
    }

    fn replace(&mut self, own: &Entity, speaker: &Entity, line: &Line, now: f64) {
        if plates::eligible(speaker, false)
            && !speaker.hidden_enemy()
            && plates::position(own).distance(plates::position(speaker)) <= self.range
        {
            self.active.insert(
                speaker.id,
                Balloon {
                    generation: speaker.generation,
                    line: line.clone(),
                    expires: now + line.text.len() as f64 * self.per_byte,
                },
            );
        }
    }
}
