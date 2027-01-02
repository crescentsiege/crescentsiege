//! WAR-006 hostility and the effective WAR-023 zone rules.

use cs_formats::table::{RowRef, Value};
use cs_storage::{GmLevel, WorldId, ZoneId};

use super::Wars;

use crate::clans::api::ClanRelation;
use crate::rules_provider::{PlayerView, ZoneRulesProvider, ZoneRulesValues};
use crate::zone::areas::ZoneAreas;

impl ZoneRulesProvider for Wars {
    fn rules(&self, zone: ZoneId, player: &PlayerView) -> ZoneRulesValues {
        self.zone_rules(player.world, zone)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Fighter {
    pub id: cs_proto::EntityId,
    pub nation: u8,
    pub gm: GmLevel,
    pub alive: bool,
    pub position: [f32; 3],
}

#[derive(Clone, Copy)]
enum Target {
    Player {
        same_party: bool,
        clan: ClanRelation,
        arena_opponents: bool,
    },
    Npc {
        attackable: bool,
        kind: u8,
    },
}

impl Wars {
    pub(crate) fn entity_view(&self, world: WorldId, zone: ZoneId, view: cs_script::View) -> cs_script::View {
        use cs_script::{Value, View};
        let player = view.get("kind").and_then(Value::as_str) == Some("player");
        let nation = view
            .get("nation")
            .and_then(Value::as_int)
            .and_then(|value| u8::try_from(value).ok());
        let home = self.data.zones.get(&zone).map_or(0, |row| row.home);
        let (war, wars) = self
            .worlds
            .get(&world)
            .map_or((Value::Nil, Value::int_map([])), |world| {
                let state = world.state();
                let phase = |row: Option<&cs_storage::WarInstance>| {
                    Value::enum_name(match row.map(|row| row.state) {
                        Some(cs_storage::WarPhase::Open) => "open",
                        Some(cs_storage::WarPhase::Closing) => "closing",
                        _ => "closed",
                    })
                };
                let war = state
                    .wars
                    .instances
                    .iter()
                    .find(|instance| {
                        instance.state != cs_storage::WarPhase::Closed
                            && self.data.definitions.get(&instance.war).is_some_and(|war| {
                                self.active_definition(war, instance).zones.contains(&zone)
                            })
                    })
                    .map_or(Value::Nil, |row| {
                        super::state::war_view(row.war, Some(row), self.wall_time())
                    });
                let wars = Value::int_map(self.data.definitions.keys().map(|&id| {
                    (
                        i64::from(id),
                        Value::record([
                            ("state", phase(state.instance(id))),
                            (
                                "last_winner",
                                state
                                    .wars
                                    .last_winners
                                    .get(&id)
                                    .copied()
                                    .flatten()
                                    .map_or(Value::Nil, |nation| Value::Int(nation.into())),
                            ),
                        ]),
                    )
                }));
                (war, wars)
            });
        let id = view.get("character_id").and_then(super::points::character_id);
        let commander = player
            && id.is_some_and(|id| {
                self.commander_in(world, id, |phase| phase != cs_storage::WarPhase::Closed)
            });
        let is_ruler = id
            .zip(nation)
            .is_some_and(|(id, nation)| self.ruler(world, nation) == Some(id));
        let title = is_ruler.then(|| ("title", Value::Int(self.data.rulers.title.into())));
        let nation_events = nation.map_or(Value::Nil, |nation| self.active_events(world, nation));
        let home_fields = player.then_some([
            ("commander", Value::Bool(commander)),
            ("is_ruler", Value::Bool(is_ruler)),
            ("in_own_home", Value::Bool(home != 0 && nation == Some(home))),
            (
                "in_enemy_home",
                Value::Bool(home != 0 && nation.is_some_and(|nation| nation != home)),
            ),
        ]);
        View::new(
            view.fields()
                .filter(|(name, _)| !is_ruler || *name != "title")
                .map(|(name, value)| (name, value.clone()))
                .chain(title)
                .chain(home_fields.into_iter().flatten())
                .chain([("war", war), ("wars", wars), ("nation_events", nation_events)]),
        )
    }

    pub(crate) fn character_rule_view(
        &self,
        character: &cs_storage::Character,
        input: cs_script::Value,
    ) -> cs_script::Value {
        use cs_script::{Value, View};
        let Value::Record(mut fields) = input else {
            return input;
        };
        let identity = View::new([
            ("kind", Value::enum_name("player")),
            ("nation", Value::Int(character.nation.into())),
            ("character_id", Value::str(&character.id.0.to_string())),
        ]);
        let standing = standing_view(identity, character.state.standing);
        let view = self.entity_view(character.world, character.state.zone, standing);
        fields.extend(
            view.fields()
                .filter(|(name, _)| !matches!(*name, "kind" | "nation" | "character_id"))
                .map(|(name, value)| (name.to_owned(), value.clone())),
        );
        Value::Record(fields)
    }

    pub(crate) fn decorate_rule_value(
        &self,
        world: WorldId,
        zone: ZoneId,
        input: cs_script::Value,
    ) -> cs_script::Value {
        match input {
            cs_script::Value::View(view) => cs_script::Value::View(self.entity_view(world, zone, view)),
            input => input,
        }
    }

    /// The hostility row in force: an arena's, a duel's or an open war's, else `own_row` (an event room's, ROM-010)
    /// or the zone's own.
    fn effective_hostility(&self, world: WorldId, zone: ZoneId, own_row: Option<u8>) -> Option<u8> {
        if let Some(hostility) = self.arena_hostility(world, zone) {
            return Some(hostility);
        }
        if let Some(hostility) = self.active_duel_hostility(world, zone) {
            return Some(hostility);
        }
        self.worlds
            .get(&world)
            .and_then(|world| self.open_in(&world.state(), zone))
            .and_then(|war| {
                if war.kind == super::data::Kind::Siege {
                    war.hostility
                        .filter(|id| {
                            self.data
                                .hostility
                                .as_ref()
                                .and_then(|table| table.get(u32::from(*id)))
                                .and_then(|row| choice(row, "players"))
                                == Some("not_alliance")
                        })
                        .or(self.data.castles.hostility)
                } else {
                    war.hostility
                }
            })
            .or(own_row)
            .or_else(|| self.data.zones.get(&zone).and_then(|rules| rules.hostility))
    }

    pub(super) fn zone_rules(&self, world: WorldId, zone: ZoneId) -> ZoneRulesValues {
        let row = self.data.zones.get(&zone).copied().unwrap_or_default();
        ZoneRulesValues {
            hostility: self.effective_hostility(world, zone, None),
            trade_other_nations: row.trade,
            talk_other_nations: row.talk,
            tax_percent: self.tax(world, zone).map_or(0, |(_, rate)| rate),
            ..ZoneRulesValues::default()
        }
    }

    /// ROM-010: the hostility row an event room's ZoneRules names: the event's row replaces the zone's own.
    pub(crate) fn room_hostility(&self, world: WorldId, zone: ZoneId, event_row: u8) -> Option<u8> {
        self.effective_hostility(world, zone, Some(event_row))
    }

    /// [`Self::hostile_players_in_room`] outside event rooms (the zone asks that one for every room).
    #[cfg(test)]
    pub(crate) fn hostile_players(
        &self,
        world: WorldId,
        zone: ZoneId,
        areas: ZoneAreas<'_>,
        attacker: Fighter,
        victim: Fighter,
        relation: (bool, ClanRelation),
    ) -> bool {
        self.hostile_players_in_room(world, (zone, None), areas, attacker, victim, relation)
    }

    /// [`Self::hostile_players`] in an event room whose event names `room_row` (ROM-010): it replaces the zone's own
    /// row.
    pub(crate) fn hostile_players_in_room(
        &self,
        world: WorldId,
        (zone, room_row): (ZoneId, Option<u8>),
        areas: ZoneAreas<'_>,
        attacker: Fighter,
        victim: Fighter,
        (same_party, clan): (bool, ClanRelation),
    ) -> bool {
        self.hostile(
            world,
            (zone, room_row),
            areas,
            attacker,
            victim,
            Target::Player {
                same_party,
                clan,
                arena_opponents: self
                    .arena_opponents(world, zone, attacker.id, victim.id)
                    .unwrap_or(false),
            },
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the zone and two entities are independent inputs"
    )]
    #[allow(
        dead_code,
        reason = "WAR-006 NPC policy is tested separately from WLD-083 NPC strikes"
    )]
    pub(crate) fn hostile_npc(
        &self,
        world: WorldId,
        zone: ZoneId,
        areas: ZoneAreas<'_>,
        attacker: Fighter,
        victim: Fighter,
        attackable: bool,
        kind: u8,
    ) -> bool {
        self.hostile(
            world,
            (zone, None),
            areas,
            attacker,
            victim,
            Target::Npc { attackable, kind },
        )
    }

