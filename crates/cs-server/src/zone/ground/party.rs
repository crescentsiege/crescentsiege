use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use crate::world::party::PartySnapshot;

use cs_script::{Rng, Value};
use cs_storage::CharId;

use super::{Zone, distance};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LootMode {
    Taker,
    RoundRobin,
    Random,
}

impl LootMode {
    fn name(self) -> &'static str {
        match self {
            Self::Taker => "taker",
            Self::RoundRobin => "round_robin",
            Self::Random => "random",
        }
    }
}

pub(in crate::zone) struct Party {
    pub(in crate::zone) id: u32,
    leader: CharId,
    pub(super) members: Vec<PartyMember>,
    pub(super) mode: LootMode,
    pub(super) turn: Arc<Mutex<usize>>,
}

pub(super) struct PartyMember {
    pub(super) id: CharId,
    level: u16,
    online: bool,
    alive: bool,
}

impl Zone {
    pub(in crate::zone) fn loot_party(&self, character: CharId) -> Option<Party> {
        self.simulation
            .parties(self.world)?
            .snapshot(character)
            .map(Party::from)
    }
}

impl From<PartySnapshot> for Party {
    fn from(party: PartySnapshot) -> Self {
        Self {
            id: party.id,
            leader: party.leader,
            members: party
                .members
                .into_iter()
                .map(|m| PartyMember {
                    id: CharId(m.id),
                    level: m.level,
                    online: m.online,
                    alive: m.hp > 0,
                })
                .collect(),
            mode: match party.loot {
                cs_proto::PartyLootMode::RoundRobin => LootMode::RoundRobin,
                cs_proto::PartyLootMode::Random => LootMode::Random,
                _ => LootMode::Taker,
            },
            turn: party.loot_turn,
        }
    }
}

impl Party {
    pub(in crate::zone) fn contains(&self, id: CharId) -> bool {
        self.members.iter().any(|member| member.id == id)
    }

    pub(super) fn eligible(&self, zone: &Zone, position: [f32; 3], range: f64) -> Vec<CharId> {
        self.members
            .iter()
            .filter_map(|member| {
                let player = zone.resident_in_zone(member.id)?;
                (member.online
                    && player.alive()
                    && (range == 0.0 || distance(player.spawn.position, position) <= range))
                    .then_some(member.id)
            })
            .collect()
    }

    /// NQS-067: member distances are the NPC distance of WLD-060.
    pub(in crate::zone) fn death_view(&self, zone: &Zone, position: [f32; 3]) -> Value {
        self.view_measured(zone, position, None, |a, b| zone.simulation.npc.distance(a, b))
    }

    pub(super) fn view(
        &self,
        zone: &Zone,
        position: [f32; 3],
        pickup: Option<(LootMode, &[CharId])>,
    ) -> Value {
        self.view_measured(zone, position, pickup, distance)
    }

    fn view_measured(
        &self,
        zone: &Zone,
        position: [f32; 3],
        pickup: Option<(LootMode, &[CharId])>,
        distance: impl Fn([f32; 3], [f32; 3]) -> f64,
    ) -> Value {
        let members = self
            .members
            .iter()
            .map(|member| {
                let player = zone.resident_in_zone(member.id);
                let entity = player.and_then(|player| zone.entity_view(player.spawn.id).ok().flatten());
                let mut fields = BTreeMap::from([
                    ("id".into(), char_value(member.id)),
                    (
                        "level".into(),
                        Value::Int(player.map_or(member.level, |p| p.character.state.level).into()),
                    ),
                    ("online".into(), Value::Bool(member.online)),
                    (
                        "alive".into(),
                        Value::Bool(player.map_or(member.alive, |p| p.alive())),
                    ),
                    ("same_zone".into(), Value::Bool(player.is_some())),
                    (
                        "distance".into(),
                        player.map_or(Value::Nil, |p| Value::Real(distance(position, p.spawn.position))),
                    ),
                    (
                        "entity".into(),
                        entity.map_or(Value::Nil, |entity| entity.value()),
                    ),
                ]);
                if let Some((_, eligible)) = pickup {
                    fields.insert("eligible".into(), Value::Bool(eligible.contains(&member.id)));
                    // ISV-053's pickup view (Q-1440): a trade open, a stall or a browse session.
                    fields.insert(
                        "busy".into(),
                        Value::Bool(player.is_some_and(super::super::Resident::party_busy)),
                    );
                }
                Value::Record(fields)
            })
            .collect();
        let mut fields = BTreeMap::from([
            ("id".into(), Value::Int(self.id.into())),
            ("leader".into(), char_value(self.leader)),
            ("members".into(), Value::List(members)),
        ]);
        if let Some((mode, _)) = pickup {
            fields.insert("loot_mode".into(), Value::enum_name(mode.name()));
        }
        Value::Record(fields)
    }
}

pub(super) fn char_value(id: CharId) -> Value {
    Value::Str(id.to_string())
}

