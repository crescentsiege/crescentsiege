use std::time::Duration;

use cs_proto::{AllianceAnswer, AllianceClan, AllianceInvited, AllianceList, AllianceOfficer, EntityId};

use super::{api::ClanService, requests::member_order, settings::clean, *};

#[derive(Debug)]
pub(crate) struct Invitation {
    clan: u32,
    target: u32,
    pub(super) from: CharId,
    pub(super) to: CharId,
    pub(super) name: String,
    expires: Instant,
}

impl ClanService {
    fn alliance_checks(
        &self,
        state: &State,
        from: CharId,
        to: CharId,
        invited: bool,
    ) -> Result<(u32, u32), SocialCode> {
        let source = state.member(from).ok_or(SocialCode::NotInClan)?;
        let group = state.clans.get(&source.clan).ok_or(SocialCode::NotInClan)?;
        let settings = &self.0.settings;
        if !settings.permits(source.duty, "alliance")
            || !matches!(group.record.alliance, 0) && group.record.alliance != group.record.id
        {
            return Err(SocialCode::NoPermission);
        }
        if !settings.feature(group.record.tier, "alliance") {
            return Err(SocialCode::TierTooLow);
        }
        let target = state.online.get(&to).ok_or(SocialCode::NotFound)?;
        if target.state.borrow().hp == 0 {
            return Err(SocialCode::Dead);
        }
        if group.record.nation != target.nation {
            return Err(SocialCode::OtherNation);
        }
        let other = state.group(to).ok_or(SocialCode::NoPermission)?;
        if group.record.id == other.record.id {
            return Err(SocialCode::SelfTarget);
        }
        if other.record.chief != to {
            return Err(SocialCode::NoPermission);
        }
        if !settings.feature(other.record.tier, "alliance") {
            return Err(SocialCode::TierTooLow);
        }
        if other.record.alliance != 0 {
            return Err(SocialCode::AlreadyAllied);
        }
        if let Some(war) = state.conflict(other.record.id) {
            let opponent = conflicts::opponent(war, other.record.id);
            if opponent == group.record.id
                || state
                    .alliances
                    .get(&group.record.id)
                    .is_some_and(|clans| clans.contains(&opponent))
            {
                return Err(SocialCode::InProgress);
            }
        }
        if state.busy_clans.contains(&group.record.id)
            || state.busy_clans.contains(&other.record.id)
            || state.busy_characters.contains(&from)
            || state.busy_characters.contains(&to)
            || state.alliance_targets.contains_key(&other.record.id)
        {
            return Err(SocialCode::Busy);
        }
        if !invited
            && state
                .online
                .get(&from)
                .is_some_and(|inviter| target.declines(from, inviter.gm_level(), settings.blocks_max))
        {
            return Err(SocialCode::Declined);
        }
        let length = if group.record.alliance == 0 {
            1
        } else {
            state.alliance_clans(group.record.id).count()
        };
        let reserved = state
            .alliance_invites
            .values()
            .filter(|invite| invite.clan == group.record.id)
            .count();
        if length + reserved >= settings.alliance_max {
            return Err(SocialCode::ClanFull);
        }
        Ok((group.record.id, other.record.id))
    }

