//! World clan state and the interfaces shared with other server systems.

pub(crate) mod admin;
mod alliances;
pub mod api;
mod conflicts;
pub(crate) mod names;
mod points;
mod rankings;
pub(crate) mod requests;
mod settings;
mod siege;
mod symbol_pixels;
mod symbols;
#[path = "../war/clan_hooks.rs"]
pub(crate) mod war_hooks;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use cs_proto::{
    ClanEvent, ClanEventKind, ClanInfo, ClanMethod, ClanRecord, ClanRelation, ClanRelationKind,
    ClanRelations, ServerMessage, SocialAction, SocialClan, SocialCode, SocialResult, SocialTag,
};
use cs_storage::clans::{self as store, Clan, Member};
use cs_storage::world::{WorldRequest, WorldResponse};
use cs_storage::{CharId, StorageHandle, StorageReply, WorldId, fold_name};
use tokio::time::Instant;

use crate::zone::{ZoneSession, rules::Rules};

pub(crate) use requests::{Actor, ChangeReply, Planned, Request};
pub(crate) use settings::Settings;

#[derive(Debug)]
pub(super) struct Inner {
    world: WorldId,
    wars: Arc<crate::war::Wars>,
    storage: Weak<StorageHandle>,
    settings: Arc<Settings>,
    pub(crate) social: Arc<crate::social::Social>,
    rules: Rules,
    state: Mutex<State>,
    pending_committed: tokio::sync::Notify,
    /// The clock of members' last-online times when a test set one (CSS-037, Q-2241).
    #[cfg(feature = "test-hooks")]
    test_clock: Mutex<Option<cs_storage::ManualClock>>,
}

#[derive(Debug, Default)]
pub(super) struct State {
    clans: BTreeMap<u32, Group>,
    membership: BTreeMap<CharId, u32>,
    names: BTreeMap<String, u32>,
    holds: BTreeMap<String, i64>,
    online: BTreeMap<CharId, ZoneSession>,
    tickets: BTreeMap<CharId, names::Ticket>,
    next_ticket: u32,
    pending_writes: BTreeMap<CharId, usize>,
    pending_acks: BTreeMap<CharId, PendingAcknowledgement>,
    symbols: BTreeMap<CharId, symbols::Delivery>,
    alliances: BTreeMap<u32, BTreeSet<u32>>,
    alliance_invites: BTreeMap<u32, alliances::Invitation>,
    alliance_targets: BTreeMap<u32, u32>,
    alliance_deadlines: BTreeSet<(Instant, u32)>,
    intervals: BTreeMap<(CharId, RequestInterval), Instant>,
    rank_lists: BTreeMap<u8, cs_storage::rankings::Snapshot>,
    rank_places: BTreeMap<u8, BTreeMap<u64, api::RankingPlace>>,
    rank_running: bool,
    rank_clan_write: bool,
    rank_days: BTreeMap<u8, cs_world::environment::Date>,
    /// The world clock's `clock` set count `rank_days` was last based on (Q-1988).
    rank_clock_sets: Option<u64>,
    /// REF-030 (Q-1035, Q-1987): a capture start's tag rank mark per character, with the ranking whose next
    /// computation ends it.
    #[cfg(feature = "test-hooks")]
    seeded_marks: BTreeMap<CharId, (u8, u16)>,
    reservations: BTreeMap<CharId, u32>,
    invites: BTreeMap<u32, Invite>,
    invite_counts: BTreeMap<u32, usize>,
    invite_deadlines: BTreeSet<(Instant, u32)>,
    next_invite: u32,
    busy_characters: BTreeSet<CharId>,
    busy_clans: BTreeSet<u32>,
    creating: BTreeSet<String>,
    conflicts: BTreeMap<u64, store::Conflict>,
    conflict_by_clan: BTreeMap<u32, u64>,
    conflict_deadlines: BTreeSet<(i64, u64)>,
    finished_wars: BTreeMap<u32, store::Conflict>,
    challenges: BTreeMap<u32, conflicts::Challenge>,
    challenge_by_clan: BTreeMap<u32, u32>,
    challenge_deadlines: BTreeSet<(Instant, u32)>,
    revision: u64,
    next_purge: i64,
    /// NQS-022 `clan_tier` changes waiting for their clan's write in flight (Q-2215).
    waiting_tiers: std::collections::VecDeque<TierChange>,
}

