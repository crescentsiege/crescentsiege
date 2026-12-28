//! CSS-158 adapters for the world war service.

use super::{
    ChangeReply, Planned,
    api::{ClanError, ClanService},
};
use cs_proto::SocialCode;
use cs_storage::{CharId, WarCommander};

impl ClanService {
    pub(crate) fn ranked_war_chiefs(&self, nation: u8, duty: u8) -> Vec<(CharId, WarCommander)> {
        let state = self.0.lock();
        if !self.0.settings.duty(duty).is_some_and(|row| row.external) {
            return Vec::new();
        }
        let mut groups: Vec<_> = state
            .clans
            .values()
            .filter(|group| group.record.nation == nation && group.record.ranking != 0)
            .collect();
        groups.sort_by_key(|group| (group.record.ranking, group.record.id));
        groups
            .into_iter()
            .filter_map(|group| {
                let chief = group.members.get(&group.record.chief)?;
                Some((
                    chief.character,
                    WarCommander {
                        clan: group.record.id,
                        nation,
                        duty,
                        previous: chief.duty,
                        clan_name: group.record.name.clone(),
                        name: chief.name.clone(),
                        appointed: false,
                    },
                ))
            })
            .collect()
    }

    pub(crate) async fn war_commander_duty(
        &self,
        id: CharId,
        commander: &WarCommander,
        appoint: bool,
    ) -> Result<(), ClanError> {
        self.edit(|state| {
            let stale = ClanError::Refused(SocialCode::Stale);
            let group = state
                .group(id)
                .filter(|group| group.record.id == commander.clan)
                .ok_or(stale)?;
            let mut member = group.members.get(&id).cloned().ok_or(stale)?;
            let (expected, duty) = if appoint {
                (commander.previous, commander.duty)
            } else {
                (commander.duty, commander.previous)
            };
            if group.record.chief != id || member.duty != expected {
                return Err(stale);
            }
            let target = self
                .0
                .settings
                .duty(duty)
                .filter(|row| row.external == appoint)
                .ok_or(ClanError::Refused(SocialCode::NoPermission))?;
            if target.max != 0 && group.duty_count(duty, id) >= usize::from(target.max) {
                return Err(ClanError::Refused(SocialCode::ClanFull));
            }
            member.duty = duty;
            let mut change = group.change();
            change.upsert.push(member.clone());
            Ok((Planned::update(None, change, ChangeReply::Duty(member)), ()))
        })
        .await
    }

    pub(crate) fn is_war_commander(&self, id: CharId, commander: &WarCommander) -> bool {
        let state = self.0.lock();
        state.group(id).is_some_and(|group| {
            group.record.id == commander.clan
                && group.record.chief == id
                && group
                    .members
                    .get(&id)
                    .is_some_and(|member| member.duty == commander.duty)
        })
    }
}

impl ClanService {
    pub(super) fn war_ranking(
        &self,
        state: &super::State,
        id: u8,
        snapshot: &cs_storage::rankings::Snapshot,
    ) {
        self.0.wars.war_board_ranking(self.0.world, id, snapshot, |id| {
            let clan = &state.clans.get(&id)?.record;
            Some(cs_proto::ClanTag {
                clan: id,
                name: clan.name.clone(),
                symbol: clan.symbol.version,
            })
        });
    }
}

impl ClanService {
    pub(super) fn reserve_battle(
        &self,
        conflict: &super::store::Conflict,
        zone: cs_storage::ZoneId,
    ) -> Result<Option<crate::war::battles::Reservation>, SocialCode> {
        if !conflict.battle {
            return Ok(None);
        }
        let battles = self.0.wars.battles(self.0.world).ok_or(SocialCode::Unavailable)?;
        // WAR-082 (Q-2490): a battle that only moves shares its place with any number of others.
        if battles.moves_only() {
            return if battles.move_place() {
                Ok(None)
            } else {
                Err(SocialCode::Unavailable)
            };
        }
        battles
            .reserve(conflict.id, conflict.clans, zone)
            .map(Some)
            .map_err(|_| SocialCode::Unavailable)
    }