    fn hostile(
        &self,
        world: WorldId,
        (zone, room_row): (ZoneId, Option<u8>),
        areas: ZoneAreas<'_>,
        attacker: Fighter,
        victim: Fighter,
        target: Target,
    ) -> bool {
        if attacker.id == victim.id
            || attacker.gm >= GmLevel::GameMaster
            || victim.gm >= GmLevel::GameMaster
            || !attacker.alive
            || !victim.alive
            || matches!(
                target,
                Target::Npc {
                    attackable: false,
                    ..
                }
            )
        {
            return false;
        }
        if let Target::Player { arena_opponents, .. } = target {
            if self.arena_spectator(world, attacker.id) || self.arena_spectator(world, victim.id) {
                return false;
            }
            if self.stadium_in_use(world, zone) {
                let row = self
                    .arena_hostility(world, zone)
                    .and_then(|id| self.data.hostility.as_ref()?.get(u32::from(id)));
                return stadium_policy(row, attacker.nation, victim.nation, target, arena_opponents);
            }
        }
        let [x, _, z] = attacker.position;
        let [tx, _, tz] = victim.position;
        if let Some(table) = &self.data.areas
            && let Some((code, row)) = areas
                .codes([x, z])
                .find_map(|code| Some((code, table.get(u32::from(code))?)))
        {
            if areas.codes([tx, tz]).any(|other| code == other) {
                if matches!(target, Target::Npc { kind, .. } if contains(row, "friendly_npc_types", kind)) {
                    return false;
                }
                return policy(Some(row), attacker.nation, victim.nation, target);
            }
            if choice(row, "outside") == Some("never") {
                return false;
            }
        }
        if let Target::Player { clan, .. } = target
            && self.siege_open_in(world, zone)
        {
            return !matches!(clan, ClanRelation::Same | ClanRelation::Allied);
        }
        let row = self
            .effective_hostility(world, zone, room_row)
            .and_then(|id| self.data.hostility.as_ref()?.get(u32::from(id)));
        policy(row, attacker.nation, victim.nation, target)
    }
}

