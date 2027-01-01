//! World-scoped parties and recruitment (NQS-060 to NQS-085).
mod board;
mod invites;
mod settings;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use cs_profile::Profile;
use cs_proto::{
    BoardKind, ChatReceive, ClientMessage, EntityId, Member, PartyCode, PartyDisbanded, PartyDisbandedReason,
    PartyInfo, PartyLeader, PartyLootMode, PartyMember, PartyMemberInfo, PartyPosition, PartyPositions,
    PartyRemoved, PartyRemovedReason, PartyResult, PartyStatus, PartyVital, PartyVitals, SelfStats,
    ServerMessage, entity_state_bits as bits,
};
use cs_script::{LoadError, Value};
use cs_storage::{CharId, Character, WorldId, ZoneId, fold_name};
use tokio::time::Instant;

use crate::content::RuleSource;
use crate::zone::{Simulation, ZoneSession, rules::Rules};

use self::board::{Entry, JoinAsk};
use self::invites::{Invite, InviteRate, RuleViews};
use self::settings::Settings;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Vitals {
    pub class: u16,
    pub hp_max: u32,
    pub mp_max: u32,
}

impl Vitals {
    pub(crate) fn new(character: &Character, stats: &SelfStats) -> Self {
        Self {
            class: character.class,
            hp_max: stats.hp_max,
            mp_max: stats.mp_max,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Parties {
    settings: Settings,
    rules: Rules,
    max_level: u16,
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    players: HashMap<CharId, Player>,
    names: HashMap<String, CharId>,
    membership: HashMap<CharId, u32>,
    membership_version: u64,
    parties: BTreeMap<u32, Party>,
    next_id: u32,
    invites: HashMap<CharId, Invite>,
    board: HashMap<CharId, Entry>,
    asks: HashMap<(CharId, CharId), JoinAsk>,
    next_entry: u64,
    /// ROM-015: the parties of event rooms, which cannot be left and whose members cannot be removed; `true` for those
    /// made for the room, dissolved on the way out (a squad's own party is kept).
    room_parties: HashMap<u32, bool>,
}

#[derive(Debug)]
struct Player {
    session: ZoneSession,
    race: u16,
    fallback: Value,

    disconnect: Option<Instant>,
    zone_entity: Option<EntityId>,
    restoring: bool,
    vitals: Option<PartyVital>,
    /// NQS-065 (Q-1675): a `PartyVitals` to this receiver was dropped under load (MSG-066), so the
    /// next one it is sent lists every member.
    vitals_resync: bool,
    info: Option<PartyMemberInfo>,
    layers: BTreeSet<u8>,
    invites: InviteRate,
    next_query: Option<Instant>,
}

impl Player {
    fn online(&self) -> bool {
        self.disconnect.is_none()
    }

    fn member(&self, leader: CharId, zone: Option<ZoneId>) -> Member {
        let state = self.session.state.borrow();
        let vitals = self.session.party_vitals();
        let id = self.session.char_id;
        Member {
            id: id.0,
            entity: (zone == Some(state.zone)).then_some(self.zone_entity).flatten(),
            name: self.session.name(),
            leader: id == leader,
            level: state.level,
            class: vitals.class,
            race: self.race,
            nation: self.session.nation,
            hp: state.hp,
            hp_max: vitals.hp_max,
            mp: state.mp.min(vitals.mp_max),
            mp_max: vitals.mp_max,
            zone: state.zone,
            online: self.online(),
        }
    }

    fn member_info(&self, viewer_zone: Option<ZoneId>) -> PartyMemberInfo {
        let state = self.session.state.borrow();
        PartyMemberInfo {
            member: self.session.char_id.0,
            level: state.level,
            class: self.session.party_vitals().class,
            zone: state.zone,
            online: self.online(),
            entity: (viewer_zone == Some(state.zone))
                .then_some(self.zone_entity)
                .flatten(),
        }
    }

    fn vital(&self) -> PartyVital {
        let state = self.session.state.borrow();
        let vitals = self.session.party_vitals();
        PartyVital {
            member: self.session.char_id.0,
            hp: state.hp,
            hp_max: vitals.hp_max,
            mp: state.mp.min(vitals.mp_max),
            mp_max: vitals.mp_max,
        }
    }

    fn send(&self, message: ServerMessage) {
        if self.online() && !self.restoring {
            self.session.send_party(message);
        }
    }

    /// NQS-065 (Q-1675): sends `vitals` when there are any, listing every member's in `all` instead
    /// after an earlier drop. A drop (MSG-066) marks the next one to list every member; one that
    /// is queued clears the mark.
    fn send_vitals(&mut self, changed: Vec<PartyVital>, all: &[PartyVital]) {
        if !self.online() || self.restoring {
            return;
        }
        let own = self.session.char_id.0;
        let vitals: Vec<_> = if self.vitals_resync {
            all.iter().filter(|v| v.member != own).cloned().collect()
        } else {
            changed.into_iter().filter(|v| v.member != own).collect()
        };
        if !vitals.is_empty() {
            self.vitals_resync = !self
                .session
                .send_party_unreliable(ServerMessage::PartyVitals(PartyVitals { vitals }));
        }
    }

    fn blocks(&self, other: &Self, max: usize) -> bool {
        self.session
            .declines(other.session.char_id, other.session.gm_level(), max)
    }
}

#[derive(Debug)]
struct Party {
    id: u32,
    leader: CharId,
    members: Vec<CharId>,
    loot: PartyLootMode,
    clan_only: bool,
    _created: Instant,
    next_vitals: Instant,
    next_positions: Instant,
    loot_turn: Arc<Mutex<usize>>,
}

impl Party {
    fn info(&self, max_size: u8) -> ServerMessage {
        ServerMessage::PartyInfo(PartyInfo {
            party: self.id,
            leader: self.leader.0,
            loot: self.loot,
            max_size,
        })
    }
}

pub(crate) struct PartySnapshot {
    pub id: u32,
    pub leader: CharId,
    pub members: Vec<Member>,
    pub loot: PartyLootMode,
    pub loot_turn: Arc<Mutex<usize>>,
}

impl Parties {
    pub(crate) fn new(
        profile: &Profile,
        source: &RuleSource,
        max_level: u16,
        clans: Option<crate::clans::api::ClanService>,
    ) -> Result<Self, LoadError> {
        Ok(Self {
            settings: Settings::load(profile),
            rules: Rules::with_clans(source, clans)?,
            max_level,
            state: Mutex::default(),
        })
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn connected(&self, session: &ZoneSession, character: &Character, fallback: Value) {
        let now = Instant::now();
        let mut state = self.state();
        state.expire(&self.settings, now);
        state.names.insert(fold_name(&session.name()), character.id);
        let restoring = state.membership.contains_key(&character.id);
        state.players.insert(
            character.id,
            Player {
                session: session.clone(),
                race: character.race,
                fallback,
                disconnect: None,
                zone_entity: None,
                restoring,
                vitals: None,
                vitals_resync: false,
                info: None,
                layers: BTreeSet::new(),
                invites: InviteRate::default(),
                next_query: None,
            },
        );
        if restoring {
            state.member_info(character.id);
        }
    }

    /// A member's name changed (CSS-142). `reached` are the characters the zone sent its
    /// `EntityName`: every other online member of its party gets `PartyMember` with the new name,
    /// a replacement of a known member (Q-2592).
    pub(crate) fn renamed(&self, id: CharId, old: &str, name: &str, reached: &BTreeSet<CharId>) {
        let mut state = self.state();
        let old = fold_name(old);
        if state.names.get(&old) == Some(&id) {
            state.names.remove(&old);
        }
        if state
            .players
            .get(&id)
            .is_some_and(|player| player.disconnect.is_none())
        {
            state.names.insert(fold_name(name), id);
            state.member_info(id);
        }
        let Some((leader, peers)) = state.party(id).map(|party| {
            let peers: Vec<CharId> = party
                .members
                .iter()
                .copied()
                .filter(|peer| *peer != id && !reached.contains(peer))
                .collect();
            (party.leader, peers)
        }) else {
            return;
        };
        for peer in peers {
            state.send_member(id, peer, leader);
        }
    }

    pub(crate) fn entered(&self, id: CharId, entity: EntityId, layers: BTreeSet<u8>) {
        let mut state = self.state();
        let Some(player) = state.players.get_mut(&id) else {
            return;
        };
        player.zone_entity = Some(entity);
        let restoring = std::mem::take(&mut player.restoring);
        player.info = None;
        state.member_info(id);
        // This receiver can now resolve party entities in its own zone.
        if let Some(party) = state.party(id) {
            if restoring {
                state.copy(party, id, self.settings.max_size);
            } else {
                for &other in &party.members {
                    if other != id {
                        state.send_member_info(other, id);
                    }
                }
            }
        }
        state.set_layers(id, layers);
    }

    pub(crate) fn transferring(&self, id: CharId) {
        let mut state = self.state();
        if !self.settings.keep_on_transfer {
            state.remove_member(id, PartyRemovedReason::Zone, &self.settings);
        }
        if let Some(player) = state.players.get_mut(&id) {
            player.zone_entity = None;
            player.info = None;
        }
        state.member_info(id);
    }

    /// NQS-064: a disconnected member stays for `party.disconnect_grace`, shown offline, unless
    /// `grace` is false (a ban, GM-010) or the grace is 0: then it is removed at once,
    /// `PartyRemoved { offline }`.
    pub(crate) fn disconnected(&self, session: &ZoneSession, grace: bool) {
        let id = session.char_id;
        let mut state = self.state();
        let Some(player) = state
            .players
            .get_mut(&id)
            .filter(|p| p.session.entity == session.entity)
        else {
            return;
        };
        player.disconnect = Some(Instant::now() + self.settings.disconnect_grace);
        player.zone_entity = None;
        player.info = None;
        state.names.remove(&fold_name(&session.name()));
        state.remove_entry(id, Some(session));
        state.cancel_pending(id);
        if grace && state.party(id).is_some() && !self.settings.disconnect_grace.is_zero() {
            state.set_layers(id, BTreeSet::new());
            state.member_info(id);
        } else {
            state.remove_member(id, PartyRemovedReason::Offline, &self.settings);
            state.players.remove(&id);
        }
    }

    pub(crate) fn status(&self, id: CharId, kind: u8, on: bool) {
        let mut state = self.state();
        let Some(player) = state.players.get_mut(&id) else {
            return;
        };
        let changed = if on {
            player.layers.insert(kind)
        } else {
            player.layers.remove(&kind)
        };
        if changed {
            state.send_status(id, kind, on);
        }
    }

    pub(crate) fn tick(&self) {
        let now = Instant::now();
        let mut state = self.state();
        state.expire(&self.settings, now);
        state.updates(&self.settings, now);
        let adverts = state.take_adverts(&self.settings.board, now);
        for (nation, message) in adverts {
            for player in state.players.values().filter(|p| {
                p.zone_entity.is_some() && (self.settings.board.world_scope || p.session.nation == nation)
            }) {
                player.send(message.clone());
            }
        }
    }

    pub(crate) fn flags(&self, id: CharId) -> u32 {
        self.state().flags(id)
    }

    pub(crate) fn zone_flags(&self, ids: impl Iterator<Item = CharId>) -> Vec<u32> {
        let state = self.state();
        ids.map(|id| state.flags(id)).collect()
    }

    pub(crate) fn party_snapshots(
        &self,
        ids: impl Iterator<Item = CharId>,
    ) -> BTreeMap<CharId, PartySnapshot> {
        let state = self.state();
        ids.filter_map(|id| Some((id, state.snapshot(id)?))).collect()
    }

    pub(crate) fn membership_since(&self, version: u64) -> Option<(u64, HashMap<CharId, u32>)> {
        let state = self.state();
        (state.membership_version != version).then(|| (state.membership_version, state.membership.clone()))
    }

    pub(crate) fn snapshot(&self, id: CharId) -> Option<PartySnapshot> {
        self.state().snapshot(id)
    }

    /// ROM-015: the players of one room's team leave their parties and become parties of at most the party limit,
    /// in the order given, the first of each leading; no invitation is shown. A group that is one whole party already
    /// (a `squad` formed from it) keeps it. All of them are room parties until the way out.
    pub(crate) fn form_room_parties(&self, team: &[CharId]) {
        let mut state = self.state();
        let max = usize::from(self.settings.max_size.max(2));
        let whole = team
            .first()
            .and_then(|first| state.membership.get(first).copied())
            .filter(|&id| {
                state.parties.get(&id).is_some_and(|party| {
                    party.members.len() == team.len()
                        && team.iter().all(|member| party.members.contains(member))
                })
            });
        if let Some(id) = whole {
            state.room_parties.insert(id, false);
            return;
        }
        for &member in team {
            state.remove_member(member, PartyRemovedReason::Left, &self.settings);
        }
        let now = Instant::now();
        for chunk in team.chunks(max) {
            let [leader, _, ..] = *chunk else { continue };
            let Some(id) = state.next_id.checked_add(1) else {
                return;
            };
            state.next_id = id;
            state.parties.insert(
                id,
                Party {
                    id,
                    leader,
                    members: chunk.to_vec(),
                    loot: self.settings.default_loot,
                    clan_only: false,
                    _created: now,
                    next_vitals: now + self.settings.vitals_interval,
                    next_positions: now + self.settings.positions_interval,
                    loot_turn: Arc::default(),
                },
            );
            state.room_parties.insert(id, true);
            for &member in chunk {
                state.membership.insert(member, id);
                state.establish_member_updates(member);
            }
            state.membership_version = state.membership_version.wrapping_add(1);
            if let Some(party) = state.parties.get(&id) {
                for &receiver in &party.members {
                    state.copy(party, receiver, self.settings.max_size);
                }
            }
        }
    }

    /// ROM-015: a player leaves its room: a party made for the room is dissolved; a kept party is free again.
    pub(crate) fn left_room(&self, id: CharId) {
        let mut state = self.state();
        let Some(party) = state.membership.get(&id).copied() else {
            return;
        };
        if state.room_parties.remove(&party) == Some(true) {
            state.disband(party, PartyDisbandedReason::EventOver);
        }
    }

    pub(crate) fn party_id(&self, id: CharId) -> Option<u32> {
        self.state().membership.get(&id).copied()
    }

    pub(crate) fn sealed_member_left(&self, character: CharId) {
        let mut state = self.state();
        state.cancel_pending(character);
        state.remove_member(character, PartyRemovedReason::Left, &self.settings);
    }

    pub(crate) fn gm_remove(&self, character: CharId, disband: bool) -> bool {
        let mut state = self.state();
        let Some(id) = state.party(character).map(|party| party.id) else {
            return false;
        };
        if disband {
            state.disband(id, PartyDisbandedReason::Gm);
        } else {
            state.remove_member(character, PartyRemovedReason::Kicked, &self.settings);
        }
        true
    }

    pub(crate) fn send_event(&self, caller: CharId, message: ServerMessage) {
        let state = self.state();
        if let Some(party) = state.party(caller) {
            for player in party.members.iter().filter_map(|id| state.players.get(id)) {
                player.send(message.clone());
            }
        }
    }

    pub(crate) fn chat(
        &self,
        caller: CharId,
        source_zone: ZoneId,
        message: &ChatReceive,
        visible: impl Fn(CharId) -> bool,
    ) -> bool {
        let state = self.state();
        let Some(party) = state.party(caller) else {
            return false;
        };
        for &id in &party.members {
            if id == caller {
                continue;
            }
            let Some(player) = state.players.get(&id) else {
                continue;
            };
            let same_zone = player.zone_entity.is_some() && player.session.state.borrow().zone == source_zone;
            if same_zone || self.settings.world_chat {
                let mut copy = message.clone();
                copy.from_id = (same_zone && visible(id)).then_some(message.from_id).flatten();
                if player.zone_entity.is_some() {
                    player.send(ServerMessage::ChatReceive(copy));
                } else if player.online() && self.settings.world_chat {
                    player.session.queue_party_chat(copy);
                }
            }
        }
        true
    }

    pub(crate) async fn request(
        &self,
        simulation: &Simulation,
        world: WorldId,
        session: &ZoneSession,
        message: ClientMessage,
    ) {
        let id = session.char_id;
        let peer = {
            let state = self.state();
            let peer = match &message {
                ClientMessage::PartyInvite(q) => state.find(&q.name),
                ClientMessage::BoardJoinAsk(q) => state.find(&q.leader),
                ClientMessage::PartyAnswer(q) if q.accept => Some(CharId(q.from)),
                ClientMessage::BoardJoinAnswer(q) if q.accept => Some(CharId(q.seeker)),
                _ => None,
            };
            peer.and_then(|peer| {
                state
                    .players
                    .get(&peer)
                    .filter(|p| p.online())
                    .map(|p| p.session.clone())
            })
        };
        // ROM-015: within a team in a room, an invitation is accepted at once.
        let same_team = peer.as_ref().is_some_and(|peer| {
            simulation.rooms(world).is_some_and(|rooms| {
                matches!(
                    (rooms.seat(id), rooms.seat(peer.char_id)),
                    (Some(own), Some(other)) if own.key == other.key && own.nation == other.nation
                )
            })
        });
        let views = if let Some(peer) = peer.filter(|peer| peer.char_id != id) {
            let (caller, other, caller_busy, other_busy) = tokio::join!(
                simulation.party_rule_view(world, session),
                simulation.party_rule_view(world, &peer),
                simulation.party_candidate(world, session),
                simulation.party_candidate(world, &peer),
            );
            RuleViews::new(
                (id, session.entity, caller, caller_busy),
                (peer.char_id, peer.entity, other, other_busy),
            )
        } else {
            RuleViews::default()
        };
        let now = Instant::now();
        let mut state = self.state();
        state.expire(&self.settings, now);
        if !state
            .players
            .get(&id)
            .is_some_and(|p| p.online() && p.session.entity == session.entity)
        {
            return;
        }
        match message {
            ClientMessage::PartyInvite(q) => state.invite(self, id, &q.name, &views, now, same_team),
            ClientMessage::PartyAnswer(q) => state.answer(self, id, q, &views, now),
            ClientMessage::PartyLeave(_) => state.manage(id, Management::Leave, &self.settings),
            ClientMessage::PartyKick(q) => {
                state.manage(id, Management::Kick(CharId(q.member)), &self.settings)
            }
            ClientMessage::PartyDisband(_) => state.manage(id, Management::Disband, &self.settings),
            ClientMessage::PartyPromote(q) => {
                state.manage(id, Management::Promote(CharId(q.member)), &self.settings)
            }
            ClientMessage::PartyLoot(q) => state.manage(id, Management::Loot(q.mode), &self.settings),
            ClientMessage::BoardRegister(q) => state.register(id, q, &self.settings, now),
            ClientMessage::BoardRemove(_) => state.manual_remove(id),
            ClientMessage::BoardQuery(q) => state.query(id, q, &self.settings.board, now),
            ClientMessage::BoardJoinAsk(q) => state.ask(self, id, &q.leader, &views, now),
            ClientMessage::BoardJoinAnswer(q) => state.answer_ask(self, id, q, &views, now),
            _ => {}
        }
    }
}

enum Management {
    Leave,
    Kick(CharId),
    Disband,
    Promote(CharId),
    Loot(PartyLootMode),
}

impl State {
    fn party(&self, id: CharId) -> Option<&Party> {
        self.parties.get(self.membership.get(&id)?)
    }

    fn establish_member_updates(&mut self, id: CharId) {
        if let Some(player) = self.players.get_mut(&id) {
            let zone = player.session.state.borrow().zone;
            player.vitals = Some(player.vital());
            player.info = Some(player.member_info(Some(zone)));
        }
    }

    fn snapshot(&self, id: CharId) -> Option<PartySnapshot> {
        let party = self.party(id)?;
        Some(PartySnapshot {
            id: party.id,
            leader: party.leader,
            members: party
                .members
                .iter()
                .filter_map(|id| Some(self.players.get(id)?.member(party.leader, None)))
                .collect(),
            loot: party.loot,
            loot_turn: party.loot_turn.clone(),
        })
    }

    fn find(&self, name: &str) -> Option<CharId> {
        self.names.get(&fold_name(name)).copied()
    }

    fn send(&self, id: CharId, message: ServerMessage) {
        if let Some(player) = self.players.get(&id) {
            player.send(message);
        }
    }

    fn send_all(&self, ids: &[CharId], message: &ServerMessage) {
        for &id in ids {
            self.send(id, message.clone());
        }
    }

    fn flags(&self, id: CharId) -> u32 {
        let mut flags = 0;
        if let Some(party) = self.party(id) {
            flags |= bits::IN_PARTY;
            if party.leader == id {
                flags |= bits::PARTY_LEADER;
            }
        }
        flags
            | match self.board.get(&id).map(|entry| entry.kind) {
                Some(BoardKind::Seeker) => bits::RECRUIT_SEEKING,
                Some(BoardKind::Party) => bits::RECRUIT_RECRUITING,
                None => 0,
            }
    }

    fn copy(&self, party: &Party, receiver: CharId, max_size: u8) {
        self.send(receiver, party.info(max_size));
        for id in std::iter::once(&party.leader).chain(party.members.iter().filter(|&&id| id != party.leader))
        {
            self.send_member(*id, receiver, party.leader);
        }
        for &id in &party.members {
            self.send_layers_to(id, receiver);
        }
    }

    fn send_member(&self, id: CharId, receiver: CharId, leader: CharId) {
        let (Some(member), Some(peer)) = (self.players.get(&id), self.players.get(&receiver)) else {
            return;
        };
        let zone = peer.zone_entity.map(|_| peer.session.state.borrow().zone);
        peer.send(ServerMessage::PartyMember(PartyMember {
            member: member.member(leader, zone),
        }));
    }

    fn send_layers_to(&self, id: CharId, receiver: CharId) {
        if id != receiver
            && let Some(member) = self.players.get(&id)
        {
            for &kind in &member.layers {
                self.send(
                    receiver,
                    ServerMessage::PartyStatus(PartyStatus {
                        member: id.0,
                        kind,
                        on: true,
                    }),
                );
            }
        }
    }

    fn send_member_info(&self, id: CharId, receiver: CharId) {
        let (Some(player), Some(peer)) = (self.players.get(&id), self.players.get(&receiver)) else {
            return;
        };
        let zone = peer.zone_entity.map(|_| peer.session.state.borrow().zone);
        peer.send(ServerMessage::PartyMemberInfo(player.member_info(zone)));
    }

    fn member_info(&mut self, id: CharId) {
        let Some(party_id) = self.membership.get(&id) else {
            return;
        };
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let zone = player.session.state.borrow().zone;
        let info = player.member_info(Some(zone));
        if player.info.as_ref() == Some(&info) {
            return;
        }
        player.info = Some(info);
        if let Some(party) = self.parties.get(party_id) {
            for &peer in party.members.iter().filter(|&&peer| peer != id) {
                self.send_member_info(id, peer);
            }
        }
    }

    fn send_status(&self, id: CharId, kind: u8, on: bool) {
        if let Some(party) = self.party(id) {
            for &peer in party.members.iter().filter(|&&peer| peer != id) {
                self.send(
                    peer,
                    ServerMessage::PartyStatus(PartyStatus {
                        member: id.0,
                        kind,
                        on,
                    }),
                );
            }
        }
    }

    fn set_layers(&mut self, id: CharId, layers: BTreeSet<u8>) {
        let Some(player) = self.players.get_mut(&id) else {
            return;
        };
        let old = std::mem::replace(&mut player.layers, layers.clone());
        for &kind in old.symmetric_difference(&layers) {
            self.send_status(id, kind, layers.contains(&kind));
        }
    }

    fn manage(&mut self, id: CharId, action: Management, settings: &Settings) {
        let result = self.manage_checked(id, action, settings);
        if let Err(code) = result {
            self.result(id, code);
        }
    }

    fn result(&self, id: CharId, code: PartyCode) {
        self.send(id, ServerMessage::PartyResult(PartyResult { code, detail: None }));
    }

    fn manage_checked(
        &mut self,
        id: CharId,
        action: Management,
        settings: &Settings,
    ) -> Result<(), PartyCode> {
        use PartyCode::{NotAllowed, NotFound, NotLeader, NotMember, Self_};
        let party = self.party(id).ok_or(NotMember)?;
        let party_id = party.id;
        // ROM-015: a room's party cannot be left and its members cannot be removed.
        if self.room_parties.contains_key(&party_id)
            && matches!(action, Management::Leave | Management::Kick(_))
        {
            return Err(NotAllowed);
        }
        if !matches!(action, Management::Leave)
            && id != party.leader
            && !(matches!(action, Management::Disband) && settings.anyone_disbands)
        {
            return Err(NotLeader);
        }
        match action {
            Management::Leave => self.remove_member(id, PartyRemovedReason::Left, settings),
            Management::Disband => self.disband(party_id, PartyDisbandedReason::Leader),
            Management::Loot(mode) => {
                if !settings.loot_modes.contains(&mode) {
                    return Err(NotAllowed);
                }
                if let Some(party) = self.parties.get_mut(&party_id) {
                    party.loot = mode;
                    let info = party.info(settings.max_size);
                    let members = party.members.clone();
                    self.send_all(&members, &info);
                }
                self.result(id, PartyCode::Ok);
            }
            Management::Kick(target) | Management::Promote(target) => {
                if target == id {
                    return Err(Self_);
                }
                if !party.members.contains(&target) {
                    return Err(NotMember);
                }
                if matches!(action, Management::Kick(_)) {
                    self.remove_member(target, PartyRemovedReason::Kicked, settings);
                } else if self.players.get(&target).is_some_and(Player::online) {
                    self.promote(party_id, target, settings);
                } else {
                    return Err(NotFound);
                }
            }
        }
        Ok(())
    }

    fn promote(&mut self, id: u32, leader: CharId, settings: &Settings) {
        let Some(party) = self.parties.get_mut(&id) else {
            return;
        };
        let previous = std::mem::replace(&mut party.leader, leader);
        let members = party.members.clone();
        self.remove_entry(previous, None);
        self.close_asks(previous);
        if !settings.members_invite {
            self.invites.retain(|_, invite| invite.from != previous);
        }
        self.send_all(
            &members,
            &ServerMessage::PartyLeader(PartyLeader { member: leader.0 }),
        );
    }

    fn remove_member(&mut self, id: CharId, reason: PartyRemovedReason, settings: &Settings) {
        let Some(party_id) = self.membership.remove(&id) else {
            return;
        };
        self.membership_version = self.membership_version.wrapping_add(1);
        self.cancel_pending(id);
        self.remove_entry(id, None);
        let Some(party) = self.parties.get_mut(&party_id) else {
            return;
        };
        if party.leader == id && party.members.len() <= 2 {
            // NQS-063 (Q-1438): no `PartyRemoved`; every member, the leader included, gets
            // `PartyDisbanded { too_few }`.
            self.disband(party_id, PartyDisbandedReason::TooFew);
            return;
        }
        let recipients = party.members.clone();
        party.members.retain(|&member| member != id);
        let leader = party.leader;
        let remaining = party.members.len();
        let successor = party
            .members
            .iter()
            .copied()
            .find(|member| self.players.get(member).is_some_and(Player::online));
        self.send_all(
            &recipients,
            &ServerMessage::PartyRemoved(PartyRemoved { member: id.0, reason }),
        );
        if remaining < 2 {
            self.disband(party_id, PartyDisbandedReason::TooFew);
        } else if leader == id {
            if let Some(successor) = successor.filter(|_| settings.promote_on_leave) {
                self.promote(party_id, successor, settings);
            } else {
                self.disband(party_id, PartyDisbandedReason::LeaderLeft);
            }
        }
    }

    fn disband(&mut self, id: u32, reason: PartyDisbandedReason) {
        let Some(party) = self.parties.remove(&id) else {
            return;
        };
        self.membership_version = self.membership_version.wrapping_add(1);
        let message = ServerMessage::PartyDisbanded(PartyDisbanded { reason });
        self.send_all(&party.members, &message);
        self.remove_entry(party.leader, None);
        self.invites.retain(|_, invite| invite.party != Some(id));
        self.close_asks(party.leader);
        for member in party.members {
            self.membership.remove(&member);
            self.forget_offline(member);
        }
    }

    fn forget_offline(&mut self, id: CharId) {
        if self.players.get(&id).is_some_and(|p| !p.online()) {
            self.players.remove(&id);
        }
    }

    fn cancel_pending(&mut self, id: CharId) {
        self.invites
            .retain(|&target, invite| id != target && id != invite.from);
        self.close_asks(id);
        self.asks.retain(|&(_, asker), _| id != asker);
    }

    fn expire(&mut self, settings: &Settings, now: Instant) {
        self.expire_invites(now);
        self.expire_board(&settings.board, now);
        let disconnected: Vec<_> = self
            .players
            .iter()
            .filter_map(|(&id, p)| p.disconnect.filter(|&until| until <= now).map(|_| id))
            .collect();
        for id in disconnected {
            self.remove_member(id, PartyRemovedReason::Offline, settings);
            self.players.remove(&id);
        }
    }

    fn updates(&mut self, settings: &Settings, now: Instant) {
        let members: Vec<_> = self.membership.keys().copied().collect();
        for id in members {
            self.member_info(id);
        }
        for party in self.parties.values_mut() {
            let mut vitals = Vec::new();
            let mut all_vitals = Vec::new();
            let vitals_due = party.next_vitals <= now;
            let mut positions = Vec::new();
            if vitals_due {
                party.next_vitals = now + settings.vitals_interval;
                for &id in &party.members {
                    if let Some(player) = self.players.get_mut(&id) {
                        let vital = player.vital();
                        if player.vitals.as_ref() != Some(&vital) {
                            player.vitals = Some(vital.clone());
                            vitals.push(vital.clone());
                        }
                        all_vitals.push(vital);
                    }
                }
            }
            if !settings.positions_interval.is_zero() && party.next_positions <= now {
                party.next_positions = now + settings.positions_interval;
                for &id in &party.members {
                    if let Some(player) = self.players.get(&id) {
                        let state = player.session.state.borrow();
                        let [x, _, z] = state.position;
                        positions.push(PartyPosition {
                            member: id.0,
                            zone: state.zone,
                            x,
                            z,
                        });
                    }
                }
            }
            for &id in &party.members {
                if let Some(player) = self.players.get_mut(&id).filter(|p| p.online()) {
                    if vitals_due {
                        player.send_vitals(vitals.clone(), &all_vitals);
                    }
                    let positions: Vec<_> = positions.iter().filter(|p| p.member != id.0).cloned().collect();
                    if !positions.is_empty() {
                        player.send(ServerMessage::PartyPositions(PartyPositions { positions }));
                    }
                }
            }
        }
    }
}