/// A `clan_tier` event change for a clan (NQS-022, Q-2213).
#[derive(Clone, Copy, Debug)]
pub(super) struct TierChange {
    clan: u32,
    tier: u8,
    leave_alliance: bool,
    clear_cloak: bool,
}

#[derive(Debug, Default)]
struct PendingAcknowledgement {
    delivered: BTreeSet<i64>,
    write: Option<(Vec<i64>, StorageReply<WorldResponse>)>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum RequestInterval {
    AllianceList,
    Points,
    Donations,
    Method,
    Donate,
    Ranking,
}

impl State {
    fn admit_interval(
        &mut self,
        id: CharId,
        action: RequestInterval,
        now: Instant,
        interval: std::time::Duration,
    ) -> bool {
        let key = (id, action);
        if self
            .intervals
            .get(&key)
            .is_some_and(|&last| now.duration_since(last) < interval)
        {
            // Ignored and counted (CSS-175, specs/32 note "49, ClanMembers").
            if let Some(peer) = self.online.get(&id) {
                peer.count_interaction_drop();
            }
            tracing::trace!(character = %id, ?action, "ignored social request inside interval");
            return false;
        }
        self.intervals.insert(key, now);
        true
    }

    /// Whether `interval` has passed since `action` last started one for `id`, without starting
    /// another: a state-changing request checks it first and starts the interval only once every
    /// other check has passed, so a refused request does not start one (CSS-175, Q-1564).
    fn interval_open(
        &self,
        id: CharId,
        action: RequestInterval,
        now: Instant,
        interval: std::time::Duration,
    ) -> bool {
        let open = self
            .intervals
            .get(&(id, action))
            .is_none_or(|&last| now.duration_since(last) >= interval);
        if !open {
            tracing::trace!(character = %id, ?action, "refused social request inside interval");
        }
        open
    }

    fn start_interval(&mut self, id: CharId, action: RequestInterval, now: Instant) {
        self.intervals.insert((id, action), now);
    }
}

#[derive(Debug)]
struct Group {
    record: Clan,
    members: BTreeMap<CharId, Member>,
}

#[derive(Debug, Clone)]
pub(crate) struct Invite {
    clan: u32,
    inviter: CharId,
    target: CharId,
    name: String,
    expires: Instant,
}

#[derive(Debug)]
pub(crate) struct Write {
    pub(crate) reply: StorageReply<WorldResponse>,
    pub(crate) plan: Planned,
}

#[derive(Debug, Default)]
pub(crate) struct Completion {
    revision: u64,
    after_tag: Vec<(ZoneSession, ServerMessage)>,
}

impl Completion {
    pub(crate) fn queue_after_tag(self) {
        for (peer, message) in self.after_tag {
            peer.queue_after_clan_tag(self.revision, message);
        }
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn submit(
        &self,
        request: store::Request,
    ) -> Result<StorageReply<WorldResponse>, cs_storage::EnqueueError> {
        self.storage
            .upgrade()
            .ok_or(cs_storage::EnqueueError::Closed)?
            .world_request(WorldRequest::Clan(Box::new(request)))
    }

    /// UTC seconds of a member's last-online update: the system clock, or a test's clock.
    fn last_online_now(&self) -> i64 {
        #[cfg(feature = "test-hooks")]
        if let Some(clock) = self
            .test_clock
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
        {
            return clock.now();
        }
        crate::login::now()
    }
}

impl api::ClanService {
    pub(crate) fn new(
        world: WorldId,
        storage: &Arc<StorageHandle>,
        settings: Arc<Settings>,
        source: &crate::content::RuleSource,
        social: Arc<crate::social::Social>,
        wars: Arc<crate::war::Wars>,
    ) -> Result<Self, cs_script::LoadError> {
        Ok(Self(Arc::new(Inner {
            world,
            wars,
            storage: Arc::downgrade(storage),
            settings,
            social,
            rules: Rules::new(source)?,
            state: Mutex::default(),
            pending_committed: tokio::sync::Notify::new(),
            #[cfg(feature = "test-hooks")]
            test_clock: Mutex::default(),
        })))
    }

