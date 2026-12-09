//! NQS-071 (Q-1667): the rule `party_level_award` (NQS-140) after a party member gains a level.
//!
//! The call runs on the subject's zone. The state bits of members resident elsewhere are read on
//! their own zones first. Every award row is held with its member's world session, which follows
//! the member through a zone transfer, and applied by the zone the member is resident in: at once
//! when that is this zone, on a notice to another zone, or on the member's arrival when it is
//! changing zone. Rows still held when the member leaves the world are dropped with a warning.

use std::collections::BTreeMap;

use cs_proto::{EntityId, Role, ServerMessage, SystemMessage, SystemMessageStyle};
use cs_script::Value;
use cs_storage::{CharId, StatValue as StoredStat, ZoneId};
use tokio::sync::mpsc;
use tracing::warn;

use super::{Command, Zone, ZoneError, ZoneHandle};

const RULE: &str = "party_level_award";

/// Rows a world session holds at once: eight calls' worth (one call returns at most eight rows).
const MAX_HELD_ROWS: usize = 64;

/// A level the subject reached, and whether WLD-094's `level_rewards` gave stat points for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LevelGain {
    pub(super) level: u16,
    pub(super) stat_points: bool,
}

/// The subject's half of the arguments, taken when the levels were applied.
#[derive(Debug)]
pub(crate) struct AwardCall {
    subject: CharId,
    state_bits: u32,
    gains: Vec<LevelGain>,
}

/// One accepted result row for a member.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Award {
    stat: String,
    amount: u32,
    message: String,
}

impl Zone {
    /// After `entity` reached the levels of `gains`, in order: one call of the rule per level when
    /// the character is in a party. A profile without the rule has the empty default, so nothing is
    /// gathered.
    pub(super) fn party_level_awards(&mut self, entity: EntityId, gains: Vec<LevelGain>) {
        if gains.is_empty() || !self.rules.is_scripted(RULE) {
            return;
        }
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        let subject = player.character.id;
        let Some(party) = self
            .simulation
            .parties(self.world)
            .and_then(|parties| parties.snapshot(subject))
        else {
            return;
        };
        let call = AwardCall {
            subject,
            state_bits: player.spawn.state,
            gains,
        };
        let mut elsewhere = BTreeMap::<ZoneId, Vec<CharId>>::new();
        for member in &party.members {
            let id = CharId(member.id);
            if id == subject || !member.online || self.resident_in_zone(id).is_some() {
                continue;
            }
            if let Some(zone) = self
                .simulation
                .session_by_character(self.world, id)
                .and_then(|session| session.resident_zone())
            {
                elsewhere.entry(zone).or_default().push(id);
            }
        }
        if elsewhere.is_empty() {
            self.call_party_level_award(call, &BTreeMap::new());
            return;
        }
        let simulation = self.simulation.clone();
        let world = self.world;
        let here = self.map.server.id;
        tokio::spawn(async move {
            let mut bits = BTreeMap::new();
            for (zone, ids) in elsewhere {
                if let Some(handle) = simulation.zone(world, zone) {
                    bits.extend(handle.party_state_bits(ids).await.unwrap_or_default());
                }
            }
            let Some(handle) = simulation.zone(world, here) else {
                return;
            };
            if let Err(error) = handle.party_level_award(call, bits).await {
                warn!(%error, "party level award did not complete");
            }
        });
    }

    /// The calls for `call`'s levels. Members resident here are read here; `elsewhere` holds the
    /// state bits read on the other members' zones.
    pub(super) fn call_party_level_award(&mut self, call: AwardCall, elsewhere: &BTreeMap<CharId, u32>) {
        let origin = self
            .resident_in_zone(call.subject)
            .map(|player| player.spawn.position);
        let simulation = self.simulation.clone();
        for gain in &call.gains {
            let Some(parties) = simulation.parties(self.world) else {
                return;
            };
            let Some(party) = parties.snapshot(call.subject) else {
                return;
            };
            // Each other online member.
            let mut listed = std::collections::BTreeSet::new();
            let mut members = Vec::new();
            for member in &party.members {
                let id = CharId(member.id);
                if id == call.subject || !member.online {
                    continue;
                }
                let player = self.resident_in_zone(id);
                let (alive, level, state_bits, distance) = match player {
                    Some(player) => (
                        player.alive(),
                        player.character.state.level,
                        player.spawn.state,
                        origin.map_or(Value::Nil, |origin| {
                            Value::Real(horizontal(origin, player.spawn.position))
                        }),
                    ),
                    None => (
                        member.hp > 0,
                        member.level,
                        elsewhere.get(&id).copied().unwrap_or_else(|| parties.flags(id)),
                        Value::Nil,
                    ),
                };
                listed.insert(id);
                members.push(Value::record([
                    ("id", Value::Str(id.to_string())),
                    ("alive", Value::Bool(alive)),
                    ("level", Value::Int(level.max(1).into())),
                    ("state_bits", Value::Int(state_bits.into())),
                    ("distance", distance),
                ]));
            }
            let subject = Value::record([
                ("level", Value::Int(gain.level.into())),
                ("awards_stat_points", Value::Bool(gain.stat_points)),
                ("state_bits", Value::Int(call.state_bits.into())),
            ]);
            // A failed or timed-out call is logged by the host and gives nothing; so does a result
            // over the eight rows the signature allows, which fails its check (ARCH-052).
            let Some(Value::List(rows)) = self.rules.call_override(RULE, &[subject, Value::List(members)])
            else {
                continue;
            };
            let mut awards = BTreeMap::<CharId, Vec<Award>>::new();
            for row in &rows {
                let Some((member, award)) = award_row(row) else {
                    continue;
                };
                // As `experience` rows naming a character outside the damage list: dropped and logged.
                if listed.contains(&member) {
                    awards.entry(member).or_default().push(award);
                } else {
                    warn!(subject = %call.subject, %member, "party_level_award named a character that is not another online member");
                }
            }
            for (member, awards) in awards {
                self.deliver_party_awards(member, awards);
            }
        }
    }

