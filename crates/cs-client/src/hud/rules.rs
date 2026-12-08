//! Shared HUD-011 relations and HUD-012 colour rules.

use cs_profile::engine::hud::{ColourRules, LevelColour, NeutralType, Relation, RelationUse};
use std::num::ParseIntError;

use crate::session::messages::EntityKind;

#[derive(Debug, Clone, Copy)]
pub struct Subject {
    pub local: bool,
    pub kind: EntityKind,
    pub nation: u8,
    pub npc_type: u8,
}

pub fn relation(
    subject: Subject,
    player_nation: u8,
    zone: u16,
    usage: RelationUse,
    neutral_nations: &[u8],
    neutral_types: &[NeutralType],
) -> Option<Relation> {
    use EntityKind::*;
    use Relation::*;
    let allied = subject.nation == player_nation;
    Some(match subject.kind {
        Player if subject.local => SelfPlayer,
        Player if allied => PlayerAlly,
        Player => PlayerEnemy,
        Npc | Monster => {
            let neutral = neutral_nations.contains(&subject.nation)
                || neutral_types.iter().any(|row| {
                    row.uses.contains(&usage)
                        && (row.zones.is_empty() || row.zones.contains(&zone))
                        && (row.nations.is_empty() || row.nations.contains(&subject.nation))
                        && row.min_type <= subject.npc_type
                });
            if neutral {
                NpcNeutral
            } else if allied {
                NpcAlly
            } else {
                NpcEnemy
            }
        }
        Item => return None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Appearance {
    pub colour: u32,
    pub hidden: bool,
    pub on_top: bool,
    pub dot: Option<u16>,
    pub border: Option<u16>,
    pub border_colour: Option<u32>,
}

pub fn appearance(
    rules: &ColourRules,
    relation: Relation,
    kind: EntityKind,
    own_nation: u8,
    mark: impl Fn(&str) -> bool,
) -> Appearance {
    rules
        .rules
        .iter()
        .filter(|row| matches(&row.when, relation, kind, own_nation, &mark))
        .fold(
            Appearance {
                colour: rules.default,
                hidden: false,
                on_top: false,
                dot: None,
                border: None,
                border_colour: None,
            },
            |_, row| Appearance {
                colour: row.colour,
                hidden: row.hidden,
                on_top: row.on_top,
                dot: row.dot,
                border: row.border,
                border_colour: row.border_colour,
            },
        )
}

pub(crate) fn matches(
    when: &str,
    relation: Relation,
    kind: EntityKind,
    own_nation: u8,
    mark: &dyn Fn(&str) -> bool,
) -> bool {
    let relation = match relation {
        Relation::SelfPlayer => "self",
        Relation::PlayerEnemy => "player_enemy",
        Relation::PlayerAlly => "player_ally",
        Relation::NpcEnemy => "npc_enemy",
        Relation::NpcAlly => "npc_ally",
        Relation::NpcNeutral => "npc_neutral",
    };
    let kind = match kind {
        EntityKind::Player => "player",
        EntityKind::Npc => "npc",
        EntityKind::Monster => "monster",
        EntityKind::Item => "item",
    };
    when.split('&').all(|term| {
        let term = term.trim();
        let (term, negate) = term
            .strip_prefix('!')
            .map_or((term, false), |term| (term.trim(), true));
        let holds = if let Some(required) = own_nation_term(term) {
            let Ok(required) = required else {
                return false;
            };
            required == own_nation
        } else if let Some(required) = term.strip_prefix("kind:") {
            kind == required
        } else {
            term == "true" || term == relation || mark(term)
        };
        !term.is_empty() && holds != negate
    })
}

pub(crate) fn own_nation_term(term: &str) -> Option<Result<u8, ParseIntError>> {
    term.strip_prefix("own_nation:").map(str::parse)
}

pub(crate) fn gm_mark(state: u32, mark: &str) -> bool {
    mark == "gm" && state & crate::session::messages::state_bits::GM != 0
}

pub fn level_colour(
    relation: Relation,
    applies_to: &[Relation],
    bands: &[LevelColour],
    player: u16,
    target: u16,
) -> Option<u32> {
    let diff = i32::from(target) - i32::from(player);
    applies_to
        .contains(&relation)
        .then(|| {
            bands
                .iter()
                .find(|band| (band.min..=band.max).contains(&diff))
                .map(|band| band.colour)
        })
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::messages::state_bits;

    #[test]
    fn hud_012_negates_each_relation_kind_and_mark() {
        let check = |when, state| {
            matches(when, Relation::PlayerAlly, EntityKind::Player, 1, &|mark| {
                gm_mark(state, mark)
            })
        };
        assert!(check(
            "player_ally & !player_enemy & kind:player & !kind:npc & !gm",
            0
        ));
        assert!(!check("player_ally & !gm", state_bits::GM));
        assert!(check("gm & !self", state_bits::GM));
        assert!(!check("gm", 0));
        assert!(check("true", 0));
        assert!(!check("!true", 0));
        assert!(!check("!", 0));
    }

    // Q-1031, HUD-012
    #[test]
    fn q1031_hud_012_own_nation_and_negation() {
        let check = |condition, nation| {
            matches(
                condition,
                Relation::PlayerEnemy,
                EntityKind::Player,
                nation,
                &|_| false,
            )
        };
        assert!(!check("own_nation:2", 1));
        assert!(check("own_nation:2", 2));
        assert!(check("player_enemy & !own_nation:2", 1));
        assert!(!check("player_enemy & !own_nation:2", 2));
        assert!(!check("!own_nation:256", 1));
    }
}