    /// Supply the clock of members' last-online times (entering and leaving the world), so a
    /// test can put two of them in the same second or in different ones (CSS-037, Q-2241).
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn set_clock_for_test(&self, now: i64) -> cs_storage::ManualClock {
        let clock = cs_storage::ManualClock::new(now);
        *self.0.test_clock.lock().unwrap_or_else(PoisonError::into_inner) = Some(clock.clone());
        clock
    }

    pub(crate) async fn restore(&self) -> Result<(), String> {
        let now = crate::login::now();
        let load = |req| self.0.submit(req).map_err(|error| error.to_string());
        load(store::Request::Purge {
            world: self.0.world,
            now,
            before: now.saturating_sub(self.0.settings.purge_age),
        })?
        .await
        .map_err(|error| error.to_string())?;
        let WorldResponse::Clan(store::Response::Snapshot {
            clans,
            members,
            holds,
            active_wars,
            finished_wars,
            rankings,
        }) = load(store::Request::Load(self.0.world))?
            .await
            .map_err(|error| error.to_string())?
        else {
            return Err("storage did not return a clan snapshot".into());
        };
        let mut state = self.0.lock();
        state.holds.extend(holds);
        for war in active_wars {
            let duration = self.restore_war_conflict(&war);
            state.add_conflict(war, duration);
        }
        for war in finished_wars {
            for clan in war.clans {
                state.finished_wars.insert(clan, war.clone());
            }
        }
        state.next_purge = now.saturating_add(3600);
        for clan in clans {
            if clan.alliance != 0 {
                state.alliances.entry(clan.alliance).or_default().insert(clan.id);
            }
            state.names.insert(fold_name(&clan.name), clan.id);
            state.clans.insert(
                clan.id,
                Group {
                    record: clan,
                    members: BTreeMap::new(),
                },
            );
        }
        for member in members {
            state.insert_member(member);
        }
        for (id, snapshot) in rankings {
            self.war_ranking(&state, id, &snapshot);
            state.rank_places.insert(id, rankings::places(&snapshot));
            state.rank_lists.insert(id, snapshot);
        }
        Ok(())
    }

    pub(crate) fn revision(&self) -> u64 {
        self.0.lock().revision
    }

    /// Each character's tag with its clan's stored ranking place (CSS-078, Q-2215).
    pub(crate) fn tags(&self, ids: impl Iterator<Item = CharId>) -> (u64, Vec<(SocialTag, u16)>) {
        let state = self.0.lock();
        (
            state.revision,
            ids.map(|id| (state.tag(&self.0.settings, id), state.ranking(id)))
                .collect(),
        )
    }

    /// CSS-078 (Q-2215): the stored CSS-092 place of the character's clan, 0 unranked or outside
    /// a clan.
    pub(crate) fn ranking(&self, id: CharId) -> u16 {
        self.0.lock().ranking(id)
    }

    pub(crate) fn tag(&self, id: CharId) -> SocialTag {
        self.0.lock().tag(&self.0.settings, id)
    }

    pub(crate) fn entry_messages(&self, id: CharId) -> Vec<ServerMessage> {
        let state = self.0.lock();
        let mut messages = vec![state.info(&self.0.settings, id), state.relations(id)];
        if let Some(message) = self.conflict_record(&state, id) {
            messages.push(message);
        }
        messages
    }

    pub(crate) fn entered(&self, session: &ZoneSession) {
        let mut state = self.0.lock();
        state.online.insert(session.char_id, session.clone());
        if let Some(&clan) = state.membership.get(&session.char_id) {
            if self.0.settings.online_lines {
                state.event(
                    clan,
                    Some(session.char_id),
                    event(ClanEventKind::Online, Some(&session.name()), None, None),
                );
            }
            self.last_online(&mut state, session);
        }
    }

    /// The `clan_tier` changes waiting for a clan write in flight (Q-2215).
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn waiting_tiers_for_test(&self) -> usize {
        self.0.lock().waiting_tiers.len()
    }

