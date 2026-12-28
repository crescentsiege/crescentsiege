use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::PoisonError;
use std::time::Duration;

use cs_formats::strings::player::NameUse;
use cs_proto::{
    EntityId, Role, RoomCreate, RoomEnter, RoomEvent, RoomEventKind, RoomLine, RoomState, ServerMessage,
    SocialAction, SocialCode, SocialRoom, entity_state_bits::SITTING,
};
use cs_storage::fold_name;
use tokio::time::Instant;

use crate::social::{Rooms as Settings, clean, named_result};

use super::Zone;

pub(crate) enum Request {
    Create(RoomCreate),
    Enter(RoomEnter),
    Leave,
    Password(String),
    Kick(String),
    Say(String),
}

#[derive(Default)]
pub(in crate::zone) struct Rooms {
    owners: BTreeMap<EntityId, Room>,
    membership: BTreeMap<EntityId, EntityId>,
    next_id: u32,
    pub(in crate::zone) tags_dirty: bool,
}

struct Room {
    id: u32,
    name: String,
    password: String,
    limit: u8,
    members: BTreeSet<EntityId>,
}

#[derive(Default)]
pub(super) struct Spam {
    lines: VecDeque<Instant>,
    recent: VecDeque<(Instant, String)>,
    mute_until: Option<Instant>,
}

impl Rooms {
    pub(in crate::zone) fn tag(&self, owner: EntityId) -> Option<SocialRoom> {
        let room = self.owners.get(&owner)?;
        Some(SocialRoom {
            room: room.id,
            title: room.name.clone(),
            locked: !room.password.is_empty(),
        })
    }

    fn next_id(&mut self) -> u32 {
        loop {
            self.next_id = self.next_id.wrapping_add(1).max(1);
            if self.owners.values().all(|room| room.id != self.next_id) {
                return self.next_id;
            }
        }
    }
}

impl Zone {
    pub(in crate::zone) fn room_request(&mut self, entity: EntityId, request: Request, settings: &Settings) {
        let Some(player) = self.residents.get(&entity) else {
            return;
        };
        let session = player.session.clone();
        use SocialAction as Action;
        // MSG-053 (Q-2485): an entry and a kick name a character; their `ok` repeats its
        // stored name.
        let (action, outcome) = match request {
            Request::Create(request) => (
                Action::RoomCreate,
                self.create_room(entity, request, settings).map(|()| None),
            ),
            Request::Enter(request) => (
                Action::RoomEnter,
                self.enter_room(entity, request, settings).map(Some),
            ),
            Request::Leave => (
                Action::RoomLeave,
                self.leave_room(entity)
                    .then_some(None)
                    .ok_or(SocialCode::NotMember),
            ),
            Request::Password(password) => (
                Action::RoomPassword,
                self.room_password(entity, password, settings).map(|()| None),
            ),
            Request::Kick(name) => (
                Action::RoomKick,
                self.room_kick(entity, &name, settings).map(Some),
            ),
            Request::Say(text) => (
                Action::RoomSay,
                self.room_say(entity, &text, settings).map(|()| None),
            ),
        };
        let (code, name) = match outcome {
            Ok(name) => (SocialCode::Ok, name),
            Err(code) => (code, None),
        };
        let reply = named_result(action, code, name, None, Vec::new());
        if code == SocialCode::Ok && self.rooms.tags_dirty {
            self.clan_after_tag.push((session, reply));
        } else {
            session.send_clan(reply);
        }
    }

    fn create_room(
        &mut self,
        entity: EntityId,
        input: RoomCreate,
        settings: &Settings,
    ) -> Result<(), SocialCode> {
        let player = self.residents.get(&entity).ok_or(SocialCode::NotFound)?;
        if !player.alive() {
            return Err(SocialCode::Dead);
        }
        let name = clean(&input.name, false);
        if name.is_empty() || name.len() > settings.name_max || input.password.len() > settings.password_max {
            return Err(SocialCode::TooLong);
        }
        if settings.filter.is_blocked(NameUse::Room, &name) {
            return Err(SocialCode::NameInvalid);
        }
        if input.limit > settings.max_members {
            return Err(SocialCode::AmountTooHigh);
        }
        if self.rooms.membership.contains_key(&entity) || player.inventory.trading() {
            return Err(SocialCode::NotAllowed);
        }
        if settings.forbidden_zones.contains(&self.map.server.id) {
            return Err(SocialCode::WrongZone);
        }
        if self.rooms.owners.len() >= settings.max_per_zone {
            return Err(SocialCode::Limit);
        }

        let id = self.rooms.next_id();
        self.rooms.owners.insert(
            entity,
            Room {
                id,
                name,
                password: input.password,
                limit: input.limit,
                members: BTreeSet::from([entity]),
            },
        );
        self.rooms.tags_dirty = true;
        self.join_room(entity, entity, settings.sit);
        Ok(())
    }

