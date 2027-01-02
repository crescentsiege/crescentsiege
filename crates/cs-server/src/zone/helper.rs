//! HLS-001 to HLS-040: return to town, recommendations and loot money bonuses.

use std::time::Duration;

use cs_profile::{Profile, ProfileValue};
use cs_proto::{EntityId, MoneyBonus, Role, ServerMessage, TownCode, TownResult, entity_state_bits::STUNNED};
use cs_script::{DefaultRule, MAX_SAFE_INTEGER, RuleSignature, Value, ValueType as RuleType};
use cs_storage::{CharId, ZoneId};
use tracing::{debug, warn};

use super::{Placement, Resident, Zone, ZoneError, ZoneSession, respawn::Source};

pub(crate) const RULES: &[&str] = &["town_allowed", "recommend", "money_bonus"];

pub(super) const TOWN_CODES: [(TownCode, &str); 10] = [
    (TownCode::Ok, "ok"),
    (TownCode::Dead, "dead"),
    (TownCode::NotAllowed, "not_allowed"),
    (TownCode::Busy, "busy"),
    (TownCode::Cooldown, "cooldown"),
    (TownCode::Stunned, "stunned"),
    (TownCode::Zone, "zone"),
    (TownCode::Hp, "hp"),
    (TownCode::NoPoint, "no_point"),
    (TownCode::Other, "other"),
];

pub(crate) fn install_rules(signatures: &mut Vec<RuleSignature>) {
    // Warp rules use the same WLD-110 live entity view.
    let Some(player) = signatures
        .iter()
        .find(|rule| rule.name == "warp_allowed")
        .and_then(|rule| rule.inputs.first())
        .map(|(_, ty)| ty.clone())
    else {
        return;
    };
    let amount = RuleType::int_range(0, MAX_SAFE_INTEGER);
    signatures.extend([
        RuleSignature::new(
            "town_allowed",
            &[("player", player.clone())],
            RuleType::Enum(TOWN_CODES.iter().map(|(_, name)| (*name).to_owned()).collect()),
            DefaultRule::constant(Value::enum_name("ok")),
        ),
        RuleSignature::new(
            "recommend",
            &[("player", player.clone()), ("target", player.clone())],
            super::events::recommend_output(),
            DefaultRule::constant(Value::Nil),
        ),
        RuleSignature::new(
            "money_bonus",
            &[("player", player), ("amount", amount.clone())],
            amount.clone(),
            DefaultRule::new(|args| {
                Value::record([
                    ("amount", args.get(1).cloned().unwrap_or(Value::Int(0))),
                    ("bonus", Value::Int(0)),
                ])
            }),
        )
        .with_outputs(&[("amount", amount), ("bonus", RuleType::int_range(0, 10_000))]),
    ]);
}

#[derive(Debug)]
pub(super) struct Settings {
    enabled: bool,
    town_cooldown: Duration,
    server_checks: bool,
    refuse_zones: Vec<ZoneId>,
    hp_exempt_zones: Vec<ZoneId>,
    min_hp_percent: u64,
    points: Vec<TownPoint>,
    sources: Vec<Source>,
    recommend_cooldown: Duration,
}

#[derive(Debug)]
struct TownPoint {
    zone: ZoneId,
    nation: u8,
    to_zone: Option<ZoneId>,
    area: [f32; 4],
    heading: Option<f32>,
    whole_metres: bool,
}

impl TownPoint {
    fn load(value: &ProfileValue) -> Option<Self> {
        let ProfileValue::Record(fields) = value else {
            return None;
        };
        let integer = |key| match fields.get(key)? {
            ProfileValue::Int(value) => Some(*value),
            _ => None,
        };
        let real = |value: &ProfileValue| match value {
            ProfileValue::Float(value) => Some(*value as f32),
            _ => None,
        };
        // Metres, integer or float alike (Q-1841).
        let area = crate::content::metres::metres_list(fields.get("area")?)?;
        let ProfileValue::Bool(whole_metres) = fields.get("whole_metres")? else {
            return None;
        };
        Some(Self {
            zone: ZoneId::try_from(integer("zone")?).ok()?,
            nation: u8::try_from(integer("nation")?).ok()?,
            to_zone: integer("to_zone").and_then(|zone| ZoneId::try_from(zone).ok()),
            area,
            heading: fields.get("heading").and_then(real),
            whole_metres: *whole_metres,
        })
    }
}

