//! WAR-095 ballots, periods and the next opening's destination.

use std::collections::{BTreeMap, BTreeSet};

use cs_proto::{EntityId, MapVoteReply, MapVoteReplyOp, MapVoteRequest, MapVoteRequestOp, MapVotes, WkcCode};
use cs_script::Value;
use cs_storage::{
    Character, StorageHandle, WarInstance, WorldId, ZoneId,
    rulers::{Change, MapVote},
};
use serde::Deserialize;

use crate::{clans::api::RankingSubject, content::ContentError, zone::Simulation};

use super::{
    Error, Wars, World,
    data::{Definition, toml_value},
    rulers::failed,
};

const DAY: i64 = 86_400;

#[derive(Deserialize)]
pub(super) struct Settings {
    pub war: u16,
    pub zones: Vec<ZoneId>,
    opens: i64,
    closes: i64,
}

impl Settings {
    pub(super) fn load(
        profile: &cs_profile::Profile,
        zones: Option<&cs_formats::table::Table>,
    ) -> Result<Option<Self>, ContentError> {
        let Some(value @ cs_profile::ProfileValue::Record(_)) = profile.get("ruler.map_vote") else {
            return Ok(None);
        };
        let settings: Self = toml_value(value)
            .try_into()
            .map_err(|error| ContentError::Profile(format!("ruler.map_vote: {error}")))?;
        if settings.zones.is_empty()
            || settings.zones.len() > 8
            || settings.zones.iter().collect::<BTreeSet<_>>().len() != settings.zones.len()
            || !(0..DAY).contains(&settings.opens)
            || !(0..DAY).contains(&settings.closes)
        {
            return Err(ContentError::Profile(
                "invalid ruler.map_vote zones or daily times".into(),
            ));
        }
        settings.validate(profile, zones)?;
        Ok(Some(settings))
    }

    fn validate(
        &self,
        profile: &cs_profile::Profile,
        zones: Option<&cs_formats::table::Table>,
    ) -> Result<(), ContentError> {
        let war_exists = profile
            .list("war.definitions")
            .unwrap_or_default()
            .iter()
            .any(|value| {
                matches!(value, cs_profile::ProfileValue::Record(fields)
                if fields.get("id") == Some(&cs_profile::ProfileValue::Int(i64::from(self.war))))
            });
        if !war_exists {
            return Err(ContentError::Profile(
                "ruler.map_vote references an unknown war".into(),
            ));
        }
        for &zone in &self.zones {
            if !zones.is_some_and(|zones| zones.find(u32::from(zone)).is_some()) {
                return Err(ContentError::Profile(
                    "ruler.map_vote references an unknown zone".into(),
                ));
            }
        }
        Ok(())
    }

    fn period(&self, time: i64, offset_minutes: i16) -> (i64, i64) {
        let offset = i64::from(offset_minutes) * 60;
        let realm = time + offset;
        let starts = (realm - self.opens).div_euclid(DAY) * DAY + self.opens - offset;
        let len = (self.closes - self.opens - 1).rem_euclid(DAY) + 1;
        (starts, starts + len)
    }

    fn tally(&self, vote: &MapVote) -> Vec<MapVotes> {
        let mut counts = BTreeMap::<_, u32>::new();
        for &zone in vote.votes.values() {
            let count = counts.entry(zone).or_default();
            *count = count.saturating_add(1);
        }
        self.zones
            .iter()
            .map(|&zone| MapVotes {
                zone,
                votes: counts.get(&zone).copied().unwrap_or_default(),
            })
            .collect()
    }

    fn close(&self, vote: &mut MapVote) {
        if vote.counted {
            return;
        }
        if let Some(top) = self
            .tally(vote)
            .into_iter()
            .rev()
            .max_by_key(|result| result.votes)
            .filter(|top| top.votes != 0)
        {
            vote.winner = Some((vote.starts, top.zone));
        }
        vote.counted = true;
    }
}

impl Wars {
    pub(super) async fn advance_map_vote(
        &self,
        storage: &StorageHandle,
        world: WorldId,
        runtime: &World,
        now: i64,
    ) -> Result<(), Error> {
        let Some(settings) = &self.data.rulers.map_vote else {
            return Ok(());
        };
        let _guard = runtime.ruler_writes.lock().await;
        let (starts, ends) = settings.period(now, self.settings.utc_offset_minutes);
        let before = runtime.ruler_state().maps.get(&settings.war).cloned();
        let mut vote = before.clone().unwrap_or(MapVote {
            starts,
            ..MapVote::default()
        });
        if vote.starts < starts {
            settings.close(&mut vote);
            vote = MapVote {
                starts,
                winner: vote.winner,
                ..MapVote::default()
            };
        }
        if now >= ends {
            settings.close(&mut vote);
        }
        if before.as_ref() != Some(&vote) {
            self.write_rulers(
                storage,
                world,
                runtime,
                Change {
                    map: Some((settings.war, vote)),
                    ..Change::default()
                },
            )
            .await?;
        }
        Ok(())
    }

