//! World-scoped clan battle places and per-conflict kill counts (WAR-082, WAR-083).

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::Duration,
};

use cs_formats::zone::AreaShape;
use cs_profile::{Origin, Profile, ProfileValue};
use cs_storage::{BattleReturn, CharId, StorageHandle, WorldId, ZoneId};
use tokio::time::Instant;

use crate::{
    clans::api::{ClanConflictId, ClanError, ClanId, ClanService, ConflictResult, ConflictScores},
    content::ContentError,
    zone::{Placement, ZoneMap, ZoneSession},
};

use super::{Context, Error, Wars, World, data::Home, entry::draw_home};

// Clan conflict IDs are positive. An arena movement has a return but no clan conflict to close.
pub(super) const ARENA_RETURN: ClanConflictId = 0;

#[derive(Default)]
pub(super) struct Settings {
    zones: Vec<ZoneId>,
    areas: Option<[u16; 3]>,
    gather_any: bool,
    max_seconds: u64,
    /// WAR-082 (Q-2490, Q-2508): `clan_battle.mode = move`, with its places.
    moves: Option<MovePlaces>,
}

/// The places of a clan battle that only moves (Q-2508), rectangles in metres read and placed as
/// `duel.areas` are: the two sides (`clan_battle.places`, else the zone's start points as Q-1010 finds
/// them) and the other idle members (`clan_battle.members_place`; without it no other member moves).
#[derive(Clone, Copy)]
struct MovePlaces {
    sides: Option<[[f32; 4]; 2]>,
    members: Option<[f32; 4]>,
}

/// An accepted challenge of a clan battle that only moves, to carry out at the next war tick.
#[derive(Clone, Copy)]
struct Move {
    /// The challenging member and the accepting one.
    pair: [CharId; 2],
    clans: [ClanId; 2],
}