    /// Holds a member's rows with its world session, then has the zone it is resident in apply
    /// them. A member changing zone has them applied on arrival; a member without a world session
    /// gets nothing, with a warning.
    fn deliver_party_awards(&mut self, member: CharId, awards: Vec<Award>) {
        let held = self
            .simulation
            .hold_awards(self.world, member, awards, |live, awards| {
                hold(&mut live.party_awards, member, awards);
            });
        match held {
            Ok(Some(zone)) if zone == self.map.server.id => self.apply_party_awards(member),
            Ok(Some(zone)) => {
                if let Some(handle) = self.simulation.zone(self.world, zone) {
                    handle.held_awards(member);
                }
            }
            Ok(None) => {}
            Err(awards) => drop_held(member, awards),
        }
    }

    /// The awards held for `character`, once it is resident here: its party level awards are
    /// applied and its war kill awards queued.
    pub(super) fn take_held_awards(&mut self, character: CharId) {
        self.apply_party_awards(character);
        self.take_held_war_awards(character);
    }

    /// Applies the rows held for `character` when it is resident here: each raises the named stat
    /// by its amount through the normal stat-change path (stored, derived again, `SelfStats`), then
    /// sends the row's message with the amount as its argument. The rows are taken from the world
    /// session when applied, so each applies once. While an event or item write of the member is
    /// pending they stay held, so that its commit cannot overwrite them; a member that is leaving
    /// (frozen) or gone keeps them for its arrival or departure.
    fn apply_party_awards(&mut self, character: CharId) {
        let Ok(entity) = self.entity(character) else {
            return;
        };
        let Some(player) = self.residents.get_mut(&entity).filter(|player| !player.frozen) else {
            return;
        };
        if player.inventory.transfer_pending {
            self.retry_after_write(character);
            return;
        }
        let awards = std::mem::take(&mut player.session.live().party_awards);
        if awards.is_empty() {
            return;
        }
        let stats = &self.simulation.stats;
        let mut messages = Vec::new();
        for award in awards {
            let Some(id) = stats.stat_id(&award.stat) else {
                warn!(%character, stat = award.stat, "party_level_award named a stat the stats table lacks");
                continue;
            };
            raise_stat(&mut player.character.state.stats, id, award.amount);
            messages.push(ServerMessage::SystemMessage(SystemMessage {
                text: award.message,
                args: vec![award.amount.to_string()],
                style: SystemMessageStyle::Chat,
            }));
        }
        if messages.is_empty() {
            return;
        }
        player.rederive(stats, &self.rules);
        player.publish_snapshot();
        player.send_stats();
        player.refresh_inventory_capacity(&self.simulation.inventory, &self.rules);
        for message in messages {
            player.output.send(Role::World, message);
        }
    }

    /// Has the awards held for `character`, resident here, taken again once its pending event or
    /// item write has finished (NQS-071 party rows and WAR-042 kill awards alike).
    pub(super) fn retry_after_write(&mut self, character: CharId) {
        if !self.award_retries.contains(&character) {
            self.award_retries.push(character);
        }
    }

    /// The characters whose held awards waited for a pending write: each is taken again, and
    /// waits again while its write is still pending.
    pub(super) fn retry_held_awards(&mut self) {
        for character in std::mem::take(&mut self.award_retries) {
            self.take_held_awards(character);
        }
    }

    /// The state bits of the residents among `ids`.
    pub(super) fn party_state_bits(&self, ids: &[CharId]) -> Vec<(CharId, u32)> {
        ids.iter()
            .filter_map(|&id| Some((id, self.resident_in_zone(id)?.spawn.state)))
            .collect()
    }
}

