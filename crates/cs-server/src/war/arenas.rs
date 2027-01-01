//! Arena rooms, lobby requests, and stadium matches (WAR-084).

mod escrow;
mod matches;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use cs_formats::{
    strings::player::{NameFilter, NameFilterCase, NameUse},
    table::{Table, Value},
};
use cs_profile::{Origin, Profile, ProfileValue};
use cs_proto::{
    ArenaCreate, ArenaJoin, ArenaKind, ArenaList, ArenaListRequest, ArenaOp, ArenaResult, ArenaRoom,
    ArenaState, EntityId, Lobby, LobbyActionKind, LobbyChat, LobbyGroup, LobbyMember, LobbyMembers,
    LobbyResult, ServerMessage, WkcCode,
};
use cs_storage::{BattleReturn, CharId, WorldId, ZoneId};

use super::{Context, Wars};
use crate::{clans::api::ClanId, content::ContentError, zone::ZoneSession};

const PAGE_SIZE: usize = 5;
const LOBBY_EMPTY_SECONDS: i64 = 60;

#[derive(Default)]
pub(super) struct Settings {
    rooms: usize,
    group_size: usize,
    stadiums: Vec<Stadium>,
    rules: Vec<Rule>,
    limit: Duration,
    filter: NameFilter,
    hostility: Option<u8>,
    stake_max: u64,
    stake_step: u64,
    mail_seconds: i64,
}