impl Settings {
    pub(super) fn load(profile: &Profile) -> Result<Self, ContentError> {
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
        let zones = list("clan_battle.zones");
        let gather_any = profile.str("clan_battle.gather") == Some("any");
        let max_seconds = profile
            .int("clan_battle.max_seconds")
            .and_then(|seconds| u64::try_from(seconds).ok())
            .unwrap_or(1800);
        let set = |key| matches!(profile.origin(key), Some(Origin::File(_)));
        if profile.str("clan_battle.mode") == Some("move") {
            // WAR-082 (Q-2508): `clan_battle.areas` holds the area codes of `fight` and is refused
            // beside `move` whatever its value; the stands have no use when nobody fights for a result.
            if set("clan_battle.areas") {
                return Err(ContentError::Profile(
                    "clan_battle.areas cannot be set beside clan_battle.mode = move".into(),
                ));
            }
            // An empty list (the key's default) is no places: the start points.
            let sides = match profile.list("clan_battle.places").unwrap_or_default() {
                [] => None,
                _ => Some(
                    super::duels::two_rectangles(profile, "clan_battle.places").ok_or_else(|| {
                        ContentError::Profile("clan_battle.places requires two ordered rectangles".into())
                    })?,
                ),
            };
            let members = match profile.get("clan_battle.members_place") {
                None | Some(ProfileValue::Unset) => None,
                Some(value) => Some(super::duels::rectangle(value).ok_or_else(|| {
                    ContentError::Profile("clan_battle.members_place requires an ordered rectangle".into())
                })?),
            };
            return Ok(Self {
                zones,
                areas: None,
                gather_any,
                max_seconds,
                moves: Some(MovePlaces { sides, members }),
            });
        }
        // WAR-082 (Q-2508): the places in metres are `move`'s, refused beside `fight` whatever their value.
        for key in ["clan_battle.places", "clan_battle.members_place"] {
            if set(key) {
                return Err(ContentError::Profile(format!(
                    "{key} cannot be set beside clan_battle.mode = fight"
                )));
            }
        }
        let areas = match (
            list("clan_battle.areas").as_slice(),
            profile
                .int("clan_battle.stands")
                .and_then(|id| u16::try_from(id).ok()),
        ) {
            ([a, b], Some(stands)) if a != b && *a != stands && *b != stands => Some([*a, *b, stands]),
            // WAR-082 (Q-1010): areas and stands are optional as a pair; without them the clans meet at the
            // zone's start points.
            ([], None) => None,
            _ => {
                return Err(ContentError::Profile(
                    "clan_battle requires two distinct areas and a stands area".into(),
                ));
            }
        };
        Ok(Self {
            zones,
            areas,
            gather_any,
            max_seconds,
            moves: None,
        })
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Reservation {
    conflict: ClanConflictId,
    clans: [ClanId; 2],
    challenger_zone: ZoneId,
    zone: ZoneId,
    _lease: Arc<()>,
}

#[derive(Debug)]
pub(crate) struct Refusal;

pub(crate) struct Battles<'a> {
    settings: &'a Settings,
    places: &'a Places,
    wars: &'a Wars,
}

#[derive(Default)]
pub(super) struct Places(Mutex<State>);

#[derive(Default)]
struct State {
    leases: BTreeMap<ZoneId, Weak<()>>,
    arenas: BTreeMap<ZoneId, Arena>,
    queued: BTreeMap<ClanConflictId, Battle>,
    scores: BTreeMap<ClanConflictId, ConflictScores>,
    fighting: BTreeMap<CharId, ClanConflictId>,
    returns: BTreeMap<CharId, PendingReturn>,
    interrupted: BTreeSet<ClanConflictId>,
    moves: Vec<Move>,
    /// WAR-082 (Q-2490): a clan battle that only moves has its place, the first zone of
    /// `clan_battle.zones`, hosted (and with its start points when there are no `clan_battle.places`).
    move_hosted: bool,
}

/// Where a battle zone puts each side, and where its dead go when `clan_battle.stands` is set (WAR-082).
#[derive(Clone, Copy)]
struct Arena {
    sides: [Placement; 2],
    stands: Option<Placement>,
}

#[derive(Clone, Copy)]
struct PendingReturn {
    record: BattleReturn,
    progress: ReturnProgress,
}

#[derive(Clone, Copy)]
enum ReturnProgress {
    Pending,
    Placed,
    Saved,
}

struct Battle {
    reservation: Reservation,
    started: Instant,
    chiefs: Option<[CharId; 2]>,
    entrants: BTreeMap<CharId, Entrant>,
    result: Option<ConflictResult>,
    restoring: bool,
}

struct Entrant {
    side: usize,
    return_to: BattleReturn,
    in_stands: bool,
}

impl Places {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn lease_zone(&self, zone: ZoneId) -> Option<Arc<()>> {
        let mut state = self.lock();
        if state
            .leases
            .get(&zone)
            .is_some_and(|lease| lease.strong_count() != 0)
        {
            return None;
        }
        let lease = Arc::new(());
        state.leases.insert(zone, Arc::downgrade(&lease));
        Some(lease)
    }

    pub(super) fn has_return(&self, id: CharId) -> bool {
        self.lock().returns.contains_key(&id)
    }

    pub(super) fn queue_arena_returns(&self, records: impl IntoIterator<Item = BattleReturn>) {
        let mut state = self.lock();
        state.returns.extend(records.into_iter().map(|record| {
            (
                record.character,
                PendingReturn {
                    record,
                    progress: ReturnProgress::Pending,
                },
            )
        }));
    }

    pub(super) fn arena_return_pending(&self, zone: ZoneId, player: &ZoneSession) -> bool {
        let pending = self.lock().returns.get(&player.char_id).is_some_and(|row| {
            row.record.arena_zone == zone
                && row.record.conflict == ARENA_RETURN
                && matches!(row.progress, ReturnProgress::Pending)
        });
        pending && player.online() && player.state.borrow().zone == zone
    }
}

impl Wars {
    pub(super) fn prepare_battle_places(&self, ctx: &Context<'_>, world: &World) {
        let settings = &self.data.battles;
        if let Some(places) = settings.moves {
            // Q-2508: the places are drawn at each move, as `duel.areas` are.
            let hosted = settings
                .zones
                .first()
                .and_then(|zone| ctx.maps.get(zone))
                .is_some_and(|map| places.sides.is_some() || start_points(map).is_some());
            world.battles.lock().move_hosted = hosted;
            return;
        }
        let arenas = settings
            .zones
            .iter()
            .filter_map(|&zone| {
                let map = ctx.maps.get(&zone)?;
                let arena = match settings.areas {
                    Some([a, b, stands]) => Arena {
                        sides: [battle_position(map, a)?, battle_position(map, b)?],
                        stands: Some(battle_position(map, stands)?),
                    },
                    None => Arena {
                        sides: start_points(map)?,
                        stands: None,
                    },
                };
                Some((zone, arena))
            })
            .collect();
        world.battles.lock().arenas = arenas;
    }