    pub(crate) fn open_map_vote(&self, world: WorldId, character: &Character, npc: EntityId) -> MapVoteReply {
        let mut reply = self.map_reply(character, npc, MapVoteReplyOp::Open);
        if self.worlds.contains_key(&world)
            && character.nation != 0
            && let Some(settings) = &self.data.rulers.map_vote
        {
            reply.code = WkcCode::Ok;
            let now = self.wall_time();
            let (_, ends) = settings.period(now, self.settings.utc_offset_minutes);
            reply.closes_in = Some(ends.saturating_sub(now).max(0) as u32);
        }
        reply
    }

    fn map_reply(&self, character: &Character, npc: EntityId, op: MapVoteReplyOp) -> MapVoteReply {
        let voted = self.worlds.get(&character.world).and_then(|runtime| {
            let settings = self.data.rulers.map_vote.as_ref()?;
            let (starts, _) = settings.period(self.wall_time(), self.settings.utc_offset_minutes);
            let state = runtime.ruler_state();
            let row = state.maps.get(&settings.war).filter(|row| row.starts == starts)?;
            row.votes.get(&character.id).copied()
        });
        MapVoteReply {
            npc,
            op,
            code: WkcCode::NotAllowed,
            closes_in: None,
            zones: Vec::new(),
            voted,
        }
    }

    pub(crate) async fn map_vote(
        &self,
        simulation: &Simulation,
        character: &Character,
        view: Value,
        request: MapVoteRequest,
        allowed: bool,
    ) -> MapVoteReply {
        let op = match request.op {
            MapVoteRequestOp::Time => MapVoteReplyOp::Time,
            MapVoteRequestOp::Maps => MapVoteReplyOp::Maps,
            MapVoteRequestOp::Vote => MapVoteReplyOp::Vote,
        };
        let mut reply = self.map_reply(character, request.npc, op);
        if allowed
            && character.nation != 0
            && let Some(runtime) = self.worlds.get(&character.world)
            && let Some(settings) = &self.data.rulers.map_vote
        {
            let result = self
                .apply_map_vote(
                    simulation, runtime, settings, character, view, request, &mut reply,
                )
                .await;
            reply.code = result.unwrap_or_else(failed);
        }
        reply
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "request and projected reply are separate"
    )]
    async fn apply_map_vote(
        &self,
        simulation: &Simulation,
        runtime: &World,
        settings: &Settings,
        character: &Character,
        view: Value,
        request: MapVoteRequest,
        reply: &mut MapVoteReply,
    ) -> Result<WkcCode, Error> {
        let now = self.wall_time();
        self.advance_map_vote(&simulation.storage, character.world, runtime, now)
            .await?;
        let _guard = runtime.ruler_writes.lock().await;
        let (starts, ends) = settings.period(now, self.settings.utc_offset_minutes);
        let Some(mut vote) = runtime
            .ruler_state()
            .maps
            .get(&settings.war)
            .cloned()
            .filter(|row| row.starts == starts)
        else {
            return Ok(WkcCode::NotOpen);
        };
        reply.closes_in = Some(ends.saturating_sub(now).max(0) as u32);
        reply.voted = vote.votes.get(&character.id).copied();
        match request.op {
            MapVoteRequestOp::Time if request.zone.is_none() => {}
            MapVoteRequestOp::Maps if request.zone.is_none() => reply.zones = settings.tally(&vote),
            MapVoteRequestOp::Vote => {
                if !self
                    .data
                    .definitions
                    .get(&settings.war)
                    .is_some_and(|war| war.nations.is_empty() || war.nations.contains(&character.nation))
                {
                    return Ok(WkcCode::NotAllowed);
                }
                if now >= ends {
                    return Ok(WkcCode::NotOpen);
                }
                let Some(zone) = request.zone.filter(|zone| settings.zones.contains(zone)) else {
                    return Ok(WkcCode::NotAllowed);
                };
                let place = self
                    .data
                    .rulers
                    .map_ranking
                    .and_then(|ranking| {
                        simulation
                            .clans(character.world)?
                            .ranking_place(ranking, RankingSubject::Character(character.id))
                    })
                    .filter(|place| (1..=1000).contains(&place.place))
                    .map(|place| place.place);
                let rule = self
                    .call_rule(
                        "map_voter",
                        &[view, place.map_or(Value::Nil, |place| Value::Int(place.into()))],
                    )
                    .await;
                if !rule.and_then(|value| value.as_bool()).unwrap_or(place.is_some()) {
                    return Ok(WkcCode::NotAllowed);
                }
                if reply.voted.is_some() {
                    return Ok(WkcCode::Already);
                }
                vote.votes.insert(character.id, zone);
                reply.zones = settings.tally(&vote);
                self.write_rulers(
                    &simulation.storage,
                    character.world,
                    runtime,
                    Change {
                        map: Some((settings.war, vote)),
                        ..Change::default()
                    },
                )
                .await?;
                reply.voted = Some(zone);
            }
            _ => return Ok(WkcCode::NotAllowed),
        }
        Ok(WkcCode::Ok)
    }

    pub(super) fn voted_zone(&self, runtime: &World, war: u16) -> Option<ZoneId> {
        runtime.ruler_state().maps.get(&war)?.winner.map(|(_, zone)| zone)
    }

    pub(super) fn active_definition<'a>(
        &'a self,
        default: &'a Definition,
        instance: &WarInstance,
    ) -> &'a Definition {
        instance
            .progress
            .first_zone
            .and_then(|zone| self.voted_definition(default.id, zone))
            .unwrap_or(default)
    }

    pub(super) fn voted_definition(&self, war: u16, zone: ZoneId) -> Option<&Definition> {
        self.data
            .voted_definitions
            .get(&zone)
            .filter(|definition| definition.id == war)
    }
}

