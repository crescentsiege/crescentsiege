//! Character sound intents. The world scene delivers these to cs-audio's mixer.

use cs_formats::character::clips::EventKind;

use super::{
    Entity, EntityId, Life,
    strike::{Attack, Outcome},
};
use crate::items::outfit::OutfitSounds;

#[derive(Debug, Clone, Copy)]
pub struct Actor {
    pub id: EntityId,
    pub position: [f32; 3],
    pub slots: OutfitSounds,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Idle,
    Moving,
    Attack,
    Dying,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrikeReaction {
    Struck,
    Armour,
}

#[derive(Debug, Clone, Copy)]
pub enum Event {
    Clip {
        actor: Actor,
        action: Action,
        event: EventKind,
    },
    Strike {
        attacker: Option<Actor>,
        target: Actor,
        player: bool,
        reaction: Option<StrikeReaction>,
    },
}

impl Entity {
    /// ENT-120: an entity drawn only through its zone object plays no character sounds.
    pub fn can_sound(&self) -> bool {
        self.kind.is_character()
            && !self.unseen_enemy()
            && !self.drawn_through_object()
            && matches!(self.life, Life::Alive | Life::Doomed | Life::Dying)
    }

    pub fn sound_actor(&self) -> Actor {
        Actor {
            id: self.id,
            position: self.motion.displayed.position.to_array(),
            slots: self.sounds,
        }
    }
}

pub(super) fn queue_clip(events: &mut Vec<Event>, entity: &Entity, action: Action, event: EventKind) {
    if matches!(event, EventKind::Sound0 | EventKind::Sound1) && action != Action::Other {
        events.push(Event::Clip {
            actor: entity.sound_actor(),
            action,
            event,
        });
    }
}

pub(super) fn queue_strike(
    events: &mut Vec<Event>,
    attack: Attack,
    attacker: Option<&Entity>,
    target: &Entity,
    own: Option<EntityId>,
    blow_only: bool,
) {
    if target.can_sound() {
        events.push(Event::Strike {
            attacker: attacker
                .filter(|entity| entity.can_sound())
                .map(Entity::sound_actor),
            target: target.sound_actor(),
            player: own == Some(attack.attacker),
            reaction: (!blow_only).then_some(if attack.result == Outcome::Block {
                StrikeReaction::Armour
            } else {
                StrikeReaction::Struck
            }),
        });
    }
}