impl ZoneHandle {
    pub(crate) async fn party_state_bits(&self, ids: Vec<CharId>) -> Result<Vec<(CharId, u32)>, ZoneError> {
        self.request(|reply| Command::PartyStateBits(ids, reply)).await
    }

    pub(crate) async fn party_level_award(
        &self,
        call: AwardCall,
        elsewhere: BTreeMap<CharId, u32>,
    ) -> Result<(), ZoneError> {
        self.request(|reply| Command::PartyLevelAward(Box::new((call, elsewhere)), reply))
            .await
    }

    /// Tells the zone that award rows are held for `character`, resident there.
    pub(crate) fn held_awards(&self, character: CharId) {
        if let Err(mpsc::error::TrySendError::Full(command)) =
            self.commands.try_send(Command::HeldAwards(character))
        {
            let commands = self.commands.clone();
            tokio::spawn(async move {
                let _ = commands.send(command).await;
            });
        }
    }
}

/// Holds `awards` after the rows already held for `character`, up to [`MAX_HELD_ROWS`].
fn hold(held: &mut Vec<Award>, character: CharId, awards: Vec<Award>) {
    for award in awards {
        if held.len() >= MAX_HELD_ROWS {
            warn!(%character, rule = RULE, stat = award.stat, amount = award.amount, "party level award dropped: too many rows held for the character");
        } else {
            held.push(award);
        }
    }
}

/// Rows for a character that left the world before a zone applied them: dropped, with a warning.
pub(super) fn drop_held(character: CharId, awards: Vec<Award>) {
    for award in awards {
        warn!(%character, rule = RULE, stat = award.stat, amount = award.amount, "party level award dropped: the character left the world before it was applied");
    }
}

/// A row of the result: `{ member, stat, amount, message }`, already checked against the signature.
fn award_row(row: &Value) -> Option<(CharId, Award)> {
    let member = crate::war::points::character_id(&row.field("member")?)?;
    let award = Award {
        stat: row.field("stat")?.as_str()?.to_owned(),
        amount: u32::try_from(row.field("amount")?.as_int()?).ok()?,
        message: row.field("message")?.as_str()?.to_owned(),
    };
    Some((member, award))
}

fn raise_stat(stats: &mut Vec<StoredStat>, id: u16, amount: u32) {
    let raised = |value: i32| i32::try_from(i64::from(value) + i64::from(amount)).unwrap_or(i32::MAX);
    if let Some(stat) = stats.iter_mut().find(|stat| stat.id == id) {
        stat.value = raised(stat.value);
    } else {
        stats.push(StoredStat { id, value: raised(0) });
    }
}

fn horizontal(a: [f32; 3], b: [f32; 3]) -> f64 {
    let [ax, _, az] = a.map(f64::from);
    let [bx, _, bz] = b.map(f64::from);
    (ax - bx).hypot(az - bz)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nqs_071_rows_parse_and_stats_saturate() {
        let row = Value::record([
            ("member", Value::Str("42".into())),
            ("stat", Value::Str("manner".into())),
            ("amount", Value::Int(7)),
            ("message", Value::Str("party.award".into())),
        ]);
        assert_eq!(
            award_row(&row),
            Some((
                CharId(42),
                Award {
                    stat: "manner".into(),
                    amount: 7,
                    message: "party.award".into(),
                }
            ))
        );
        let leading_zero = Value::record([
            ("member", Value::Str("042".into())),
            ("stat", Value::Str("manner".into())),
            ("amount", Value::Int(7)),
            ("message", Value::Str("party.award".into())),
        ]);
        assert_eq!(award_row(&leading_zero), None);

        let mut stats = vec![StoredStat { id: 3, value: 5 }];
        raise_stat(&mut stats, 3, 2);
        raise_stat(&mut stats, 4, 9);
        raise_stat(&mut stats, 3, u32::MAX);
        assert_eq!(
            stats,
            [
                StoredStat {
                    id: 3,
                    value: i32::MAX
                },
                StoredStat { id: 4, value: 9 }
            ]
        );
        assert!((horizontal([0.0, 50.0, 0.0], [3.0, -7.0, 4.0]) - 5.0).abs() < 1e-9);
    }

    /// NQS-071: a world session holds at most 64 rows (eight calls of eight); the rows past that
    /// are dropped (with a warning), and the held ones keep their order.
    #[test]
    fn nqs_071_held_rows_are_capped() {
        let award = |amount| Award {
            stat: "manner".into(),
            amount,
            message: "party.award".into(),
        };
        let mut held = Vec::new();
        for call in 0..9 {
            hold(
                &mut held,
                CharId(7),
                (0..8).map(|row| award(call * 8 + row)).collect(),
            );
        }
        assert_eq!(held.len(), MAX_HELD_ROWS);
        assert_eq!(held, (0..64).map(award).collect::<Vec<_>>());
        hold(&mut held, CharId(7), vec![award(99)]);
        assert_eq!(held.len(), MAX_HELD_ROWS);
    }
}