    pub(super) fn invite_alliance(
        &self,
        state: &mut State,
        actor: &Actor<'_>,
        target: EntityId,
        now: Instant,
    ) -> Result<(), SocialCode> {
        let from = actor.session.char_id;
        let peer = state
            .online
            .values()
            .find(|peer| {
                peer.entity == target
                    && (actor.nearby.contains(&target) || target == actor.session.entity)
                    && actor.addresses(peer)
            })
            .ok_or(SocialCode::NotFound)?;
        let to = peer.char_id;
        let name = peer.name();
        let (clan, target) = self.alliance_checks(state, from, to, false)?;
        let source = state.clans.get(&clan).ok_or(SocialCode::NotInClan)?;
        let chief = source
            .members
            .get(&source.record.chief)
            .ok_or(SocialCode::NotFound)?
            .name
            .clone();
        let clan_name = source.record.name.clone();
        let expires = now + self.0.settings.invite_timeout;
        loop {
            state.next_invite = state.next_invite.wrapping_add(1).max(1);
            if !state.alliance_invites.contains_key(&state.next_invite) {
                break;
            }
        }
        let id = state.next_invite;
        state.alliance_invites.insert(
            id,
            Invitation {
                clan,
                target,
                from,
                to,
                name,
                expires,
            },
        );
        state.alliance_targets.insert(target, id);
        state.alliance_deadlines.insert((expires, id));
        state.send(
            to,
            ServerMessage::AllianceInvited(AllianceInvited {
                invite: id,
                clan: clan_name,
                chief,
            }),
        );
        Ok(())
    }

    pub(super) fn answer_alliance(
        &self,
        state: &mut State,
        actor: &Actor<'_>,
        q: AllianceAnswer,
        now: Instant,
    ) -> Option<Planned> {
        let id = actor.session.char_id;
        if !state
            .alliance_invites
            .get(&q.invite)
            .is_some_and(|invite| invite.to == id && invite.expires > now)
        {
            return None;
        }
        let invite = state.take_alliance_invite(q.invite)?;
        let checking = (|| {
            if !q.accept {
                return Err(SocialCode::Declined);
            }
            let peer = state.online.get(&invite.from).ok_or(SocialCode::NoPermission)?;
            if peer.resident_zone() != Some(actor.zone) || !actor.viewers.contains(&peer.entity) {
                return Err(SocialCode::NotFound);
            }
            let (clan, target) = self.alliance_checks(state, invite.from, id, true)?;
            if clan != invite.clan || target != invite.target {
                return Err(SocialCode::NotMember);
            }
            Ok((clan, target))
        })();
        let (clan, target) = match checking {
            Ok(pair) => pair,
            Err(code) => {
                state.alliance_invite_result(&invite, code);
                if q.accept {
                    state.send(id, result(SocialAction::AllianceJoin, code, None, None));
                }
                return None;
            }
        };
        let group = state.clans.get(&clan)?;
        let mut change = group.change();
        if group.record.alliance == 0 {
            change.alliances.push((clan, clan));
        }
        change.alliances.push((target, clan));
        Some(Planned::update(
            Some(id),
            change,
            ChangeReply::Alliance {
                action: SocialAction::AllianceJoin,
                invite: Some(invite),
                name: None,
            },
        ))
    }

    pub(super) fn leave_alliance(
        &self,
        state: &State,
        id: CharId,
        remove: Option<u32>,
    ) -> Result<Planned, SocialCode> {
        let group = state.group(id).ok_or(SocialCode::NotInClan)?;
        let member = group.members.get(&id).ok_or(SocialCode::NotMember)?;
        if !self.0.settings.permits(member.duty, "alliance") {
            return Err(SocialCode::NoPermission);
        }
        let alliance = group.record.alliance;
        let clan = group.record.id;
        let (update, action, name) = if let Some(target) = remove {
            if alliance != clan {
                return Err(SocialCode::NoPermission);
            }
            let removed = state
                .clans
                .get(&target)
                .filter(|group| target != clan && group.record.alliance == alliance)
                .ok_or(SocialCode::NotMember)?;
            // MSG-053 (Q-2485): the removal's `ok` repeats the removed clan's stored name.
            let name = Some(removed.record.name.clone());
            (target, SocialAction::AllianceRemove, name)
        } else {
            if alliance == 0 {
                return Err(SocialCode::NotMember);
            }
            (clan, SocialAction::AllianceLeave, None)
        };
        let mut change = group.change();
        change.alliances = state.detach_alliance(update);
        Ok(Planned::update(
            Some(id),
            change,
            ChangeReply::Alliance {
                action,
                invite: None,
                name,
            },
        ))
    }
}

