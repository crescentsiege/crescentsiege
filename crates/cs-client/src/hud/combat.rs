//! Combat information and floating numbers (HUD-090 to HUD-095).

use std::collections::BTreeSet;

use cs_formats::{strings::format::Value, table::Table};
use cs_profile::{
    Profile,
    engine::hud::{
        self, DamageLines, FloatingColours, FloatingMode, HudSettings, HudString, TextStyle, TextStyleRole,
    },
};
use cs_render::hud::world_text::{Label, Line as WorldLine};
use cs_world::{
    effects::events::FloatingNumbers,
    entities::{Entity, EntityStore},
    movement::Vec3,
};

use super::{Event, Line, Text, plates::position};
use crate::session::messages::{AttackOutcome, ServerMessage};

enum NumberKind {
    Healed = 0,
    Taken = 1,
    Dealt = 2,
}

#[derive(Debug)]
struct Number {
    amount: u32,
    colour: u32,
    subject: u32,
    generation: u64,
    start: f64,
}

#[derive(Debug)]
pub(super) struct Combat {
    digits: FloatingNumbers,
    style: TextStyle,
    colours: FloatingColours,
    numbers: Vec<Number>,
    enabled: bool,
    stopped: BTreeSet<u32>,
}

impl Combat {
    pub(super) fn new(profile: &Profile) -> Self {
        let digits = FloatingNumbers::from_profile(profile);
        Self {
            enabled: digits.default_enabled,
            digits,
            style: TextStyleRole::Floating.style(profile),
            colours: hud::floating_colours(profile),
            numbers: Vec::new(),
            stopped: BTreeSet::new(),
        }
    }

