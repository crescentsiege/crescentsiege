use super::{
    ArenaOp, BTreeMap, BTreeSet, BattleReturn, CharId, Context, EntityId, Room, Rule, Spectator, Wars,
    WkcCode, WorldId, ZoneId, ZoneSession, arena_result, room_clan,
};
use crate::war::{World, battles};
use crate::zone::{Placement, ZoneMap};
use tokio::time::Instant;

#[derive(Clone)]
pub(super) struct Fight {
    ends: Instant,
    rule: Rule,
    origins: BTreeMap<CharId, BattleReturn>,
    pub(super) left: BTreeSet<CharId>,
    stands: Option<Placement>,
    moved_dead: BTreeSet<CharId>,
}

struct Positions {
    sides: [Placement; 2],
    spectators: Placement,
    dead: Option<Placement>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Winner(usize),
    Draw,
}

impl Wars {
    /// WAR-084, WAR-013: a match started now ends after the arena time limit on the war's own
    /// clock.
    fn arena_match_ends(&self) -> Instant {
        self.instant() + self.data.arenas.limit
    }

    /// Whether the war's own clock has reached a match's end.
    fn arena_time_up(&self, ends: Instant) -> bool {
        self.instant() >= ends
    }

    pub(in crate::war) fn occupied_arena(&self, world: &World, player: CharId) -> bool {
        world.state().arenas.occupied(player)
    }

    /// ROM-012 `busy`: in a duel or an arena room.
    pub(crate) fn in_duel_or_arena(&self, world_id: WorldId, player: CharId) -> bool {
        self.worlds
            .get(&world_id)
            .is_some_and(|world| self.occupied_arena(world, player) || self.occupied_duel(world, player))
    }

    pub(super) fn arena_player_available(&self, world_id: WorldId, player: CharId) -> bool {
        self.worlds.get(&world_id).is_some_and(|world| {
            !self.occupied_arena(world, player)
                && !self.occupied_duel(world, player)
                && !world.battles.has_return(player)
                && !self.battle_protects_dead(world_id, player)
                && self.detention(world_id, player).is_none()
        })
    }

    pub(crate) fn arena_spectator(&self, world: WorldId, entity: EntityId) -> bool {
        self.worlds.get(&world).is_some_and(|world| {
            world.state().arenas.rooms.iter().any(|room| {
                room.spectators
                    .values()
                    .any(|spectator| spectator.session.entity == entity)
            })
        })
    }

    pub(crate) fn arena_protects_dead(&self, world: WorldId, id: CharId) -> bool {
        self.worlds.get(&world).is_some_and(|world| {
            world.state().arenas.rooms.iter().any(|room| {
                room.fight
                    .as_ref()
                    .is_some_and(|fight| fight.origins.contains_key(&id) && !fight.left.contains(&id))
            })
        })
    }

    pub(in crate::war) fn arena_opponents(
        &self,
        world: WorldId,
        zone: ZoneId,
        source: EntityId,
        target: EntityId,
    ) -> Option<bool> {
        let world = self.worlds.get(&world)?;
        let state = world.state();
        let room = state.arenas.rooms.iter().find(|room| {
            room.fight.is_some()
                && self
                    .data
                    .arenas
                    .stadium(room)
                    .is_some_and(|stadium| stadium.zone == zone)
        })?;
        if room.closing.is_some() {
            return Some(false);
        }
        let side = |entity| {
            room.members()
                .find(|player| player.entity == entity)
                .and_then(|player| room.member_side(player.char_id))
        };
        match (side(source), side(target)) {
            (Some(a), Some(b)) => Some(a != b),
            _ => Some(false),
        }
    }

    pub(in crate::war) fn arena_hostility(&self, world: WorldId, zone: ZoneId) -> Option<u8> {
        self.stadium_in_use(world, zone)
            .then_some(self.data.arenas.hostility)
            .flatten()
    }

    pub(crate) fn player_standing(
        &self,
        character: &cs_storage::Character,
        zone: ZoneId,
    ) -> cs_proto::Standing {
        let id = character.id;
        let mut wire = super::super::standing(self.ruler_standing(character));
        if let Some(group) = self.worlds.get(&character.world).and_then(|world| {
            world.state().arenas.rooms.iter().find_map(|room| {
                (room.fight.is_some()
                    && room.contains(id)
                    && self
                        .data
                        .arenas
                        .stadium(room)
                        .is_some_and(|stadium| stadium.zone == zone))
                .then(|| room.member_side(id))
                .flatten()
            })
        }) {
            wire.flags |= 0b010 | (group as u8) << 2;
        }
        wire
    }