    pub(crate) fn battles(&self, world: WorldId) -> Option<Battles<'_>> {
        Some(Battles {
            settings: &self.data.battles,
            places: &self.worlds.get(&world)?.battles,
            wars: self,
        })
    }

    pub(crate) fn battle_protects_dead(&self, world: WorldId, id: CharId) -> bool {
        self.worlds
            .get(&world)
            .is_some_and(|world| world.battles.lock().fighting.contains_key(&id))
    }

    pub(super) async fn load_battle_returns(&self, ctx: &Context<'_>, world: &World) -> Result<(), Error> {
        let returns = ctx.storage.load_battle_returns(ctx.world)?.await?;
        let mut state = world.battles.lock();
        for record in returns {
            if record.conflict != ARENA_RETURN {
                state.interrupted.insert(record.conflict);
            }
            state.returns.insert(
                record.character,
                PendingReturn {
                    record,
                    progress: ReturnProgress::Pending,
                },
            );
        }
        Ok(())
    }

    pub(crate) fn battle_return_at_entry(
        &self,
        character: &mut cs_storage::Character,
    ) -> Option<ClanConflictId> {
        let state = self.worlds.get(&character.world)?.battles.lock();
        let pending = state.returns.get(&character.id)?;
        let record = pending.record;
        if state.interrupted.contains(&record.conflict) || matches!(pending.progress, ReturnProgress::Saved) {
            return None;
        }
        if character.state.zone == record.arena_zone {
            character.state.zone = record.origin_zone;
            character.state.position = record.position;
            character.state.heading = record.heading;
        }
        Some(record.conflict)
    }

    pub(crate) async fn acknowledge_battle_return(
        &self,
        storage: &StorageHandle,
        world: WorldId,
        character: CharId,
        conflict: ClanConflictId,
    ) {
        let Some(places) = self.battles(world) else {
            return;
        };
        places
            .acknowledge_return(storage, world, character, conflict)
            .await;
    }

    pub(super) async fn tick_battles(&self, ctx: &Context<'_>, world: &World) {
        let Some(places) = self.battles(ctx.world) else {
            return;
        };
        let clans = ctx.simulation.clans(ctx.world);
        let interrupted = world.battles.lock().interrupted.clone();
        for id in interrupted {
            let Some(clans) = clans else { break };
            match clans
                .end_conflict(id, ConflictResult::Draw, ConflictScores::default(), false)
                .await
            {
                Ok(()) => (),
                Err(ClanError::Refused(cs_proto::SocialCode::NotInProgress)) => places.finished(id),
                Err(error) => {
                    tracing::warn!(conflict = id, %error, "interrupted clan battle end will be retried")
                }
            }
        }
        // Includes previously offline members who became resident while their battle ended.
        let returns: Vec<_> = {
            let state = world.battles.lock();
            state
                .returns
                .keys()
                .filter(|id| !state.fighting.contains_key(id))
                .copied()
                .collect()
        };
        for id in returns {
            places.advance_return(ctx, id).await;
        }
        let Some(clans) = clans else {
            return;
        };
        let moves = std::mem::take(&mut world.battles.lock().moves);
        for job in moves {
            self.move_clans(ctx, world, clans, job).await;
        }
        let queued = std::mem::take(&mut world.battles.lock().queued);
        for (id, mut battle) in queued {
            if places.scores(id).is_some() {
                battle.advance(ctx, &places, clans).await;
                if let Some(result) = battle.result {
                    let scores = places.scores(id).unwrap_or_default();
                    if let Err(error) = clans.end_conflict(id, result, scores, false).await
                        && error != ClanError::Refused(cs_proto::SocialCode::NotInProgress)
                    {
                        tracing::warn!(conflict = id, %error, "clan battle end will be retried");
                    }
                }
            }
            if places.scores(id).is_some() || !battle.restore(ctx, &places).await {
                world.battles.lock().queued.insert(id, battle);
            }
        }
    }
}