fn choice<'a>(row: RowRef<'a>, name: &str) -> Option<&'a str> {
    match row.get(name) {
        Some(Value::Enum { name, .. }) => Some(name),
        _ => None,
    }
}

fn contains(row: RowRef<'_>, name: &str, number: u8) -> bool {
    matches!(row.get(name), Some(Value::List(values)) if values.contains(&Value::UInt(u64::from(number))))
}

fn policy(row: Option<RowRef<'_>>, nation: u8, other: u8, target: Target) -> bool {
    let other_nation = || nation != other && !row.is_some_and(|row| contains(row, "neutral_nations", other));
    match target {
        Target::Player {
            same_party,
            clan,
            arena_opponents,
        } => {
            let players = row.and_then(|row| choice(row, "players")).unwrap_or("never");
            if players == "not_team" {
                return arena_opponents;
            }
            if matches!(clan, ClanRelation::War | ClanRelation::Battle)
                && !row.is_some_and(|row| row.get("opponent") == Some(Value::Bool(false)))
            {
                return true;
            }
            match players {
                "other_nation" => other_nation(),
                "all" => true,
                "not_clan" => clan != ClanRelation::Same,
                "not_alliance" => !matches!(clan, ClanRelation::Same | ClanRelation::Allied),
                "not_party" => !same_party,
                _ => false,
            }
        }
        Target::Npc { .. } => match row.and_then(|row| choice(row, "npcs")).unwrap_or("other_nation") {
            "other_nation" => other_nation(),
            "nation_zero" => (nation == 0) != (other == 0),
            "not_nation_npc" => other == 0,
            "all" => true,
            _ => false,
        },
    }
}

fn stadium_policy(
    row: Option<RowRef<'_>>,
    nation: u8,
    other: u8,
    target: Target,
    arena_opponents: bool,
) -> bool {
    row.map_or(arena_opponents, |row| policy(Some(row), nation, other, target))
}

pub(crate) fn standing_view(view: cs_script::View, standing: cs_storage::WarStanding) -> cs_script::View {
    use cs_script::{Value, View};
    View::new(
        view.fields().map(|(name, value)| (name, value.clone())).chain([
            (
                "points",
                Value::Int(
                    standing
                        .points
                        .clamp(1 - cs_script::MAX_SAFE_INTEGER, cs_script::MAX_SAFE_INTEGER - 1),
                ),
            ),
            (
                "points_month",
                Value::Int(
                    standing
                        .points_month
                        .clamp(1 - cs_script::MAX_SAFE_INTEGER, cs_script::MAX_SAFE_INTEGER - 1),
                ),
            ),
            ("title", Value::Int(standing.title.into())),
            ("commander", Value::Bool(false)),
        ]),
    )
}
