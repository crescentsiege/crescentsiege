use std::time::Duration;

use cs_profile::Profile;
use cs_proto::{
    ClanWarAnswer, ClanWarChallenged, ClanWarDeclare, ClanWarKind, ClanWarPhase, ClanWarResult, ClanWarState,
};
use cs_script::Value;
use cs_storage::ZoneId;

use super::{
    api::{ClanRelation, ClanService, ConflictScores},
    requests::rule_clan,
    *,
};

#[derive(Debug)]
pub(super) struct Settings {
    nation: Nation,
    zones: BTreeSet<ZoneId>,
    answer_timeout: Duration,
    pub(super) duration: i64,
    record_on_entry: bool,
    record_days: i64,
}

#[derive(Debug)]
enum Nation {
    Any,
    Same,
    Other,
}

impl Settings {
    pub(super) fn load(p: &Profile) -> Self {
        Self {
            nation: match p.str("clans.war.nation") {
                Some("any") => Nation::Any,
                Some("other") => Nation::Other,
                _ => Nation::Same,
            },
            zones: super::settings::list(p, "clans.war.zones"),
            answer_timeout: Duration::from_secs_f64(p.float("clans.war.answer_timeout").unwrap_or(30.0)),
            duration: p.float("clans.war.duration").unwrap_or(3600.0).ceil() as i64,
            record_on_entry: p.bool("clans.war.record_on_entry").unwrap_or(false),
            record_days: p.int("clans.war.record_days").unwrap_or(7),
        }
    }
}

#[derive(Debug)]
pub(super) struct Challenge {
    pub(super) conflict: store::Conflict,
    pub(super) from: CharId,
    zone: ZoneId,
    pub(super) to: CharId,
    expires: Instant,
}

pub(super) fn action(battle: bool) -> SocialAction {
    if battle {
        SocialAction::ClanBattle
    } else {
        SocialAction::ClanWar
    }
}

pub(super) fn opponent(war: &store::Conflict, clan: u32) -> u32 {
    let [a, b] = war.clans;
    if clan == a { b } else { a }
}

pub(super) fn loss(war: &store::Conflict, clan: u32, time: i64, by_surrender: bool) -> store::ConflictEnd {
    let [a, _] = war.clans;
    store::ConflictEnd {
        id: war.id,
        clans: war.clans,
        time,
        outcome: if clan == a {
            store::Outcome::WinB
        } else {
            store::Outcome::WinA
        },
        by_surrender,
    }
}

impl ClanService {
    pub(super) fn start_plan(
        &self,
        conflict: store::Conflict,
        actor: Option<CharId>,
        reservation: Option<crate::war::battles::Reservation>,
    ) -> Planned {
        let (clans, battle) = (conflict.clans, conflict.battle);
        Planned::conflict(
            store::Request::StartConflict {
                world: self.0.world,
                conflict,
            },
            clans,
            actor,
            battle,
            ConflictScores::default(),
            reservation,
        )
    }

    pub(super) fn end_plan(
        war: &store::Conflict,
        end: store::ConflictEnd,
        actor: Option<CharId>,
        scores: ConflictScores,
    ) -> Planned {
        Planned::conflict(
            store::Request::EndConflict(end),
            war.clans,
            actor,
            war.battle,
            scores,
            None,
        )
    }

