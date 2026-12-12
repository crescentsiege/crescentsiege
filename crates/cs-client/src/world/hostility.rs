//! Client evaluation of WAR-006 (WKC-060).

use cs_formats::{
    table::{RowRef, Value},
    zone::Area,
};
use cs_profile::{
    Profile, ProfileValue,
    engine::{
        npcs::NPC_TEMPLATES,
        zone::{HOSTILITY, ZONES},
    },
};
use cs_world::{
    entities::{Entity, EntityId, EntityStore, Kind, Life, SocialClan, state},
    zone::area_codes,
};

use crate::{
    front::roles::FrontContent,
    m12::standing::{arena_group, hostility_override},
    session::{
        messages::state_bits,
        social::{ClanRelation, ClanRelationKind},
    },
};

/// Effective rules for the active zone (WKC-060).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ZoneRules {
    pub hostility: Option<u8>,
    pub trade_other_nations: bool,
    pub talk_other_nations: bool,
    pub tax_percent: u8,
    pub flags: u32,
}

impl ZoneRules {
    pub(super) fn from_zone(content: &FrontContent, zone: u16) -> Self {
        let row = content
            .tables
            .get(ZONES)
            .and_then(|table| table.get(u32::from(zone)));
        let flag = |name| matches!(row.and_then(|row| row.get(name)), Some(Value::Bool(true)));
        let hostility = if arena_stadium(&content.profile, zone) {
            content
                .profile
                .int("arena.hostility")
                .and_then(|id| u8::try_from(id).ok())
        } else {
            row.and_then(|row| match row.get("hostility") {
                Some(Value::UInt(id)) => u8::try_from(id).ok(),
                _ => None,
            })
        };
        Self {
            hostility,
            trade_other_nations: flag("trade_other_nations"),
            talk_other_nations: flag("talk_other_nations"),
            ..Self::default()
        }
    }
}

fn arena_stadium(profile: &Profile, zone: u16) -> bool {
    profile
        .list("arena.stadium_zones")
        .is_some_and(|zones| zones.contains(&ProfileValue::Int(i64::from(zone))))
}

#[derive(Clone, Copy)]
pub(crate) struct Hostility<'a> {
    content: &'a FrontContent,
    areas: &'a [Area],
    zone: ZoneRules,
    arena_default: bool,
    relations: &'a [ClanRelation],
}

impl<'a> Hostility<'a> {
    pub fn new(content: &'a FrontContent, zone_id: u16, zone: ZoneRules, areas: &'a [Area]) -> Self {
        // The built-in stadium row has no table ID to send in ZoneRules.
        let arena_default = zone.hostility.is_none()
            && content.profile.int("arena.hostility").is_none()
            && arena_stadium(&content.profile, zone_id);
        Self {
            content,
            areas,
            zone,
            arena_default,
            relations: &[],
        }
    }

    pub fn with_relations(mut self, relations: &'a [ClanRelation]) -> Self {
        self.relations = relations;
        self
    }

    pub fn zone_rules(&self) -> ZoneRules {
        self.zone
    }

    pub fn hostile(&self, store: &EntityStore, target: &Entity, party: &[EntityId]) -> bool {
        let Some(player) = store.own_entity() else {
            return false;
        };
        player.life == Life::Alive
            && target.life == Life::Alive
            && self.hostile_between(player, target, Some(player), party)
    }