impl Wars {
    /// WAR-082 (Q-2490, Q-2508): an accepted clan battle that only moves. In the first zone of
    /// `clan_battle.zones` the challenging member goes to the first of `clan_battle.places`, the
    /// accepting one to the second (without places, the zone's start points), and every other online
    /// member of either clan who is in the challenger's zone, alive, in no party, trade, stall or open
    /// challenge, to `clan_battle.members_place` (none when it is unset). Each point is drawn in its
    /// rectangle as a duel's is. Nothing is kept.
    async fn move_clans(&self, ctx: &Context<'_>, world: &World, clans: &ClanService, job: Move) {
        let (Some(&zone), Some(places)) = (self.data.battles.zones.first(), self.data.battles.moves) else {
            return;
        };
        let Some(map) = ctx.maps.get(&zone) else {
            return;
        };
        let draw = |area| {
            draw_home(
                Home {
                    zone,
                    area,
                    heading: 0.0,
                },
                ctx.maps,
                world,
            )
        };
        let sides = match places.sides {
            Some(areas) => areas.map(draw),
            None => start_points(map).map_or([None; 2], |points| points.map(Some)),
        };
        let pair = job
            .pair
            .map(|id| ctx.simulation.session_by_character(ctx.world, id));
        let source = pair[0].as_ref().and_then(ZoneSession::resident_zone);
        let mut gathered = Vec::new();
        if let (Some(source), Some(members)) = (source, places.members)
            && let Some((_, rosters)) = clans.battle_rosters(job.clans)
        {
            for player in rosters.into_iter().flatten() {
                if job.pair.contains(&player.char_id)
                    || player.resident_zone() != Some(source)
                    || player.state.borrow().hp == 0
                    || self.occupied_duel(world, player.char_id)
                    || self.arena_protects_dead(ctx.world, player.char_id)
                    || self.arena_spectator(ctx.world, player.entity)
                    || ctx
                        .simulation
                        .parties(ctx.world)
                        .is_some_and(|parties| parties.party_id(player.char_id).is_some())
                {
                    continue;
                }
                {
                    let state = world.battles.lock();
                    if state.fighting.contains_key(&player.char_id)
                        || state.returns.contains_key(&player.char_id)
                    {
                        continue;
                    }
                }
                if ctx
                    .simulation
                    .party_candidate(ctx.world, &player)
                    .await
                    .is_none_or(|candidate| candidate.trade_or_stall)
                {
                    continue;
                }
                gathered.push((player, draw(members)));
            }
        }
        let sides = pair
            .into_iter()
            .zip(sides)
            .filter_map(|(player, side)| Some((player?, side)));
        for (player, destination) in sides.chain(gathered) {
            let placed = match destination {
                Some(destination) => place(ctx, &player, destination).await,
                None => false,
            };
            if !placed {
                tracing::debug!(character = %player.char_id, zone, "clan battle move was not placed");
            }
        }
    }
}

