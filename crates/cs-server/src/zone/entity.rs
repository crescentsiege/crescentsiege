use cs_proto::{EntityId, EntitySpawn, entity_state_bits::DEAD};
use cs_storage::GmLevel;

use super::{Resident, Zone, npc::Npc};

/// Current and maximum vitals shared by players and NPCs.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Vitals {
    pub(crate) hp: u32,
    pub(crate) hp_max: u32,
    pub(crate) mp: u32,
    pub(crate) mp_max: u32,
}

impl Vitals {
    pub(crate) fn hp_percent(self) -> u8 {
        (u64::from(self.hp.min(self.hp_max)) * 100 / u64::from(self.hp_max.max(1))) as u8
    }

    pub(super) fn gain(&mut self, hp: u32, mp: u32) {
        self.hp = self.hp.saturating_add(hp).min(self.hp_max).max(self.hp);
        self.mp = self.mp.saturating_add(mp).min(self.mp_max);
    }
}

/// A read-only entity lookup across the world's shared ID space.
pub(super) enum EntityRef<'a> {
    Player(&'a Resident),
    Npc(&'a Npc),
}

/// GM-002 (Q-376). Invisibility hides the GM from level-0 viewers.
pub(super) fn visible_to(invisible: bool, viewer: GmLevel) -> bool {
    !invisible || viewer > GmLevel::Player
}

impl EntityRef<'_> {
    pub(super) fn alive(&self) -> bool {
        match self {
            Self::Player(player) => player.alive(),
            Self::Npc(npc) => npc.alive(),
        }
    }

    pub(super) fn vitals(&self) -> Vitals {
        match self {
            Self::Player(player) => player.vitals(),
            Self::Npc(npc) => npc.vitals,
        }
    }
    pub(super) fn invisible(&self) -> bool {
        matches!(self, Self::Player(player) if player.invisible)
    }

    pub(super) fn visible_to(&self, viewer: GmLevel) -> bool {
        visible_to(self.invisible(), viewer)
    }

    pub(super) fn position(&self) -> [f32; 3] {
        match self {
            Self::Player(player) => player.spawn.position,
            Self::Npc(npc) => npc.position,
        }
    }

    pub(super) fn spawn(&self) -> EntitySpawn {
        match self {
            Self::Player(player) => player.spawn.clone(),
            Self::Npc(npc) => npc.spawn(),
        }
    }
}

impl Resident {
    pub(super) fn alive(&self) -> bool {
        self.character.state.hp != 0 && self.spawn.state & DEAD == 0
    }

    /// NQS-061 step 5 and the pickup party view's `busy` (ISV-053, Q-1440, Q-1441): a trade open
    /// (specs/46), a stall that is not none or a browse session (specs/4D).
    pub(in crate::zone) fn party_busy(&self) -> bool {
        self.inventory.trading() || self.inventory.stall.is_some() || self.browsing.is_some()
    }

    pub(super) fn vitals(&self) -> Vitals {
        Vitals {
            hp: self.character.state.hp,
            hp_max: self.rule_stats.hp_max,
            mp: self.character.state.mp.min(self.rule_stats.mp_max),
            mp_max: self.rule_stats.mp_max,
        }
    }
}

impl Zone {
    pub(super) fn entity_ref(&self, id: EntityId) -> Option<EntityRef<'_>> {
        self.residents
            .get(&id)
            .map(EntityRef::Player)
            .or_else(|| self.npcs.entities.get(&id).map(EntityRef::Npc))
    }
}