    pub(crate) fn stadium_in_use(&self, world: WorldId, zone: ZoneId) -> bool {
        self.worlds.get(&world).is_some_and(|world| {
            world.state().arenas.rooms.iter().any(|room| {
                room.lease.is_some()
                    && self
                        .data
                        .arenas
                        .stadium(room)
                        .is_some_and(|stadium| stadium.zone == zone)
            })
        })
    }

    pub(super) async fn arena_spectate(
        &self,
        ctx: &Context<'_>,
        world: &World,
        player: &ZoneSession,
        room: Room,
    ) -> WkcCode {
        let Some(stadium) = self.data.arenas.stadium(&room) else {
            return WkcCode::NotFound;
        };
        let Some(destinations) = ctx
            .maps
            .get(&stadium.zone)
            .and_then(|map| positions(map, stadium.stands))
        else {
            return WkcCode::Failed;
        };
        let Some(origin) = origin(player, stadium.zone) else {
            return WkcCode::Busy;
        };
        let Some(lease) = self.arena_lease(ctx, world, &room, stadium.zone) else {
            return WkcCode::Busy;
        };
        if !save_returns(ctx, vec![origin]).await {
            return WkcCode::Failed;
        }
        {
            let mut state = world.state();
            let Some(current) = state
                .arenas
                .rooms
                .iter_mut()
                .find(|current| current.id == room.id)
            else {
                return WkcCode::NotFound;
            };
            current.lease = Some(lease);
            current.spectators.insert(
                player.char_id,
                Spectator {
                    session: player.clone(),
                    origin,
                },
            );
        }
        ctx.simulation.rules_changed(stadium.zone).await;
        if !place(ctx, player, origin.origin_zone, destinations.spectators).await {
            self.leave_arena(ctx, world, room.id, player.char_id).await;
            return WkcCode::Failed;
        }
        WkcCode::Ok
    }

    pub(super) async fn start_arena(
        &self,
        ctx: &Context<'_>,
        world: &World,
        player: CharId,
        room: Room,
    ) -> WkcCode {
        if room.manager.char_id != player {
            return WkcCode::NotLeader;
        }
        if room.fight.is_some() || room.closing.is_some() {
            return WkcCode::Busy;
        }
        if room
            .groups
            .iter()
            .any(|group| !group.ready || group.members.is_empty())
        {
            return WkcCode::NotReady;
        }
        let Some(stadium) = self.data.arenas.stadium(&room) else {
            return WkcCode::Failed;
        };
        let Some(rule) = room
            .rule
            .checked_sub(1)
            .and_then(|rule| self.data.arenas.rules.get(usize::from(rule)))
            .copied()
        else {
            return WkcCode::Failed;
        };
        let Some(destinations) = ctx
            .maps
            .get(&stadium.zone)
            .and_then(|map| positions(map, stadium.stands))
        else {
            return WkcCode::Failed;
        };
        let Some(lease) = self.arena_lease(ctx, world, &room, stadium.zone) else {
            return WkcCode::Busy;
        };
        let mut entrants = Vec::new();
        for (group, destination) in room.groups.iter().zip(destinations.sides) {
            for member in &group.members {
                let session = &member.session;
                if room_clan(ctx, session, room.kind) != group.clan {
                    return WkcCode::NotMember;
                }
                if session.state.borrow().hp == 0 {
                    return WkcCode::Dead;
                }
                if world.battles.has_return(session.char_id)
                    || self.battle_protects_dead(ctx.world, session.char_id)
                    || self.detention(ctx.world, session.char_id).is_some()
                {
                    return WkcCode::Busy;
                }
                let Some(record) = origin(session, stadium.zone) else {
                    return WkcCode::NotReady;
                };
                entrants.push((session, record, destination));
            }
        }
        if !save_returns(ctx, entrants.iter().map(|&(_, record, _)| record).collect()).await {
            return WkcCode::Failed;
        }
        let stakes = match self.take_arena_stakes(ctx, &room).await {
            Ok(stakes) => stakes,
            Err(code) => {
                world
                    .battles
                    .queue_arena_returns(entrants.iter().map(|&(_, record, _)| record));
                return code;
            }
        };
        {
            let mut state = world.state();
            let Some(current) = state
                .arenas
                .rooms
                .iter_mut()
                .find(|current| current.id == room.id)
            else {
                return WkcCode::NotFound;
            };
            current.lease = Some(lease);
            current.escrow.extend(stakes);
            current.fight = Some(Fight {
                ends: self.arena_match_ends(),
                rule,
                origins: entrants
                    .iter()
                    .map(|&(_, record, _)| (record.character, record))
                    .collect(),
                left: BTreeSet::new(),
                stands: destinations.dead,
                moved_dead: BTreeSet::new(),
            });
        }
        ctx.simulation.rules_changed(stadium.zone).await;
        for (session, record, destination) in entrants {
            if !place(ctx, session, record.origin_zone, destination).await {
                self.finish_arena(ctx, world, room.id, WkcCode::Failed, None)
                    .await;
                return WkcCode::Failed;
            }
            Self::standing_changed(ctx, session).await;
        }
        WkcCode::Ok
    }