pub(super) fn char_id(value: &Value) -> Option<CharId> {
    let id = value.as_str()?;
    let parsed = id.parse::<u64>().ok()?;
    (parsed.to_string() == id).then_some(CharId(parsed))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Claim {
    Solo(CharId),
    Party(u32),
}

pub(super) fn default_owner(args: &[Value]) -> Value {
    let [_, _, Value::List(entries), _] = args else {
        return Value::Nil;
    };
    let contributors = entries.iter().filter_map(|entry| {
        let (id, damage) = contributor(entry)?;
        let claim = entry
            .field("party")
            .and_then(|v| u32::try_from(v.as_int()?).ok())
            .map_or(Claim::Solo(id), Claim::Party);
        Some((claim, id, damage))
    });
    let mut totals = BTreeMap::new();
    for (i, (claim, id, damage)) in contributors.enumerate() {
        let (_, _, total) = totals.entry(claim).or_insert((i, id, 0u64));
        *total = total.saturating_add(damage);
    }
    let Some((claim, (_, first, _))) = totals
        .into_iter()
        .max_by_key(|(_, (order, _, total))| (*total, std::cmp::Reverse(*order)))
    else {
        return Value::Nil;
    };
    match claim {
        Claim::Solo(id) => Value::record([("kind", Value::enum_name("character")), ("id", char_value(id))]),
        Claim::Party(id) => Value::record([
            ("kind", Value::enum_name("party")),
            ("id", Value::Int(id.into())),
            ("representative", char_value(first)),
        ]),
    }
}

pub(super) fn contributor(entry: &Value) -> Option<(CharId, u64)> {
    let id = char_id(&entry.field("id")?)?;
    let damage = u64::try_from(entry.field("damage")?.as_int()?).ok()?;
    (damage > 0 && !matches!(entry.field("player")?, Value::Nil)).then_some((id, damage))
}

/// Returns the selected plan and the next turn, if the selection advances it.
pub(super) fn default_receiver<T>(
    mode: LootMode,
    members: &[CharId],
    taker: CharId,
    turn: usize,
    rng: &Rng,
    mut plan: impl FnMut(CharId) -> Option<T>,
) -> Option<(CharId, T, Option<usize>)> {
    match mode {
        LootMode::Taker => {}
        LootMode::RoundRobin => {
            let turn = turn.checked_rem(members.len()).unwrap_or_default();
            for (offset, &id) in members.iter().cycle().skip(turn).take(members.len()).enumerate() {
                if let Some(plan) = plan(id) {
                    return Some((id, plan, Some((turn + offset + 1) % members.len())));
                }
            }
        }
        LootMode::Random => {
            let mut eligible: Vec<_> = members.iter().filter_map(|&id| Some((id, plan(id)?))).collect();
            if let Some(i) = rng.int_in(0, eligible.len() as i64 - 1) {
                let (id, plan) = eligible.swap_remove(i as usize);
                return Some((id, plan, None));
            }
        }
    }
    Some((taker, plan(taker)?, None))
}

pub(super) fn equal_shares(eligible: &[CharId], taker: CharId, amount: u64) -> Vec<(CharId, u64)> {
    if eligible.is_empty() {
        return Vec::new();
    }
    let each = amount / eligible.len() as u64;
    let extra = amount % eligible.len() as u64;
    let remainder = if eligible.contains(&taker) {
        Some(taker)
    } else {
        eligible.first().copied()
    };
    eligible
        .iter()
        .map(|&id| (id, each + if Some(id) == remainder { extra } else { 0 }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_isv_07_round_robin_skips_failed_members_and_money_has_remainder() {
        let members = [CharId(10), CharId(20), CharId(30)];
        let [first, taker, third] = members;
        let rng = Rng::seeded(17);
        let pick = |turn, refused| {
            default_receiver(LootMode::RoundRobin, &members, taker, turn, &rng, |id| {
                (id != refused).then_some(id)
            })
        };
        assert_eq!(pick(0, first), Some((taker, taker, Some(2))));
        assert_eq!(pick(2, taker), Some((third, third, Some(0))));
        assert_eq!(pick(0, third), Some((first, first, Some(1))));
        assert_eq!(
            default_receiver(LootMode::RoundRobin, &members, taker, 0, &rng, |_| None::<()>),
            None
        );
        assert_eq!(
            default_receiver(LootMode::RoundRobin, &[], taker, 0, &rng, Some),
            Some((taker, taker, None))
        );
        assert_eq!(
            equal_shares(&members, taker, 8),
            [(first, 2), (taker, 4), (third, 2)]
        );
    }

    #[test]
    fn isv_140_owner_uses_positive_present_contributors_and_first_entry_for_ties() {
        let entry = |id: u64, party: Option<u32>, damage: u32, present: bool| {
            Value::record([
                ("id", char_value(CharId(id))),
                ("player", if present { Value::Bool(true) } else { Value::Nil }),
                ("damage", Value::Int(damage.into())),
                ("party", party.map_or(Value::Nil, |id| Value::Int(id.into()))),
            ])
        };
        let mut entries = vec![
            entry(4, None, 99, false),
            entry(7, Some(3), 0, true),
            entry(u64::MAX, Some(3), 7, true),
            entry(1, None, 9, true),
            entry(2, Some(3), 2, true),
        ];
        let owner =
            |entries: Vec<_>| default_owner(&[Value::Nil, Value::Int(117), Value::List(entries), Value::Nil]);
        let result = owner(entries.clone());
        assert_eq!(result.field("kind").unwrap().as_str(), Some("party"));
        assert_eq!(
            char_id(&result.field("representative").unwrap()),
            Some(CharId(u64::MAX))
        );
        entries.swap(2, 3);
        let result = owner(entries);
        assert_eq!(result.field("kind").unwrap().as_str(), Some("character"));
        assert_eq!(char_id(&result.field("id").unwrap()), Some(CharId(1)));
    }
}