impl Battles<'_> {
    pub(crate) fn configured(&self) -> bool {
        !self.settings.zones.is_empty()
    }

    /// WAR-082 (Q-2490): whether an accepted clan battle only moves its members.
    pub(crate) fn moves_only(&self) -> bool {
        self.settings.moves.is_some()
    }

    /// WAR-082 (Q-2490): whether a clan battle that only moves has its place: the first zone of
    /// `clan_battle.zones`, hosted. Any number of battles share it.
    pub(crate) fn move_place(&self) -> bool {
        self.places.lock().move_hosted
    }

    /// WAR-082 (Q-2490): moves the challenging member `from`, the accepting one `to` and the idle
    /// members of `clans` at the next war tick.
    pub(crate) fn queue_move(&self, from: CharId, to: CharId, clans: [ClanId; 2]) {
        self.places.lock().moves.push(Move {
            pair: [from, to],
            clans,
        });
    }

    pub(crate) fn place_available(&self, zone: ZoneId) -> bool {
        let state = self.places.lock();
        state.arenas.contains_key(&zone)
            && state
                .leases
                .get(&zone)
                .is_none_or(|lease| lease.strong_count() == 0)
    }

    pub(crate) fn reserve(
        &self,
        conflict: ClanConflictId,
        clans: [ClanId; 2],
        zone: ZoneId,
    ) -> Result<Reservation, Refusal> {
        for &place in &self.settings.zones {
            if !self.place_available(place) {
                continue;
            }
            let Some(lease) = self.places.lease_zone(place) else {
                continue;
            };
            return Ok(Reservation {
                conflict,
                clans,
                challenger_zone: zone,
                zone: place,
                _lease: lease,
            });
        }
        Err(Refusal)
    }

    pub(crate) fn start(&self, reservation: Reservation) {
        let mut state = self.places.lock();
        state
            .scores
            .insert(reservation.conflict, initial_scores(reservation.clans));
        state.queued.insert(
            reservation.conflict,
            Battle {
                reservation,
                started: self.wars.instant(),
                chiefs: None,
                entrants: BTreeMap::new(),
                result: None,
                restoring: false,
            },
        );
    }

    pub(crate) fn register_war(&self, id: ClanConflictId, clans: [ClanId; 2]) {
        self.places.lock().scores.insert(id, initial_scores(clans));
    }

    pub(crate) fn interrupted(&self, id: ClanConflictId) {
        self.places.lock().interrupted.insert(id);
    }

    pub(crate) fn scores(&self, conflict: ClanConflictId) -> Option<ConflictScores> {
        self.places.lock().scores.get(&conflict).cloned()
    }

    pub(crate) fn record_kill(&self, conflict: ClanConflictId, striker: ClanId) {
        if let Some(kills) = self
            .places
            .lock()
            .scores
            .get_mut(&conflict)
            .and_then(|scores| scores.kills_by_clan.get_mut(&striker))
        {
            *kills = kills.saturating_add(1);
        }
    }

    pub(crate) fn finished(&self, id: ClanConflictId) {
        let mut state = self.places.lock();
        state.scores.remove(&id);
        state.interrupted.remove(&id);
    }

    async fn acknowledge_return(
        &self,
        storage: &StorageHandle,
        world: WorldId,
        id: CharId,
        conflict: ClanConflictId,
    ) {
        {
            let mut state = self.places.lock();
            let Some(pending) = state
                .returns
                .get_mut(&id)
                .filter(|row| row.record.conflict == conflict)
            else {
                return;
            };
            pending.progress = ReturnProgress::Saved;
        }
        let removed = async {
            storage.remove_battle_return(world, id, conflict)?.await?;
            Ok::<_, Error>(())
        }
        .await;
        if let Err(error) = removed {
            tracing::warn!(character = %id, conflict, %error, "battle return removal will be retried");
        } else {
            let mut state = self.places.lock();
            if state
                .returns
                .get(&id)
                .is_some_and(|row| row.record.conflict == conflict)
            {
                state.returns.remove(&id);
            }
        }
    }

    /// Returns whether this character still needs the arena held for placement.
    pub(super) async fn advance_return(&self, ctx: &Context<'_>, id: CharId) -> bool {
        let pending = {
            let state = self.places.lock();
            state
                .returns
                .get(&id)
                .copied()
                .filter(|row| !state.interrupted.contains(&row.record.conflict))
        };
        let Some(pending) = pending else {
            return false;
        };
        let record = pending.record;
        if !matches!(pending.progress, ReturnProgress::Saved) {
            let Some(player) = ctx.simulation.session_by_character(ctx.world, id) else {
                return false;
            };
            let Some(zone) = player.resident_zone() else {
                return false;
            };
            if matches!(pending.progress, ReturnProgress::Pending) {
                let origin = Placement {
                    room: None,
                    zone: record.origin_zone,
                    position: record.position,
                    heading: record.heading,
                };
                if zone == record.arena_zone && !place_resident(ctx, &player, zone, origin).await {
                    return true;
                }
                let mut state = self.places.lock();
                let Some(row) = state
                    .returns
                    .get_mut(&id)
                    .filter(|row| matches!(row.progress, ReturnProgress::Pending))
                else {
                    return false;
                };
                row.progress = ReturnProgress::Placed;
            }
            let (zone, position, heading) = {
                let state = player.state.borrow();
                (state.zone, state.position, state.heading)
            };
            // The resident owns the live character state. Persist the position before clearing the return.
            let saved = async {
                ctx.storage.move_character(id, zone, position, heading)?.await?;
                Ok::<_, Error>(())
            }
            .await;
            if let Err(error) = saved {
                tracing::warn!(character = %id, conflict = record.conflict, %error, "battle return position save will be retried");
                return false;
            }
        }
        self.acknowledge_return(ctx.storage, ctx.world, id, record.conflict)
            .await;
        false
    }
}