    /// CSS-176: the clan and social collections that still hold an entry for `id`. Empty once a character that
    /// has left the world is fully cleared.
    #[cfg(feature = "test-hooks")]
    #[doc(hidden)]
    pub fn retained_for_test(&self, id: CharId) -> Vec<&'static str> {
        let state = self.0.lock();
        let mut held: Vec<&'static str> = [
            ("online", state.online.contains_key(&id)),
            ("name tickets", state.tickets.contains_key(&id)),
            ("symbol queues", state.symbols.contains_key(&id)),
            ("intervals", state.intervals.keys().any(|(owner, _)| *owner == id)),
            ("invite reservations", state.reservations.contains_key(&id)),
            (
                "clan invites",
                state
                    .invites
                    .values()
                    .any(|invite| invite.inviter == id || invite.target == id),
            ),
            (
                "alliance invites",
                state
                    .alliance_invites
                    .values()
                    .any(|invite| invite.from == id || invite.to == id),
            ),
            (
                "challenges",
                state
                    .challenges
                    .values()
                    .any(|war| war.from == id || war.to == id),
            ),
            ("busy characters", state.busy_characters.contains(&id)),
            ("pending acknowledgements", state.pending_acks.contains_key(&id)),
        ]
        .into_iter()
        .filter_map(|(name, held)| held.then_some(name))
        .collect();
        drop(state);
        held.extend(self.0.social.retained_for_test(id));
        held
    }

    pub(crate) fn departed(&self, session: &ZoneSession) {
        let mut state = self.0.lock();
        if !state
            .online
            .get(&session.char_id)
            .is_some_and(|active| active.entity == session.entity)
        {
            return;
        }
        state.online.remove(&session.char_id);
        state.tickets.remove(&session.char_id);
        state.symbols.remove(&session.char_id);
        state.depart_challenges(session.char_id);
        state.depart_alliance_invites(session.char_id);
        state.intervals.retain(|&(id, _), _| id != session.char_id);
        let ids: Vec<_> = state
            .invites
            .iter()
            .filter_map(|(&id, invite)| {
                (invite.inviter == session.char_id || invite.target == session.char_id).then_some(id)
            })
            .collect();
        for id in ids {
            if let Some(invite) = state.take_invite(id) {
                state.send(
                    invite.inviter,
                    result(
                        SocialAction::ClanInvite,
                        SocialCode::Expired,
                        Some(&invite.name),
                        None,
                    ),
                );
            }
        }
        if let Some(&clan) = state.membership.get(&session.char_id) {
            if self.0.settings.online_lines {
                state.event(
                    clan,
                    None,
                    event(ClanEventKind::Offline, Some(&session.name()), None, None),
                );
            }
            self.last_online(&mut state, session);
        }
    }

    fn last_online(&self, state: &mut State, session: &ZoneSession) {
        let now = self.0.last_online_now();
        if let Some(member) = state.member_mut(session.char_id) {
            let saved = session.state.borrow();
            member.level = saved.level;
            member.class = session.party_vitals().class;
            member.last_online = now;
            if let Err(error) = self.0.submit(store::Request::LastOnline(session.char_id, now)) {
                tracing::warn!(%error, "could not queue clan last-online write");
            }
        }
    }