pub(super) fn definitions(
    settings: &Settings,
    definitions: &mut BTreeMap<u16, Definition>,
    zones: &BTreeMap<ZoneId, super::data::Zone>,
) -> Result<BTreeMap<ZoneId, Definition>, ContentError> {
    let war = definitions
        .get_mut(&settings.war)
        .ok_or_else(|| ContentError::Profile("ruler.map_vote references an unknown war".into()))?;
    // Ballot candidates only occupy the first slot. Keep any other configured zones.
    if let Some(first) = war.zones.first().copied() {
        war.zones
            .retain(|zone| *zone != first && !settings.zones.contains(zone));
        war.zones.insert(0, first);
    }
    settings
        .zones
        .iter()
        .map(|&zone| {
            if !zones.contains_key(&zone) {
                return Err(ContentError::Profile(
                    "ruler.map_vote references an unknown zone".into(),
                ));
            }
            let mut result = war.clone();
            if let Some(first) = result.zones.first_mut() {
                *first = zone;
            }
            Ok((zone, result))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_war_11_equal_map_times_close_and_reopen_at_six_realm_time() {
        let settings = Settings {
            war: 7,
            zones: vec![3, 2],
            opens: 21_600,
            closes: 21_600,
        };
        let cutoff = 10 * DAY + settings.opens - 2 * 3600;
        assert_eq!(settings.period(cutoff - 1, 120), (cutoff - DAY, cutoff));
        assert_eq!(settings.period(cutoff, 120), (cutoff, cutoff + DAY));
        assert_eq!(settings.period(cutoff + DAY - 1, 120), (cutoff, cutoff + DAY));
        assert_eq!(
            settings.period(cutoff + DAY, 120),
            (cutoff + DAY, cutoff + 2 * DAY)
        );
    }

    #[test]
    fn t_war_11_daily_map_period_wraps_realm_midnight() {
        let settings = Settings {
            war: 7,
            zones: vec![3, 2],
            opens: 22 * 3600,
            closes: 6 * 3600,
        };
        let utc = |hour: i64| 10 * DAY + hour * 3600;
        assert_eq!(settings.period(utc(20), 120), (utc(20), utc(28)));
        assert_eq!(settings.period(utc(26), 120), (utc(20), utc(28)));
        assert_eq!(settings.period(utc(28) - 1, 120), (utc(20), utc(28)));
        assert_eq!(settings.period(utc(28), 120), (utc(20), utc(28)));
        assert_eq!(settings.period(utc(44) - 1, 120), (utc(20), utc(28)));
        assert_eq!(settings.period(utc(44), 120), (utc(44), utc(52)));

        let mut vote = MapVote {
            starts: utc(20),
            votes: BTreeMap::from([(cs_storage::CharId(1), 3), (cs_storage::CharId(2), 2)]),
            ..MapVote::default()
        };
        settings.close(&mut vote);
        assert_eq!(vote.winner, Some((utc(20), 3)));
    }
}