    pub(super) fn declare(
        &self,
        state: &mut State,
        actor: &Actor<'_>,
        q: ClanWarDeclare,
        now: Instant,
        utc: i64,
    ) -> Result<(), SocialCode> {
        let from = actor.session.char_id;
        let group = state.group(from).ok_or(SocialCode::NotInClan)?;
        let source = group.members.get(&from).ok_or(SocialCode::NotInClan)?;
        let settings = &self.0.settings;
        if !settings.permits(source.duty, "clan_war") {
            return Err(SocialCode::NoPermission);
        }
        if !settings.feature(
            group.record.tier,
            if q.kind == ClanWarKind::Battle {
                "clan_battle"
            } else {
                "clan_war"
            },
        ) {
            return Err(SocialCode::TierTooLow);
        }
        let target = state
            .online
            .values()
            .find(|peer| {
                actor.addresses(peer)
                    && match q.target {
                        Some(entity) => {
                            peer.entity == entity
                                && (actor.nearby.contains(&entity) || entity == actor.session.entity)
                        }
                        None => q
                            .name
                            .as_ref()
                            .is_some_and(|name| fold_name(name) == fold_name(&peer.name())),
                    }
            })
            .ok_or(SocialCode::Offline)?;
        if target.state.borrow().hp == 0 {
            return Err(SocialCode::Dead);
        }
        let other = state.group(target.char_id).ok_or(SocialCode::NotMember)?;
        let same = group.record.nation == other.record.nation;
        if matches!(settings.war.nation, Nation::Same) && !same
            || matches!(settings.war.nation, Nation::Other) && same
        {
            return Err(SocialCode::OtherNation);
        }
        if !settings.war.zones.is_empty() && !settings.war.zones.contains(&actor.zone) {
            return Err(SocialCode::WrongZone);
        }
        let conflict = state.prepare_conflict(q.kind, group.record.id, other.record.id, utc)?;
        if conflict
            .clans
            .iter()
            .any(|clan| state.challenge_by_clan.contains_key(clan))
        {
            return Err(SocialCode::InProgress);
        }
        self.reserve_battle(&conflict, actor.zone)?;
        let to = if state.online.contains_key(&other.record.chief) {
            other.record.chief
        } else {
            other
                .members
                .values()
                .filter(|member| {
                    state.online.contains_key(&member.character) && settings.permits(member.duty, "clan_war")
                })
                .min_by_key(|member| (settings.sort(member.duty), member.joined, member.character))
                .ok_or(SocialCode::Offline)?
                .character
        };
        // CSS-101: a challenge to a character who blocks the challenger is declined without asking.
        if state
            .online
            .get(&to)
            .is_some_and(|recipient| recipient.declines(from, actor.session.gm_level(), settings.blocks_max))
        {
            return Err(SocialCode::Declined);
        }
        let chief = group
            .members
            .get(&group.record.chief)
            .ok_or(SocialCode::NotMember)?
            .name
            .clone();
        let from_clan = group.record.id;
        let expires = now + settings.war.answer_timeout;
        loop {
            state.next_invite = state.next_invite.wrapping_add(1).max(1);
            if !state.challenges.contains_key(&state.next_invite) {
                break;
            }
        }
        let id = state.next_invite;
        let [clan, _] = &conflict.names;
        state.send(
            to,
            ServerMessage::ClanWarChallenged(ClanWarChallenged {
                challenge: id,
                kind: q.kind,
                clan: clan.clone(),
                chief,
            }),
        );
        state.send(
            from,
            state.war_message(&conflict, from_clan, ClanWarPhase::Pending),
        );
        for clan in conflict.clans {
            state.challenge_by_clan.insert(clan, id);
        }
        state.challenge_deadlines.insert((expires, id));
        state.challenges.insert(
            id,
            Challenge {
                conflict,
                from,
                zone: actor.zone,
                to,
                expires,
            },
        );
        Ok(())
    }

    pub(super) fn answer_war(
        &self,
        state: &mut State,
        id: CharId,
        q: ClanWarAnswer,
        now: Instant,
        utc: i64,
    ) -> Result<Option<Planned>, SocialCode> {
        if !state
            .challenges
            .get(&q.challenge)
            .is_some_and(|war| war.to == id && war.expires > now)
        {
            return Ok(None);
        }
        let Some(war) = state.take_challenge(q.challenge) else {
            return Ok(None);
        };
        if !q.accept {
            state.announce_challenge(&war, ClanWarPhase::Declined);
            return Ok(None);
        }
        let [a, b] = war.conflict.clans;
        let from = state
            .member(war.from)
            .filter(|member| member.clan == a && self.0.settings.permits(member.duty, "clan_war"))
            .ok_or(SocialCode::NotMember)?;
        let target = state
            .member(id)
            .filter(|member| member.clan == b)
            .ok_or(SocialCode::NotMember)?;
        let group = state.clans.get(&a).ok_or(SocialCode::NotFound)?;
        if state
            .clans
            .get(&b)
            .is_none_or(|group| group.record.chief != target.character)
            && !self.0.settings.permits(target.duty, "clan_war")
        {
            return Err(SocialCode::NoPermission);
        }
        if !state.online.contains_key(&from.character) {
            return Err(SocialCode::Offline);
        }
        let kind = if war.conflict.battle {
            ClanWarKind::Battle
        } else {
            ClanWarKind::War
        };
        let feature = if war.conflict.battle {
            "clan_battle"
        } else {
            "clan_war"
        };
        if !self.0.settings.feature(group.record.tier, feature) {
            return Err(SocialCode::TierTooLow);
        }
        let ready = state.prepare_conflict(kind, a, b, utc)?;
        if ready.battle && self.battle_moves_only() {
            // WAR-082 (Q-2490): accepting a battle that only moves records nothing and adds no
            // relation; the two get `begun` and the war spec moves them and their idle members.
            self.reserve_battle(&ready, war.zone)?;
            state.send(war.from, state.war_message(&ready, a, ClanWarPhase::Begun));
            state.send(id, state.war_message(&ready, b, ClanWarPhase::Begun));
            self.queue_battle_move(war.from, id, ready.clans);
            return Ok(None);
        }
        let place = self.reserve_battle(&ready, war.zone)?;
        Ok(Some(self.start_plan(ready, Some(id), place)))
    }