    pub(crate) async fn deliver_pending(&self, session: &ZoneSession) {
        let (reply, delivered) = loop {
            let notified = self.0.pending_committed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let state = self.0.lock();
                if !state.pending_writes.contains_key(&session.char_id) {
                    let Ok(reply) = self.0.submit(store::Request::Pending(session.char_id)) else {
                        return;
                    };
                    let delivered = state
                        .pending_acks
                        .get(&session.char_id)
                        .map(|acks| acks.delivered.clone())
                        .unwrap_or_default();
                    break (reply, delivered);
                }
            }
            notified.await;
        };
        let Ok(WorldResponse::Clan(store::Response::Pending(entries))) = reply.await else {
            return;
        };
        let mut state = self.0.lock();
        for entry in entries {
            if delivered.contains(&entry.id)
                || state
                    .pending_acks
                    .get(&session.char_id)
                    .is_some_and(|acks| acks.delivered.contains(&entry.id))
            {
                continue;
            }
            if !session.send_clan(pending_message(&entry, &session.name(), None)) {
                break;
            }
            state
                .pending_acks
                .entry(session.char_id)
                .or_default()
                .delivered
                .insert(entry.id);
        }
        self.flush_pending_acks(&mut state);
    }

    fn flush_pending_acks(&self, state: &mut State) {
        state.pending_acks.retain(|&id, acks| {
            if let Some((ids, reply)) = &mut acks.write {
                match reply.try_recv() {
                    Ok(None) => return true,
                    Ok(Some(_)) => acks.delivered.retain(|id| !ids.contains(id)),
                    Err(error) => {
                        tracing::warn!(%error, character = %id, "could not acknowledge clan events")
                    }
                }
                acks.write = None;
            }
            if acks.delivered.is_empty() {
                return false;
            }
            let ids: Vec<_> = acks.delivered.iter().copied().collect();
            if let Ok(reply) = self.0.submit(store::Request::AckPending(id, ids.clone())) {
                acks.write = Some((ids, reply));
            }
            true
        });
    }

    pub(crate) fn tick(&self, now: Instant) {
        let mut state = self.0.lock();
        while let Some(&(deadline, id)) = state.invite_deadlines.first() {
            if deadline > now {
                break;
            }
            if let Some(invite) = state.take_invite(id) {
                state.send(
                    invite.inviter,
                    result(
                        SocialAction::ClanInvite,
                        SocialCode::Expired,
                        Some(&invite.name),
                        None,
                    ),
                );
            }
        }
        self.flush_pending_acks(&mut state);
        state.expire_alliance_invites(now);
        state.send_symbols(now, self.0.settings.symbol.send_rate);
        let utc = crate::login::now();
        self.tick_conflicts(&mut state, now, utc);
        if utc >= state.next_purge {
            state.next_purge = utc.saturating_add(3600);
            state.holds.retain(|_, end| *end > utc);
            if let Err(error) = self.0.submit(store::Request::Purge {
                world: self.0.world,
                now: utc,
                before: utc.saturating_sub(self.0.settings.purge_age),
            }) {
                tracing::warn!(%error, "could not queue clan retention");
            }
        }
    }

    pub(crate) fn chat(
        &self,
        id: CharId,
        zone: cs_storage::ZoneId,
        line: &cs_proto::ChatReceive,
        visible: impl Fn(CharId) -> bool,
    ) -> bool {
        let state = self.0.lock();
        let Some(group) = state.group(id) else {
            return false;
        };
        let groups: Vec<_> = if line.channel == cs_proto::ChatChannel::Alliance {
            let alliance = group.record.alliance;
            if alliance == 0 {
                return false;
            }
            state
                .clans
                .values()
                .filter(|group| group.record.alliance == alliance)
                .collect()
        } else {
            vec![group]
        };
        for member in groups
            .into_iter()
            .flat_map(|group| group.members.keys())
            .filter(|&&peer| peer != id)
        {
            let Some(peer) = state.online.get(member) else {
                continue;
            };
            let same_zone = peer.resident_zone() == Some(zone);
            if line.channel == cs_proto::ChatChannel::Clan && self.0.settings.chat_zone && !same_zone {
                continue;
            }
            let mut message = line.clone();
            message.from_id = (same_zone && visible(*member)).then_some(line.from_id).flatten();
            peer.queue_chat(message);
        }
        true
    }
}

impl State {
    fn group(&self, id: CharId) -> Option<&Group> {
        self.clans.get(self.membership.get(&id)?)
    }

    fn member(&self, id: CharId) -> Option<&Member> {
        self.group(id)?.members.get(&id)
    }

    fn member_mut(&mut self, id: CharId) -> Option<&mut Member> {
        self.clans
            .get_mut(self.membership.get(&id)?)?
            .members
            .get_mut(&id)
    }