impl Reservation {
    pub(crate) fn for_conflict(mut self, id: ClanConflictId) -> Self {
        self.conflict = id;
        self
    }
}

fn initial_scores(clans: [ClanId; 2]) -> ConflictScores {
    ConflictScores {
        kills_by_clan: BTreeMap::from(clans.map(|clan| (clan, 0))),
        ..Default::default()
    }
}

impl Battle {
    /// WAR-082, WAR-013: `clan_battle.max_seconds` since the start, on the war's own clock.
    fn timed_out(&self, places: &Battles<'_>) -> bool {
        places.wars.instant().saturating_duration_since(self.started)
            >= Duration::from_secs(places.settings.max_seconds)
    }

    async fn advance(&mut self, ctx: &Context<'_>, places: &Battles<'_>, clans: &ClanService) {
        if self.result.is_some() {
            return;
        }
        let zone = self.reservation.zone;
        let positions = places.places.lock().arenas.get(&zone).copied();
        let Some(Arena {
            sides: [a, b],
            stands,
        }) = positions
        else {
            self.result = Some(ConflictResult::Draw);
            return;
        };
        if self.chiefs.is_none() {
            let Some((chiefs, rosters)) = clans.battle_rosters(self.reservation.clans) else {
                self.result = Some(ConflictResult::Draw);
                return;
            };
            let mut gathered = Vec::new();
            for (side, (roster, destination)) in rosters.into_iter().zip([a, b]).enumerate() {
                for player in roster {
                    let Some(source) = player.resident_zone() else {
                        continue;
                    };
                    if !(places.settings.gather_any || source == self.reservation.challenger_zone) {
                        continue;
                    }
                    if ctx.simulation.wars.arena_protects_dead(ctx.world, player.char_id)
                        || ctx.simulation.wars.arena_spectator(ctx.world, player.entity)
                    {
                        continue;
                    }
                    let (record, alive) = {
                        let saved = player.state.borrow();
                        (
                            BattleReturn {
                                character: player.char_id,
                                conflict: self.reservation.conflict,
                                arena_zone: zone,
                                origin_zone: source,
                                position: saved.position,
                                heading: saved.heading,
                            },
                            saved.hp > 0,
                        )
                    };
                    let state = places.places.lock();
                    if state.fighting.contains_key(&player.char_id)
                        || state.returns.contains_key(&player.char_id)
                    {
                        continue;
                    }
                    let target = if alive {
                        destination
                    } else {
                        stands.unwrap_or(destination)
                    };
                    gathered.push((
                        player,
                        target,
                        Entrant {
                            side,
                            return_to: record,
                            in_stands: !alive,
                        },
                    ));
                }
            }
            if !gathered.is_empty() {
                let records = gathered.iter().map(|(_, _, entrant)| entrant.return_to).collect();
                let stored = async {
                    ctx.storage.store_battle_returns(ctx.world, records)?.await?;
                    Ok::<_, Error>(())
                }
                .await;
                if let Err(error) = stored {
                    tracing::warn!(conflict = self.reservation.conflict, %error, "clan battle gathering will be retried");
                    return;
                }
            }
            self.chiefs = Some(chiefs);
            for (player, target, entrant) in gathered {
                let record = entrant.return_to;
                places
                    .places
                    .lock()
                    .fighting
                    .insert(player.char_id, record.conflict);
                if player.resident_zone() == Some(record.origin_zone)
                    && place_resident(ctx, &player, record.origin_zone, target).await
                {
                    self.entrants.insert(player.char_id, entrant);
                } else {
                    let mut state = places.places.lock();
                    state.fighting.remove(&player.char_id);
                    // This member never moved. Only the unused durable row needs clearing.
                    state.returns.insert(
                        player.char_id,
                        PendingReturn {
                            record,
                            progress: ReturnProgress::Saved,
                        },
                    );
                }
            }
        }
        let in_arena = |id| {
            ctx.simulation
                .session_by_character(ctx.world, id)
                .filter(|player| player.state.borrow().zone == zone)
        };
        let mut living = [0usize; 2];
        for (&id, entrant) in &mut self.entrants {
            if let Some(player) = in_arena(id) {
                if player.state.borrow().hp > 0 {
                    if let Some(count) = living.get_mut(entrant.side) {
                        *count += 1;
                    }
                } else if !entrant.in_stands {
                    // Without stands the dead stay where they fell until the battle ends (Q-1010).
                    entrant.in_stands = match stands {
                        Some(stands) => place(ctx, &player, stands).await,
                        None => true,
                    };
                }
            }
        }
        let present = self.chiefs.map_or([false; 2], |chiefs| {
            chiefs.map(|id| self.entrants.contains_key(&id) && in_arena(id).is_some())
        });
        self.result = decided(
            ctx.simulation.wars.stopping(),
            present,
            living,
            self.timed_out(places),
        );
    }