    pub(super) fn withdraw_war(&self, state: &mut State, id: CharId) -> Result<(), SocialCode> {
        let clan = state.membership.get(&id).ok_or(SocialCode::NotInProgress)?;
        let key = state
            .challenge_by_clan
            .get(clan)
            .copied()
            .ok_or(SocialCode::NotInProgress)?;
        if state.challenges.get(&key).is_some_and(|war| war.from != id) {
            return Err(SocialCode::NoPermission);
        }
        let war = state.take_challenge(key).ok_or(SocialCode::NotInProgress)?;
        state.announce_challenge(&war, ClanWarPhase::Withdrawn);
        Ok(())
    }

    pub(super) fn surrender(&self, state: &State, id: CharId, utc: i64) -> Result<Planned, SocialCode> {
        let member = state.member(id).ok_or(SocialCode::NotInProgress)?;
        let war = state.conflict(member.clan).ok_or(SocialCode::NotInProgress)?;
        if !self.0.settings.permits(member.duty, "clan_war") {
            return Err(SocialCode::NoPermission);
        }
        Ok(Self::end_plan(
            war,
            loss(war, member.clan, utc, true),
            Some(id),
            self.war_scores(war.id),
        ))
    }

    pub(super) fn tick_conflicts(&self, state: &mut State, now: Instant, utc: i64) {
        while let Some(&(expires, id)) = state.challenge_deadlines.first() {
            if expires > now {
                break;
            }
            if let Some(war) = state.take_challenge(id) {
                state.announce_challenge(&war, ClanWarPhase::Declined);
            }
        }
        let Some(&(deadline, id)) = state.conflict_deadlines.first() else {
            return;
        };
        if deadline > utc {
            return;
        }
        let Some(war) = state.conflicts.get(&id) else {
            return;
        };
        if war.clans.iter().any(|clan| state.busy_clans.contains(clan)) {
            return;
        }
        let scores = self.war_scores(id);
        let outcome = self.timeout_outcome(state, war, &scores);
        let end = store::ConflictEnd {
            id,
            clans: war.clans,
            time: utc,
            outcome,
            by_surrender: false,
        };
        if let Ok(write) = self.begin(state, Self::end_plan(war, end, None, scores)) {
            let service = self.clone();
            tokio::spawn(async move {
                let _ = service.finish_api(write).await;
            });
        }
    }

    fn timeout_outcome(
        &self,
        state: &State,
        war: &store::Conflict,
        scores: &ConflictScores,
    ) -> store::Outcome {
        let [a, b] = war.clans;
        let clan = |id| {
            state.clans.get(&id).map_or(Value::Nil, |group| {
                rule_clan(
                    &group.record,
                    group.member_count(),
                    self.0.settings.member_max(group.record.tier),
                )
            })
        };
        let args = [
            Value::Enum(if war.battle { "battle" } else { "war" }.to_owned()),
            clan(a),
            clan(b),
            Value::map(war.clans.map(|id| {
                (
                    id.to_string(),
                    Value::Int(i64::from(*scores.kills_by_clan.get(&id).unwrap_or(&0))),
                )
            })),
            Value::map(
                scores
                    .scores
                    .iter()
                    .map(|(name, &score)| (name.clone(), Value::Int(score))),
            ),
        ];
        let result = self
            .0
            .rules
            .call_override("clan_war_result", &args)
            .map(|result| result.field("outcome").unwrap_or(result));
        match result.as_ref().and_then(Value::as_str) {
            Some("win_a") => store::Outcome::WinA,
            Some("win_b") => store::Outcome::WinB,
            _ => store::Outcome::Draw,
        }
    }