    pub(super) fn hostile_between(
        &self,
        player: &Entity,
        target: &Entity,
        own: Option<&Entity>,
        party: &[EntityId],
    ) -> bool {
        if player.id == target.id
            || (player.state | target.state) & state::GM != 0
            || !target.kind.is_character()
        {
            return false;
        }
        let is_own = own.is_some_and(|entity| entity.id == player.id);
        let other_side_of_own_party =
            |entity: &Entity| own.is_some_and(|own| own.id == entity.id) || party.contains(&entity.id);
        let (player_in_viewer_party, target_in_viewer_party) =
            (other_side_of_own_party(player), other_side_of_own_party(target));
        let not_party = if player_in_viewer_party || target_in_viewer_party {
            player_in_viewer_party != target_in_viewer_party
        } else {
            // Remote state can establish separate parties if either is ungrouped or both lead a party.
            player.state & target.state & state_bits::IN_PARTY == 0
                || player.state & target.state & state_bits::PARTY_LEADER != 0
        };
        let opponents = || {
            if target.kind != Kind::Player {
                return false;
            }
            let own_clan = own.and_then(clan);
            clan(player).zip(clan(target)).is_some_and(|(from, to)| {
                if own_clan.is_some_and(|own| own.id == from.id) {
                    clan_opponents(from, to, self.relations)
                } else {
                    own_clan.is_some_and(|own| own.id == to.id) && clan_opponents(to, from, self.relations)
                }
            })
        };

        let npc_template = match target.kind {
            Kind::Npc | Kind::Monster => self
                .content
                .tables
                .get(NPC_TEMPLATES)
                .and_then(|table| table.get(target.template)),
            _ => None,
        };
        if npc_template.and_then(|row| row.get("attackable")) == Some(Value::Bool(false)) {
            return false;
        }
        // WAR-106 (Q-1025): a hostility override the server computed for this player replaces the area and zone rows.
        if is_own && let Some(hostile) = hostility_override(target) {
            return hostile;
        }

        let position = |entity: &Entity| {
            let point = entity.motion.displayed.position;
            [point.x, point.z]
        };
        if let Some(table) = self.content.tables.get("hostility_areas")
            && let Some((code, row)) = area_codes(self.areas, position(player))
                .find_map(|code| Some((code, table.get(u32::from(code))?)))
        {
            if area_codes(self.areas, position(target)).any(|other| other == code) {
                // Q-1749: the assigned type, else the template's.
                if npc_template.is_some()
                    && crate::hud::plate_npc_type(target, &self.content.tables).is_some_and(|kind| {
                        contains(row, "friendly_npc_types", &Value::UInt(u64::from(kind)))
                    })
                {
                    return false;
                }
                return by_policy(player, target, not_party, row);
            }
            if choice(row, "outside") == Some("never") {
                return false;
            }
        }

        let Some(id) = self.zone.hostility else {
            return opponents()
                || match target.kind {
                    Kind::Player => self.arena_default && arena_opponents(player, target),
                    Kind::Npc | Kind::Monster => player.nation != target.nation,
                    Kind::Item => false,
                };
        };
        self.content
            .tables
            .get(HOSTILITY)
            .and_then(|table| table.get(u32::from(id)))
            .is_some_and(|row| {
                (row.get("opponent") != Some(Value::Bool(false)) && opponents())
                    || by_policy(player, target, not_party, row)
            })
    }
}

fn arena_opponents(player: &Entity, target: &Entity) -> bool {
    arena_group(player)
        .zip(arena_group(target))
        .is_some_and(|(own, other)| own != other)
}

fn choice<'a>(row: RowRef<'a>, name: &str) -> Option<&'a str> {
    match row.get(name) {
        Some(Value::Enum { name, .. }) => Some(name),
        _ => None,
    }
}

fn contains(row: RowRef<'_>, name: &str, value: &Value<'_>) -> bool {
    matches!(row.get(name), Some(Value::List(values)) if values.contains(value))
}

fn clan(entity: &Entity) -> Option<&SocialClan> {
    entity.social.as_ref()?.clan.as_ref().filter(|clan| clan.id != 0)
}

fn clan_relation(own: u32, other: u32, relations: &[ClanRelation]) -> Option<ClanRelationKind> {
    if own == other {
        return None;
    }
    relations
        .iter()
        .find(|relation| relation.clan == other)
        .map(|relation| relation.kind)
}

fn clan_opponents(own: &SocialClan, other: &SocialClan, relations: &[ClanRelation]) -> bool {
    matches!(
        clan_relation(own.id, other.id, relations),
        Some(ClanRelationKind::War | ClanRelationKind::Battle)
    )
}