    /// WAR-082 (Q-2490): whether an accepted clan battle only moves its members.
    pub(super) fn battle_moves_only(&self) -> bool {
        self.0
            .wars
            .battles(self.0.world)
            .is_some_and(|battles| battles.moves_only())
    }

    /// WAR-082 (Q-2490): the war spec moves `from`, `to` and the idle members of `clans`.
    pub(super) fn queue_battle_move(&self, from: CharId, to: CharId, clans: [u32; 2]) {
        if let Some(battles) = self.0.wars.battles(self.0.world) {
            battles.queue_move(from, to, clans);
        }
    }

    pub(super) fn war_conflict_started(
        &self,
        id: u64,
        conflict: &super::store::Conflict,
        effect: &ChangeReply,
    ) -> i64 {
        if let Some(battles) = self.0.wars.battles(self.0.world) {
            if let ChangeReply::Conflict {
                reservation: Some(place),
                ..
            } = effect
            {
                battles.start(place.clone().for_conflict(id));
                return 0;
            }
            battles.register_war(id, conflict.clans);
        }
        self.0.settings.war.duration
    }

    pub(super) fn restore_war_conflict(&self, conflict: &super::store::Conflict) -> i64 {
        if let Some(battles) = self.0.wars.battles(self.0.world) {
            if conflict.battle && battles.configured() {
                battles.interrupted(conflict.id);
                return 0;
            }
            battles.register_war(conflict.id, conflict.clans);
        }
        self.0.settings.war.duration
    }

    pub(super) fn war_conflict_ended(&self, id: u64) {
        if let Some(battles) = self.0.wars.battles(self.0.world) {
            battles.finished(id);
        }
    }

    pub(super) fn war_scores(&self, id: u64) -> super::api::ConflictScores {
        self.0
            .wars
            .battles(self.0.world)
            .and_then(|battles| battles.scores(id))
            .unwrap_or_default()
    }

    pub(crate) fn record_war_kill(&self, striker: CharId, victim: CharId) {
        let state = self.0.lock();
        let Some((&a, &b)) = state.membership.get(&striker).zip(state.membership.get(&victim)) else {
            return;
        };
        if a != b
            && let Some(conflict) = state.conflict(a).filter(|conflict| conflict.clans.contains(&b))
            && let Some(battles) = self.0.wars.battles(self.0.world)
        {
            battles.record_kill(conflict.id, a);
        }
    }

    pub(crate) fn war_relation(&self, a: CharId, b: CharId) -> super::api::ClanRelation {
        let state = self.0.lock();
        state.clan_relation(
            state.membership.get(&a).copied().unwrap_or_default(),
            state.membership.get(&b).copied().unwrap_or_default(),
        )
    }

    pub(crate) fn battle_rosters(
        &self,
        [a, b]: [u32; 2],
    ) -> Option<([CharId; 2], [Vec<crate::zone::ZoneSession>; 2])> {
        let state = self.0.lock();
        let groups = [state.clans.get(&a)?, state.clans.get(&b)?];
        Some((
            groups.map(|group| group.record.chief),
            groups.map(|group| {
                group
                    .members
                    .keys()
                    .filter_map(|id| state.online.get(id).cloned())
                    .collect()
            }),
        ))
    }
}

#[cfg(feature = "test-hooks")]
impl ClanService {
    pub(crate) fn replay_war_chief(&self, id: CharId, duty: u8) -> Option<WarCommander> {
        let state = self.0.lock();
        let group = state.group(id)?;
        let chief = group.members.get(&id)?;
        (group.record.chief == id && self.0.settings.duty(duty).is_some_and(|row| row.external)).then(|| {
            WarCommander {
                clan: group.record.id,
                nation: group.record.nation,
                duty,
                previous: chief.duty,
                clan_name: group.record.name.clone(),
                name: chief.name.clone(),
                appointed: false,
            }
        })
    }
}