    pub(super) fn conflict_record(&self, state: &State, id: CharId) -> Option<ServerMessage> {
        if !self.0.settings.war.record_on_entry {
            return None;
        }
        let clan = *state.membership.get(&id)?;
        let war = state.finished_wars.get(&clan)?;
        let time = war.end.as_ref()?.time;
        let max_age = self.0.settings.war.record_days.saturating_mul(86_400);
        (crate::login::now().saturating_sub(time) <= max_age)
            .then(|| state.war_message(war, clan, ClanWarPhase::Record))
    }
}

impl State {
    pub(super) fn clan_relation(&self, a: u32, b: u32) -> ClanRelation {
        let (Some(a_group), Some(b_group)) = (self.clans.get(&a), self.clans.get(&b)) else {
            return ClanRelation::None;
        };
        if a == b {
            ClanRelation::Same
        } else if let Some(war) = self.conflict(a).filter(|war| opponent(war, a) == b) {
            if war.battle {
                ClanRelation::Battle
            } else {
                ClanRelation::War
            }
        } else if a_group.record.alliance != 0 && a_group.record.alliance == b_group.record.alliance {
            ClanRelation::Allied
        } else {
            ClanRelation::None
        }
    }

    pub(super) fn conflict(&self, clan: u32) -> Option<&store::Conflict> {
        self.conflicts.get(self.conflict_by_clan.get(&clan)?)
    }

    pub(super) fn challenge(&self, id: CharId) -> Option<&Challenge> {
        self.challenges
            .get(self.challenge_by_clan.get(self.membership.get(&id)?)?)
    }

    pub(super) fn prepare_conflict(
        &self,
        kind: ClanWarKind,
        a: u32,
        b: u32,
        started: i64,
    ) -> Result<store::Conflict, SocialCode> {
        let from = self.clans.get(&a).ok_or(SocialCode::NotFound)?;
        let to = self.clans.get(&b).ok_or(SocialCode::NotFound)?;
        if a == b || from.record.alliance != 0 && from.record.alliance == to.record.alliance {
            return Err(SocialCode::SelfTarget);
        }
        if self.conflict_by_clan.contains_key(&a) || self.conflict_by_clan.contains_key(&b) {
            return Err(SocialCode::InProgress);
        }
        Ok(store::Conflict {
            id: 0,
            battle: kind == ClanWarKind::Battle,
            clans: [a, b],
            names: [from.record.name.clone(), to.record.name.clone()],
            started,
            end: None,
        })
    }

    pub(super) fn add_conflict(&mut self, war: store::Conflict, duration: i64) {
        for clan in war.clans {
            self.conflict_by_clan.insert(clan, war.id);
            if let Some(id) = self.challenge_by_clan.get(&clan).copied()
                && let Some(challenge) = self.take_challenge(id)
                && challenge.conflict.clans != war.clans
            {
                self.announce_challenge(&challenge, ClanWarPhase::Withdrawn);
            }
        }
        if duration > 0 {
            self.conflict_deadlines
                .insert((war.started.saturating_add(duration), war.id));
        }
        self.conflicts.insert(war.id, war);
    }

    pub(super) fn apply_conflict_end(&mut self, end: &store::ConflictEnd) {
        let Some(mut war) = self.conflicts.remove(&end.id) else {
            return;
        };
        self.conflict_deadlines.retain(|&(_, id)| id != end.id);
        war.end = Some(end.clone());
        let winner = end.outcome.winner(end.clans);
        for clan in war.clans {
            self.conflict_by_clan.remove(&clan);
            if let Some(winner) = winner
                && let Some(group) = self.clans.get_mut(&clan)
            {
                if winner == clan {
                    group.record.wins = group.record.wins.saturating_add(1);
                } else {
                    group.record.losses = group.record.losses.saturating_add(1);
                }
            }
            self.finished_wars.insert(clan, war.clone());
        }
        self.announce_conflict(&war, ClanWarPhase::Ended);
    }

    pub(super) fn announce_conflict(&self, war: &store::Conflict, phase: ClanWarPhase) {
        for clan in war.clans {
            if let Some(group) = self.clans.get(&clan) {
                let message = self.war_message(war, clan, phase);
                for &id in group.members.keys() {
                    self.send(id, self.relations(id));
                    self.send(id, message.clone());
                }
            }
        }
    }