impl Settings {
    pub(super) fn load(profile: &Profile) -> Self {
        let zones = |key| {
            profile
                .list(key)
                .into_iter()
                .flatten()
                .filter_map(|value| match value {
                    ProfileValue::Int(id) => ZoneId::try_from(*id).ok(),
                    _ => None,
                })
                .collect()
        };
        let duration = |key, default| Duration::from_secs_f32(profile.float(key).unwrap_or(default) as f32);
        Self {
            enabled: profile.bool("town.enabled").unwrap_or(true),
            town_cooldown: duration("town.cooldown", 0.0),
            server_checks: profile.bool("town.server_checks").unwrap_or(true),
            refuse_zones: zones("town.refuse_zones"),
            hp_exempt_zones: zones("town.hp_exempt_zones"),
            min_hp_percent: profile
                .int("town.min_hp_percent")
                .and_then(|hp| u64::try_from(hp).ok())
                .unwrap_or_default(),
            points: profile
                .list("town.points")
                .into_iter()
                .flatten()
                .filter_map(TownPoint::load)
                .collect(),
            sources: Source::load(profile, "town.sources", &[Source::Table, Source::Start]),
            recommend_cooldown: duration("recommend.cooldown", 10.0),
        }
    }
}

impl Zone {
    pub(super) async fn town_return(&mut self, session: &ZoneSession, seq: u16) {
        let now = self.protection_clock();
        let plan = async {
            let (from, destination) = self.town_plan(session, now)?;
            // WAR-103 (Q-2410): a return to town is no warp and pays no castle entry fee.
            self.place_arrival(session.entity, destination, Some(super::PlacementReply::Town(TownResult { seq, code: TownCode::Ok })), super::ZoneEntry::Free)
                .await
                .map_err(|error| match error {
                    ZoneError::InventoryBusy | ZoneError::Missing => TownCode::Busy,
                    _ => TownCode::Other,
                })?;
            session.live().next_town_return = now.checked_add(self.simulation.helper.town_cooldown);
            debug!(zone = self.map.server.id, to_zone = destination.zone, ?from, to = ?destination.position, "returned to town");
            Ok(())
        }.await;
        if let Err(code) = plan {
            self.clock.record_town_refusal(code);
            session
                .output
                .send(Role::World, ServerMessage::TownResult(TownResult { seq, code }));
        }
    }

    fn town_plan(
        &self,
        session: &ZoneSession,
        now: tokio::time::Instant,
    ) -> Result<([f32; 3], Placement), TownCode> {
        let helper = &self.simulation.helper;
        if session.state.borrow().hp == 0 {
            return Err(TownCode::Dead);
        }
        if !helper.enabled {
            return Err(TownCode::NotAllowed);
        }
        let player = self.resident_in_zone(session.char_id).ok_or(TownCode::Busy)?;
        // ROM-023: the town command is refused in a playing room.
        if self.playing_seat(session.char_id) {
            return Err(TownCode::NotAllowed);
        }
        if session.live().next_town_return.is_some_and(|next| now < next) {
            return Err(TownCode::Cooldown);
        }
        if helper.server_checks {
            if player.spawn.state & STUNNED != 0 || player.locks.stunned {
                return Err(TownCode::Stunned);
            }
            if player.locks.in_room {
                return Err(TownCode::NotAllowed);
            }
            let zone = self.map.server.id;
            if helper.refuse_zones.contains(&zone) {
                return Err(TownCode::Zone);
            }
            let hp = u64::from(player.character.state.hp);
            let hp_max = u64::from(player.rule_stats.hp_max);
            if hp * 100 < hp_max * helper.min_hp_percent && !helper.hp_exempt_zones.contains(&zone) {
                return Err(TownCode::Hp);
            }
        }
        if let Some(result) = self.helper_rule("town_allowed", session.entity, &[])
            && let Some((code, _)) = TOWN_CODES.iter().find(|(_, name)| result.as_str() == Some(*name))
            && *code != TownCode::Ok
        {
            return Err(*code);
        }
        let destination = self
            .town_point(player)
            .or_else(|| {
                self.first_arrival(player, &helper.sources)
                    .map(|(destination, _)| destination)
            })
            .ok_or(TownCode::NoPoint)?;
        // ROM-004 (Q-2651): the town command does not enter room 0 of an event zone.
        if self.room_zero_closed(&destination) {
            return Err(TownCode::NotAllowed);
        }
        Ok((player.spawn.position, destination))
    }