    /// CSS-037: a saved record for a member already in memory keeps the in-memory last online,
    /// level and class when those are later, and at equal times (Q-2241).
    fn insert_member(&mut self, mut member: Member) {
        if let Some(group) = self.clans.get_mut(&member.clan) {
            self.membership.insert(member.character, member.clan);
            if let Some(old) = group.members.get(&member.character)
                && old.last_online >= member.last_online
            {
                member.last_online = old.last_online;
                member.level = old.level;
                member.class = old.class;
            }
            group.members.insert(member.character, member);
        }
    }

    fn ranking(&self, id: CharId) -> u16 {
        self.group(id).map_or(0, |group| group.record.ranking)
    }

    fn tag(&self, settings: &Settings, id: CharId) -> SocialTag {
        let clan = self.group(id).and_then(|group| {
            let c = &group.record;
            let duty = group.members.get(&id)?.duty;
            let appearance = self.cloak_source(settings, c);
            Some(SocialClan {
                id: c.id,
                name: c.name.clone(),
                duty,
                tier: c.tier,
                grade: c.grade,
                alliance: c.alliance,
                symbol: c.symbol.version,
                cloak: appearance.cloak,
                cloak_colour: appearance.cloak_colour,
                place: social_clan_place(c.ranking),
            })
        });
        SocialTag {
            clan,
            mark: self.rank_mark(settings, id),
            room: None,
        }
    }

    fn cloak_source<'a>(&'a self, settings: &Settings, clan: &'a Clan) -> &'a Clan {
        if settings.share_cloak
            && let Some(leader) = self.clans.get(&clan.alliance)
        {
            &leader.record
        } else {
            clan
        }
    }

    fn info(&self, settings: &Settings, id: CharId) -> ServerMessage {
        let info = self
            .group(id)
            .and_then(|group| {
                let c = &group.record;
                let duty = group.members.get(&id)?.duty;
                let appearance = self.cloak_source(settings, c);
                Some(ClanInfo {
                    duty,
                    clan: Some(ClanRecord {
                        id: c.id,
                        nation: c.nation,
                        name: c.name.clone(),
                        tier: c.tier,
                        grade: c.grade,
                        ranking: c.ranking,
                        points: c.points,
                        members: group.member_count(),
                        member_max: settings.member_max(c.tier),
                        alliance: c.alliance,
                        alliance_leader: c.id == c.alliance,
                        symbol: c.symbol.version,
                        notice: c.notice.clone(),
                        method: if c.automatic {
                            ClanMethod::Auto
                        } else {
                            ClanMethod::Free
                        },
                        cloak: appearance.cloak,
                        cloak_colour: appearance.cloak_colour,
                        wins: c.wins,
                        losses: c.losses,
                    }),
                })
            })
            .unwrap_or(ClanInfo { duty: 0, clan: None });
        ServerMessage::ClanInfo(info)
    }

    fn relations(&self, id: CharId) -> ServerMessage {
        let mut relations = Vec::new();
        if let Some(group) = self.group(id)
            && group.record.alliance != 0
        {
            let c = &group.record;
            relations.extend(
                self.alliance_clans(c.alliance)
                    .filter_map(|peer| {
                        (peer.record.id != c.id).then_some(ClanRelation {
                            clan: peer.record.id,
                            kind: ClanRelationKind::Alliance,
                        })
                    })
                    .take(64),
            );
        }
        if let Some(group) = self.group(id)
            && let Some(conflict) = self.conflict(group.record.id)
        {
            relations.push(ClanRelation {
                clan: conflicts::opponent(conflict, group.record.id),
                kind: if conflict.battle {
                    ClanRelationKind::Battle
                } else {
                    ClanRelationKind::War
                },
            });
        }
        ServerMessage::ClanRelations(ClanRelations { relations })
    }

    fn send(&self, id: CharId, message: ServerMessage) {
        if let Some(peer) = self.online.get(&id) {
            peer.send_clan(message);
        }
    }

    fn send_info(&self, settings: &Settings, id: CharId) {
        if self.online.contains_key(&id) {
            self.send(id, self.info(settings, id));
        }
    }

    fn event(&self, clan: u32, except: Option<CharId>, message: ServerMessage) {
        if let Some(group) = self.clans.get(&clan) {
            for id in group.members.keys().copied().filter(|id| Some(*id) != except) {
                self.send(id, message.clone());
            }
        }
    }