    fn war_message(&self, war: &store::Conflict, clan: u32, phase: ClanWarPhase) -> ServerMessage {
        let ([a, _], [name_a, name_b]) = (war.clans, &war.names);
        let record = self.clans.get(&clan).map(|group| &group.record);
        ServerMessage::ClanWarState(ClanWarState {
            kind: if war.battle {
                ClanWarKind::Battle
            } else {
                ClanWarKind::War
            },
            state: phase,
            opponent: opponent(war, clan),
            opponent_name: if clan == a { name_b.clone() } else { name_a.clone() },
            result: war.end.as_ref().map(|end| match end.outcome.winner(war.clans) {
                None => ClanWarResult::Draw,
                Some(winner) if winner == clan => ClanWarResult::Won,
                Some(_) => ClanWarResult::Lost,
            }),
            by_surrender: war.end.as_ref().is_some_and(|end| end.by_surrender),
            wins: record.map_or(0, |clan| clan.wins),
            losses: record.map_or(0, |clan| clan.losses),
        })
    }

    fn take_challenge(&mut self, id: u32) -> Option<Challenge> {
        let war = self.challenges.remove(&id)?;
        self.challenge_deadlines.remove(&(war.expires, id));
        for clan in war.conflict.clans {
            self.challenge_by_clan.remove(&clan);
        }
        Some(war)
    }

    fn announce_challenge(&self, war: &Challenge, phase: ClanWarPhase) {
        let [a, b] = war.conflict.clans;
        self.send(war.from, self.war_message(&war.conflict, a, phase));
        self.send(war.to, self.war_message(&war.conflict, b, phase));
    }

    pub(super) fn cancel_clan_challenge(&mut self, clan: u32) {
        if let Some(key) = self.challenge_by_clan.get(&clan).copied()
            && let Some(war) = self.take_challenge(key)
        {
            self.announce_challenge(&war, ClanWarPhase::Withdrawn);
        }
    }

    pub(super) fn depart_challenges(&mut self, id: CharId) {
        let Some(key) = self
            .membership
            .get(&id)
            .and_then(|clan| self.challenge_by_clan.get(clan))
            .copied()
        else {
            return;
        };
        if self
            .challenges
            .get(&key)
            .is_some_and(|war| war.from == id || war.to == id)
            && let Some(war) = self.take_challenge(key)
        {
            self.announce_challenge(&war, ClanWarPhase::Declined);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add_clan(state: &mut State, id: u32, alliance: u32) {
        let mut record = Clan::new(1, format!("Clan {id}"), CharId(u64::from(id)), 1, 5, 0);
        record.id = id;
        record.alliance = alliance;
        state.clans.insert(
            id,
            Group {
                record,
                members: BTreeMap::new(),
            },
        );
    }

    #[test]
    fn relation_distinguishes_absent_same_allied_and_conflict_kinds() {
        let mut state = State::default();
        add_clan(&mut state, 1, 1);
        add_clan(&mut state, 2, 1);
        add_clan(&mut state, 3, 0);
        assert_eq!(state.clan_relation(0, 0), ClanRelation::None);
        assert_eq!(state.clan_relation(1, 1), ClanRelation::Same);
        assert_eq!(state.clan_relation(2, 1), ClanRelation::Allied);
        assert_eq!(state.clan_relation(1, 3), ClanRelation::None);
        assert_eq!(
            state.prepare_conflict(ClanWarKind::War, 1, 2, 0).unwrap_err(),
            SocialCode::SelfTarget
        );
        for (kind, relation) in [
            (ClanWarKind::War, ClanRelation::War),
            (ClanWarKind::Battle, ClanRelation::Battle),
        ] {
            let mut war = state.prepare_conflict(kind, 3, 1, 0).unwrap();
            war.id = 19;
            state.add_conflict(war.clone(), 60);
            assert_eq!(state.clan_relation(1, 3), relation);
            assert_eq!(state.clan_relation(3, 1), relation);
            let end = loss(&war, 3, 1, true);
            assert_eq!(end.outcome, store::Outcome::WinB);
            state.apply_conflict_end(&end);
            assert_eq!(state.clan_relation(3, 1), ClanRelation::None);
            assert!(state.conflict_deadlines.is_empty());
        }
        assert_eq!(state.clans.get(&1).unwrap().record.wins, 2);
        assert_eq!(state.clans.get(&3).unwrap().record.losses, 2);
    }
}