    /// The owner's name, when the entry succeeds.
    fn enter_room(
        &mut self,
        entity: EntityId,
        input: RoomEnter,
        settings: &Settings,
    ) -> Result<String, SocialCode> {
        let player = self.residents.get(&entity).ok_or(SocialCode::NotFound)?;
        if !player.alive() {
            return Err(SocialCode::Dead);
        }
        if self.rooms.membership.contains_key(&entity) {
            return Err(SocialCode::NotAllowed);
        }
        let owner = self.residents.get(&input.owner).ok_or(SocialCode::TooFar)?;
        let a = glam::DVec3::from_array(player.spawn.position.map(f64::from));
        let b = glam::DVec3::from_array(owner.spawn.position.map(f64::from));
        if !self.in_interest(entity, input.owner) || a.distance_squared(b) > settings.enter_range.powi(2) {
            return Err(SocialCode::TooFar);
        }
        let room = self.rooms.owners.get(&input.owner).ok_or(SocialCode::NotFound)?;
        if room.members.len() >= usize::from(room.limit) {
            return Err(SocialCode::Full);
        }
        if self.simulation.social(self.world).is_some_and(|social| {
            owner.session.declines(
                player.character.id,
                player.gm_level,
                usize::from(social.settings.blocks_max),
            )
        }) {
            return Err(SocialCode::NotAllowed);
        }
        {
            let mut limits = player
                .session
                .social_limits
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let attempts = &mut limits.room_passwords;
            let now = Instant::now();
            attempts.retain(|old| now.saturating_duration_since(*old) < Duration::from_secs(60));
            if attempts.len() >= 5 {
                return Err(SocialCode::TooSoon);
            }
            if room.password != input.password {
                attempts.push_back(now);
                return Err(SocialCode::Password);
            }
        }
        let name = player.spawn.name.clone();
        let owner_name = owner.spawn.name.clone();
        if let Some(room) = self.rooms.owners.get_mut(&input.owner) {
            room.members.insert(entity);
        }
        self.join_room(entity, input.owner, settings.sit);
        if let Some(room) = self.rooms.owners.get(&input.owner) {
            self.room_event(
                room.members.iter().copied().filter(|id| *id != entity),
                RoomEventKind::Joined,
                Some(name),
            );
        }
        Ok(owner_name)
    }

    fn join_room(&mut self, entity: EntityId, owner: EntityId, sit: bool) {
        self.rooms.membership.insert(entity, owner);
        self.interrupt_all_casts(entity, cs_proto::SkillInterruptedReason::Cancelled);
        let was_locked = self.movement_locked(entity);
        if let Some(player) = self.residents.get_mut(&entity) {
            player.locks.in_room = true;
            player.targeting.stop();
            if sit && player.spawn.state & SITTING == 0 {
                player.spawn.state |= SITTING;
                let position = player.spawn.position;
                self.publish_state_at(entity, position);
            }
        }
        self.note_movement_lock(entity, was_locked);
        self.send_room_state(entity, owner);
    }

    fn send_room_state(&self, entity: EntityId, owner: EntityId) {
        let Some(room) = self.rooms.owners.get(&owner) else {
            return;
        };
        let Some(owner) = self.residents.get(&owner) else {
            return;
        };
        let members = room
            .members
            .iter()
            .filter_map(|id| self.residents.get(id).map(|p| p.spawn.name.clone()))
            .collect();
        self.room_send(
            entity,
            ServerMessage::RoomState(RoomState {
                room: room.id,
                name: room.name.clone(),
                owner: owner.spawn.name.clone(),
                owner_id: owner.spawn.id,
                limit: room.limit,
                locked: !room.password.is_empty(),
                members,
            }),
        );
    }

    pub(in crate::zone) fn gm_close_room(
        &mut self,
        id: cs_storage::CharId,
        level: u8,
    ) -> Result<(), super::super::ZoneError> {
        use super::super::ZoneError;
        let player = self.resident_in_zone(id).ok_or(ZoneError::GmPlayer)?;
        if player.gm_level.as_u8() > level {
            return Err(ZoneError::GmHigherTarget(player.gm_level.as_u8()));
        }
        let entity = player.spawn.id;
        if !self.rooms.owners.contains_key(&entity) || !self.leave_room(entity) {
            return Err(ZoneError::GmRoom);
        }
        self.tick_clans();
        Ok(())
    }

    pub(in crate::zone) fn publish_room_roster(&self, entity: EntityId) {
        if let Some(owner) = self.rooms.membership.get(&entity)
            && let Some(room) = self.rooms.owners.get(owner)
        {
            for member in room.members.iter().copied() {
                self.send_room_state(member, *owner);
            }
        }
    }