    async fn restore(&mut self, ctx: &Context<'_>, places: &Battles<'_>) -> bool {
        if !self.restoring {
            places
                .places
                .lock()
                .returns
                .extend(self.entrants.iter().map(|(&id, entrant)| {
                    (
                        id,
                        PendingReturn {
                            record: entrant.return_to,
                            progress: ReturnProgress::Pending,
                        },
                    )
                }));
            self.restoring = true;
        }
        let mut returned = Vec::new();
        for &id in self.entrants.keys() {
            if !places.advance_return(ctx, id).await {
                places.places.lock().fighting.remove(&id);
                returned.push(id);
            }
        }
        for id in returned {
            self.entrants.remove(&id);
        }
        self.entrants.is_empty()
    }
}

/// The result a tick decides. None once the server is stopping, even for a tick under way when
/// the shutdown began: members then leave because the server stops, which decides nothing, and
/// the stored battle ends as a draw at the next start (WAR-082, SRV-003).
fn decided(stopping: bool, chiefs: [bool; 2], living: [usize; 2], timed_out: bool) -> Option<ConflictResult> {
    if stopping {
        return None;
    }
    outcome(chiefs, living, timed_out)
}

fn outcome(chiefs: [bool; 2], living: [usize; 2], timed_out: bool) -> Option<ConflictResult> {
    let [a, b] = living;
    match chiefs {
        [true, false] => Some(ConflictResult::WinA),
        [false, true] => Some(ConflictResult::WinB),
        [false, false] => Some(ConflictResult::Draw),
        [true, true] if a == 0 || b == 0 || timed_out => Some(match a.cmp(&b) {
            std::cmp::Ordering::Greater => ConflictResult::WinA,
            std::cmp::Ordering::Less => ConflictResult::WinB,
            std::cmp::Ordering::Equal => ConflictResult::Draw,
        }),
        _ => None,
    }
}

pub(super) fn battle_position(map: &ZoneMap, code: u16) -> Option<Placement> {
    let [x, z] = match map._zone.areas.iter().find(|area| area.code == code)?.shape {
        AreaShape::Circle { center, .. } => center,
        AreaShape::Rectangle(rect) => [
            rect.min[0].midpoint(rect.max[0]),
            rect.min[1].midpoint(rect.max[1]),
        ],
    };
    Some(Placement {
        room: None,
        zone: map.server.id,
        position: map.arrival([x, map.server.data.start.position[1], z], 0.0)?,
        heading: 0.0,
    })
}