    pub(super) fn enabled(&mut self, enabled: bool, events: &mut Vec<Event>) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        if !enabled {
            self.clear();
            events.retain(|event| {
                !matches!(event, Event::Effect(request)
                if matches!(request.motion, cs_world::effects::motion::Motion::Float { .. }))
            });
        }
    }

    pub(super) fn clear(&mut self) {
        self.numbers.clear();
    }

    pub(super) fn advance(&mut self, settings: &HudSettings, entities: &EntityStore, now: f64) {
        self.numbers.retain(|number| {
            now - number.start < f64::from(settings.floating_life) && number.subject(entities).is_some()
        });
    }

    pub(super) fn take_stopped(&mut self) -> BTreeSet<u32> {
        std::mem::take(&mut self.stopped)
    }

    fn stop_subject(&mut self, id: u32, events: &mut Vec<Event>) {
        self.stopped.insert(id);
        self.numbers.retain(|number| number.subject != id);
        events.retain(|event| {
            !matches!(event, Event::Effect(request)
                if matches!(request.motion, cs_world::effects::motion::Motion::Float { .. })
                    && request.destination.entity() == Some(id))
        });
    }

    pub(super) fn observe(
        &mut self,
        frame: CombatFrame<'_>,
        message: &ServerMessage,
        events: &mut Vec<Event>,
    ) -> Option<(HudString, Line)> {
        let own = frame.entities.own_entity()?;
        match message {
            ServerMessage::EntitySpawn { id, .. } if *id != own.id => self.stop_subject(*id, events),
            ServerMessage::EntityDespawn { id, .. } => self.stop_subject(*id, events),
            ServerMessage::EntityState { id, .. }
                if frame.entities.get(*id).is_some_and(Entity::hidden_enemy) =>
            {
                self.stop_subject(*id, events);
            }
            _ => {}
        }
        match message {
            ServerMessage::AttackResult {
                attacker,
                target,
                result,
                damage,
                ..
            } => {
                let target_entity = frame.entities.get(*target);
                let by_own = *attacker == own.id;
                if *result == AttackOutcome::Miss {
                    return by_own.then(|| {
                        (
                            HudString::Missed,
                            Line {
                                text: frame.text.hud(
                                    HudString::Missed,
                                    &[(
                                        "name",
                                        Value::Text(
                                            target_entity
                                                .map(|entity| frame.text.entity_name(entity, frame.npcs))
                                                .as_deref()
                                                .unwrap_or_default(),
                                        ),
                                    )],
                                ),
                                colour: 0xffffffff,
                            },
                        )
                    });
                }
                if *target == own.id {
                    self.number(&frame, own, *damage, NumberKind::Taken, events);
                } else if by_own && let Some(entity) = target_entity {
                    self.number(&frame, entity, *damage, NumberKind::Dealt, events);
                }
                (by_own
                    && frame.settings.combat_damage_lines == DamageLines::AttackResult
                    && (*result != AttackOutcome::Block || *damage > 0))
                    .then(|| {
                        (
                            HudString::TargetDamaged,
                            Line {
                                text: frame.text.hud(
                                    HudString::TargetDamaged,
                                    &[
                                        (
                                            "name",
                                            Value::Text(
                                                target_entity
                                                    .map(|entity| frame.text.entity_name(entity, frame.npcs))
                                                    .as_deref()
                                                    .unwrap_or_default(),
                                            ),
                                        ),
                                        ("amount", Value::UInt(u64::from(*damage))),
                                    ],
                                ),
                                colour: frame.settings.target_damaged_colour,
                            },
                        )
                    })
            }
            ServerMessage::SelfStats { hp, .. } => {
                self.number(
                    &frame,
                    own,
                    hp.saturating_sub(frame.previous_hp),
                    NumberKind::Healed,
                    events,
                );
                None
            }
            _ => None,
        }
    }

    fn number(
        &mut self,
        frame: &CombatFrame<'_>,
        entity: &Entity,
        amount: u32,
        kind: NumberKind,
        events: &mut Vec<Event>,
    ) {
        if !self.enabled || amount == 0 || amount > frame.settings.floating_max || !subject_visible(entity) {
            return;
        }
        match frame.settings.floating_mode {
            FloatingMode::Effects => {
                events.extend(
                    self.digits
                        .requests(true, kind as u32, amount, entity.id)
                        .into_iter()
                        .map(Event::Effect),
                );
            }
            FloatingMode::Text => {
                let colour = match kind {
                    NumberKind::Healed => self.colours.healed,
                    NumberKind::Taken => self.colours.taken,
                    NumberKind::Dealt => self.colours.dealt,
                };
                self.numbers.push(Number {
                    amount,
                    colour,
                    subject: entity.id,
                    generation: entity.generation,
                    start: frame.now,
                });
            }
        }
    }

    pub(super) fn labels<'a>(
        &'a self,
        settings: &'a HudSettings,
        entities: &'a EntityStore,
        now: f64,
    ) -> impl Iterator<Item = Label> + 'a {
        self.numbers.iter().filter_map(move |number| {
            let subject = number.subject(entities)?;
            let position = position(subject);
            let age = (now - number.start).max(0.0);
            let remaining = f64::from(settings.floating_life) - age;
            if remaining <= 0.0 {
                return None;
            }
            let opacity = if settings.floating_fade > 0.0 {
                (remaining / f64::from(settings.floating_fade)).min(1.0)
            } else {
                1.0
            };
            let [alpha, r, g, b] = number.colour.to_be_bytes();
            Some(Label {
                entity: subject.id,
                position,
                anchor: position
                    + Vec3::Y * (subject.traits.height + (age * f64::from(settings.floating_rise)) as f32),
                gap: 0.0,
                name_symbols: Vec::new(),
                name_decoration: None,
                lines: vec![WorldLine {
                    text: number.amount.to_string(),
                    colour: u32::from_be_bytes([(opacity * f64::from(alpha)).round() as u8, r, g, b]),
                    style: self.style.clone(),
                    wrap: None,
                }],
            })
        })
    }
}

impl Number {
    fn subject<'a>(&self, entities: &'a EntityStore) -> Option<&'a Entity> {
        entities
            .get(self.subject)
            .filter(|entity| entity.generation == self.generation && subject_visible(entity))
    }
}

pub(crate) fn subject_visible(entity: &Entity) -> bool {
    !entity.despawned() && !entity.hidden_enemy()
}

pub(super) struct CombatFrame<'a> {
    pub entities: &'a EntityStore,
    pub text: Text<'a>,
    pub npcs: Option<&'a Table>,
    pub settings: &'a HudSettings,
    pub previous_hp: u32,
    pub now: f64,
}