    fn arena_lease(
        &self,
        ctx: &Context<'_>,
        world: &World,
        room: &Room,
        zone: ZoneId,
    ) -> Option<std::sync::Arc<()>> {
        if !ctx
            .simulation
            .zone(ctx.world, zone)
            .is_some_and(|host| host.available())
            || self.duel_venue(world, zone)
            || self.open_id(ctx.world, zone).is_some()
        {
            return None;
        }
        room.lease.clone().or_else(|| world.battles.lease_zone(zone))
    }

    pub(super) async fn leave_arena(
        &self,
        ctx: &Context<'_>,
        world: &World,
        room_id: u16,
        player: CharId,
    ) -> WkcCode {
        let (record, closing, released) = {
            let mut state = world.state();
            let Some(room) = state.arenas.rooms.iter_mut().find(|room| room.id == room_id) else {
                return WkcCode::NotFound;
            };
            if let Some(spectator) = room.spectators.remove(&player) {
                let lease = if room.spectators.is_empty() && room.fight.is_none() {
                    room.lease.take()
                } else {
                    None
                };
                (Some(spectator.origin), false, lease)
            } else if let Some(fight) = room.fight.as_mut() {
                fight.left.insert(player);
                (fight.origins.remove(&player), false, None)
            } else {
                if let Some(group) = room
                    .member_side(player)
                    .and_then(|side| room.groups.get_mut(side))
                {
                    group.remove(player);
                }
                let closing = room.manager.char_id == player;
                if !closing {
                    room.send_lobby();
                }
                (None, closing, None)
            }
        };
        if let Some(record) = record {
            if let Some(player) = ctx.simulation.session_by_character(ctx.world, player) {
                Self::standing_changed(ctx, &player).await;
            }
            let last_lease = released.is_some();
            Self::return_arena_players(ctx, world, vec![record], released).await;
            if last_lease {
                ctx.simulation.rules_changed(record.arena_zone).await;
            }
        }
        if closing {
            return self
                .finish_arena(ctx, world, room_id, WkcCode::Cancelled, None)
                .await;
        }
        WkcCode::Ok
    }