impl ClanService {
    /// CSS-072A: `AllianceNoticeSet` from `id` sets the notice of the alliance its clan leads:
    /// cleaned as a clan's notice (CSS-050, line breaks kept), at most `alliances.notice_max`
    /// bytes, empty clearing it. The refusals come in the order `not_in_clan`, `not_member` (the
    /// clan is in no alliance), `no_permission` (the clan does not lead it, or the duty lacks
    /// `alliance`), `not_allowed` (`notice_max` 0), `too_long`; a clan write in flight is refused
    /// `busy` after them all, when the write begins.
    pub(super) fn alliance_notice(
        &self,
        state: &State,
        id: CharId,
        raw: &str,
    ) -> Result<Planned, SocialCode> {
        let settings = &self.0.settings;
        let group = state.group(id).ok_or(SocialCode::NotInClan)?;
        let member = group.members.get(&id).ok_or(SocialCode::NotInClan)?;
        if group.record.alliance == 0 {
            return Err(SocialCode::NotMember);
        }
        if group.record.alliance != group.record.id || !settings.permits(member.duty, "alliance") {
            return Err(SocialCode::NoPermission);
        }
        if settings.alliance_notice_max == 0 {
            return Err(SocialCode::NotAllowed);
        }
        let text = clean(raw, true);
        if text.len() > settings.alliance_notice_max {
            return Err(SocialCode::TooLong);
        }
        let mut change = group.change();
        change.clan.alliance_notice = text;
        Ok(Planned::update(Some(id), change, ChangeReply::AllianceNotice))
    }
}

impl State {
    pub(super) fn alliance_clans(&self, alliance: u32) -> impl Iterator<Item = &Group> {
        self.alliances
            .get(&alliance)
            .into_iter()
            .flatten()
            .filter_map(|id| self.clans.get(id))
    }

    pub(super) fn apply_alliance_edits(&mut self, edits: &[(u32, u32)]) {
        for &(clan, alliance) in edits {
            if let Some(group) = self.clans.get_mut(&clan) {
                let old = group.record.alliance;
                group.record.alliance = alliance;
                if old != alliance {
                    // CSS-072A: the notice of an alliance the clan led ends with it.
                    group.record.alliance_notice.clear();
                }
                if let Some(group) = self.alliances.get_mut(&old) {
                    group.remove(&clan);
                    if group.is_empty() {
                        self.alliances.remove(&old);
                    }
                }
                if alliance != 0 {
                    self.alliances.entry(alliance).or_default().insert(clan);
                }
            }
        }
    }

    pub(super) fn detach_alliance(&self, clan: u32) -> Vec<(u32, u32)> {
        let Some(alliance) = self
            .clans
            .get(&clan)
            .map(|group| group.record.alliance)
            .filter(|&id| id != 0)
        else {
            return Vec::new();
        };
        if clan == alliance || self.alliance_clans(alliance).take(3).count() <= 2 {
            self.alliance_clans(alliance)
                .map(|group| (group.record.id, 0))
                .collect()
        } else {
            vec![(clan, 0)]
        }
    }

    pub(super) fn alliance_affected(&self, edits: &[(u32, u32)]) -> BTreeSet<u32> {
        let mut peers = BTreeSet::new();
        for &(clan, new) in edits {
            peers.insert(clan);
            let old = self.clans.get(&clan).map_or(0, |group| group.record.alliance);
            for alliance in [old, new].into_iter().filter(|&id| id != 0) {
                peers.extend(self.alliance_clans(alliance).map(|group| group.record.id));
            }
        }
        peers
    }

    /// CSS-072: `AllianceListRequest` is answered at most once per 3 s per connection.
    pub(super) fn alliance_list(&mut self, settings: &Settings, id: CharId, now: Instant) {
        if !self.admit_interval(id, RequestInterval::AllianceList, now, Duration::from_secs(3)) {
            return;
        }
        self.send(id, ServerMessage::AllianceList(self.alliance_reply(settings, id)));
    }