    pub(in crate::zone) fn leave_room(&mut self, entity: EntityId) -> bool {
        let Some(owner) = self.rooms.membership.remove(&entity) else {
            return false;
        };
        self.clear_room_lock(entity);
        if entity == owner {
            if let Some(room) = self.rooms.owners.remove(&owner) {
                for member in &room.members {
                    self.rooms.membership.remove(member);
                    self.clear_room_lock(*member);
                }
                self.rooms.tags_dirty = true;
                self.room_event(room.members, RoomEventKind::Closed, None);
            }
        } else if let Some(room) = self.rooms.owners.get_mut(&owner) {
            room.members.remove(&entity);
            let members = room.members.clone();
            let name = self
                .residents
                .get(&entity)
                .map(|player| player.spawn.name.clone());
            self.room_event(members, RoomEventKind::Left, name);
        }
        true
    }

    fn clear_room_lock(&mut self, entity: EntityId) {
        if let Some(player) = self.residents.get_mut(&entity) {
            player.locks.in_room = false;
            let mut limits = player
                .session
                .social_limits
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            // Keep an active mute across room or zone changes.
            limits.room_spam.recent.clear();
        }
    }

    fn room_password(
        &mut self,
        entity: EntityId,
        password: String,
        settings: &Settings,
    ) -> Result<(), SocialCode> {
        let room = self
            .rooms
            .owners
            .get_mut(&entity)
            .ok_or(SocialCode::NoPermission)?;
        if password.len() > settings.password_max {
            return Err(SocialCode::TooLong);
        }
        let kind = if password.is_empty() {
            RoomEventKind::PasswordCleared
        } else {
            RoomEventKind::PasswordSet
        };
        self.rooms.tags_dirty |= room.password.is_empty() != password.is_empty();
        room.password = password;
        let members = room.members.clone();
        self.room_event(members, kind, None);
        Ok(())
    }

    /// The kicked member's name, when the kick succeeds.
    fn room_kick(&mut self, entity: EntityId, name: &str, settings: &Settings) -> Result<String, SocialCode> {
        let room = self
            .rooms
            .owners
            .get_mut(&entity)
            .filter(|_| settings.kick)
            .ok_or(SocialCode::NoPermission)?;
        let folded = fold_name(name);
        let (id, name) = room
            .members
            .iter()
            .filter_map(|id| {
                let player = self.residents.get(id)?;
                (fold_name(&player.spawn.name) == folded).then_some((*id, player.spawn.name.clone()))
            })
            .next()
            .ok_or(SocialCode::NotFound)?;
        if id == entity {
            return Err(SocialCode::SelfTarget);
        }
        let audience = room.members.clone();
        room.members.remove(&id);
        self.rooms.membership.remove(&id);
        self.clear_room_lock(id);
        self.room_event(audience, RoomEventKind::Kicked, Some(name.clone()));
        Ok(name)
    }

    fn room_say(&self, entity: EntityId, text: &str, settings: &Settings) -> Result<(), SocialCode> {
        let owner = self.rooms.membership.get(&entity).ok_or(SocialCode::NotMember)?;
        let room = self.rooms.owners.get(owner).ok_or(SocialCode::NotMember)?;
        let player = self.residents.get(&entity).ok_or(SocialCode::NotFound)?;
        let text = clean(text, false);
        if text.is_empty() || text.len() > settings.text_max {
            return Err(SocialCode::TooLong);
        }
        let mut limits = player
            .session
            .social_limits
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let spam = &mut limits.room_spam;
        let now = Instant::now();
        let folded = fold_name(&text);
        spam.recent
            .retain(|(sent, _)| now.saturating_duration_since(*sent) < settings.repeat);
        if spam.mute_until.is_some_and(|until| now < until)
            || spam.recent.iter().any(|(_, line)| line == &folded)
        {
            return Err(SocialCode::TooSoon);
        }
        spam.lines
            .retain(|old| now.saturating_duration_since(*old) < settings.spam_window);
        if spam.lines.len() >= settings.spam_lines {
            spam.lines.clear();
            spam.mute_until = Some(now + settings.spam_mute);
            return Err(SocialCode::TooSoon);
        }
        spam.lines.push_back(now);
        if spam.recent.len() >= settings.spam_lines {
            spam.recent.pop_front();
        }
        spam.recent.push_back((now, folded));
        let message = ServerMessage::RoomLine(RoomLine {
            from: player.spawn.name.clone(),
            text,
        });
        for &member in &room.members {
            self.room_send(member, message.clone());
        }
        Ok(())
    }

    fn room_event(
        &self,
        members: impl IntoIterator<Item = EntityId>,
        kind: RoomEventKind,
        name: Option<String>,
    ) {
        let message = ServerMessage::RoomEvent(RoomEvent { kind, name });
        for member in members {
            self.room_send(member, message.clone());
        }
    }

    fn room_send(&self, entity: EntityId, message: ServerMessage) {
        if let Some(player) = self.residents.get(&entity) {
            player.output.send(Role::World, message);
        }
    }

    pub(in crate::zone) fn remove_dead_from_rooms(&mut self) {
        let dead: Vec<_> = self
            .rooms
            .membership
            .keys()
            .copied()
            .filter(|id| self.residents.get(id).is_none_or(|p| !p.alive()))
            .collect();
        for entity in dead {
            self.leave_room(entity);
        }
    }
}