#[derive(Clone, Copy)]
struct Stadium {
    zone: ZoneId,
    stands: Option<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rule {
    Chief,
    Survival,
}

impl Settings {
    pub(super) fn load(
        profile: &Profile,
        tables: &BTreeMap<String, Arc<Table>>,
    ) -> Result<Self, ContentError> {
        let number = |key, default| {
            profile
                .int(key)
                .and_then(|value| usize::try_from(value).ok())
                .unwrap_or(default)
        };
        let list = |key| {
            profile
                .list(key)
                .unwrap_or_default()
                .iter()
                .filter_map(|value| match value {
                    ProfileValue::Int(value) => u16::try_from(*value).ok(),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let stadium_count = number("arena.stadiums", 0);
        let zones = list("arena.stadium_zones");
        let stands = list("arena.stands");
        let stands_set =
            matches!(profile.origin("arena.stands"), Some(Origin::File(_))) || !stands.is_empty();
        if stands_set && stands.len() != stadium_count {
            return Err(ContentError::Profile(
                "arena.stands must supply one area code per stadium".into(),
            ));
        }
        if zones.len() != stadium_count {
            return Err(ContentError::Profile(
                "arena.stadium_zones must supply one zone per stadium".into(),
            ));
        }
        let rules = profile
            .list("arena.rule_kinds")
            .unwrap_or_default()
            .iter()
            .filter_map(|value| match value {
                ProfileValue::Str(value) if value == "chief" => Some(Rule::Chief),
                ProfileValue::Str(value) if value == "survival" => Some(Rule::Survival),
                _ => None,
            })
            .collect::<Vec<_>>();
        if rules.len() != number("arena.rules", 0) {
            return Err(ContentError::Profile(
                "arena.rule_kinds must supply one kind per rule".into(),
            ));
        }
        let rooms = number("arena.rooms", 16);
        let group_size = number("arena.group_size", 16);
        if rooms > PAGE_SIZE * 16 || group_size > 16 {
            return Err(ContentError::Profile(
                "arena.rooms and arena.group_size must fit the arena lists".into(),
            ));
        }
        let stadiums = zones
            .into_iter()
            .enumerate()
            .map(|(index, zone)| Stadium {
                zone,
                stands: stands.get(index).copied(),
            })
            .collect();
        let words = tables
            .get(cs_profile::engine::fonts::CHAT_FILTER)
            .into_iter()
            .flat_map(|table| table.rows())
            .filter_map(|row| match row.get("word") {
                Some(Value::Str(word)) => Some(word),
                _ => None,
            });
        let override_id = profile
            .int("arena.hostility")
            .and_then(|value| u8::try_from(value).ok());
        if override_id.is_some_and(|id| {
            tables
                .get("hostility")
                .and_then(|table| table.get(u32::from(id)))
                .is_none()
        }) {
            return Err(ContentError::Profile(
                "arena.hostility must name a hostility row".into(),
            ));
        }
        Ok(Self {
            rooms,
            group_size,
            stadiums,
            rules,
            limit: Duration::from_secs(profile.int("clan_battle.max_seconds").unwrap_or(1800) as u64),
            filter: NameFilter::new(NameFilterCase::Fold, vec![NameUse::Room], words),
            hostility: override_id,
            stake_max: profile.int("arena.stake_max").unwrap_or(0) as u64,
            stake_step: profile.int("arena.stake_step").unwrap_or(1) as u64,
            mail_seconds: profile.int("mail.system_days").unwrap_or(30) * 86_400,
        })
    }

    fn configured(&self) -> bool {
        !self.rules.is_empty() && !self.stadiums.is_empty()
    }

    fn stadium(&self, room: &Room) -> Option<Stadium> {
        self.stadiums
            .get(usize::from(room.stadium.checked_sub(1)?))
            .copied()
    }
}

#[derive(Default)]
pub(super) struct Rooms {
    rooms: Vec<Room>,
    next: u16,
    return_leases: BTreeMap<ZoneId, Arc<()>>,
}

#[derive(Clone)]
struct Room {
    id: u16,
    kind: ArenaKind,
    name: String,
    password: Option<String>,
    manager: ZoneSession,
    groups: [Group; 2],
    spectators: BTreeMap<CharId, Spectator>,
    stadium: u8,
    rule: u8,
    stake: u64,
    fight: Option<matches::Fight>,
    escrow: Vec<cs_storage::arena::Entry>,
    closing: Option<(WkcCode, Option<usize>)>,
    lease: Option<Arc<()>>,
    empty_since: Option<i64>,
}

#[derive(Clone, Default)]
struct Group {
    clan: Option<ClanId>,
    ready: bool,
    members: Vec<Member>,
}

#[derive(Clone)]
struct Member {
    session: ZoneSession,
    ready: bool,
}

#[derive(Clone)]
struct Spectator {
    session: ZoneSession,
    origin: BattleReturn,
}

impl Rooms {
    fn next_id(&mut self) -> u16 {
        loop {
            self.next = self.next.wrapping_add(1).max(1);
            if !self.rooms.iter().any(|room| room.id == self.next) {
                return self.next;
            }
        }
    }

    fn occupied(&self, id: CharId) -> bool {
        self.rooms.iter().any(|room| room.contains(id))
    }
}

impl Group {
    fn add(&mut self, player: &ZoneSession, clan: Option<ClanId>) {
        self.clan = clan;
        self.ready = false;
        self.members.push(Member {
            session: player.clone(),
            ready: false,
        });
    }

    fn remove(&mut self, id: CharId) {
        self.members.retain(|member| member.session.char_id != id);
        self.ready = false;
        if self.members.is_empty() {
            self.clan = None;
        }
    }
}

impl Room {
    fn contains(&self, id: CharId) -> bool {
        self.spectators.contains_key(&id)
            || self.member_side(id).is_some()
                && !self.fight.as_ref().is_some_and(|fight| fight.left.contains(&id))
    }

    fn member_side(&self, id: CharId) -> Option<usize> {
        self.groups
            .iter()
            .position(|group| group.members.iter().any(|m| m.session.char_id == id))
    }

    fn members(&self) -> impl Iterator<Item = &ZoneSession> {
        self.groups
            .iter()
            .flat_map(|group| &group.members)
            .map(|member| &member.session)
            .filter(|player| {
                !self
                    .fight
                    .as_ref()
                    .is_some_and(|fight| fight.left.contains(&player.char_id))
            })
    }

    fn summary(&self) -> ArenaRoom {
        ArenaRoom {
            room: self.id,
            kind: self.kind,
            state: if self.fight.is_some() {
                ArenaState::Playing
            } else {
                ArenaState::Waiting
            },
            locked: self.password.is_some(),
            name: self.name.clone(),
            manager: self.manager.name(),
        }
    }

    fn add_member(&mut self, player: &ZoneSession, clan: Option<ClanId>, max: usize) -> WkcCode {
        if self.fight.is_some() || self.closing.is_some() {
            return WkcCode::Busy;
        }
        let side = match self.kind {
            ArenaKind::Clan => {
                if clan.is_none() {
                    return WkcCode::NotMember;
                }
                self.groups
                    .iter()
                    .position(|group| group.clan == clan)
                    .or_else(|| self.groups.iter().position(|group| group.clan.is_none()))
            }
            ArenaKind::Single => {
                let [first, second] = &self.groups;
                Some(usize::from(first.members.len() > second.members.len()))
            }
        };
        let Some(group) = side
            .and_then(|side| self.groups.get_mut(side))
            .filter(|group| group.members.len() < max)
        else {
            return WkcCode::Full;
        };
        group.add(player, clan);
        WkcCode::Ok
    }

    fn send_lobby(&self) {
        let groups = self
            .groups
            .iter()
            .enumerate()
            .map(|(side, group)| LobbyGroup {
                group: side as u8,
                ready: group.ready,
                members: group
                    .members
                    .iter()
                    .enumerate()
                    .map(|(index, member)| LobbyMember {
                        name: member.session.name(),
                        first: index == 0,
                        ready: member.ready,
                    })
                    .collect(),
            })
            .collect();
        let members = ServerMessage::LobbyMembers(LobbyMembers { groups });
        for player in self.members() {
            player.send_war(ServerMessage::Lobby(Lobby {
                room: self.id,
                name: self.name.clone(),
                manager: self.manager.name(),
                kind: self.kind,
                stadium: self.stadium,
                rule: self.rule,
                stake: self.stake,
                manager_is_you: player.char_id == self.manager.char_id,
            }));
            player.send_war(members.clone());
        }
    }
}

impl Wars {
    pub(crate) fn arena_list(&self, world: WorldId, npc: EntityId, page: u8) -> ServerMessage {
        let state = self.worlds.get(&world).map(super::World::state);
        let rooms = state
            .as_ref()
            .map_or(&[][..], |state| state.arenas.rooms.as_slice());
        let count = rooms.iter().filter(|room| room.empty_since.is_none()).count();
        let pages = count.div_ceil(PAGE_SIZE).max(1) as u8;
        let rooms = rooms
            .iter()
            .rev()
            .filter(|room| room.empty_since.is_none())
            .skip(usize::from(page) * PAGE_SIZE)
            .take(PAGE_SIZE)
            .map(Room::summary)
            .collect();
        ServerMessage::ArenaList(ArenaList {
            npc,
            page,
            pages,
            rooms,
        })
    }

    pub(crate) async fn arena_page(
        &self,
        ctx: &Context<'_>,
        player: &ZoneSession,
        request: ArenaListRequest,
    ) -> ServerMessage {
        if !arena_window(ctx, player, request.npc).await {
            return arena_result(ArenaOp::List, WkcCode::NotAllowed);
        }
        if request.page > 15 {
            return arena_result(ArenaOp::List, WkcCode::Invalid);
        }
        self.arena_list(ctx.world, request.npc, request.page)
    }

    pub(crate) async fn arena_create(
        &self,
        ctx: &Context<'_>,
        player: &ZoneSession,
        request: ArenaCreate,
    ) -> Option<ServerMessage> {
        let world = self.worlds.get(&ctx.world)?;
        let refusal = |code| Some(arena_result(ArenaOp::Create, code));
        let _actor = world.actor.lock().await;
        if player.state.borrow().hp == 0 {
            return refusal(WkcCode::Dead);
        }
        if !arena_window(ctx, player, request.npc).await {
            return refusal(WkcCode::NotAllowed);
        }
        let settings = &self.data.arenas;
        if !settings.configured() {
            return refusal(WkcCode::NotAllowed);
        }
        let name = super::reports::clean(&request.name);
        let password = request.password.as_deref().map(super::reports::clean);
        if name.is_empty()
            || name.len() > 32
            || settings.filter.is_blocked(NameUse::Room, &name)
            || password
                .as_ref()
                .is_some_and(|password| password.is_empty() || password.len() > 16)
        {
            return refusal(WkcCode::Invalid);
        }
        let clan = room_clan(ctx, player, request.kind);
        if request.kind == ArenaKind::Clan && clan.is_none() {
            return refusal(WkcCode::NotMember);
        }
        if !self.arena_player_available(ctx.world, player.char_id) {
            return refusal(WkcCode::Busy);
        }
        let mut state = world.state();
        let rooms = &mut state.arenas;
        if rooms.rooms.len() >= settings.rooms {
            return refusal(WkcCode::Full);
        }
        let mut first = Group::default();
        first.add(player, clan);
        let room = Room {
            id: rooms.next_id(),
            kind: request.kind,
            name,
            password,
            manager: player.clone(),
            groups: [first, Group::default()],
            spectators: BTreeMap::new(),
            stadium: 1,
            rule: 1,
            stake: 0,
            fight: None,
            escrow: Vec::new(),
            closing: None,
            lease: None,
            empty_since: None,
        };
        player.send_war(arena_result(ArenaOp::Create, WkcCode::Ok));
        room.send_lobby();
        rooms.rooms.push(room);
        None
    }

    pub(crate) async fn arena_join(
        &self,
        ctx: &Context<'_>,
        player: &ZoneSession,
        request: ArenaJoin,
    ) -> Option<ServerMessage> {
        let world = self.worlds.get(&ctx.world)?;
        let op = if request.spectate {
            ArenaOp::Spectate
        } else {
            ArenaOp::Join
        };
        let refusal = |code| Some(arena_result(op, code));
        let _actor = world.actor.lock().await;
        if player.state.borrow().hp == 0 {
            return refusal(WkcCode::Dead);
        }
        if !arena_window(ctx, player, request.npc).await {
            return refusal(WkcCode::NotAllowed);
        }
        if !self.arena_player_available(ctx.world, player.char_id) {
            return refusal(WkcCode::Busy);
        }
        let room = world
            .state()
            .arenas
            .rooms
            .iter()
            .find(|room| room.id == request.room)
            .cloned();
        let Some(room) = room.filter(|room| room.empty_since.is_none() && room.closing.is_none()) else {
            return refusal(WkcCode::NotFound);
        };
        let password = request.password.as_deref().map(super::reports::clean);
        if password.as_ref().is_some_and(|password| password.len() > 16) {
            return refusal(WkcCode::Invalid);
        }
        if room
            .password
            .as_ref()
            .is_some_and(|expected| password.as_ref() != Some(expected))
        {
            return refusal(WkcCode::Password);
        }
        if request.spectate {
            return refusal(self.arena_spectate(ctx, world, player, room).await);
        }
        let clan = room_clan(ctx, player, room.kind);
        let mut state = world.state();
        let Some(room) = state.arenas.rooms.iter_mut().find(|room| room.id == request.room) else {
            return refusal(WkcCode::NotFound);
        };
        let code = room.add_member(player, clan, self.data.arenas.group_size);
        if code == WkcCode::Ok {
            player.send_war(arena_result(op, code));
            room.send_lobby();
            if !room.escrow.is_empty() {
                player.send_war(escrow::bets(&room.escrow, WkcCode::Ok));
            }
            None
        } else {
            refusal(code)
        }
    }

    pub(crate) async fn lobby_action(
        &self,
        ctx: &Context<'_>,
        player: &ZoneSession,
        action: LobbyActionKind,
    ) -> Option<ServerMessage> {
        let world = self.worlds.get(&ctx.world)?;
        let _actor = world.actor.lock().await;
        let reply = |code| Some(ServerMessage::LobbyResult(LobbyResult { action, code }));
        let room = world
            .state()
            .arenas
            .rooms
            .iter()
            .find(|room| room.contains(player.char_id))
            .cloned();
        let Some(room) = room else {
            return reply(WkcCode::NotMember);
        };
        if action == LobbyActionKind::Leave {
            return reply(self.leave_arena(ctx, world, room.id, player.char_id).await);
        }
        if room.member_side(player.char_id).is_none() {
            return reply(WkcCode::NotMember);
        }
        if action == LobbyActionKind::Start {
            return reply(self.start_arena(ctx, world, player.char_id, room).await);
        }
        let mut state = world.state();
        let Some(room) = state
            .arenas
            .rooms
            .iter_mut()
            .find(|current| current.id == room.id)
        else {
            return reply(WkcCode::NotFound);
        };
        let code = self.change_lobby(room, player.char_id, action);
        if code == WkcCode::Ok {
            if let Some(message) = reply(code) {
                player.send_war(message);
            }
            room.send_lobby();
            None
        } else {
            reply(code)
        }
    }

    fn change_lobby(&self, room: &mut Room, player: CharId, action: LobbyActionKind) -> WkcCode {
        use LobbyActionKind::*;
        if action == Enter {
            return WkcCode::Ok;
        }
        if room.fight.is_some() || room.closing.is_some() {
            return WkcCode::Busy;
        }
        let settings = &self.data.arenas;
        match action {
            Ready | NotReady | GroupReady => {
                let Some(group) = room
                    .member_side(player)
                    .and_then(|side| room.groups.get_mut(side))
                else {
                    return WkcCode::NotMember;
                };
                if action == GroupReady {
                    if group
                        .members
                        .first()
                        .is_none_or(|member| member.session.char_id != player)
                    {
                        return WkcCode::NotLeader;
                    }
                    group.ready = !group.ready;
                } else if let Some(member) = group
                    .members
                    .iter_mut()
                    .find(|member| member.session.char_id == player)
                {
                    member.ready = action == Ready;
                    if !member.ready {
                        group.ready = false;
                    }
                }
            }
            _ if room.manager.char_id != player => return WkcCode::NotLeader,
            _ if room.groups.iter().any(|group| !group.ready) => return WkcCode::NotReady,
            StadiumUp | StadiumDown => {
                if !room.spectators.is_empty() {
                    return WkcCode::Busy;
                }
                change_number(&mut room.stadium, action == StadiumUp, settings.stadiums.len());
                room.groups.iter_mut().for_each(|group| group.ready = false);
            }
            RuleUp | RuleDown => {
                change_number(&mut room.rule, action == RuleUp, settings.rules.len());
                room.groups.iter_mut().for_each(|group| group.ready = false);
            }
            StakeUp => {
                let Some(new) = room
                    .stake
                    .checked_add(settings.stake_step)
                    .filter(|&stake| stake <= settings.stake_max)
                else {
                    return WkcCode::Limit;
                };
                room.stake = new;
                room.groups.iter_mut().for_each(|group| group.ready = false);
            }
            StakeDown => {
                room.stake = room.stake.saturating_sub(settings.stake_step);
                room.groups.iter_mut().for_each(|group| group.ready = false);
            }
            Enter | Leave | Start => return WkcCode::Invalid,
        }
        WkcCode::Ok
    }

    pub(crate) fn lobby_chat(&self, world: WorldId, player: &ZoneSession, request: LobbyChat) {
        let Some(world) = self.worlds.get(&world) else {
            return;
        };
        let text = super::reports::clean(&request.text);
        if request.from.is_some()
            || text.is_empty()
            || text.len() > 256
            || self.data.arenas.filter.is_blocked(NameUse::Room, &text)
        {
            return;
        }
        if let Some(room) = world
            .state()
            .arenas
            .rooms
            .iter()
            .find(|room| room.member_side(player.char_id).is_some() && room.fight.is_none())
        {
            let message = ServerMessage::LobbyChat(LobbyChat {
                from: Some(player.name()),
                text,
            });
            for member in room.members() {
                member.send_war(message.clone());
            }
        }
    }
}

fn change_number(number: &mut u8, up: bool, max: usize) {
    if up {
        *number = number.saturating_add(1).min(max as u8);
    } else {
        *number = number.saturating_sub(1).max(1);
    }
}

fn room_clan(ctx: &Context<'_>, player: &ZoneSession, kind: ArenaKind) -> Option<ClanId> {
    if kind == ArenaKind::Single {
        return None;
    }
    Some(ctx.simulation.clans(ctx.world)?.membership(player.char_id)?.clan)
}

async fn arena_window(ctx: &Context<'_>, player: &ZoneSession, npc: EntityId) -> bool {
    let Some(zone) = player
        .resident_key()
        .and_then(|zone| ctx.simulation.zone_at(ctx.world, zone))
    else {
        return false;
    };
    zone.arena_window(player.char_id, npc).await
}

fn arena_result(op: ArenaOp, code: WkcCode) -> ServerMessage {
    ServerMessage::ArenaResult(ArenaResult { op, code })
}