/// WAR-082 (Q-1010): the challengers at the zone's start point for nation 1 and the challenged at nation 2's.
/// A zone's per-nation points are its first `[[bind]]` of that nation; without one for each nation, both sides
/// use the zone's single `start`.
pub(super) fn start_points(map: &ZoneMap) -> Option<[Placement; 2]> {
    let data = &map.server.data;
    let point = |position: [f32; 3], heading: f32| {
        Some(Placement {
            room: None,
            zone: map.server.id,
            position: map.arrival(position, heading)?,
            heading,
        })
    };
    let bind = |nation: u8| data.binds.iter().find(|bind| bind.nation == nation);
    match (bind(1), bind(2)) {
        (Some(first), Some(second)) => Some([
            point(first.position, first.heading)?,
            point(second.position, second.heading)?,
        ]),
        _ => {
            let start = point(data.start.position, data.start.heading)?;
            Some([start, start])
        }
    }
}

async fn place(ctx: &Context<'_>, player: &ZoneSession, destination: Placement) -> bool {
    match player.resident_zone() {
        Some(zone) => place_resident(ctx, player, zone, destination).await,
        None => player.summon_after_loading(destination),
    }
}

async fn place_resident(
    ctx: &Context<'_>,
    player: &ZoneSession,
    zone: ZoneId,
    destination: Placement,
) -> bool {
    match ctx.simulation.zone(ctx.world, zone) {
        Some(host) => host
            .place(
                player.char_id,
                destination.zone,
                destination.position,
                destination.heading,
            )
            .await
            .is_ok(),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn war_082_chief_departure_and_timeout_choose_the_result() {
        assert_eq!(outcome([true, true], [2, 1], false), None);
        assert_eq!(outcome([true, true], [2, 1], true), Some(ConflictResult::WinA));
        assert_eq!(outcome([true, true], [1, 1], true), Some(ConflictResult::Draw));
        assert_eq!(outcome([false, true], [3, 1], false), Some(ConflictResult::WinB));
        assert_eq!(outcome([true, true], [0, 1], false), Some(ConflictResult::WinB));
    }

    /// WAR-082, SRV-003: members leaving because the server stops decide nothing; the battle
    /// stays stored, to end as a draw at the next start.
    #[test]
    fn war_082_departures_during_a_shutdown_decide_nothing() {
        assert_eq!(
            decided(false, [true, false], [1, 0], false),
            Some(ConflictResult::WinA)
        );
        assert_eq!(decided(true, [true, false], [1, 0], false), None);
        assert_eq!(decided(true, [false, false], [0, 0], true), None);
        let wars = Wars::with_worlds(super::super::data::Data::default(), Default::default(), [1]);
        assert!(!wars.stopping());
        wars.begin_stop();
        assert!(wars.stopping());
    }

    /// WAR-082, WAR-013, TST-007: a battle's start time and `clan_battle.max_seconds` are on the
    /// war clock, so the battle times out only when that clock is stepped.
    #[cfg(feature = "test-hooks")]
    #[tokio::test(start_paused = true)]
    async fn war_082_battle_start_time_follows_the_war_clock() {
        let mut settings = super::super::Settings::default();
        let clock = settings.set_clock_for_test(1_000);
        let data = super::super::data::Data {
            battles: Settings {
                max_seconds: 60,
                ..Settings::default()
            },
            ..Default::default()
        };
        let wars = Wars::with_worlds(data, settings, [1]);
        let Some(battles) = wars.battles(1) else {
            panic!("world 1 has battle places")
        };
        battles.start(Reservation {
            conflict: 4,
            clans: [10, 20],
            challenger_zone: 1,
            zone: 2,
            _lease: Arc::new(()),
        });
        let timed_out = || {
            battles
                .places
                .lock()
                .queued
                .get(&4)
                .map(|battle| battle.timed_out(&battles))
        };
        assert_eq!(timed_out(), Some(false));
        tokio::time::advance(Duration::from_secs(600)).await;
        assert_eq!(
            timed_out(),
            Some(false),
            "process time alone does not end a battle"
        );
        clock.set(1_059);
        assert_eq!(timed_out(), Some(false));
        clock.set(1_060);
        assert_eq!(timed_out(), Some(true));
    }
}