    fn town_point(&self, player: &Resident) -> Option<Placement> {
        let zone = self.map.server.id;
        let nation = player.character.nation;
        let points = &self.simulation.helper.points;
        let point = points
            .iter()
            .find(|point| point.zone == zone && point.nation == nation)
            .or_else(|| {
                points
                    .iter()
                    .find(|point| point.zone == zone && point.nation == 0)
            })?;
        let destination = self.draw_arrival(
            point.area,
            point.whole_metres,
            point.to_zone.unwrap_or(zone),
            point.heading.unwrap_or(player.spawn.heading),
        )?;
        self.checked_arrival(destination)
            .map(|(destination, _)| destination)
    }

    pub(super) fn recommend(&mut self, sender: CharId, target: EntityId) {
        let Some(player) = self.resident_in_zone(sender) else {
            return;
        };
        let id = player.spawn.id;
        if id == target
            || !self.residents.get(&target).is_some_and(|p| !p.frozen)
            || !self.in_interest(id, target)
        {
            return;
        }
        let now = self.protection_clock();
        let mut session = player.session.live();
        if session.next_recommend.is_some_and(|next| now < next) {
            return;
        }
        session.next_recommend = now.checked_add(self.simulation.helper.recommend_cooldown);
        drop(session);

        if let Some(view) = self.entity_view(target).ok().flatten()
            && let Some(Value::List(actions)) = self.helper_rule("recommend", id, &[view.value()])
            && !actions.is_empty()
        {
            self.start_recommendation(id, target, actions);
        }
    }

    fn helper_rule(&self, name: &str, player: EntityId, extra: &[Value]) -> Option<Value> {
        let player = self
            .entity_view(player)
            .inspect_err(|error| warn!(%error, rule = name, "helper rule view failed"))
            .ok()
            .flatten()?;
        let mut args = vec![player.value()];
        args.extend_from_slice(extra);
        self.rules
            .call_registered(name, &args)
            .inspect_err(|error| warn!(%error, rule = name, "helper rule failed"))
            .ok()
            .flatten()
    }

    /// Apply HLS-020 to the base amount of a loot_money or party_share credit.
    pub(super) fn loot_or_party_share_money_bonus(&self, player: EntityId, amount: u64) -> (u64, u16) {
        let Some(input) = i64::try_from(amount)
            .ok()
            .filter(|&amount| amount <= MAX_SAFE_INTEGER)
        else {
            return (amount, 0);
        };
        if let Some(result) = self.helper_rule("money_bonus", player, &[Value::Int(input)])
            && let Some(adjusted) = result
                .field("amount")
                .and_then(|v| u64::try_from(v.as_int()?).ok())
            && let Some(bonus) = result
                .field("bonus")
                .and_then(|v| u16::try_from(v.as_int()?).ok())
        {
            return (adjusted, bonus);
        }
        (amount, 0)
    }

    pub(super) fn send_money_bonus(&self, id: EntityId, times: u16) {
        if (2..=10_000).contains(&times)
            && let Some(player) = self.residents.get(&id)
        {
            let message = ServerMessage::MoneyBonus(MoneyBonus { id, times });
            player.output.send(Role::World, message.clone());
            self.send_entity_update(id, &self.neighbours(id), &message);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn point(area: Vec<ProfileValue>) -> ProfileValue {
        ProfileValue::Record(BTreeMap::from([
            ("zone".to_owned(), 21.into()),
            ("nation".to_owned(), 1.into()),
            ("area".to_owned(), ProfileValue::List(area)),
            ("whole_metres".to_owned(), true.into()),
        ]))
    }

    /// HLS-002 (Q-1841): a `town.points` area is metres, integer or float alike in any mix; an area that is not
    /// four numbers drops the row.
    #[test]
    fn hls_002_q_1841_town_point_areas_take_integer_float_and_mixed_metres() {
        let int = ProfileValue::Int;
        let float = ProfileValue::Float;
        for (area, expected) in [
            (
                vec![int(10), int(-20), int(30), int(40)],
                Some([10.0, -20.0, 30.0, 40.0]),
            ),
            (
                vec![float(10.5), float(-20.0), float(30.0), float(40.25)],
                Some([10.5, -20.0, 30.0, 40.25]),
            ),
            (
                vec![int(10), float(-20.5), int(30), float(40.0)],
                Some([10.0, -20.5, 30.0, 40.0]),
            ),
            (vec![int(10), "-20".into(), int(30), int(40)], None),
            (vec![int(10), int(20), int(30)], None),
        ] {
            let loaded = TownPoint::load(&point(area.clone()));
            assert_eq!(loaded.as_ref().map(|point| point.area), expected, "{area:?}");
            if let Some(point) = loaded {
                assert_eq!((point.zone, point.nation, point.whole_metres), (21, 1, true));
            }
        }
    }
}
