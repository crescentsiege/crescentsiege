//! Duel invitations, arena allocation, resolution and returns (WAR-081).

use std::{collections::BTreeMap, time::Duration};

use cs_formats::table::{KeyRef, Table, Value};
use cs_profile::{Origin, Profile, ProfileValue};
use cs_proto::{DuelPhase, DuelResult, DuelState, ServerMessage, WkcCode};
use cs_storage::{CharId, WorldId, ZoneId};
use tokio::time::Instant;

use super::{Context, Wars, World, data::Home, entry::draw_home};
use crate::{
    content::ContentError,
    zone::{Placement, ZoneSession},
};

#[derive(Default)]
pub(super) struct Settings {
    zones: Vec<ZoneId>,
    arenas: Vec<ZoneId>,
    areas: Option<[[f32; 4]; 2]>,
    hostility: Option<u8>,
    same_zone: bool,
    no_party: bool,
    answer: Duration,
    fight: Duration,
    /// WAR-081 (Q-2490): `duel.mode = move`, where accepting only moves the pair.
    moves_only: bool,
}

impl Settings {
    pub(super) fn load(profile: &Profile, table: Option<&Table>) -> Result<Self, ContentError> {
        let zones = |key| {
            profile
                .list(key)
                .unwrap_or_default()
                .iter()
                .filter_map(|value| match value {
                    ProfileValue::Int(zone) => u16::try_from(*zone).ok(),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let arena_zones = zones("duel.arenas");
        let areas = two_rectangles(profile, "duel.areas");
        if !arena_zones.is_empty() && areas.is_none() {
            return Err(ContentError::Profile(
                "duel.arenas requires two ordered duel.areas rectangles".into(),
            ));
        }
        let moves_only = profile.str("duel.mode") == Some("move");
        if moves_only {
            // WAR-081 (Q-2490): a duel that only moves has no time limit and keeps the zone's own row.
            for key in ["duel.max_seconds", "duel.hostility"] {
                if matches!(profile.origin(key), Some(Origin::File(_))) {
                    return Err(ContentError::Profile(format!(
                        "{key} cannot be set beside duel.mode = move"
                    )));
                }
            }
        }
        let override_id = profile.int("duel.hostility").and_then(|id| u8::try_from(id).ok());
        let hostility = match override_id {
            _ if moves_only => None,
            Some(id) if table.is_some_and(|table| table.get(u32::from(id)).is_some()) => Some(id),
            Some(_) => {
                return Err(ContentError::Profile(
                    "duel.hostility must name a hostility row".into(),
                ));
            }
            None => table.and_then(|table| {
                table
                    .rows()
                    .find_map(|row| match (row.key(), row.get("players")) {
                        (KeyRef::U32(id), Some(Value::Enum { name: "all", .. })) => u8::try_from(id).ok(),
                        _ => None,
                    })
            }),
        };
        if !moves_only && !arena_zones.is_empty() && hostility.is_none() {
            return Err(ContentError::Profile(
                "duel arenas require a shared hostility row with players = all or duel.hostility".into(),
            ));
        }
        Ok(Self {
            zones: zones("duel.zones"),
            arenas: arena_zones,
            areas,
            hostility,
            same_zone: profile.bool("duel.same_zone").unwrap_or(false),
            no_party: profile.bool("duel.no_party").unwrap_or(true),
            answer: Duration::try_from_secs_f64(profile.float("duel.answer_time").unwrap_or(30.0))
                .unwrap_or_default(),
            fight: Duration::from_secs(profile.int("duel.max_seconds").unwrap_or(300) as u64),
            moves_only,
        })
    }
}

/// A placement rectangle `[x, z, end_x, end_z]` in metres, integer or float alike (Q-1841), its start
/// at or before its end on both axes; a point is one of size 0. `duel.areas` and, read the same way,
/// `clan_battle.places` and `clan_battle.members_place` (WAR-082, Q-2508).
pub(super) fn rectangle(value: &ProfileValue) -> Option<[f32; 4]> {
    crate::content::metres::metres_list::<4>(value).filter(|[x, z, end_x, end_z]| x <= end_x && z <= end_z)
}

/// The two placement rectangles of the list `key` (see [`rectangle`]), or none unless it holds exactly two.
pub(super) fn two_rectangles(profile: &Profile, key: &str) -> Option<[[f32; 4]; 2]> {
    let areas = profile
        .list(key)
        .unwrap_or_default()
        .iter()
        .filter_map(rectangle)
        .collect::<Vec<_>>();
    <[[f32; 4]; 2]>::try_from(areas).ok()
}

#[derive(Default)]
pub(super) struct Duels {
    pairs: BTreeMap<CharId, Duel>,
    returns: BTreeMap<CharId, Placement>,
}

#[derive(Clone)]
struct Duel {
    peers: [ZoneSession; 2],
    phase: Phase,
}

#[derive(Clone, Copy)]
enum Phase {
    Asked {
        ends: Instant,
    },
    Fighting {
        zone: ZoneId,
        ends: Instant,
        origins: [Placement; 2],
        loser: Option<usize>,
    },
}

impl Duel {
    fn side(&self, id: CharId) -> Option<usize> {
        self.peers.iter().position(|player| player.char_id == id)
    }

    fn tell(&self, phases: [DuelPhase; 2], codes: [WkcCode; 2], results: [Option<DuelResult>; 2]) {
        self.peers
            .iter()
            .zip(self.peers.iter().rev())
            .zip(phases.into_iter().zip(codes.into_iter().zip(results)))
            .for_each(|((player, other), (phase, (code, result)))| {
                player.send_war(message(phase, Some(other.name()), code, result));
            });
    }
}

impl Wars {
    /// WAR-081, WAR-013: a duel deadline `after` from now on the war's own clock.
    pub(super) fn duel_deadline(&self, after: Duration) -> Instant {
        self.instant() + after
    }

    /// Whether the war's own clock has reached the duel deadline `ends`.
    pub(super) fn duel_passed(&self, ends: Instant) -> bool {
        self.instant() >= ends
    }

    pub(super) fn occupied_duel(&self, world: &super::World, id: CharId) -> bool {
        let state = world.state();
        state.duels.returns.contains_key(&id)
            || state.duels.pairs.values().any(|duel| duel.side(id).is_some())
    }

    pub(super) fn duel_venue(&self, world: &super::World, zone: ZoneId) -> bool {
        world
            .state()
            .duels
            .pairs
            .values()
            .any(|pair| matches!(pair.phase, Phase::Fighting { zone: arena, .. } if zone == arena))
    }

    pub(crate) async fn duel_challenge(
        &self,
        ctx: &Context<'_>,
        player: &ZoneSession,
        target: String,
    ) -> Option<ServerMessage> {
        let world = self.worlds.get(&ctx.world)?;
        let _actor = world.actor.lock().await;
        let refusal = |code| Some(message(DuelPhase::None, Some(target.clone()), code, None));
        if player.state.borrow().hp == 0 {
            return refusal(WkcCode::Dead);
        }
        let Some(peer) = ctx.simulation.session_by_name(ctx.world, &target) else {
            return refusal(WkcCode::NotFound);
        };
        if player.char_id == peer.char_id {
            return refusal(WkcCode::NotAllowed);
        }
        // CSS-101 (Q-1241): a blocked challenger is declined at once, as a refused duel, without asking.
        if ctx.simulation.social(ctx.world).is_some_and(|social| {
            peer.declines(
                player.char_id,
                player.gm_level(),
                usize::from(social.settings.blocks_max),
            )
        }) {
            return refusal(WkcCode::Declined);
        }
        if [player.char_id, peer.char_id]
            .into_iter()
            .any(|id| self.occupied_arena(world, id))
        {
            return refusal(WkcCode::Busy);
        }
        if let Err(code) = self.duel_eligibility(ctx, player, &peer) {
            return refusal(code);
        }
        if self.move_busy(ctx, [player, &peer]).await {
            return refusal(WkcCode::Busy);
        }
        let mut state = world.state();
        if [&player.char_id, &peer.char_id].into_iter().any(|id| {
            state.duels.pairs.values().any(|duel| duel.side(*id).is_some())
                || state.duels.returns.contains_key(id)
        }) {
            return refusal(WkcCode::Busy);
        }
        if !peer.send_war(message(
            DuelPhase::Challenged,
            Some(player.name()),
            WkcCode::Ok,
            None,
        )) {
            return refusal(WkcCode::NotFound);
        }
        let name = peer.name();
        state.duels.pairs.insert(
            player.char_id,
            Duel {
                peers: [player.clone(), peer],
                phase: Phase::Asked {
                    ends: self.duel_deadline(self.data.duels.answer),
                },
            },
        );
        Some(message(DuelPhase::Waiting, Some(name), WkcCode::Ok, None))
    }

    fn duel_eligibility(
        &self,
        ctx: &Context<'_>,
        player: &ZoneSession,
        peer: &ZoneSession,
    ) -> Result<(), WkcCode> {
        let settings = &self.data.duels;
        let (zone, other) = (player.resident_zone(), peer.resident_zone());
        if zone.is_none()
            || other.is_none_or(|zone| !settings.zones.is_empty() && !settings.zones.contains(&zone))
            || settings.same_zone && zone != other
        {
            return Err(WkcCode::WrongZone);
        }
        if peer.state.borrow().hp == 0 || player.state.borrow().hp == 0 {
            return Err(WkcCode::Dead);
        }
        if settings.no_party
            && ctx.simulation.parties(ctx.world).is_some_and(|parties| {
                [player.char_id, peer.char_id]
                    .into_iter()
                    .any(|id| parties.party_id(id).is_some())
            })
        {
            return Err(WkcCode::InParty);
        }
        Ok(())
    }

    pub(crate) async fn duel_answer(
        &self,
        ctx: &Context<'_>,
        player: &ZoneSession,
        accept: bool,
    ) -> Option<ServerMessage> {
        let world = self.worlds.get(&ctx.world)?;
        let _actor = world.actor.lock().await;
        let refusal = |code| Some(message(DuelPhase::None, None, code, None));
        if accept && player.state.borrow().hp == 0 {
            return refusal(WkcCode::Dead);
        }
        let duel = world.state().duels.pairs.iter().find_map(|(&id, duel)| {
            let side = duel.peers.iter().position(|peer| peer.entity == player.entity)?;
            Some((id, duel.clone(), side))
        });
        let Some((id, duel, side)) = duel else {
            return refusal(WkcCode::Nothing);
        };
        let Phase::Asked { ends } = duel.phase else {
            return refusal(WkcCode::InProgress);
        };
        if self.duel_passed(ends) || duel.peers.iter().any(|peer| !peer.online()) {
            world.state().duels.pairs.remove(&id);
            duel.tell([DuelPhase::None; 2], [WkcCode::Cancelled; 2], [None; 2]);
            return None;
        }
        if !accept {
            world.state().duels.pairs.remove(&id);
            duel.tell(
                [DuelPhase::None; 2],
                [WkcCode::Declined, WkcCode::Cancelled],
                [None; 2],
            );
            return None;
        }
        if side == 0 {
            return refusal(WkcCode::NotAllowed);
        }
        if self.data.duels.moves_only {
            // WAR-081 (Q-2490): accepting ends the challenge; nothing of it is kept.
            world.state().duels.pairs.remove(&id);
            let code = self.move_pair(ctx, world, &duel).await;
            duel.tell([DuelPhase::None; 2], [code; 2], [None; 2]);
            return None;
        }
        let code = self.start_duel(ctx, world, id, &duel).await;
        if code == WkcCode::Ok {
            duel.tell([DuelPhase::Fighting; 2], [WkcCode::Ok; 2], [None; 2]);
        } else {
            world.state().duels.pairs.remove(&id);
            duel.tell([DuelPhase::None; 2], [code; 2], [None; 2]);
        }
        None
    }

    /// WAR-081 (Q-2490): with `duel.mode = move`, a challenger or target already in a zone of
    /// `duel.arenas`, trading or keeping a stall is busy.
    async fn move_busy(&self, ctx: &Context<'_>, players: [&ZoneSession; 2]) -> bool {
        if !self.data.duels.moves_only {
            return false;
        }
        for player in players {
            if player
                .resident_zone()
                .is_some_and(|zone| self.data.duels.arenas.contains(&zone))
            {
                return true;
            }
            if ctx
                .simulation
                .party_candidate(ctx.world, player)
                .await
                .is_some_and(|candidate| candidate.trade_or_stall)
            {
                return true;
            }
        }
        false
    }

    /// WAR-081 (Q-2490): the accepted pair of a duel that only moves goes to the first zone of
    /// `duel.arenas`, the challenger to the first of `duel.areas` and the other to the second. The
    /// zone's own hostility row and areas then decide who may strike whom.
    async fn move_pair(&self, ctx: &Context<'_>, world: &World, duel: &Duel) -> WkcCode {
        let [challenger, target] = &duel.peers;
        if let Err(code) = self.duel_eligibility(ctx, challenger, target) {
            return code;
        }
        if self.move_busy(ctx, [challenger, target]).await {
            return WkcCode::Busy;
        }
        if duel
            .peers
            .iter()
            .any(|peer| self.detention(ctx.world, peer.char_id).is_some())
        {
            return WkcCode::NotAllowed;
        }
        let (Some(&zone), Some(areas)) = (self.data.duels.arenas.first(), self.data.duels.areas) else {
            return WkcCode::Failed;
        };
        let [Some(first), Some(second)] = areas.map(|area| {
            draw_home(
                Home {
                    zone,
                    area,
                    heading: 0.0,
                },
                ctx.maps,
                world,
            )
        }) else {
            return WkcCode::Failed;
        };
        let mut code = WkcCode::Ok;
        for (peer, destination) in duel.peers.iter().zip([first, second]) {
            let host = peer
                .resident_key()
                .and_then(|zone| ctx.simulation.zone_at(ctx.world, zone));
            let placed = match host {
                Some(host) => host
                    .place(peer.char_id, zone, destination.position, destination.heading)
                    .await
                    .is_ok(),
                None => false,
            };
            if !placed {
                code = WkcCode::Failed;
            }
        }
        code
    }

    async fn start_duel(&self, ctx: &Context<'_>, world: &World, id: CharId, duel: &Duel) -> WkcCode {
        let [challenger, target] = &duel.peers;
        if let Err(code) = self.duel_eligibility(ctx, challenger, target) {
            return code;
        }
        if duel
            .peers
            .iter()
            .any(|peer| self.detention(ctx.world, peer.char_id).is_some())
        {
            return WkcCode::NotAllowed;
        }
        let origins = duel.peers.each_ref().map(|peer| {
            let state = peer.state.borrow();
            Placement {
                room: None,
                zone: state.zone,
                position: state.position,
                heading: state.heading,
            }
        });
        let Some(areas) = self.data.duels.areas else {
            return WkcCode::Busy;
        };
        let occupied = ctx.simulation.world_sessions(ctx.world);
        let arena = {
            let state = world.state();
            self.data.duels.arenas.iter().copied().find(|zone| {
                !occupied.iter().any(|peer| peer.state.borrow().zone == *zone)
                    && !state.duels.pairs.values().any(|pair| matches!(pair.phase, Phase::Fighting { zone: reserved, .. } if reserved == *zone))
                    && ctx.simulation.zone(ctx.world, *zone).is_some_and(|host| host.available())
            })
        };
        let Some(zone) = arena else {
            return WkcCode::Busy;
        };
        let [Some(first), Some(second)] = areas.map(|area| {
            draw_home(
                Home {
                    zone,
                    area,
                    heading: 0.0,
                },
                ctx.maps,
                world,
            )
        }) else {
            return WkcCode::Failed;
        };
        if let Some(pair) = world.state().duels.pairs.get_mut(&id) {
            pair.phase = Phase::Fighting {
                zone,
                ends: self.duel_deadline(self.data.duels.fight),
                origins,
                loser: None,
            };
        }
        let mut moved = Vec::with_capacity(2);
        for ((peer, origin), destination) in duel.peers.iter().zip(origins).zip([first, second]) {
            let host = peer
                .resident_key()
                .filter(|zone| zone.zone == origin.zone)
                .and_then(|zone| ctx.simulation.zone_at(ctx.world, zone));
            if let Some(host) = host
                && host
                    .place(peer.char_id, zone, destination.position, destination.heading)
                    .await
                    .is_ok()
            {
                moved.push((peer.char_id, origin));
            } else {
                world.state().duels.returns.extend(moved);
                return WkcCode::Failed;
            }
        }
        WkcCode::Ok
    }

    pub(super) async fn tick_duels(&self, ctx: &Context<'_>, world: &World) {
        let pairs = world.state().duels.pairs.clone();
        for (id, pair) in pairs {
            match pair.phase {
                Phase::Asked { ends }
                    if self.duel_passed(ends) || pair.peers.iter().any(|peer| !peer.online()) =>
                {
                    world.state().duels.pairs.remove(&id);
                    pair.tell([DuelPhase::None; 2], [WkcCode::Cancelled; 2], [None; 2]);
                }
                Phase::Fighting {
                    zone,
                    ends,
                    origins,
                    loser,
                } => {
                    let present = pair
                        .peers
                        .each_ref()
                        .map(|peer| peer.online() && peer.state.borrow().zone == zone);
                    let result = match (loser, present) {
                        (Some(0), _) | (None, [false, true]) => [DuelResult::Lost, DuelResult::Won],
                        (Some(_), _) | (None, [true, false]) => [DuelResult::Won, DuelResult::Lost],
                        (None, [false, false]) => [DuelResult::Draw; 2],
                        _ if self.duel_passed(ends) => [DuelResult::Draw; 2],
                        _ => continue,
                    };
                    {
                        let mut state = world.state();
                        state.duels.pairs.remove(&id);
                        state.duels.returns.extend(
                            pair.peers
                                .iter()
                                .zip(origins)
                                .map(|(peer, origin)| (peer.char_id, origin)),
                        );
                    }
                    pair.tell([DuelPhase::None; 2], [WkcCode::Ok; 2], result.map(Some));
                    ctx.simulation.rules_changed(zone).await;
                }
                _ => {}
            }
        }
        let pending = world.state().duels.returns.clone();
        for (id, origin) in pending {
            let host = ctx
                .simulation
                .session_by_character(ctx.world, id)
                .and_then(|session| ctx.simulation.zone_at(ctx.world, session.resident_key()?));
            if let Some(host) = host
                && host.finish_duel(id, origin).await
            {
                world.state().duels.returns.remove(&id);
            }
        }
    }

    pub(crate) fn duel_death(&self, world: WorldId, zone: ZoneId, id: CharId) -> bool {
        let Some(world) = self.worlds.get(&world) else {
            return false;
        };
        for duel in world.state().duels.pairs.values_mut() {
            if let Some(side) = duel.side(id)
                && let Phase::Fighting {
                    zone: arena, loser, ..
                } = &mut duel.phase
                && *arena == zone
            {
                loser.get_or_insert(side);
                return true;
            }
        }
        false
    }

    pub(crate) fn duel_protects_dead(&self, world: WorldId, id: CharId) -> bool {
        self.worlds.get(&world).is_some_and(|world| {
            let state = world.state();
            state.duels.returns.contains_key(&id)
                || state
                    .duels
                    .pairs
                    .values()
                    .any(|pair| matches!(pair.phase, Phase::Fighting { .. }) && pair.side(id).is_some())
        })
    }

    pub(crate) fn duel_return_at_entry(&self, character: &mut cs_storage::Character) -> bool {
        let Some(world) = self.worlds.get(&character.world) else {
            return false;
        };
        let Some(origin) = world.state().duels.returns.get(&character.id).copied() else {
            return false;
        };
        character.state.zone = origin.zone;
        character.state.position = origin.position;
        character.state.heading = origin.heading;
        character.state.last_death_loss = 0;
        character.state.last_killer_player = false;
        true
    }

    pub(crate) fn acknowledge_duel_return(&self, world: WorldId, id: CharId) {
        if let Some(world) = self.worlds.get(&world) {
            world.state().duels.returns.remove(&id);
        }
    }

    pub(super) fn active_duel_hostility(&self, world: WorldId, zone: ZoneId) -> Option<u8> {
        let world = self.worlds.get(&world)?;
        let active = world
            .state()
            .duels
            .pairs
            .values()
            .any(|pair| matches!(pair.phase, Phase::Fighting { zone: arena, .. } if zone == arena));
        active.then_some(self.data.duels.hostility).flatten()
    }
}

fn message(
    state: DuelPhase,
    other: Option<String>,
    code: WkcCode,
    result: Option<DuelResult>,
) -> ServerMessage {
    ServerMessage::DuelState(DuelState {
        state,
        other,
        code,
        result,
    })
}