    pub(in crate::war) async fn tick_arenas(&self, ctx: &Context<'_>, world: &World) {
        let rooms = {
            let mut state = world.state();
            let now = self.wall_time();
            state.arenas.rooms.retain(|room| {
                room.empty_since
                    .is_none_or(|since| now < since.saturating_add(super::LOBBY_EMPTY_SECONDS))
            });
            state.arenas.rooms.clone()
        };
        if !world.state().arenas.return_leases.is_empty() {
            let sessions = ctx.simulation.world_sessions(ctx.world);
            world.state().arenas.return_leases.retain(|&zone, _| {
                sessions
                    .iter()
                    .any(|player| world.battles.arena_return_pending(zone, player))
            });
        }
        for room in rooms.into_iter().filter(|room| room.empty_since.is_none()) {
            if let Some((code, winner)) = room.closing {
                self.finish_arena(ctx, world, room.id, code, winner).await;
                continue;
            }
            if let Some(fight) = &room.fight {
                let Some(stadium) = self.data.arenas.stadium(&room) else {
                    continue;
                };
                if !ctx
                    .simulation
                    .zone(ctx.world, stadium.zone)
                    .is_some_and(|host| host.available())
                {
                    self.finish_arena(ctx, world, room.id, WkcCode::Cancelled, None)
                        .await;
                    continue;
                }
                for player in room
                    .members()
                    .filter(|player| !player.online() || player.state.borrow().zone != stadium.zone)
                {
                    self.leave_arena(ctx, world, room.id, player.char_id).await;
                    player.send_war(arena_result(ArenaOp::Leave, WkcCode::Cancelled));
                }
                let flags = room.groups.each_ref().map(|group| {
                    let present = |member: &super::Member| {
                        let session = &member.session;
                        !fight.left.contains(&session.char_id)
                            && session.online()
                            && session.state.borrow().zone == stadium.zone
                    };
                    let chief = group.members.first().filter(|member| present(member));
                    let alive = group
                        .members
                        .iter()
                        .filter(|member| present(member) && member.session.state.borrow().hp != 0)
                        .count();
                    let chief_present = match fight.rule {
                        Rule::Chief => chief.is_some_and(|member| member.session.state.borrow().hp != 0),
                        Rule::Survival => chief.is_some(),
                    };
                    (chief_present, alive)
                });
                if let Some(result) = outcome(flags, self.arena_time_up(fight.ends)) {
                    tracing::debug!(world = ctx.world, room = room.id, ?result, "arena match ended");
                    let winner = match result {
                        Outcome::Winner(side) => Some(side),
                        Outcome::Draw => None,
                    };
                    self.finish_arena(ctx, world, room.id, WkcCode::Ok, winner).await;
                    continue;
                }
                self.arena_dead_to_stands(ctx, world, &room, fight).await;
            } else if !room.manager.online() {
                self.finish_arena(ctx, world, room.id, WkcCode::Cancelled, None)
                    .await;
                continue;
            } else {
                for member in room.members().filter(|member| !member.online()) {
                    self.leave_arena(ctx, world, room.id, member.char_id).await;
                }
            }
            for spectator in room.spectators.values().filter(|spectator| {
                !spectator.session.online()
                    || spectator.session.state.borrow().zone != spectator.origin.arena_zone
            }) {
                self.leave_arena(ctx, world, room.id, spectator.session.char_id)
                    .await;
                spectator
                    .session
                    .send_war(arena_result(ArenaOp::Leave, WkcCode::Ok));
            }
        }
    }

    async fn arena_dead_to_stands(&self, ctx: &Context<'_>, world: &World, room: &Room, fight: &Fight) {
        let Some(stands) = fight.stands else {
            return;
        };
        let mut moved = Vec::new();
        for player in room
            .members()
            .filter(|player| !fight.moved_dead.contains(&player.char_id))
        {
            if player.state.borrow().hp == 0 && place(ctx, player, stands.zone, stands).await {
                moved.push(player.char_id);
            }
        }
        if let Some(fight) = world
            .state()
            .arenas
            .rooms
            .iter_mut()
            .find(|current| current.id == room.id)
            .and_then(|room| room.fight.as_mut())
        {
            fight.moved_dead.extend(moved);
        }
    }

    async fn finish_arena(
        &self,
        ctx: &Context<'_>,
        world: &World,
        room_id: u16,
        code: WkcCode,
        winner: Option<usize>,
    ) -> WkcCode {
        let snapshot = {
            let mut state = world.state();
            let Some(room) = state.arenas.rooms.iter_mut().find(|room| room.id == room_id) else {
                return WkcCode::NotFound;
            };
            room.closing.get_or_insert((code, winner));
            room.clone()
        };
        if let Err(code) = self.settle_room(ctx, &snapshot, winner).await {
            return code;
        }
        let (records, lease, venue) = {
            let mut state = world.state();
            let Some(room) = state.arenas.rooms.iter_mut().find(|room| room.id == room_id) else {
                return WkcCode::NotFound;
            };
            let message = arena_result(ArenaOp::Leave, code);
            for player in room
                .members()
                .chain(room.spectators.values().map(|viewer| &viewer.session))
            {
                player.send_war(message.clone());
            }
            let records = std::mem::take(&mut room.spectators)
                .into_values()
                .map(|viewer| viewer.origin)
                .chain(
                    room.fight
                        .take()
                        .into_iter()
                        .flat_map(|fight| fight.origins.into_values()),
                )
                .collect();
            room.groups = Default::default();
            room.escrow.clear();
            room.empty_since = Some(self.wall_time());
            (
                records,
                room.lease.take(),
                self.data.arenas.stadium(room).map(|stadium| stadium.zone),
            )
        };
        for player in snapshot.members() {
            Self::standing_changed(ctx, player).await;
        }
        Self::return_arena_players(ctx, world, records, lease).await;
        if let Some(zone) = venue {
            ctx.simulation.rules_changed(zone).await;
        }
        WkcCode::Ok
    }