fn by_policy(player: &Entity, target: &Entity, not_party: bool, row: RowRef<'_>) -> bool {
    let other_nation = || {
        player.nation != target.nation
            && !contains(row, "neutral_nations", &Value::UInt(u64::from(target.nation)))
    };
    let not_clan = || clan(player).is_none_or(|own| clan(target).is_none_or(|other| other.id != own.id));
    match target.kind {
        Kind::Player => match choice(row, "players") {
            Some("other_nation") => other_nation(),
            Some("all") => true,
            Some("not_clan") => not_clan(),
            Some("not_alliance") => clan(player)
                .filter(|own| own.alliance != 0)
                .map_or_else(not_clan, |own| {
                    clan(target).is_none_or(|other| other.alliance != own.alliance)
                }),
            Some("not_party") => not_party,
            Some("not_team") => arena_opponents(player, target),
            _ => false,
        },
        Kind::Npc | Kind::Monster => match choice(row, "npcs") {
            Some("other_nation") => other_nation(),
            Some("nation_zero") => (player.nation == 0) != (target.nation == 0),
            Some("not_nation_npc") => target.nation == 0,
            Some("all") => true,
            _ => false,
        },
        Kind::Item => false,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use cs_formats::table::{NoResolver, RowInput, Table, TableBuilder};
    use cs_profile::engine::{engine_tables, profile_schema};

    use super::{super::entities::WorldEntities, *};
    use crate::session::messages::{EntityKind, ServerMessage, SocialTag, SpawnPlayer, Standing};

    fn spawn(id: u32, state: u32, standing: Option<Standing>) -> ServerMessage {
        ServerMessage::EntitySpawn {
            id,
            kind: EntityKind::Player,
            template: 0,
            name: format!("Player {id}"),
            position: [0.0; 3],
            heading: 0.0,
            nation: 1,
            level: 1,
            hp_pct: 100,
            state,
            appearance: vec![],
            equipment: vec![],
            zone_object: None,
            form: None,
            player: Some(SpawnPlayer { race: 1, class: 1 }),
            wear: None,
            social: Some(SocialTag {
                clan: None,
                mark: 0,
                room: None,
            }),
            standing,
            companion: None,
            reach_radius: None,
            arrival: None,
            npc_type: None,
        }
    }

    #[test]
    fn war_006_not_team_requires_two_different_match_groups() {
        let tables = engine_tables().unwrap();
        let schema = tables.get(HOSTILITY).unwrap();
        let mut rows = TableBuilder::new(schema);
        assert!(rows.push_row(RowInput::new(()).with("id", 0u32).with("players", "not_team")));
        let table = Table::from_bytes_expecting(rows.finish(&NoResolver).unwrap().bytes(), schema).unwrap();
        let row = table.get(0).unwrap();

        let profile = Profile::defaults(&profile_schema().unwrap(), &tables);
        let content = FrontContent::empty(profile).unwrap();
        let mut world = WorldEntities::new(&content.profile, 14);
        let group_zero = Some(Standing {
            title: 0,
            flags: 0b010,
        });
        let group_one = Some(Standing {
            title: 0,
            flags: 0b111,
        });
        let outside = Some(Standing {
            title: 0,
            flags: 0b101,
        });
        for (own, target, hostile) in [
            (group_zero, group_zero, false),
            (group_one, group_one, false),
            (group_zero, group_one, true),
            (group_one, group_zero, true),
            (group_zero, outside, false),
            (outside, group_zero, false),
            (None, group_one, false),
            (group_one, None, false),
            (None, outside, false),
        ] {
            world.observe(&spawn(1, 0, own), &content, 0.0);
            world.observe(&spawn(2, 0, target), &content, 0.0);
            let player = world.store.get(1).unwrap();
            let other = world.store.get(2).unwrap();
            assert_eq!(
                by_policy(player, other, true, row),
                hostile,
                "{own:?}, {target:?}"
            );
        }
    }

    #[test]
    fn t_ent_052_remote_party_hostility_uses_available_state() {
        let tables = engine_tables().unwrap();
        let schema = tables.get(HOSTILITY).unwrap();
        let mut rows = TableBuilder::new(schema);
        assert!(rows.push_row(RowInput::new(()).with("id", 1u32).with("players", "not_party")));
        let table = Table::from_bytes_expecting(rows.finish(&NoResolver).unwrap().bytes(), schema).unwrap();
        let profile = Profile::defaults(&profile_schema().unwrap(), &tables);
        let mut content = FrontContent::empty(profile).unwrap();
        content.tables.insert(HOSTILITY.to_owned(), table);
        let mut world = WorldEntities::new(&content.profile, 14);
        let hostility = Hostility::new(
            &content,
            1,
            ZoneRules {
                hostility: Some(1),
                ..ZoneRules::default()
            },
            &[],
        );
        let grouped = state_bits::IN_PARTY;
        let leader = grouped | state_bits::PARTY_LEADER;
        for (left, right, roster, hostile) in [
            (0, 0, &[][..], true),
            (0, grouped, &[], true),
            (leader, leader, &[], true),
            (grouped, leader, &[], false),
            (grouped, grouped, &[1], true),
            (grouped, grouped, &[1, 2], false),
        ] {
            world.observe(&spawn(1, left, None), &content, 0.0);
            world.observe(&spawn(2, right, None), &content, 0.0);
            let source = world.store.get(1).unwrap();
            let target = world.store.get(2).unwrap();
            assert_eq!(hostility.hostile_between(source, target, None, roster), hostile);
        }
    }
}