    /// CSS-072, CSS-072A: the alliance list `id` is sent: the leader and every clan with its member
    /// count, symbol version and officers, and the alliance's notice; leader 0, no clans and no
    /// notice for a requester outside an alliance.
    pub(super) fn alliance_reply(&self, settings: &Settings, id: CharId) -> AllianceList {
        let leader = self.group(id).map_or(0, |group| group.record.alliance);
        if leader == 0 {
            return AllianceList {
                leader,
                clans: Vec::new(),
                notice: String::new(),
            };
        }
        let clans = self
            .alliance_clans(leader)
            .take(16)
            .map(|group| AllianceClan {
                clan: group.record.id,
                name: group.record.name.clone(),
                members: group.member_count(),
                symbol: group.record.symbol.version,
                officers: self.officers(settings, group),
            })
            .collect();
        let notice = self
            .clans
            .get(&leader)
            .and_then(|group| wire_notice(&group.record.alliance_notice))
            .unwrap_or_default();
        AllianceList {
            leader,
            clans,
            notice,
        }
    }

    /// CSS-072A: the members of `group` whose duty is in `alliances.officer_duties`, online or
    /// not, in the member list's order (the duty's `sort` first), the first `alliances.officers`.
    fn officers(&self, settings: &Settings, group: &Group) -> Vec<AllianceOfficer> {
        let mut officers: Vec<_> = group
            .members
            .values()
            .filter(|member| settings.officer_duties.contains(&member.duty))
            .collect();
        officers.sort_by_key(|member| member_order(self, settings, member));
        officers
            .into_iter()
            .take(settings.officers.min(8))
            .map(|member| AllianceOfficer {
                name: member.name.clone(),
                duty: member.duty,
            })
            .collect()
    }

    fn take_alliance_invite(&mut self, key: u32) -> Option<Invitation> {
        let invite = self.alliance_invites.remove(&key)?;
        self.alliance_targets.remove(&invite.target);
        self.alliance_deadlines.remove(&(invite.expires, key));
        Some(invite)
    }

    pub(super) fn alliance_invite_result(&self, invite: &Invitation, code: SocialCode) {
        self.send(
            invite.from,
            result(SocialAction::AllianceInvite, code, Some(&invite.name), None),
        );
    }

    pub(super) fn expire_alliance_invites(&mut self, now: Instant) {
        while let Some(&(deadline, key)) = self.alliance_deadlines.first() {
            if deadline > now {
                break;
            }
            if let Some(invite) = self.take_alliance_invite(key) {
                self.alliance_invite_result(&invite, SocialCode::Expired);
            }
        }
    }

    pub(super) fn cancel_clan_alliance_invites(&mut self, clan: u32) {
        self.cancel_alliance_invites(|invite| invite.clan == clan || invite.target == clan);
    }

    pub(super) fn depart_alliance_invites(&mut self, id: CharId) {
        self.cancel_alliance_invites(|invite| invite.from == id || invite.to == id);
    }

    fn cancel_alliance_invites(&mut self, matches: impl Fn(&Invitation) -> bool) {
        let invitations: Vec<_> = self
            .alliance_invites
            .iter()
            .filter_map(|(&key, invite)| matches(invite).then_some(key))
            .collect();
        for key in invitations {
            if let Some(invite) = self.take_alliance_invite(key) {
                self.alliance_invite_result(&invite, SocialCode::Expired);
            }
        }
    }
}

/// `AllianceList.notice` is a `Text1k`, and `alliances.notice_max` allows no more; a stored
/// notice the wire cannot carry (written under another profile) is sent as none, never cut.
fn wire_notice(notice: &str) -> Option<String> {
    const NOTICE_BYTES: usize = 1024;
    (notice.len() <= NOTICE_BYTES).then(|| notice.to_owned())
}