    async fn return_arena_players(
        ctx: &Context<'_>,
        world: &World,
        records: Vec<BattleReturn>,
        lease: Option<std::sync::Arc<()>>,
    ) {
        let venue = records.first().map(|record| record.arena_zone);
        world.battles.queue_arena_returns(records.iter().copied());
        // Keep the stadium reserved while the regular return hook retries a loading or busy player.
        if let Some((zone, lease)) = venue.zip(lease) {
            world.state().arenas.return_leases.insert(zone, lease);
        }
        if let Some(places) = ctx.simulation.wars.battles(ctx.world) {
            for record in records {
                places.advance_return(ctx, record.character).await;
            }
        }
    }

    async fn standing_changed(ctx: &Context<'_>, player: &ZoneSession) {
        if let Some(zone) = player
            .resident_key()
            .and_then(|zone| ctx.simulation.zone_at(ctx.world, zone))
        {
            zone.arena_standing(player.char_id).await;
        }
    }
}

fn outcome([(first, a), (second, b)]: [(bool, usize); 2], timed_out: bool) -> Option<Outcome> {
    match (first && a != 0, second && b != 0) {
        (true, false) => Some(Outcome::Winner(0)),
        (false, true) => Some(Outcome::Winner(1)),
        (false, false) => Some(Outcome::Draw),
        (true, true) if timed_out => Some(match a.cmp(&b) {
            std::cmp::Ordering::Greater => Outcome::Winner(0),
            std::cmp::Ordering::Less => Outcome::Winner(1),
            std::cmp::Ordering::Equal => Outcome::Draw,
        }),
        _ => None,
    }
}

fn origin(player: &ZoneSession, stadium: ZoneId) -> Option<BattleReturn> {
    let zone = player.resident_zone()?;
    let state = player.state.borrow();
    (state.zone == zone).then_some(BattleReturn {
        character: player.char_id,
        conflict: battles::ARENA_RETURN,
        arena_zone: stadium,
        origin_zone: zone,
        position: state.position,
        heading: state.heading,
    })
}

fn positions(map: &ZoneMap, stands: Option<u16>) -> Option<Positions> {
    if let Some(stands) = stands
        && let (Some(a), Some(b)) = (battles::battle_position(map, 0), battles::battle_position(map, 1))
    {
        let stands = battles::battle_position(map, stands)?;
        return Some(Positions {
            sides: [a, b],
            spectators: stands,
            dead: Some(stands),
        });
    }
    let start = &map.server.data.start;
    Some(Positions {
        sides: battles::start_points(map)?,
        spectators: Placement {
            room: None,
            zone: map.server.id,
            position: map.arrival(start.position, start.heading)?,
            heading: start.heading,
        },
        dead: None,
    })
}

async fn place(ctx: &Context<'_>, player: &ZoneSession, origin: ZoneId, target: Placement) -> bool {
    let Some(host) = ctx
        .simulation
        .zone(ctx.world, origin)
        .filter(|_| player.resident_zone() == Some(origin))
    else {
        return false;
    };
    host.place(player.char_id, target.zone, target.position, target.heading)
        .await
        .is_ok()
}

async fn save_returns(ctx: &Context<'_>, records: Vec<BattleReturn>) -> bool {
    let saved = async {
        ctx.storage.store_battle_returns(ctx.world, records)?.await?;
        Ok::<_, crate::war::Error>(())
    }
    .await;
    if let Err(error) = saved {
        tracing::warn!(world = ctx.world, %error, "could not save arena return positions");
        return false;
    }
    true
}

#[cfg(all(test, feature = "test-hooks"))]
mod tests {
    use std::time::Duration;

    use crate::war::{Settings, Wars, data::Data};

    /// WAR-084, WAR-013, TST-007: an arena match's time limit runs on the war clock, so it ends
    /// only when that clock is stepped, never with the time the process takes.
    #[tokio::test(start_paused = true)]
    async fn war_084_arena_match_limit_follows_the_war_clock() {
        let mut settings = Settings::default();
        let clock = settings.set_clock_for_test(1_000);
        let mut data = Data::default();
        data.arenas.limit = Duration::from_secs(30);
        let wars = Wars::with_worlds(data, settings, [1]);
        let ends = wars.arena_match_ends();
        assert!(!wars.arena_time_up(ends));
        tokio::time::advance(Duration::from_secs(120)).await;
        assert!(
            !wars.arena_time_up(ends),
            "process time alone does not end a match"
        );
        clock.set(1_029);
        assert!(!wars.arena_time_up(ends));
        clock.set(1_030);
        assert!(wars.arena_time_up(ends));
    }
}