    fn take_invite(&mut self, id: u32) -> Option<Invite> {
        let invite = self.invites.remove(&id)?;
        self.reservations.remove(&invite.target);
        self.invite_deadlines.remove(&(invite.expires, id));
        if let Some(count) = self.invite_counts.get_mut(&invite.clan) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.invite_counts.remove(&invite.clan);
            }
        }
        Some(invite)
    }
}

/// REF-020A (Q-1726): the grade a clan seeded from a start's `[clan]` without a `grade` gets, as
/// CSS-023 and CSS-065 grade a clan: the rule `clan_grade` for `clan` (its `tier` the start's
/// `type`, its points the start's `points`) with `members` members, else the `clans.grades` row
/// its points reach; the record's own `grade` is not read. `Ok(None)` when `clan.tier` has no
/// `clan_tiers` row (CSS-011), which a start must not name. The seed then writes the record as
/// `cs_storage::clans::Request::Create` and `Change` do.
pub fn seed_grade(
    content: &crate::content::ContentBundle,
    clan: &Clan,
    members: u16,
) -> Result<Option<u8>, crate::content::ContentError> {
    use crate::content::ContentError;
    let settings = Settings::load(content)?;
    if !settings.tier_exists(clan.tier) {
        return Ok(None);
    }
    let source = content
        .zone_rules
        .as_ref()
        .ok_or_else(|| ContentError::Profile("zone rule loader is unavailable".into()))?;
    let rules = Rules::new(source).map_err(|error| ContentError::Profile(error.to_string()))?;
    // As CSS-023 creates a clan, the rule sees the `clans.grades` grade, not the record's own.
    let mut clan = clan.clone();
    clan.grade = settings.grade(clan.points);
    Ok(Some(requests::grade_of(&settings, &rules, &clan, members)))
}

/// REF-020A (Q-1806): the approved symbol a start's `[clan]` `symbol` gives the seeded clan: the image (top-to-bottom
/// RGBA) as an upload would store it (CSS-086), version 1, refused unless it is `clans.symbol.size`. The seed then
/// writes it with the clan's record as `cs_storage::clans::Request::Change` does.
pub fn seed_symbol(
    profile: &cs_profile::Profile,
    width: u32,
    height: u32,
    pixels: Vec<u8>,
) -> Result<store::ClanSymbol, String> {
    symbols::Settings::load(profile).seed(width, height, pixels)
}

fn social_clan_place(place: u16) -> u8 {
    // Q: CSS-092 stores u16 places, but MSG-001 can only display places 1–255 in the tag.
    u8::try_from(place).unwrap_or_default()
}

impl Group {
    fn member_count(&self) -> u16 {
        u16::try_from(self.members.len()).unwrap_or(u16::MAX)
    }

    fn named(&self, name: &str) -> Option<&Member> {
        let folded = fold_name(name);
        self.members
            .values()
            .find(|member| fold_name(&member.name) == folded)
    }
}

fn pending_message(entry: &store::Pending, character_name: &str, old_chief: Option<&str>) -> ServerMessage {
    match entry.kind {
        store::PendingKind::Chief => event(ClanEventKind::Chief, old_chief, Some(character_name), None),
        store::PendingKind::Removed => event(
            ClanEventKind::Removed,
            Some(character_name),
            Some(&entry.clan_name),
            None,
        ),
        store::PendingKind::Disbanded => event(ClanEventKind::Disbanded, None, Some(&entry.clan_name), None),
    }
}

fn event(kind: ClanEventKind, name: Option<&str>, other: Option<&str>, value: Option<i64>) -> ServerMessage {
    ServerMessage::ClanEvent(ClanEvent {
        kind,
        name: name.map(str::to_owned),
        other: other.map(str::to_owned),
        value,
    })
}

pub(crate) fn result(
    action: SocialAction,
    code: SocialCode,
    name: Option<&str>,
    amount: Option<u64>,
) -> ServerMessage {
    ServerMessage::SocialResult(SocialResult {
        action,
        code,
        name: name.map(str::to_owned),
        amount,
        ids: Vec::new(),
        detail: None,
    })
}

#[cfg(test)]
mod state_checks;
