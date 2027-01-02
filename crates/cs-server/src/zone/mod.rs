//! Each world has a bounded command task per hosted zone (SRV-010).
//! Zone commands for chat and GM callers are serialized with movement:
//! - `Simulation::session_by_name` resolves an online character, including during zone loads.
//! - `ZoneHandle::place` operates on the character's current zone; its destination may be another zone.
//! - `ZoneHandle::set_movement_locks` and `ZoneHandle::set_gm_level` update live character state.
//! - `ZoneHandle::entity_id` resolves a character ID for wire messages.
//! - `ZoneHandle::set_speed_factor` refreshes the authoritative speed and preserves its grace history.
//! - `ZoneHandle::entities_in_interest` returns the current neighbour set with positions and session handles.
//! - `ZoneHandle::broadcast` sends a server message to every resident of one zone.
//! - World directory entries expose live character snapshots, account privilege and whisper settings.
//! - `ZoneHandle::spend_mp` charges a percentage of maximum MP and publishes the saved state and stats.
//! - `ZoneHandle::set_gm_speed` stacks a session override with base movement speed and updates wire stats.
//! - `ZoneHandle::set_invisible` updates entity visibility for existing and future neighbours.
//! - `ZoneHandle::refresh_time` sends the world clock and weather using the same snapshot as admission.
//!
//! Commands verify residency on arrival. Interest outputs expire at the end of their zone residency.
pub(crate) mod areas;
pub(crate) mod castle_npcs;
mod clans;
mod content;
#[cfg(test)]
pub(crate) use content::tests::flat_map as test_flat_map;
pub(crate) mod entity;
mod event_rooms;
use event_rooms::PendingRoomEntry;
pub(crate) use event_rooms::{RoomEntry, room_arrival};
mod room_rewards;
pub(crate) use room_rewards::{RoomGrant, stored_room_reward};
mod events;
pub(crate) mod familiars;
mod gm;
pub(crate) mod ground;
pub(crate) mod helper;
mod input;
mod interest;
mod key;
mod room_stages;
pub(crate) use key::ZoneKey;
pub(crate) mod inventory;
pub(crate) mod item_extras;
mod kills;
mod live;
mod log_gate;
pub(crate) mod mall;
mod movement;
mod names;
mod npc;
pub(crate) use npc::combat::{BasicStrikeResult, probe_basic_strike};
pub(crate) use npc::spawned_npc_view;
mod objects;
mod party_award;
mod progression;
#[cfg(feature = "test-hooks")]
pub(crate) mod replay;
#[cfg(feature = "test-hooks")]
pub(crate) mod replay_state;
pub(crate) mod respawn;
pub(crate) mod rules;
pub mod rules_provider;
mod simulation;
pub mod skills;
pub(crate) mod social;
pub(crate) mod stalls;
mod stealth;
mod surfaces;
#[path = "../war/zone_hooks.rs"]
mod war_hooks;
mod warp;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{
    Arc,
    atomic::{AtomicU32, AtomicU64, Ordering},
};

use cs_proto::{
    ClientMessage, Emote, EntityDespawnReason, EntityId, EntityMove, EntitySpawn, Role, SelfStats,
    ServerMessage, ZoneEntered,
};
use cs_storage::{CharId, Character, CharacterState, GmLevel, WorldId, ZoneId};
pub(crate) use gm::{GmItems, GmQuests, GmSkills, GmVitals};
pub(crate) use ground::Request as GroundRequest;
use input::MoveInbox;
pub(crate) use input::MoveReports;
use interest::Regions;
use movement::Movement;
pub(crate) use movement::SpeedHistory;
pub(crate) use npc::combat::Request as CombatRequest;
#[cfg(feature = "test-hooks")]
pub use npc::combat::test_hooks::{CombatTestCommand, CombatTestReply};
use rules::{PlayerRuleStats, Rules};
use rules_provider::PlayerView;
use simulation::{TickClock, TickWindow};
use tokio::sync::{Notify, mpsc, oneshot, watch};
use tokio::task::{Id, JoinSet};
use tokio::time::{Duration, Instant, MissedTickBehavior, interval_at};
use tracing::{debug, error, instrument::WithSubscriber as _, warn};

use crate::clock::WorldClock;
use crate::net::SessionOutput;

pub(crate) use self::content::{ZoneMap, ZoneMaps, load, validate_content};
use self::simulation::Residency;
pub(crate) use self::simulation::Simulation;
pub use self::simulation::{TickPhases, ZoneTickStats};
pub(crate) use self::simulation::{WorldPresence, ZoneOutput, ZoneSession};
use self::skills::DueRun;

pub(crate) fn quest_updates_after_load(
    simulation: &Simulation,
    state: &mut CharacterState,
    previous: &[cs_storage::InventorySlot],
    old_money: u64,
) -> Vec<cs_proto::QuestUpdate> {
    quest_updates_with(
        &simulation.data,
        &simulation.inventory,
        state,
        previous,
        old_money,
    )
}

/// [`quest_updates_after_load`] on the content's data and inventory rules, for callers without a
/// running simulation.
pub(crate) fn quest_updates_with(
    data: &crate::data::ServerData,
    inventory: &crate::inventory::InventoryProfile,
    state: &mut CharacterState,
    previous: &[cs_storage::InventorySlot],
    old_money: u64,
) -> Vec<cs_proto::QuestUpdate> {
    events::quests::inventory_readiness(
        data,
        inventory,
        previous,
        old_money,
        &crate::inventory::from_slots(&state.inventory),
        state.money,
        &mut state.events.quests,
    )
}

const COMMAND_CAPACITY: usize = 128;

#[derive(Debug, thiserror::Error)]
pub(crate) enum ZoneError {
    #[error("character has no chat room")]
    GmRoom,
    #[error("an item transfer is pending")]
    InventoryBusy,
    #[error("the zone task has stopped")]
    Closed,
    #[error("the world is full")]
    Full,
    #[error("the character is not in this zone")]
    Missing,
    #[error("the character is already in this zone")]
    Duplicate,
    #[error("the session could not queue the zone entry")]
    Outbound,
    #[error("invalid or unavailable placement destination")]
    Placement,
    #[error("could not save the familiar")]
    FamiliarSave,
    #[error("war entry refused")]
    WarEntry,
    #[error("castle entry fee could not be paid")]
    CastleFee(cs_proto::WkcCode),
    /// NQS-104 (Q-2410): a warp's own price could not be taken at the end of its checks: `money`
    /// for a purse short of it, else the code its `WarpResult` answers.
    #[error("the warp's price could not be taken")]
    WarpPrice(cs_proto::WarpCode),
    #[error("invalid speed factor")]
    SpeedFactor,
    #[error("the world has exhausted its entity ids")]
    EntityIds,
    #[error("could not load zone rule host: {0}")]
    RuleHost(#[from] cs_script::LoadError),
    #[error("unknown NPC template")]
    NpcTemplate,
    #[cfg(feature = "test-hooks")]
    #[error("no live entity for this replay command in the zone")]
    ReplayEntity,
    #[cfg(feature = "test-hooks")]
    #[error("invalid replay NPC movement speed")]
    ReplaySpeed,
    #[cfg(feature = "test-hooks")]
    #[error("replay mailbox capacity must be 1 to 200")]
    ReplayMailCapacity,
    #[error("no such player")]
    GmPlayer,
    #[error("no such player")]
    GmHigherTarget(u8),
    #[error("no selected target")]
    GmSelection,
    #[error("target is dead")]
    GmDead,
    #[error("level must be in 1–{0}")]
    GmLevelRange(u16),
    #[error("could not derive stats for that level")]
    GmLevelStats,
    #[error("{0}")]
    GmArgument(&'static str),
    #[error("skill cast failed ({0:?})")]
    GmCast(cs_proto::SkillCode),
    #[error("quest operation failed ({0:?})")]
    GmQuest(cs_proto::QuestCode),
    #[error("item operation failed ({0:?})")]
    GmItem(cs_proto::ItemCode),
    #[error("stat reset refused ({0:?})")]
    GmStatReset(cs_proto::StatResetCode),
}

impl From<crate::inventory::ItemError> for ZoneError {
    fn from(error: crate::inventory::ItemError) -> Self {
        Self::GmItem(error.into())
    }
}

/// The ids a player may take (SVD-012, Q-2007: players 0 – 9999; 0 stays unused, as before).
pub(crate) const PLAYER_IDS: std::ops::RangeInclusive<EntityId> = 1..=9_999;
/// The first NPC id: NPC and monster copies are this plus a world-wide running index (SVD-012).
pub(crate) const NPC_BASE: EntityId = 10_000;
/// The first id of other entities (ground bundles), above every id an NPC can take (SVD-012). They
/// still count up, so a lower bundle id is an older bundle (ISV-051, FMS-081).
pub(crate) const OTHER_BASE: EntityId = 0x8000_0000;

pub(crate) struct Population {
    count: AtomicU32,
    capacity: u32,
    ids: std::sync::Mutex<EntityIds>,
    next_status: AtomicU32,
}

/// The world's entity id space (SVD-012, Q-2007): players in [`PLAYER_IDS`], reused in rotation;
/// NPC and monster copies from [`NPC_BASE`] up in creation order, each zone's start-up copies in
/// a block reserved in zone order, below [`OTHER_BASE`]; everything else (ground bundles) from
/// [`OTHER_BASE`] up, so that nothing else takes an id an NPC could hold.
struct EntityIds {
    players: std::collections::BTreeSet<EntityId>,
    /// The player id after the last one taken.
    player_cursor: EntityId,
    next_npc: EntityId,
    next_other: EntityId,
    initial: BTreeMap<ZoneId, std::ops::Range<EntityId>>,
}

/// A player's entity id, given back when dropped; taken again only after every other free player
/// id has been (SVD-012).
pub(crate) struct PlayerEntity {
    id: EntityId,
    population: std::sync::Weak<Population>,
}

impl PlayerEntity {
    pub(crate) fn id(&self) -> EntityId {
        self.id
    }
}

impl Drop for PlayerEntity {
    fn drop(&mut self) {
        if let Some(population) = self.population.upgrade() {
            population.ids().players.remove(&self.id);
        }
    }
}

impl Population {
    pub(crate) fn new(capacity: u32) -> Self {
        Self {
            count: AtomicU32::new(0),
            capacity,
            ids: std::sync::Mutex::new(EntityIds {
                players: std::collections::BTreeSet::new(),
                player_cursor: *PLAYER_IDS.start(),
                next_npc: NPC_BASE,
                next_other: OTHER_BASE,
                initial: BTreeMap::new(),
            }),
            next_status: AtomicU32::new(1),
        }
    }

    fn ids(&self) -> std::sync::MutexGuard<'_, EntityIds> {
        self.ids.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(crate) fn count(&self) -> u32 {
        self.count.load(Ordering::Relaxed)
    }

    /// A free player id, the next after the last one taken (wrapping), or `None` when all are in use.
    pub(crate) fn allocate_player(self: &Arc<Self>) -> Option<PlayerEntity> {
        let mut ids = self.ids();
        let span = PLAYER_IDS.end() - PLAYER_IDS.start() + 1;
        let id = (0..span)
            .map(|step| PLAYER_IDS.start() + (ids.player_cursor - PLAYER_IDS.start() + step) % span)
            .find(|id| !ids.players.contains(id))?;
        ids.players.insert(id);
        ids.player_cursor = if id == *PLAYER_IDS.end() {
            *PLAYER_IDS.start()
        } else {
            id + 1
        };
        Some(PlayerEntity {
            id,
            population: Arc::downgrade(self),
        })
    }

    /// Reserve, in zone order, a block of NPC ids for each zone's start-up copies (SVD-012): `counts`
    /// iterates the zones in the release's zone order. Run before any zone starts.
    ///
    /// `fixed_end`: one above the highest index a spawn's `id_index` gives (Q-2014); the running
    /// index starts there, so the indexes the release gives stay free for their spawns.
    pub(crate) fn reserve_initial_npcs(
        &self,
        fixed_end: u32,
        counts: impl IntoIterator<Item = (ZoneId, u32)>,
    ) -> Option<()> {
        let mut ids = self.ids();
        let above_fixed = NPC_BASE.checked_add(fixed_end).filter(|&end| end <= OTHER_BASE)?;
        ids.next_npc = ids.next_npc.max(above_fixed);
        for (zone, count) in counts {
            let first = ids.next_npc;
            let end = first.checked_add(count).filter(|&end| end <= OTHER_BASE)?;
            ids.next_npc = end;
            ids.initial.insert(zone, first..end);
        }
        Some(())
    }

    /// Ids for `count` start-up copies of `zone`, from its reserved block while it lasts (a zone
    /// started again, or one without a block, continues the running index).
    pub(crate) fn allocate_initial_npcs(
        &self,
        zone: ZoneId,
        count: u32,
    ) -> Option<std::ops::Range<EntityId>> {
        let mut ids = self.ids();
        if let Some(block) = ids.initial.get_mut(&zone)
            && block.len() >= count as usize
        {
            let first = block.start;
            block.start += count;
            if block.start >= block.end {
                ids.initial.remove(&zone);
            }
            return Some(first..first + count);
        }
        ids.initial.remove(&zone);
        Self::next_npcs(&mut ids, count)
    }

    /// The ids of a spawn with `id_index` (SVD-012, Q-2014): 10000 + `id_index`, … in copy order. They
    /// lie below the running index (see [`Population::reserve_initial_npcs`]), and the build refuses
    /// overlapping ranges, so no other copy holds them.
    pub(crate) fn fixed_npcs(&self, index: u32, count: u32) -> Option<std::ops::Range<EntityId>> {
        let first = NPC_BASE.checked_add(index)?;
        let end = first.checked_add(count).filter(|&end| end <= OTHER_BASE)?;
        Some(first..end)
    }

    /// Ids for `count` NPC or monster copies created after start-up (war spawns, `GmCommand spawn`,
    /// companions, replays): the running index continues.
    pub(crate) fn allocate_npcs(&self, count: u32) -> Option<std::ops::Range<EntityId>> {
        Self::next_npcs(&mut self.ids(), count)
    }

    fn next_npcs(ids: &mut EntityIds, count: u32) -> Option<std::ops::Range<EntityId>> {
        let first = ids.next_npc;
        let end = first.checked_add(count).filter(|&end| end <= OTHER_BASE)?;
        ids.next_npc = end;
        Some(first..end)
    }

    /// Ids for entities that are neither players nor NPCs (ground bundles), from [`OTHER_BASE`] up;
    /// `EntityId::MAX` is never handed out.
    pub(crate) fn allocate_other(&self, count: u32) -> Option<std::ops::Range<EntityId>> {
        let mut ids = self.ids();
        let first = ids.next_other;
        let end = first.checked_add(count)?;
        ids.next_other = end;
        Some(first..end)
    }

    fn allocate_status(&self) -> Option<u32> {
        self.next_status
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .ok()
    }

    fn reserve(self: &Arc<Self>) -> Result<PopulationSlot, ZoneError> {
        self.count
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                (n < self.capacity).then(|| n + 1)
            })
            .map_err(|_| ZoneError::Full)?;
        Ok(PopulationSlot(self.clone()))
    }
}

impl Population {
    /// Takes every free place, as characters admitted to the world would, until the slots drop
    /// (`world_full` tests: `HelloReject { full }` and the `full` band, SES-001, SES-005).
    #[cfg(feature = "test-hooks")]
    pub(crate) fn fill_for_test(self: &Arc<Self>) -> Vec<PopulationSlot> {
        std::iter::from_fn(|| self.reserve().ok()).collect()
    }
}

pub(crate) struct PopulationSlot(Arc<Population>);

impl Drop for PopulationSlot {
    fn drop(&mut self) {
        self.0.count.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Clone, Default)]
pub(crate) struct Combat {
    pub(crate) active: bool,
    pub(crate) hit_sequence: u64,
    // The final snapshot has the destination before this is published.
    pub(crate) transfer: Option<Arc<TransferMovement>>,
}

pub(crate) struct TransferMovement {
    /// The event room of the destination zone (ROM-001): the session loads into that zone task.
    pub(crate) room: u16,
    pub(crate) follow_familiar: Option<u64>,
    pub(crate) familiar_loot_filter: Option<cs_proto::FamiliarLootFilter>,
    pub(crate) last_familiar_speech: Option<Instant>,
    pub(crate) class: u16,
    pub(crate) previous_inventory: crate::inventory::InventorySummary,
    /// ISV-041 (Q-2590): the durabilities the owner was last told that differ from the held ones.
    pub(crate) told_durability: BTreeMap<u64, u32>,
    pub(crate) ended_fortunes: Vec<u16>,
    pub(crate) item_cooldowns: inventory::ItemCooldowns,
    pub(crate) next_trade_ask: Option<Instant>,
    pub(crate) speed: SpeedHistory,
    pub(crate) base_speed: f32,
    pub(crate) gm_revocations: u64,
    pub(crate) locks: MovementLocks,
    pub(crate) protection: Option<Instant>,
    pub(crate) respawn: Option<respawn::RespawnArrival>,
    pub(crate) placement_reply: Option<PlacementReply>,
    pub(crate) _war_place: Option<Arc<crate::war::Place>>,
}

/// What a placement is, for the castle entry fee and for what waits for its last check (WAR-103,
/// Q-2398, Q-2410). Each caller says which it is.
pub(super) enum ZoneEntry {
    /// A warp: one chosen in a list, an object's, a castle's, or a walked-into warp area (Q-2410).
    /// It pays the fee and is refused `not_enough_money` without it.
    Paid,
    /// Every other move: a return to town, a skill's landing, a script's placement, a replay's
    /// arrival (Q-2410), a character sent home or moved by the war rules, a GM's move (`zone`,
    /// `summon`, `gather`) (Q-2398): no fee, and never refused for it.
    Free,
    /// A respawn in another zone: no fee, and its new hp and mp and its cleared last death are
    /// set only once every check of the change has passed (Q-2394).
    Respawn(Box<respawn::RespawnArrival>),
    /// A duelist sent back to where it fought from (WAR-081): no fee, and its hp and mp are
    /// refilled (a dead one revived) only once every check of the placement has passed (Q-2410).
    DuelReturn,
}

#[derive(Clone)]
pub(crate) enum PlacementReply {
    Warp(cs_proto::WarpResult, Option<u64>),
    Town(cs_proto::TownResult),
}

impl PlacementReply {
    pub(crate) fn message(self) -> ServerMessage {
        match self {
            Self::Warp(result, _) => ServerMessage::WarpResult(result),
            Self::Town(result) => ServerMessage::TownResult(result),
        }
    }
}

#[cfg(feature = "test-hooks")]
pub(crate) enum CombatEvent {
    Set(bool),
    Hit,
}

#[derive(Clone, Copy)]
pub(crate) struct Placement {
    pub(crate) zone: ZoneId,
    pub(crate) position: [f32; 3],
    pub(crate) heading: f32,
    /// The event room of `zone` (ROM-001): `None` is the placing zone's own room when `zone` is its zone, else
    /// room 0; `Some` names one (the room code's own moves, a GM's `goto` to a player in a room).
    pub(crate) room: Option<u16>,
}

impl Placement {
    /// A placement in `zone`'s own room when the placing zone is `zone`, else in its room 0.
    pub(crate) const fn new(zone: ZoneId, position: [f32; 3], heading: f32) -> Self {
        Self {
            zone,
            position,
            heading,
            room: None,
        }
    }
}

/// Where a placement goes: a given point, or a zone's arrival point for the character's nation, as
/// the zone task that places the character finds it (WLD-097's arrival without a point; GM-002
/// `zone`, WAR-080 `gather`, Q-2335).
#[derive(Clone, Copy)]
pub(crate) enum Destination {
    At(Placement),
    Arrival(ZoneId),
}

/// Future status and chat-room systems can set these without altering movement validation.
#[derive(Clone, Copy, Default)]
pub(crate) struct MovementLocks {
    pub(crate) stunned: bool,
    pub(crate) rooted: bool,
    pub(crate) in_room: bool,
}

pub(crate) struct Admission {
    pub(crate) follow_familiar: Option<u64>,
    pub(crate) familiar_loot_filter: Option<cs_proto::FamiliarLootFilter>,
    pub(crate) last_familiar_speech: Option<Instant>,
    pub(crate) character: Character,
    pub(crate) expired: Vec<cs_storage::InventorySlot>,
    pub(crate) quest_updates: Vec<cs_proto::QuestUpdate>,
    pub(crate) previous_inventory: Option<crate::inventory::InventorySummary>,
    /// ISV-041 (Q-2590): carried over a zone change, which sends no places again.
    pub(crate) told_durability: BTreeMap<u64, u32>,
    pub(crate) ended_fortunes: Vec<u16>,
    pub(crate) item_cooldowns: inventory::ItemCooldowns,
    pub(crate) next_trade_ask: Option<Instant>,
    pub(crate) spawn: EntitySpawn,
    pub(crate) stats: SelfStats,
    pub(crate) rule_stats: PlayerRuleStats,
    pub(crate) move_speed_stat: Option<u16>,
    pub(crate) base_speed: f32,
    pub(crate) gm_revocations: u64,
    pub(crate) session: ZoneSession,
    pub(crate) output: SessionOutput,
    pub(crate) combat: watch::Sender<Combat>,
    pub(crate) speed: SpeedHistory,
    pub(crate) locks: MovementLocks,
    pub(crate) slot: Option<Arc<PopulationSlot>>,
    pub(crate) protection: Option<Instant>,
    pub(crate) respawn_protection: Option<Duration>,
}

pub(crate) struct Admitted {
    pub(crate) slot: Arc<PopulationSlot>,
    pub(crate) reports: MoveReports,
}

struct Resident {
    familiar: familiars::Owner,
    wars: Arc<crate::war::Wars>,
    data: Arc<crate::data::ServerData>,
    character: Character,
    skill_timers: skills::persistence::LiveTimers,
    status_effects: skills::statuses::StatusEffects,
    casts: skills::Casts,
    inventory: inventory::ResidentInventory,
    form_choice: Option<item_extras::FormChoice>,
    fortune: Option<item_extras::Fortune>,
    ended_fortunes: Vec<u16>,
    item_gains: Vec<(cs_storage::ItemInstance, &'static str)>,
    dialogue: events::Dialogue,
    browsing: Option<EntityId>,
    stall_items_changed: bool,
    open_loot: BTreeSet<EntityId>,
    rule_stats: PlayerRuleStats,
    spawn: EntitySpawn,
    output: SessionOutput,
    combat: watch::Sender<Combat>,
    targeting: npc::combat::Targeting,
    last_striker: Option<CharId>,
    snapshot: watch::Sender<CharacterState>,
    _slot: Arc<PopulationSlot>,
    /// WLD-098 (Q-2008): when the player's regeneration tick comes with `regen.check = client`.
    regen_clock: npc::combat::PlayerRegen,
    gm_level: GmLevel,
    session: ZoneSession,
    // Current HP, MP and experience come from character.state when an update is sent.
    stats: SelfStats,
    move_speed_stat: Option<u16>,
    base_speed: f32,
    gm_speed: f32,
    invisible: bool,
    frozen: bool,
    warping: bool,
    warp_offer: Option<warp::Offer>,
    /// SKS-024 (Q-1529). Held only by this zone's resident, so a zone change or logout ends it.
    npcless_class_offer: Option<skills::NpclessOffer>,
    protected_until: Option<Instant>,
    movement: Movement,
    locks: MovementLocks,
    /// WLD-010 (Q-1592): the tick the current movement lock (stunned, rooted or in a chat room)
    /// began; inputs applied within `move.speed_grace` of it are checked as any other.
    lock_started: Option<u64>,
    pending_move: Option<EntityMove>,
    last_broadcast: Option<u64>,
    inbox: MoveInbox,
    presence: Option<Residency>,
}

impl Resident {
    fn publish_snapshot(&self) {
        self.session
            .set_party_vitals(crate::world::party::Vitals::new(&self.character, &self.stats));
        self.snapshot.send_replace(self.persistent_state());
    }

    fn persistent_state(&self) -> CharacterState {
        persistent_state(&self.character.state, self.character.class, self.familiar.area)
    }
}

/// engine#216: `character`'s state as a character save writes it (see [`persistent_state`]), for a
/// paid write that stores its money to carry and write first, in the same transaction, so that
/// items or stats edited in memory since the last save are kept with that money.
pub(crate) fn pending_state(
    character: &cs_storage::Character,
    familiar_area: Option<u8>,
) -> Option<Box<CharacterState>> {
    Some(Box::new(persistent_state(
        &character.state,
        character.class,
        familiar_area,
    )))
}

/// The state a character save writes from a resident's `state` in memory: with its class, without
/// the places of its familiar area (stored with the familiar).
pub(crate) fn persistent_state(
    state: &CharacterState,
    class: u16,
    familiar_area: Option<u8>,
) -> CharacterState {
    let mut state = state.clone();
    // CHA-005: the class is saved with the level (a GM `class` or an NPC class change, engine #96).
    state.class = Some(class);
    strip_familiar_places(&mut state, familiar_area);
    state
}

fn strip_familiar_places(state: &mut CharacterState, area: Option<u8>) {
    if let Some(area) = area
        && state.inventory.iter().any(|slot| slot.place.area == area)
    {
        state.inventory = state
            .inventory
            .iter()
            .filter(|slot| slot.place.area != area)
            .cloned()
            .collect();
    }
}

/// NQS-061 step 5 (Q-1441): what the party module, and a duel or clan battle that only moves (Q-2490),
/// needs of a character from its zone.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PartyCandidate {
    pub(crate) alive: bool,
    /// A trade open, a stall that is not none or a browse session.
    pub(crate) busy: bool,
    /// A trade open or a stall that is not none (WAR-081, WAR-082, Q-2490).
    pub(crate) trade_or_stall: bool,
}

enum Command {
    ReportFlag(CharId, bool, oneshot::Sender<bool>),
    ArenaWindow(CharId, EntityId, oneshot::Sender<bool>),
    PrepareArenaInventory(
        CharId,
        inventory::arena::Edit,
        oneshot::Sender<crate::inventory::ItemOutcome<inventory::arena::Prepared>>,
    ),
    FinishArenaInventory(CharId, Option<inventory::arena::Prepared>, oneshot::Sender<()>),
    ArenaStanding(CharId, oneshot::Sender<()>),
    FinishDuel(CharId, Placement, oneshot::Sender<bool>),
    WarFlagClosed(u32, oneshot::Sender<()>),
    CastleNpc(
        CharId,
        castle_npcs::Request,
        oneshot::Sender<castle_npcs::Response>,
    ),
    WarReward(
        Box<(cs_storage::WarCommit, cs_storage::WarReward)>,
        oneshot::Sender<Result<(), crate::war::Error>>,
    ),
    WarAdjust(
        CharId,
        Option<u16>,
        Vec<crate::war::Adjustment>,
        oneshot::Sender<Result<(), ZoneError>>,
    ),
    TownReturn(ZoneSession, u16, oneshot::Sender<()>),
    Recommend(CharId, EntityId),
    PartyRuleView(CharId, oneshot::Sender<Option<cs_script::Value>>),
    PartyCandidate(CharId, oneshot::Sender<Option<PartyCandidate>>),
    PartyStateBits(Vec<CharId>, oneshot::Sender<Vec<(CharId, u32)>>),
    PartyLevelAward(
        Box<(party_award::AwardCall, BTreeMap<CharId, u32>)>,
        oneshot::Sender<()>,
    ),
    /// NQS-071, WAR-042: award rows are held for a resident's world session.
    HeldAwards(CharId),
    RefreshRules(Option<CharId>, oneshot::Sender<()>),
    SiegeStandings(u16, bool, oneshot::Sender<()>),
    InventoryRequest(CharId),
    RulerRequest(
        CharId,
        Box<inventory::rulers::Request>,
        oneshot::Sender<ServerMessage>,
    ),
    RulerStanding(CharId),
    SaleBoardRequest(CharId, crate::world::board::Request, inventory::board::Reply),
    RemoteTrade(inventory::trade::remote::Command),
    StallRequest(CharId, stalls::Request, oneshot::Sender<()>),
    /// WLD-098 (Q-2171): a client message, counted after the commands queued before it.
    ClientMessage(Arc<AtomicU64>),
    StallAdvert(CharId, Option<cs_proto::ChatReceive>, oneshot::Sender<bool>),
    ProfileReload {
        stall_enabled: bool,
        mall_enabled: bool,
        done: oneshot::Sender<()>,
    },
    Stalls(oneshot::Sender<Vec<String>>),
    CloseStall(CharId, oneshot::Sender<bool>),
    ClanRequest(CharId, crate::clans::Request),
    ClanCounterReserve(
        CharId,
        oneshot::Sender<Result<(cs_storage::CharacterState, cs_script::Value), cs_proto::SocialCode>>,
    ),
    ClanCounterFinish(
        CharId,
        Option<cs_storage::clans::CounterChange>,
        oneshot::Sender<()>,
    ),
    SocialRequest(CharId, social::Request),
    NameChange(CharId, cs_proto::NameChange),
    FlushClanTags(oneshot::Sender<()>),
    GmCloseRoom(CharId, u8, oneshot::Sender<Result<(), ZoneError>>),
    GmRename(
        CharId,
        CharId,
        u8,
        String,
        oneshot::Sender<Result<String, cs_proto::SocialCode>>,
    ),
    NpcWindowRequest(CharId, inventory::WindowRequest),
    MallRequest(CharId, mall::Request, oneshot::Sender<()>),
    MallGive(CharId, u32, String, oneshot::Sender<Result<(), ZoneError>>),
    QuestRequest(CharId, cs_proto::QuestRequest),
    QuestKills(CharId),
    SaveBind(
        CharId,
        u16,
        oneshot::Sender<Result<cs_storage::world::SavedBind, ZoneError>>,
    ),
    RunWorldEvent(u32, events::EventReply),
    RunCharacterEvent(CharId, u32, events::EventReply),
    GmVariable(
        cs_storage::world::VariableScope,
        String,
        Option<i64>,
        oneshot::Sender<Result<Option<i64>, String>>,
    ),
    PointAndClassRequest(CharId, skills::PointAndClassRequest),
    Ground(CharId, ground::Request),
    ItemRequest(CharId, inventory::Request, oneshot::Sender<()>),
    ItemExtras(CharId, item_extras::Request, oneshot::Sender<()>),
    Seal(CharId, inventory::seals::Request, oneshot::Sender<()>),
    SealLocations(Arc<BTreeSet<u64>>, oneshot::Sender<BTreeMap<u64, String>>),
    ServiceRequest(CharId, inventory::service::Request, oneshot::Sender<()>),
    #[cfg(feature = "test-hooks")]
    OpenService(
        CharId,
        EntityId,
        u16,
        bool,
        oneshot::Sender<crate::inventory::ItemOutcome<()>>,
    ),
    TransferRequest(CharId, inventory::TransferRequest, oneshot::Sender<()>),
    OpenStorage(CharId, EntityId),
    #[cfg(feature = "test-hooks")]
    TestItemTransfers(CharId, Option<bool>, oneshot::Sender<Option<(bool, bool)>>),
    #[cfg(feature = "test-hooks")]
    ItemStorage(
        CharId,
        inventory::StorageSession,
        oneshot::Sender<crate::inventory::ItemOutcome<()>>,
    ),
    HasItems(CharId, u32, u32, oneshot::Sender<bool>),
    ItemTransfer(
        Box<cs_storage::ItemTransfer>,
        oneshot::Sender<crate::inventory::ItemOutcome<()>>,
    ),
    InventoryEdit(
        CharId,
        inventory::Edit,
        Option<u16>,
        oneshot::Sender<crate::inventory::ItemOutcome<()>>,
    ),
    Enter(Box<Admission>, oneshot::Sender<Result<Admitted, ZoneError>>),
    Remove(CharId, oneshot::Sender<Result<(), ZoneError>>),
    Freeze(CharId, oneshot::Sender<()>),
    Posture(CharId, bool),
    /// ARCH-082 (Q-2329): the session's ordered request before this one has been handled; the
    /// move reports it sent after that request may now be applied.
    Fence(CharId, u64),
    Emote(CharId, Emote),
    Place(CharId, Placement, oneshot::Sender<Result<(), ZoneError>>),
    /// Q-2335: place a resident at a zone's arrival point for its nation.
    PlaceArrival(CharId, ZoneId, oneshot::Sender<Result<(), ZoneError>>),
    /// A committed run's `take_item` or `teleport` for a member resident here (Q-2193).
    ScriptMember(CharId, Box<events::members::MemberAction>),
    WarSpawns(u16, bool, oneshot::Sender<Result<(), ZoneError>>),
    PrepareWaveSpawn(
        u32,
        u16,
        oneshot::Sender<Result<std::ops::Range<EntityId>, ZoneError>>,
    ),
    SpawnWave(
        u16,
        crate::war::Wave,
        std::ops::Range<EntityId>,
        oneshot::Sender<Result<(), ZoneError>>,
    ),
    FinishWaveRemoval(EntityId, oneshot::Sender<()>),
    DespawnWaves(u16, oneshot::Sender<()>),
    Speed(CharId, f32, oneshot::Sender<Result<(), ZoneError>>),
    GmSpeed(CharId, f32, oneshot::Sender<Result<(), ZoneError>>),
    Invisible(CharId, bool, oneshot::Sender<Result<(), ZoneError>>),
    SpendMp(CharId, u8, oneshot::Sender<Result<bool, ZoneError>>),
    Locks(CharId, MovementLocks, oneshot::Sender<Result<(), ZoneError>>),
    GmLevel(CharId, GmLevel, oneshot::Sender<Result<(), ZoneError>>),
    Entity(CharId, oneshot::Sender<Result<EntityId, ZoneError>>),
    Interest(CharId, oneshot::Sender<Result<Vec<InterestEntity>, ZoneError>>),
    Broadcast(Box<ServerMessage>),
    Gate(u32, bool),
    CombatRequest(CharId, CombatRequest),
    SkillRequest(CharId, skills::Request),
    CompanionRequest(CharId, familiars::Request),
    GmFamiliars(
        CharId,
        GmLevel,
        familiars::Gm,
        oneshot::Sender<Result<Vec<String>, ZoneError>>,
    ),
    SpawnCopies(
        CharId,
        u32,
        u16,
        oneshot::Sender<Result<Vec<EntityId>, ZoneError>>,
    ),
    GmQuests(
        CharId,
        GmLevel,
        GmQuests,
        oneshot::Sender<Result<Vec<String>, ZoneError>>,
    ),
    GmKill(CharId, Option<CharId>, oneshot::Sender<Result<(), ZoneError>>),
    /// GM-002 `hold` / `unhold` (Q-1779): the caller and whether to hold; answers the NPC's name.
    GmHold(CharId, bool, oneshot::Sender<Result<String, ZoneError>>),
    /// GM-002 `weaken` (Q-1791): the caller and the damage percent; answers the NPC's name.
    GmWeaken(CharId, u16, oneshot::Sender<Result<String, ZoneError>>),
    GmVitals(CharId, GmLevel, GmVitals, oneshot::Sender<Result<(), ZoneError>>),
    GmStatReset(CharId, GmLevel, oneshot::Sender<Result<u32, ZoneError>>),
    GmSkills(CharId, GmLevel, GmSkills, oneshot::Sender<Result<(), ZoneError>>),
    GmItems(
        CharId,
        GmLevel,
        GmItems,
        oneshot::Sender<Result<Vec<String>, ZoneError>>,
    ),
    #[cfg(feature = "test-hooks")]
    Combat(CharId, CombatEvent, oneshot::Sender<bool>),
    #[cfg(feature = "test-hooks")]
    TestCombat(CombatTestCommand, oneshot::Sender<Option<CombatTestReply>>),
    #[cfg(feature = "test-hooks")]
    ReplaySpawn(replay::Spawn, oneshot::Sender<Result<EntityId, ZoneError>>),
    #[cfg(feature = "test-hooks")]
    ReplayAdopt(
        u32,
        Option<u8>,
        oneshot::Sender<Result<replay::Adopted, ZoneError>>,
    ),
    #[cfg(feature = "test-hooks")]
    ReplayCharacter(
        CharId,
        replay::CharacterAction,
        oneshot::Sender<Result<(), ZoneError>>,
    ),
    #[cfg(feature = "test-hooks")]
    ReplayNpc(
        EntityId,
        replay::NpcAction,
        oneshot::Sender<Result<(), ZoneError>>,
    ),
    #[cfg(feature = "test-hooks")]
    ReplayState(
        replay_state::StateAction,
        oneshot::Sender<Result<bool, ZoneError>>,
    ),
    #[cfg(feature = "test-hooks")]
    Panic,
    /// ROM-003: an event room closes; its task ends, and its NPCs, ground items, doors and timers with it.
    Stop,
    /// ROM-005, ROM-014: moves a resident into a ready room with its return place.
    EnterRoom(CharId, RoomEntry, oneshot::Sender<Result<(), ZoneError>>),
    /// ROM-003: how many players are in the zone now.
    Residents(oneshot::Sender<usize>),
    /// ROM-031: pays one player's reward at the room's result.
    RoomReward(Box<RoomGrant>, oneshot::Sender<Result<bool, crate::war::Error>>),
    /// ROM-031: plans a stored character's reward for a payment from storage.
    PlanStoredRoomReward(
        Box<(RoomGrant, cs_storage::Character)>,
        oneshot::Sender<cs_storage::Character>,
    ),
    /// ROM-032: the room's dead come alive with full hp before the move out.
    ReviveRoomDead(oneshot::Sender<()>),
}

/// ARCH-082 (Q-2329): whether a client message is a request whose check or effect depends on
/// the character's position or movement, so that it takes effect after the move reports sent
/// before it: `Posture` (refused while moving), `SkillCast` (range, `cancel_on_move`, SKS-035),
/// `Target`, `AttackStart` and `AttackStop` (interest, reach, WLD-030, WLD-035; not the
/// read-only `TargetHpRequest`, nor `RespawnRequest` while dead), the ground requests (drop place and
/// open range), the stall requests (spacing and the stall's anchor, MCS-005), the NPC window,
/// service, transfer, quest and companion requests and `RoomEnter` (their ranges). The session
/// follows each such request with a fence ([`MoveReports::fence`]).
pub(crate) fn moves_first(message: &ClientMessage) -> bool {
    matches!(
        message,
        ClientMessage::Posture(_)
            | ClientMessage::SkillCast(_)
            | ClientMessage::ItemDrop(_)
            | ClientMessage::LootOpen(_)
            | ClientMessage::LootTake(_)
            | ClientMessage::ServiceRequest(_)
            | ClientMessage::QuestRequest(_)
            | ClientMessage::RoomEnter(_)
    ) || CombatRequest::from_client(message)
        .is_some_and(|request| !matches!(request, CombatRequest::Respawn | CombatRequest::QueryTargetHp(_)))
        || stalls::Request::from_client(message).is_some()
        || inventory::WindowRequest::from_client(message).is_some()
        || inventory::TransferRequest::from_client(message).is_some()
        || familiars::Request::from_client(message).is_some()
}

impl Command {
    /// The character whose waiting move reports this command applies first: the zone's side
    /// of [`moves_first`] (ARCH-082, Q-2329).
    fn moves_first(&self) -> Option<CharId> {
        match self {
            Command::CombatRequest(_, CombatRequest::Respawn | CombatRequest::QueryTargetHp(_)) => None,
            Command::Posture(character, _)
            | Command::CombatRequest(character, _)
            | Command::Ground(character, _)
            | Command::StallRequest(character, _, _)
            | Command::NpcWindowRequest(character, _)
            | Command::ServiceRequest(character, _, _)
            | Command::TransferRequest(character, _, _)
            | Command::QuestRequest(character, _)
            | Command::CompanionRequest(character, _)
            | Command::SocialRequest(character, social::Request::Room(social::rooms::Request::Enter(_)))
            | Command::SkillRequest(character, skills::Request::Cast(_)) => Some(*character),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ZoneHandle {
    rules: Arc<Rules>,
    commands: mpsc::Sender<Command>,
    time_update: Arc<Notify>,
    /// ROM-001: the event rooms of this zone show room 0's time and weather; room 0's refresh wakes them too.
    room_time_updates: Arc<std::sync::Mutex<Vec<std::sync::Weak<Notify>>>>,
    health: watch::Receiver<bool>,
    clock: Arc<TickClock>,
}

pub(crate) struct ZoneSnapshot {
    pub(crate) available: bool,
    pub(crate) characters: Option<u32>,
    pub(crate) tick_times: Option<(Duration, Duration)>,
    pub(crate) queue_depth: Option<usize>,
    pub(crate) dropped_inputs: u64,
    pub(crate) input_overflow: u64,
}

impl ZoneHandle {
    pub(crate) async fn town_return(&self, session: ZoneSession, seq: u16) -> bool {
        self.request(|done| Command::TownReturn(session, seq, done))
            .await
            .is_ok()
    }

    pub(crate) async fn recommend(&self, character: CharId, target: EntityId) -> bool {
        self.commands
            .send(Command::Recommend(character, target))
            .await
            .is_ok()
    }

    pub(crate) fn available(&self) -> bool {
        *self.health.borrow() && !self.commands.is_closed()
    }

    /// Reads the last tick's resident count, published tick times (mean, worst), current command
    /// queue depth, and cumulative input counters without sending an actor command. Only the
    /// periodic status line resets the published tick window. Tick writers never wait on readers.
    pub(crate) fn status_snapshot(&self, reset_tick_window: bool) -> ZoneSnapshot {
        let available = self.available();
        ZoneSnapshot {
            available,
            characters: available.then(|| self.clock.characters.load(Ordering::Relaxed)),
            tick_times: self.clock.status_tick_times(reset_tick_window),
            queue_depth: available.then(|| self.commands.max_capacity() - self.commands.capacity()),
            dropped_inputs: self.clock.dropped_inputs.load(Ordering::Relaxed),
            input_overflow: self.clock.input_overflow.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn health(&self) -> watch::Receiver<bool> {
        self.health.clone()
    }

    async fn request<T>(&self, command: impl FnOnce(oneshot::Sender<T>) -> Command) -> Result<T, ZoneError> {
        let (send, receive) = oneshot::channel();
        self.commands
            .send(command(send))
            .await
            .map_err(|_| ZoneError::Closed)?;
        receive.await.map_err(|_| ZoneError::Closed)
    }

    pub(crate) async fn party_rule_view(&self, character: CharId) -> Option<cs_script::Value> {
        self.request(|reply| Command::PartyRuleView(character, reply))
            .await
            .ok()
            .flatten()
    }

    /// NQS-061 step 5 (Q-1441): whether the character is alive and whether it is busy.
    pub(crate) async fn party_candidate(&self, character: CharId) -> Option<PartyCandidate> {
        self.request(|reply| Command::PartyCandidate(character, reply))
            .await
            .ok()
            .flatten()
    }

    pub(crate) async fn refresh_rules(&self, player: Option<CharId>) {
        let _ = self.request(|reply| Command::RefreshRules(player, reply)).await;
    }

    pub(crate) async fn enter(&self, admission: Admission) -> Result<Admitted, ZoneError> {
        self.request(|reply| Command::Enter(Box::new(admission), reply))
            .await?
    }

    pub(crate) async fn remove(&self, character: CharId) -> Result<(), ZoneError> {
        self.request(|reply| Command::Remove(character, reply)).await?
    }

    pub(crate) async fn freeze(&self, character: CharId) {
        let _ = self.request(|reply| Command::Freeze(character, reply)).await;
    }

    pub(crate) fn tick(&self) -> u64 {
        self.clock.tick.load(Ordering::Relaxed)
    }

    /// SRV-010A: queues a player's request, waiting for room while the zone is behind rather
    /// than refusing it, so that lag alone never ends a session. The queue stays bounded: each
    /// session waits with at most one command, and its reader stops taking the client's frames
    /// meanwhile. False once the zone has stopped or become unavailable.
    async fn queue(&self, command: Command) -> bool {
        let mut health = self.health.clone();
        tokio::select! {
            biased;
            sent = self.commands.send(command) => sent.is_ok(),
            _ = health.wait_for(|available| !*available) => false,
        }
    }

    pub(crate) async fn posture(&self, character: CharId, sitting: bool) -> bool {
        self.queue(Command::Posture(character, sitting)).await
    }

    /// ARCH-082 (Q-2329): passed after an ordered request ([`moves_first`]) with the fence
    /// [`MoveReports::fence`] returned.
    pub(crate) async fn fence(&self, character: CharId, fence: u64) -> bool {
        self.queue(Command::Fence(character, fence)).await
    }

    pub(crate) async fn emote(&self, character: CharId, emote: Emote) -> bool {
        self.queue(Command::Emote(character, emote)).await
    }

    fn deliver_quest_kills(&self, character: CharId) {
        if let Err(mpsc::error::TrySendError::Full(command)) =
            self.commands.try_send(Command::QuestKills(character))
        {
            let commands = self.commands.clone();
            tokio::spawn(async move {
                let _ = commands.send(command).await;
            });
        }
    }

    /// NQS-022 (Q-2193): a run's work for `character`, a member resident in this zone; sent
    /// without waiting, so that zones sending to each other never wait on each other.
    pub(super) fn script_member(&self, character: CharId, action: events::members::MemberAction) {
        if let Err(mpsc::error::TrySendError::Full(command)) = self
            .commands
            .try_send(Command::ScriptMember(character, Box::new(action)))
        {
            let commands = self.commands.clone();
            tokio::spawn(async move {
                let _ = commands.send(command).await;
            });
        }
    }

    pub(crate) async fn quest_request(&self, character: CharId, request: cs_proto::QuestRequest) -> bool {
        self.queue(Command::QuestRequest(character, request)).await
    }

    pub(crate) async fn gm_save_bind(
        &self,
        character: CharId,
        id: u16,
    ) -> Result<cs_storage::world::SavedBind, ZoneError> {
        self.request(|reply| Command::SaveBind(character, id, reply))
            .await?
    }

    pub(crate) async fn run_event_set(
        &self,
        character: Option<CharId>,
        event: u32,
    ) -> Result<&'static str, &'static str> {
        self.request(|reply| match character {
            Some(character) => Command::RunCharacterEvent(character, event, reply),
            None => Command::RunWorldEvent(event, reply),
        })
        .await
        .map_err(|_| "event zone is unavailable")?
    }

    pub(crate) async fn gm_variable(
        &self,
        scope: cs_storage::world::VariableScope,
        key: String,
        value: Option<i64>,
    ) -> Result<Option<i64>, String> {
        self.request(|reply| Command::GmVariable(scope, key, value, reply))
            .await
            .map_err(|error| error.to_string())?
    }

    pub(crate) async fn clan_request(&self, character: CharId, request: crate::clans::Request) -> bool {
        self.queue(Command::ClanRequest(character, request)).await
    }

    pub(super) async fn flush_clan_tags(&self) {
        let _ = self.request(Command::FlushClanTags).await;
    }

    pub(crate) async fn name_change(&self, id: CharId, request: cs_proto::NameChange) -> bool {
        self.queue(Command::NameChange(id, request)).await
    }

    pub(crate) async fn gm_close_room(&self, owner: CharId, level: u8) -> Result<(), ZoneError> {
        self.request(|reply| Command::GmCloseRoom(owner, level, reply))
            .await?
    }

    pub(crate) async fn gm_rename(
        &self,
        actor: CharId,
        target: CharId,
        level: u8,
        name: String,
    ) -> Result<String, cs_proto::SocialCode> {
        self.request(|reply| Command::GmRename(actor, target, level, name, reply))
            .await
            .map_err(|_| cs_proto::SocialCode::Other)?
    }

    pub(crate) async fn social_request(&self, id: CharId, request: social::Request) -> bool {
        self.queue(Command::SocialRequest(id, request)).await
    }

    /// Returns once the request has been answered (MSG-082), or false when the zone is gone.
    pub(crate) async fn mall_request(&self, character: CharId, request: mall::Request) -> bool {
        self.request(|done| Command::MallRequest(character, request, done))
            .await
            .is_ok()
    }

    pub(crate) async fn mall_give(&self, character: CharId, offer: u32, by: String) -> Result<(), ZoneError> {
        self.request(|reply| Command::MallGive(character, offer, by, reply))
            .await?
    }

    pub(crate) async fn ruler_request(
        &self,
        id: CharId,
        request: inventory::rulers::Request,
    ) -> Result<ServerMessage, ZoneError> {
        self.request(|reply| Command::RulerRequest(id, Box::new(request), reply))
            .await
    }

    pub(crate) fn refresh_ruler_standing(&self, id: CharId) {
        if let Err(mpsc::error::TrySendError::Full(command)) =
            self.commands.try_send(Command::RulerStanding(id))
        {
            let queue = self.commands.clone();
            tokio::spawn(async move {
                let _ = queue.send(command).await;
            });
        }
    }

    pub(crate) async fn npc_window_request(
        &self,
        character: CharId,
        request: inventory::WindowRequest,
    ) -> bool {
        self.queue(Command::NpcWindowRequest(character, request)).await
    }

    pub(crate) async fn point_and_class_request(
        &self,
        character: CharId,
        request: skills::PointAndClassRequest,
    ) -> bool {
        self.queue(Command::PointAndClassRequest(character, request))
            .await
    }

    pub(crate) async fn combat_request(&self, character: CharId, request: CombatRequest) -> bool {
        self.queue(Command::CombatRequest(character, request)).await
    }

    pub(crate) async fn war_spawns(&self, war: u16, spawn: bool) -> Result<(), ZoneError> {
        self.request(|reply| Command::WarSpawns(war, spawn, reply))
            .await?
    }

    pub(crate) async fn prepare_wave_spawn(
        &self,
        template: u32,
        count: u16,
    ) -> Result<std::ops::Range<EntityId>, ZoneError> {
        self.request(|reply| Command::PrepareWaveSpawn(template, count, reply))
            .await?
    }

    pub(crate) async fn spawn_wave(
        &self,
        war: u16,
        wave: crate::war::Wave,
        ids: std::ops::Range<EntityId>,
    ) -> Result<(), ZoneError> {
        self.request(|reply| Command::SpawnWave(war, wave, ids, reply))
            .await?
    }

    pub(crate) async fn finish_wave_removal(&self, entity: EntityId) -> Result<(), ZoneError> {
        self.request(|reply| Command::FinishWaveRemoval(entity, reply))
            .await
    }

    pub(crate) async fn despawn_waves(&self, war: u16) -> Result<(), ZoneError> {
        self.request(|reply| Command::DespawnWaves(war, reply)).await
    }

    /// Spawn transient copies at the caller's live position (SVD-012).
    pub(crate) async fn spawn_copies(
        &self,
        caller: CharId,
        template: u32,
        count: u16,
    ) -> Result<Vec<EntityId>, ZoneError> {
        self.request(|reply| Command::SpawnCopies(caller, template, count, reply))
            .await?
    }

    pub(crate) async fn gm_quests(
        &self,
        target: CharId,
        caller: GmLevel,
        action: GmQuests,
    ) -> Result<Vec<String>, ZoneError> {
        self.request(|reply| Command::GmQuests(target, caller, action, reply))
            .await?
    }

    pub(crate) async fn gm_kill(&self, caller: CharId, target: Option<CharId>) -> Result<(), ZoneError> {
        self.request(|reply| Command::GmKill(caller, target, reply))
            .await?
    }

    /// GM-002 `hold` / `unhold` (Q-1779) on the caller's selected NPC; the NPC's name.
    pub(crate) async fn gm_hold(&self, caller: CharId, hold: bool) -> Result<String, ZoneError> {
        self.request(|reply| Command::GmHold(caller, hold, reply)).await?
    }

    /// GM-002 `weaken <percent>` (Q-1791) on the caller's selected NPC; the NPC's name.
    pub(crate) async fn gm_weaken(&self, caller: CharId, percent: u16) -> Result<String, ZoneError> {
        self.request(|reply| Command::GmWeaken(caller, percent, reply))
            .await?
    }

    pub(crate) async fn gm_skills(
        &self,
        target: CharId,
        caller_level: GmLevel,
        action: GmSkills,
    ) -> Result<(), ZoneError> {
        self.request(|reply| Command::GmSkills(target, caller_level, action, reply))
            .await?
    }

    pub(crate) async fn gm_vitals(
        &self,
        target: CharId,
        caller_level: GmLevel,
        action: GmVitals,
    ) -> Result<(), ZoneError> {
        self.request(|reply| Command::GmVitals(target, caller_level, action, reply))
            .await?
    }

    /// GM-002 `statreset` (Q-1603): answers after the reset's storage write, with the free points.
    pub(crate) async fn gm_stat_reset(
        &self,
        target: CharId,
        caller_level: GmLevel,
    ) -> Result<u32, ZoneError> {
        self.request(|reply| Command::GmStatReset(target, caller_level, reply))
            .await?
    }

    pub(crate) async fn gm_items(
        &self,
        target: CharId,
        caller_level: GmLevel,
        action: GmItems,
    ) -> Result<Vec<String>, ZoneError> {
        self.request(|reply| Command::GmItems(target, caller_level, action, reply))
            .await?
    }

    /// Place a resident from this zone. Cross-zone placement starts its session's loading handshake.
    #[allow(dead_code, reason = "chat-gm integration API")]
    pub(crate) async fn place(
        &self,
        character: CharId,
        zone: ZoneId,
        position: [f32; 3],
        heading: f32,
    ) -> Result<(), ZoneError> {
        self.request(|reply| {
            Command::Place(
                character,
                Placement {
                    room: None,
                    zone,
                    position,
                    heading,
                },
                reply,
            )
        })
        .await?
    }

    /// ROM-003: tells an event room's task to end.
    pub(crate) async fn stop(&self) -> bool {
        self.commands.send(Command::Stop).await.is_ok()
    }

    /// ROM-031 (Q-2693): queues `grant`'s commit for a player resident in this zone: true when paid now, false when its
    /// run paid it before; busy when the player is not here or is held by another write. The zone does not wait for
    /// the commit; this call does.
    pub(crate) async fn room_reward(&self, grant: RoomGrant) -> Result<bool, crate::war::Error> {
        self.request(|reply| Command::RoomReward(Box::new(grant), reply))
            .await
            .map_err(|_| crate::war::Error::RewardBusy)?
    }

    /// ROM-031: this zone plans a stored character's reward (its rules give the gain and the level rewards).
    pub(crate) async fn plan_stored_room_reward(
        &self,
        grant: RoomGrant,
        character: cs_storage::Character,
    ) -> Result<cs_storage::Character, crate::war::Error> {
        self.request(|reply| Command::PlanStoredRoomReward(Box::new((grant, character)), reply))
            .await
            .map_err(|_| crate::war::Error::RewardBusy)
    }

    /// ROM-032: revives the room's dead with full hp.
    pub(crate) async fn revive_room_dead(&self) {
        let _ = self.request(Command::ReviveRoomDead).await;
    }

    /// ROM-003: the players in the zone now; 0 when it does not answer.
    pub(crate) async fn residents(&self) -> usize {
        self.request(Command::Residents).await.unwrap_or(0)
    }

    /// ROM-005, ROM-014: moves a resident of this zone into a ready event room, storing its return place first.
    pub(crate) async fn enter_room(&self, character: CharId, entry: RoomEntry) -> Result<(), ZoneError> {
        self.request(|reply| Command::EnterRoom(character, entry, reply))
            .await?
    }

    /// [`Self::place`] to a placement that may name an event room (ROM-004A).
    pub(crate) async fn place_in(&self, character: CharId, placement: Placement) -> Result<(), ZoneError> {
        self.request(|reply| Command::Place(character, placement, reply))
            .await?
    }

    /// Place a resident from this zone at `zone`'s arrival point for its nation: the zone's
    /// `respawn_points` row of the nation, else of nation 0, else its start (GM-002 `zone`, WAR-080
    /// `gather`, Q-2335). Another zone is a zone change, as for [`Self::place`].
    pub(crate) async fn place_at_arrival(&self, character: CharId, zone: ZoneId) -> Result<(), ZoneError> {
        self.request(|reply| Command::PlaceArrival(character, zone, reply))
            .await?
    }

    #[allow(dead_code, reason = "chat-gm integration API")]
    pub(crate) async fn set_speed_factor(&self, character: CharId, factor: f32) -> Result<(), ZoneError> {
        self.request(|reply| Command::Speed(character, factor, reply))
            .await?
    }

    pub(crate) async fn set_gm_speed(&self, character: CharId, factor: f32) -> Result<(), ZoneError> {
        self.request(|reply| Command::GmSpeed(character, factor, reply))
            .await?
    }

    pub(crate) async fn set_invisible(&self, character: CharId, invisible: bool) -> Result<(), ZoneError> {
        self.request(|reply| Command::Invisible(character, invisible, reply))
            .await?
    }

    pub(crate) async fn spend_mp(&self, character: CharId, percent: u8) -> Result<bool, ZoneError> {
        self.request(|reply| Command::SpendMp(character, percent, reply))
            .await?
    }

    /// Coalesce clock/weather refreshes without waiting for the zone command mailbox.
    pub(crate) fn refresh_time(&self) {
        self.time_update.notify_one();
        self.room_time_updates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|room| room.upgrade().inspect(|notify| notify.notify_one()).is_some());
    }

    #[allow(dead_code, reason = "chat-gm integration API")]
    pub(crate) async fn set_movement_locks(
        &self,
        character: CharId,
        locks: MovementLocks,
    ) -> Result<(), ZoneError> {
        self.request(|reply| Command::Locks(character, locks, reply))
            .await?
    }

    #[allow(dead_code, reason = "chat-gm integration API")]
    pub(crate) async fn set_gm_level(&self, character: CharId, level: GmLevel) -> Result<(), ZoneError> {
        self.request(|reply| Command::GmLevel(character, level, reply))
            .await?
    }

    #[allow(dead_code, reason = "commit API for trade and storage request handlers")]
    pub(crate) async fn commit_item_transfer(
        &self,
        plan: cs_storage::ItemTransfer,
    ) -> crate::inventory::ItemOutcome<()> {
        self.request(|reply| Command::ItemTransfer(Box::new(plan), reply))
            .await
            .unwrap_or(Err(crate::inventory::ItemError::Other))
    }

    pub(crate) async fn arena_window(&self, character: CharId, npc: EntityId) -> bool {
        self.request(|reply| Command::ArenaWindow(character, npc, reply))
            .await
            .unwrap_or(false)
    }

    pub(crate) async fn ground_request(&self, id: CharId, request: GroundRequest) -> bool {
        self.queue(Command::Ground(id, request)).await
    }

    pub(crate) async fn request_inventory(&self, id: CharId) -> bool {
        self.queue(Command::InventoryRequest(id)).await
    }

    pub(crate) async fn seal_locations(
        &self,
        serials: Arc<BTreeSet<u64>>,
    ) -> Result<BTreeMap<u64, String>, ZoneError> {
        self.request(|reply| Command::SealLocations(serials, reply)).await
    }

    pub(crate) async fn seal_request(&self, id: CharId, request: inventory::seals::Request) -> bool {
        self.request(|done| Command::Seal(id, request, done))
            .await
            .is_ok()
    }

    pub(crate) async fn item_extra_request(&self, id: CharId, request: item_extras::Request) -> bool {
        self.request(|done| Command::ItemExtras(id, request, done))
            .await
            .is_ok()
    }

    pub(crate) async fn item_request(&self, id: CharId, request: inventory::Request) -> bool {
        self.request(|done| Command::ItemRequest(id, request, done))
            .await
            .is_ok()
    }

    pub(crate) async fn gm_familiars(
        &self,
        owner: CharId,
        level: GmLevel,
        action: familiars::Gm,
    ) -> Result<Vec<String>, ZoneError> {
        self.request(|reply| Command::GmFamiliars(owner, level, action, reply))
            .await?
    }

    pub(crate) async fn companion_request(&self, character: CharId, request: familiars::Request) -> bool {
        self.queue(Command::CompanionRequest(character, request)).await
    }

    /// WLD-098 (Q-2171): counts a client message once the zone has handled the commands sent
    /// before it.
    pub(crate) fn client_message(&self, session: &ZoneSession) -> bool {
        self.commands
            .try_send(Command::ClientMessage(session.message_counter()))
            .is_ok()
    }

    pub(crate) async fn skill_request(&self, character: CharId, request: skills::Request) -> bool {
        self.queue(Command::SkillRequest(character, request)).await
    }

    #[cfg(feature = "test-hooks")]
    pub(crate) async fn open_service(
        &self,
        character: CharId,
        npc: EntityId,
        service: u16,
        check_range: bool,
    ) -> crate::inventory::ItemOutcome<()> {
        self.request(|reply| Command::OpenService(character, npc, service, check_range, reply))
            .await
            .unwrap_or(Err(crate::inventory::ItemError::Other))
    }

    pub(crate) async fn service_request(&self, character: CharId, input: cs_proto::ServiceRequest) -> bool {
        self.request(|done| Command::ServiceRequest(character, input.into(), done))
            .await
            .is_ok()
    }

    async fn sale_board_request(
        &self,
        id: CharId,
        request: crate::world::board::Request,
    ) -> Result<inventory::board::Routed, ZoneError> {
        self.request(|reply| Command::SaleBoardRequest(id, request, reply))
            .await
    }

    pub(crate) async fn transfer_request(&self, id: CharId, request: inventory::TransferRequest) -> bool {
        self.request(|done| Command::TransferRequest(id, request, done))
            .await
            .is_ok()
    }

    #[allow(dead_code, reason = "entry point for NPC menu dispatch")]
    pub(crate) fn open_storage(&self, character: CharId, npc: EntityId) -> bool {
        self.commands
            .try_send(Command::OpenStorage(character, npc))
            .is_ok()
    }

    #[cfg(feature = "test-hooks")]
    pub(crate) async fn test_item_transfers(
        &self,
        character: CharId,
        hold_replies: Option<bool>,
    ) -> Option<(bool, bool)> {
        self.request(|reply| Command::TestItemTransfers(character, hold_replies, reply))
            .await
            .ok()
            .flatten()
    }

    #[cfg(feature = "test-hooks")]
    pub(crate) async fn install_item_storage(
        &self,
        id: CharId,
        session: inventory::StorageSession,
    ) -> crate::inventory::ItemOutcome<()> {
        self.request(|reply| Command::ItemStorage(id, session, reply))
            .await
            .unwrap_or(Err(crate::inventory::ItemError::Other))
    }

    /// Event-host query for ISV-036.
    #[allow(dead_code, reason = "event host entry point")]
    pub(crate) async fn has_items(&self, id: CharId, item: u32, count: u32) -> bool {
        self.request(|reply| Command::HasItems(id, item, count, reply))
            .await
            .unwrap_or(false)
    }

    /// ISV-036 native entry point for rule and event actions.
    #[allow(dead_code, reason = "rule and event host entry point")]
    pub(crate) async fn give_items(
        &self,
        id: CharId,
        item: u32,
        count: u32,
        state: Option<u8>,
        check_capacity: bool,
    ) -> crate::inventory::ItemOutcome<()> {
        self.edit_inventory(
            id,
            inventory::Edit::Put {
                item,
                count,
                check_capacity,
                state: state.unwrap_or_default(),
            },
            None,
        )
        .await
    }

    /// ISV-034 consumption for accepted skills and ISV-036 script takes.
    #[allow(dead_code, reason = "rule, event and skill host entry point")]
    pub(crate) async fn take_item_number(
        &self,
        id: CharId,
        item: u32,
        count: u32,
        source: inventory::ConsumeSource,
    ) -> crate::inventory::ItemOutcome<()> {
        self.edit_inventory(
            id,
            inventory::Edit::TakeNumber {
                item,
                count,
                source,
                from: None,
            },
            None,
        )
        .await
    }

    #[allow(dead_code, reason = "internal item mutation API for the request handlers")]
    pub(crate) async fn edit_inventory(
        &self,
        id: CharId,
        edit: inventory::Edit,
        seq: Option<u16>,
    ) -> crate::inventory::ItemOutcome<()> {
        self.request(|reply| Command::InventoryEdit(id, edit, seq, reply))
            .await
            .unwrap_or(Err(crate::inventory::ItemError::Other))
    }

    #[allow(dead_code, reason = "chat-gm integration API")]
    pub(crate) async fn entity_id(&self, character: CharId) -> Result<EntityId, ZoneError> {
        self.request(|reply| Command::Entity(character, reply)).await?
    }

    #[allow(dead_code, reason = "chat-gm integration API")]
    pub(crate) async fn entities_in_interest(
        &self,
        character: CharId,
    ) -> Result<Vec<InterestEntity>, ZoneError> {
        self.request(|reply| Command::Interest(character, reply)).await?
    }

    #[allow(dead_code, reason = "chat-gm integration API")]
    pub(crate) async fn broadcast(&self, message: ServerMessage) -> Result<(), ZoneError> {
        self.commands
            .send(Command::Broadcast(Box::new(message)))
            .await
            .map_err(|_| ZoneError::Closed)
    }

    #[allow(dead_code, reason = "war gate integration API")]
    pub(crate) async fn set_gate_closed(&self, gate: u32, closed: bool) -> Result<(), ZoneError> {
        self.commands
            .send(Command::Gate(gate, closed))
            .await
            .map_err(|_| ZoneError::Closed)
    }

    #[cfg(feature = "test-hooks")]
    pub(crate) async fn combat(&self, character: CharId, event: CombatEvent) -> bool {
        self.request(|reply| Command::Combat(character, event, reply))
            .await
            .unwrap_or(false)
    }

    #[cfg(feature = "test-hooks")]
    pub(crate) async fn test_combat(&self, command: CombatTestCommand) -> Option<CombatTestReply> {
        self.request(|reply| Command::TestCombat(command, reply))
            .await
            .ok()
            .flatten()
    }

    #[cfg(feature = "test-hooks")]
    pub(crate) async fn panic_for_test(&self) -> bool {
        if self.commands.send(Command::Panic).await.is_err() {
            return false;
        }
        let mut health = self.health();
        health.wait_for(|available| !*available).await.is_ok()
    }
}

/// A neighbour snapshot for range filtering, for example the additional distance check for say.
#[allow(dead_code, reason = "chat-gm integration API")]
pub(crate) struct InterestEntity {
    pub(crate) char_id: CharId,
    pub(crate) entity: EntityId,
    pub(crate) position: [f32; 3],
    pub(crate) output: ZoneOutput,
    pub(crate) gm_level: GmLevel,
}

struct ZoneWorker {
    world: WorldId,
    key: ZoneKey,
    health: watch::Sender<bool>,
    /// An event room's world, told when its task ends (ROM-003, ROM-006); none for an ordinary zone.
    room_host: Option<Arc<Simulation>>,
}

/// A request to start an event room's zone task (ROM-003), sent by the room registry to the supervisor, which
/// owns every zone task. The task builds the zone itself and tells the registry once it is ready.
pub(crate) struct StartRoom {
    pub(crate) world: WorldId,
    pub(crate) key: ZoneKey,
    pub(crate) map: Arc<ZoneMap>,
    pub(crate) population: Arc<Population>,
    pub(crate) time: Arc<WorldClock>,
    pub(crate) simulation: Arc<Simulation>,
    pub(crate) maps: Arc<ZoneMaps>,
}

/// Watches zone tasks separately from connections so an actor failure can be
/// reported to resident sessions while their cached save state is still available.
pub(crate) struct ZoneSupervisor {
    tasks: JoinSet<()>,
    workers: HashMap<Id, ZoneWorker>,
    audit: (mpsc::Sender<MovementAudit>, mpsc::Receiver<MovementAudit>),
    rooms: (
        mpsc::UnboundedSender<StartRoom>,
        mpsc::UnboundedReceiver<StartRoom>,
    ),
}

impl Default for ZoneSupervisor {
    fn default() -> Self {
        Self {
            tasks: JoinSet::new(),
            workers: HashMap::new(),
            audit: mpsc::channel(1024),
            rooms: mpsc::unbounded_channel(),
        }
    }
}

struct MovementAudit {
    id: CharId,
    world: WorldId,
    zone: ZoneId,
    tick: u64,
    seq: u16,
    claimed_tick: u32,
    suspect: bool,
}

impl MovementAudit {
    fn log(self) {
        let Self {
            id,
            world,
            zone,
            tick,
            seq,
            claimed_tick,
            suspect,
        } = self;
        debug!(character = %id, world, zone, tick, seq, claimed_tick, "corrected move");
        if suspect {
            warn!(character = %id, world, zone, "suspected speed hacking");
        }
    }
}

/// #255: the `tracing` target of a zone's deterministic trace at debug level, for comparing two runs that should
/// repeat line for line (a capture replay's server on its virtual clock, REF-030 Q-2023): one line per tick with its
/// time on the zone clock, the zone's random sources and digests of its NPCs and players, and one line per command
/// with its arrival on the zone clock. Off unless a log filter enables the target; no wall-clock value is logged.
pub(crate) const REPLAY_TRACE: &str = "cs_server::zone::replay_trace";

/// The starting value of [`trace_mix`]'s digests (FNV-1a's offset basis).
const TRACE_SEED: u64 = 0xcbf2_9ce4_8422_2325;

/// Folds `word` into the digest `hash`, FNV-1a style, a byte at a time.
fn trace_mix(hash: u64, word: u64) -> u64 {
    word.to_le_bytes().into_iter().fold(hash, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

impl ZoneSupervisor {
    /// Starts the ordinary copy (room 0) of a zone, at world start.
    pub(crate) fn start(
        &mut self,
        world: WorldId,
        map: Arc<ZoneMap>,
        population: Arc<Population>,
        time: Arc<WorldClock>,
        simulation: Arc<Simulation>,
        maps: Arc<ZoneMaps>,
    ) -> Result<ZoneHandle, ZoneError> {
        let (commands, receive) = mpsc::channel(COMMAND_CAPACITY);
        let (health, status) = watch::channel(true);
        let key = ZoneKey::base(map.server.id);
        let (mut zone, handle) = Zone::build(
            ZoneParts {
                world,
                room: 0,
                map,
                population,
                time,
                simulation: simulation.clone(),
                maps,
            },
            self.audit.0.clone(),
            commands,
            status,
        )?;
        zone.spawn_initial_npcs()?;
        // A zone's panic ends that zone only (ARCH-121), handled (ENG-049): `observe_exit` reports it.
        let task = self.tasks.spawn(crate::panics::handled(
            zone.run(receive).with_current_subscriber(),
        ));
        self.workers.insert(
            task.id(),
            ZoneWorker {
                world,
                key,
                health,
                room_host: None,
            },
        );
        simulation.register(world, key, handle.clone());
        Ok(handle)
    }

    /// Where the room registry sends [`StartRoom`] requests (ROM-003).
    pub(crate) fn room_starter(&self) -> mpsc::UnboundedSender<StartRoom> {
        self.rooms.0.clone()
    }

    /// Starts an event room's zone task (ROM-001, ROM-003). The zone is built, its script host loaded and its
    /// spawns created on the room's own task, so that opening holds up no other zone (ARCH-081); the registry
    /// hears once it is ready, or that it failed (ROM-006).
    fn start_room(&mut self, request: StartRoom) {
        let StartRoom {
            world,
            key,
            map,
            population,
            time,
            simulation,
            maps,
        } = request;
        let (commands, receive) = mpsc::channel(COMMAND_CAPACITY);
        let (health, status) = watch::channel(true);
        let audit = self.audit.0.clone();
        let host = simulation.clone();
        let task = self.tasks.spawn(crate::panics::handled(
            async move {
                let built = Zone::build(
                    ZoneParts {
                        world,
                        room: key.room,
                        map,
                        population,
                        time,
                        simulation: host.clone(),
                        maps,
                    },
                    audit,
                    commands,
                    status,
                )
                .and_then(|(mut zone, handle)| {
                    zone.spawn_initial_npcs()?;
                    Ok((zone, handle))
                });
                match built {
                    Ok((zone, handle)) => {
                        if host.room_ready(world, key, handle) {
                            zone.run(receive).await;
                        }
                    }
                    Err(error) => {
                        error!(world, zone = key.zone, room = key.room, %error, "event room could not be opened");
                        host.room_failed(world, key);
                    }
                }
            }
            .with_current_subscriber(),
        ));
        self.workers.insert(
            task.id(),
            ZoneWorker {
                world,
                key,
                health,
                room_host: Some(simulation),
            },
        );
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.tasks.is_empty()
    }

    pub(crate) async fn observe_exit(&mut self) {
        let result = tokio::select! {
            Some(event) = self.audit.1.recv() => {
                event.log();
                return;
            }
            Some(request) = self.rooms.1.recv() => {
                self.start_room(request);
                return;
            }
            result = self.tasks.join_next_with_id() => result,
        };
        let Some(result) = result else { return };

        let id = match &result {
            Ok((id, ())) => *id,
            Err(error) => error.id(),
        };
        if let Some(worker) = self.workers.remove(&id) {
            let (world, zone, room) = (worker.world, worker.key.zone, worker.key.room);
            // ROM-003: a room closed on purpose ends its task; only any other end is a failure (ROM-006).
            let closed = worker
                .room_host
                .as_ref()
                .is_some_and(|host| host.room_exited(world, worker.key));
            match result {
                Ok(_) if closed => tracing::info!(world, zone, room, "event room closed"),
                Ok(_) => error!(world, zone, room, "zone task exited unexpectedly"),
                Err(error) => error!(world, zone, room, reason = %error, "zone task failed"),
            }
            worker.health.send_replace(false);
        }
    }

    pub(crate) async fn shutdown(&mut self) {
        self.tasks.shutdown().await;
        while let Ok(event) = self.audit.1.try_recv() {
            event.log();
        }
    }
}

/// What a zone task is made of (see [`Zone::build`]).
struct ZoneParts {
    world: WorldId,
    room: u16,
    map: Arc<ZoneMap>,
    population: Arc<Population>,
    time: Arc<WorldClock>,
    simulation: Arc<Simulation>,
    maps: Arc<ZoneMaps>,
}

impl Zone {
    /// This task's zone and event room (ROM-001).
    fn key(&self) -> ZoneKey {
        ZoneKey::new(self.map.server.id, self.room)
    }

    /// The zone task a placement goes to (ROM-001): a named room, else this room within this zone, else room 0.
    fn target_key(&self, placement: &Placement) -> ZoneKey {
        match placement.room {
            Some(room) => ZoneKey::new(placement.zone, room),
            None if placement.zone == self.map.server.id => self.key(),
            None => ZoneKey::base(placement.zone),
        }
    }

    /// A zone task's state and handle, before its spawns: room 0 of a zone, or one of its event rooms (ROM-001).
    fn build(
        parts: ZoneParts,
        audit: mpsc::Sender<MovementAudit>,
        commands: mpsc::Sender<Command>,
        status: watch::Receiver<bool>,
    ) -> Result<(Self, ZoneHandle), ZoneError> {
        let ZoneParts {
            world,
            room,
            map,
            population,
            time,
            simulation,
            maps,
        } = parts;
        let id = map.server.id;
        let clock = Arc::new(TickClock::default());
        let hz = simulation.tick_rates.get(&world).copied().unwrap_or(20);
        // ROM-001: each room has its own seeded generator; room 0 keeps the seed it always had.
        let seed =
            simulation.seed(world) ^ (u64::from(world) << 16) ^ u64::from(id) ^ (u64::from(room) << 32);
        let time_update = Arc::new(Notify::new());
        let rules = Arc::new(Rules::with_clans(
            &simulation.rule_source,
            simulation.clans(world).cloned(),
        )?);
        // The first tick's boundary: a request before it counts from here.
        let created = Instant::now();
        let zone = Zone {
            hz,
            regions: Regions::new(simulation.region_size, simulation.radius),
            player_regions: Regions::new(simulation.region_size, simulation.radius),
            stealth_interest: BTreeMap::new(),
            stealthed: None,
            seed,
            companions: familiars::State::new(),
            npcs: npc::Npcs::new(&simulation.npc, hz, seed),
            regen: npc::combat::RegenTimers::new(&simulation.combat, hz),
            rules: rules.clone(),
            clock: clock.clone(),
            audit,
            simulation: simulation.clone(),
            world,
            room,
            maps,
            tick: 0,
            moves_tick: 0,
            tick_at: created,
            clock_start: created,
            tick_due: created,
            request_offset: Duration::ZERO,
            test_request_offset: Duration::ZERO,
            due_casts: BTreeSet::new(),
            due_shots: BTreeSet::new(),
            landing_moment: Duration::ZERO,
            applying_moves: false,
            war_npc_links: BTreeMap::new(),
            quest_saves_pending: false,
            fanout: AtomicU64::new(0),
            switch_links: objects::switch_links(&map.server.data.switches),
            closed_gates: map
                .server
                .data
                .switches
                .iter()
                .filter(|switch| !switch.open)
                .filter_map(|switch| switch.gate)
                .collect(),
            map,
            population,
            time_update: time_update.clone(),
            time,
            residents: BTreeMap::new(),
            next_cast: 0,
            casts_in_use: BTreeMap::new(),
            flights: skills::Flights::default(),
            item_transfers: Vec::new(),
            mall_work: mall::Work::default(),
            #[cfg(feature = "test-hooks")]
            mall_test_time: None,
            stalls: stalls::Market::default(),
            stall_settings: simulation.stall_settings(),
            clan_writes: Vec::new(),
            war_adjustments: Vec::new(),
            award_retries: Vec::new(),
            commander_death_completions: Vec::new(),
            social_writes: Vec::new(),
            name_writes: Vec::new(),
            rooms: social::rooms::Rooms::default(),
            clan_after_tag: Vec::new(),
            clan_revision: 0,
            pending_events: BTreeMap::new(),
            event_queue: BTreeMap::new(),
            event_placements: Vec::new(),
            queued_warps: Vec::new(),
            room_entries: Vec::new(),
            room_deaths: BTreeMap::new(),
            room_respawn_requests: BTreeSet::new(),
            surface_copies: surfaces::SurfaceCopies::default(),
            room_decided: false,
            room_stages: room_stages::RoomStages::default(),
            room_reward_writes: Vec::new(),
            familiar_wear: Vec::new(),
            service_checks: Vec::new(),
            service_rng: cs_script::Rng::seeded(seed),
            fortune_rng: cs_script::Rng::seeded(seed ^ 0x9ecc_3d34_d755_a651),
            pending_fortunes: Vec::new(),
            pending_seals: Vec::new(),
            next_npc_window_check: Zone::initial_npc_window_check(),
            shop_viewers: Vec::new(),
            npc_windows_to_close: Vec::new(),
            #[cfg(feature = "test-hooks")]
            hold_item_transfer_replies: false,
            #[cfg(feature = "test-hooks")]
            hold_event_writes: false,
            #[cfg(feature = "test-hooks")]
            hold_room_entries: false,
            #[cfg(feature = "test-hooks")]
            drop_room_reward_replies: false,
            #[cfg(feature = "test-hooks")]
            hold_clan_writes: false,
            #[cfg(feature = "test-hooks")]
            shop_log: Vec::new(),
            #[cfg(feature = "test-hooks")]
            ground_log: std::sync::Mutex::default(),
            ground: ground::Ground::default(),
            characters: HashMap::new(),
        };
        // ROM-001: a room follows room 0's time and weather.
        if room != 0
            && let Some(base) = simulation.zone(world, id)
        {
            base.room_time_updates
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(Arc::downgrade(&time_update));
        }
        let handle = ZoneHandle {
            rules,
            commands,
            time_update,
            room_time_updates: Arc::default(),
            health: status,
            clock,
        };
        Ok((zone, handle))
    }
}

struct Zone {
    map: Arc<ZoneMap>,
    /// The event room this task hosts, 0 for the ordinary zone (ROM-001).
    room: u16,
    population: Arc<Population>,
    time: Arc<WorldClock>,
    time_update: Arc<Notify>,
    residents: BTreeMap<EntityId, Resident>,
    next_cast: u32,
    casts_in_use: BTreeMap<u32, EntityId>,
    flights: skills::Flights,
    item_transfers: Vec<inventory::PendingTransfer>,
    mall_work: mall::Work,
    #[cfg(feature = "test-hooks")]
    mall_test_time: Option<i64>,
    stalls: stalls::Market,
    stall_settings: stalls::Settings,
    clan_writes: Vec<crate::clans::Write>,
    war_adjustments: Vec<(CharId, Option<u16>, Vec<crate::war::Adjustment>)>,
    /// NQS-071, WAR-042: characters whose held award rows wait for their pending event or item
    /// write.
    award_retries: Vec<CharId>,
    commander_death_completions: Vec<watch::Sender<bool>>,
    social_writes: Vec<social::Pending>,
    name_writes: Vec<names::Pending>,
    rooms: social::rooms::Rooms,
    clan_after_tag: Vec<(ZoneSession, ServerMessage)>,
    clan_revision: u64,
    pending_events: BTreeMap<EntityId, events::Pending>,
    event_queue: BTreeMap<EntityId, std::collections::VecDeque<events::Invocation>>,
    /// ROM-022: when each player died in this event room, on the world's clock.
    room_deaths: BTreeMap<EntityId, Instant>,
    /// ROM-022 (Q-2677): respawn requests made before the room's `respawn_seconds`, carried out when they are over.
    room_respawn_requests: BTreeSet<EntityId>,
    /// ROM-032: this event room has its result: striking stops.
    room_decided: bool,
    /// ROM-024: the room's progress through its event's stages.
    room_stages: room_stages::RoomStages,
    /// ROM-031 (Q-2693): residents' room rewards whose commits are on their way.
    room_reward_writes: Vec<room_rewards::PendingRoomReward>,
    /// Moves into event rooms waiting for their return-place write (ROM-005, Q-2669).
    room_entries: Vec<(PendingRoomEntry, oneshot::Sender<Result<(), ZoneError>>)>,
    /// Fired warps waiting for the zone's next transfer step, with their price (NQS-104, Q-2417).
    queued_warps: Vec<(warp::Commit, u64)>,
    /// ZON-105: the walkable copies of spawns that name a surface.
    surface_copies: surfaces::SurfaceCopies,
    event_placements: Vec<(EntityId, Placement, Option<Arc<crate::war::Place>>)>,
    familiar_wear: Vec<(EntityId, inventory::WearEvent, u32)>,
    service_checks: Vec<inventory::service::SecretCheck>,
    service_rng: cs_script::Rng,
    fortune_rng: cs_script::Rng,
    pending_fortunes: Vec<item_extras::PendingFortune>,
    pending_seals: Vec<inventory::seals::Pending>,
    next_npc_window_check: Instant,
    shop_viewers: Vec<EntityId>,
    npc_windows_to_close: Vec<(EntityId, cs_proto::ItemCode)>,
    #[cfg(feature = "test-hooks")]
    hold_item_transfer_replies: bool,
    /// Event writes stay pending while set (`CombatTestCommand::HoldEventWrites`).
    #[cfg(feature = "test-hooks")]
    hold_event_writes: bool,
    /// Queued moves into event rooms stay waiting while set (`CombatTestCommand::HoldRoomEntries`).
    #[cfg(feature = "test-hooks")]
    hold_room_entries: bool,
    /// T-ROM-05: a room reward stops after its commit, as if the server stopped before the messages
    /// (`CombatTestCommand::DropRoomRewardReplies`).
    #[cfg(feature = "test-hooks")]
    drop_room_reward_replies: bool,
    /// Clan writes stay pending while set (`CombatTestCommand::HoldClanWrites`).
    #[cfg(feature = "test-hooks")]
    hold_clan_writes: bool,
    /// The item-log rows of this zone's completed shop purchases, as handed to storage; the
    /// in-memory database has no reader for them (`CombatTestCommand::TakeShopLog`).
    #[cfg(feature = "test-hooks")]
    shop_log: Vec<cs_storage::ItemLogEntry>,
    /// The item-log rows this zone's ground bundles handed to storage (drops by NPCs and GMs,
    /// expiries), for the same reason (`CombatTestCommand::TakeGroundLog`).
    #[cfg(feature = "test-hooks")]
    ground_log: std::sync::Mutex<Vec<cs_storage::ItemLogEntry>>,
    ground: ground::Ground,
    npcs: npc::Npcs,
    companions: familiars::State,
    regen: npc::combat::RegenTimers,
    rules: Arc<Rules>,
    characters: HashMap<CharId, EntityId>,
    world: WorldId,
    maps: Arc<ZoneMaps>,
    simulation: Arc<Simulation>,
    clock: Arc<TickClock>,
    audit: mpsc::Sender<MovementAudit>,
    hz: u16,
    tick: u64,
    seed: u64,
    regions: Regions,
    player_regions: Regions,
    // A pair is either fading until its deadline or already despawned.
    stealth_interest: BTreeMap<(EntityId, EntityId), Option<u64>>,
    /// While a tick applies its move reports: every entity that may have the stealth state (each
    /// one that has it, and perhaps others), so a move rechecks only the pairs a stealth can
    /// change (SRV-010A). `None` at other times.
    stealthed: Option<BTreeSet<EntityId>>,
    /// The tick whose run last took its players' move reports: the per-tick input cap allows
    /// one cap for each tick period since (ARCH-082, Q-2456).
    moves_tick: u64,
    tick_at: Instant,
    /// When the zone's tick timer started: tick k's boundary is k periods after it. The zone
    /// clock's origin for the timing lines of casts (SKS-034, Q-2553).
    clock_start: Instant,
    /// When the current tick was due: the boundary a request's arrival is measured from (Q-2367).
    tick_due: Instant,
    /// How long after the current tick's boundary the command being handled arrived; zero while a
    /// tick runs and between commands. A requested cast counts its time from it (SKS-034, Q-2367).
    request_offset: Duration,
    /// Under manual ticks, the test clock's `request_offset` for the commands up to the next tick
    /// (`CombatTestCommand::RequestOffset`).
    test_request_offset: Duration,
    /// The players' main casts waiting to fire between ticks, by the moment each is due and its
    /// cast ID (SKS-034, Q-2534). An entry whose cast has since fired or ended is skipped.
    due_casts: BTreeSet<(Instant, u32)>,
    /// The players' next automatic casts, by the moment each is due, to start between ticks
    /// (SKS-039, Q-2553). An entry its player no longer has armed is skipped.
    due_shots: BTreeSet<(Instant, EntityId)>,
    /// How far into the current tick the landing being applied happens: a landing at its fire,
    /// at the fire's own moment; zero for one in a tick. The statuses it puts on count from it
    /// (SKS-034, Q-2534).
    landing_moment: Duration,
    /// Set while move reports are applied (a tick's batches, or a leave's waiting reports): a
    /// zone change one of them causes does not apply the mover's waiting reports again.
    applying_moves: bool,
    switch_links: BTreeMap<u32, objects::SwitchLink>,
    closed_gates: BTreeSet<u32>,
    war_npc_links: BTreeMap<EntityId, u32>,
    /// A resident has quest readiness updates waiting for their save (NQS-024): the transfer loop
    /// finishes them between ticks, as it does event runs.
    quest_saves_pending: bool,
    /// Entity updates queued for viewers since the last tick ([`simulation::TickPhases::fanout`]).
    fanout: AtomicU64,
}

impl Zone {
    async fn run(mut self, mut receive: mpsc::Receiver<Command>) {
        let period = Duration::from_secs_f64(1.0 / f64::from(self.hz));
        let start = Instant::now();
        self.clock_start = start;
        // Q-2553: where the zone's tick boundaries sit on the zone clock (a virtual one included).
        debug!(
            zone = self.map.server.id,
            start = ?start,
            since_created = start.saturating_duration_since(self.tick_at).as_secs_f64(),
            period = period.as_secs_f64(),
            "zone tick clock started"
        );
        let mut timer = interval_at(start + period, period);
        timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut transfers = interval_at(start + Duration::from_millis(20), Duration::from_millis(20));
        transfers.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut command_work = Duration::ZERO;
        let mut pending_ticks = TickWindow::default();
        // SKS-034 (Q-2534), SKS-039 (Q-2553): one timer for the earliest player main cast due
        // between ticks, or automatic cast due to start, set again whenever that changes; none
        // under manual ticks, which have no wall clock.
        let fire_timer = tokio::time::sleep_until(start);
        tokio::pin!(fire_timer);
        let mut fire_armed: Option<Instant> = None;
        loop {
            let next_fire = self
                .due_casts
                .first()
                .map(|&(at, _)| at)
                .into_iter()
                .chain(self.due_shots.first().map(|&(at, _)| at))
                .min()
                .filter(|_| !self.simulation.manual_ticks());
            if next_fire != fire_armed {
                if let Some(at) = next_fire {
                    fire_timer.as_mut().reset(at);
                }
                fire_armed = next_fire;
            }
            // SKS-034 (Q-2553): the zone waits from here. What falls due while it waits happens at
            // its own moment, even when the zone wakes after it: Tokio wakes a timer on the
            // millisecond at or after its deadline, and a virtual clock moves in steps.
            let waiting = Instant::now();
            let command = tokio::select! {
                biased;
                due = timer.tick(), if !self.simulation.manual_ticks() => {
                    // What fell due before this boundary while the zone waited comes first.
                    let began = Instant::now();
                    if self.run_due(DueRun::Waited { since: waiting, before: due }).await {
                        self.finish_request().await;
                        command_work = command_work.saturating_add(began.elapsed());
                    }
                    let began = Instant::now();
                    self.tick_at = began;
                    self.tick_due = due;
                    let elapsed = began.duration_since(start).as_nanos() / period.as_nanos();
                    self.tick = self.tick.saturating_add(1).max(u64::try_from(elapsed).unwrap_or(u64::MAX));
                    let mut phases = self.simulate_tick(simulation::tick_event_enabled()).await;
                    phases.commands = command_work;
                    let duration = self.clock.record(&mut command_work, began.elapsed(), &mut pending_ticks);
                    simulation::log_tick(self.world, self.key(), self.tick, duration, period, &phases);
                    if tracing::enabled!(target: REPLAY_TRACE, tracing::Level::DEBUG) {
                        self.trace_tick();
                    }
                    // What fell due after the boundary while the zone still waited comes right
                    // after the tick, at its own moment (Q-2553).
                    let after = Instant::now();
                    if self.run_due(DueRun::Timer { since: waiting, woke: began }).await {
                        self.finish_request().await;
                        command_work = command_work.saturating_add(after.elapsed());
                    }
                    continue;
                }
                () = &mut fire_timer, if fire_armed.is_some() => {
                    // A completed timer is set again before it is polled next.
                    fire_armed = None;
                    let began = Instant::now();
                    self.run_due(DueRun::Timer { since: waiting, woke: began }).await;
                    self.finish_request().await;
                    command_work = command_work.saturating_add(began.elapsed());
                    continue;
                }
                _ = transfers.tick(), if !self.queued_warps.is_empty() || !self.room_entries.is_empty() || !self.pending_events.is_empty() || !self.event_queue.is_empty() || !self.item_transfers.is_empty() || !self.clan_writes.is_empty() || !self.social_writes.is_empty() || !self.name_writes.is_empty() || self.has_storage_reads() || !self.service_checks.is_empty() || self.mall_work.pending() || !self.pending_fortunes.is_empty() || !self.pending_seals.is_empty() || !self.award_retries.is_empty() || self.quest_saves_pending || !self.room_reward_writes.is_empty() => {
                    self.complete_item_transfers().await;
                    self.complete_room_entries().await;
                    self.complete_mall_reads();
                    self.release_mall_waiters();
                    self.complete_clan_writes();
                    self.complete_social().await;
                    self.complete_names();
                    self.complete_quest_inventory_updates();
                    self.complete_events();
                    self.complete_room_rewards();
                    self.retry_held_awards();
                    self.finish_war_awards().await;
                    self.finish_event_placements().await;
                    self.complete_storage_reads().await;
                    self.complete_service_checks();
                    self.finish_fortune_draws();
                    self.complete_seal_requests();
                    self.flush_stall_changes();
                    self.flush_item_gains();
                    // NQS-070: event runs and item transfers are where quest records change.
                    self.refresh_quest_bits();
                    continue;
                }
                () = self.time_update.notified() => {
                    self.broadcast(&self.ruler_time_message());
                    continue;
                }
                command = receive.recv() => command,
            };
            let Some(command) = command else { break };
            let began = Instant::now();
            // SKS-034 (Q-2553): a client step at or after a due moment comes after it.
            self.run_waited(waiting, period).await;
            self.request_offset = self.arrival_offset(began);
            if tracing::enabled!(target: REPLAY_TRACE, tracing::Level::DEBUG) {
                self.trace_command(began);
            }
            if let Some(character) = command.moves_first()
                && let Ok(entity) = self.entity(character)
            {
                self.apply_moves_before_request(entity).await;
            }
            match command {
                Command::ReportFlag(id, value, reply) => {
                    let _ = reply.send(self.set_report_flag(id, value));
                }
                Command::ArenaWindow(id, npc, reply) => {
                    let _ = reply.send(self.arena_window(id, npc));
                }
                Command::PrepareArenaInventory(id, edit, reply) => {
                    let _ = reply.send(self.prepare_arena_inventory(id, edit));
                }
                Command::FinishArenaInventory(id, applied, reply) => {
                    self.finish_arena_inventory(id, applied);
                    let _ = reply.send(());
                }
                Command::ArenaStanding(id, reply) => {
                    self.refresh_war_standing(id);
                    let _ = reply.send(());
                }
                Command::FinishDuel(id, origin, reply) => {
                    let result = self.return_duelist(id, origin).await;
                    let _ = reply.send(result);
                }
                Command::WarFlagClosed(link, reply) => {
                    self.apply_closed_flag(link);
                    let _ = reply.send(());
                }
                Command::CastleNpc(id, request, reply) => {
                    let _ = reply.send(self.handle_castle_npc(id, request).await);
                }
                Command::WarReward(grant, reply) => {
                    let (commit, reward) = *grant;
                    let _ = reply.send(self.finish_war_reward(commit, reward).await);
                }
                Command::RulerRequest(id, request, reply) => {
                    let _ = reply.send(self.ruler_request(id, *request).await);
                }
                Command::RulerStanding(id) => self.refresh_war_standing(id),
                Command::WarAdjust(id, war, awards, reply) => {
                    let _ = reply.send(self.finish_war_adjustment(id, war, &awards).await);
                }
                Command::TownReturn(session, seq, done) => {
                    self.town_return(&session, seq).await;
                    let _ = done.send(());
                }
                Command::Recommend(character, target) => self.recommend(character, target),
                Command::PartyRuleView(character, reply) => {
                    let value = self.resident_in_zone(character).and_then(|player| {
                        self.entity_view(player.spawn.id)
                            .ok()
                            .flatten()
                            .map(|view| view.value())
                    });
                    let _ = reply.send(value);
                }
                Command::PartyStateBits(ids, reply) => {
                    let _ = reply.send(self.party_state_bits(&ids));
                }
                Command::PartyLevelAward(call, done) => {
                    let (call, elsewhere) = *call;
                    self.call_party_level_award(call, &elsewhere);
                    let _ = done.send(());
                }
                Command::HeldAwards(id) => self.take_held_awards(id),
                Command::PartyCandidate(character, reply) => {
                    let candidate = self.resident_in_zone(character).map(|player| PartyCandidate {
                        alive: player.alive(),
                        busy: player.party_busy(),
                        trade_or_stall: player.inventory.trading() || player.inventory.stall.is_some(),
                    });
                    let _ = reply.send(candidate);
                }
                Command::SiegeStandings(war, clear, reply) => {
                    self.refresh_siege_standings(war, clear);
                    let _ = reply.send(());
                }
                Command::RefreshRules(player, reply) => {
                    self.refresh_rules(player);
                    let _ = reply.send(());
                }
                Command::InventoryRequest(character) => self.send_inventory(character),
                Command::ClientMessage(counter) => {
                    counter.fetch_add(1, Ordering::Relaxed);
                }
                Command::StallRequest(character, request, done) => {
                    self.stall_request(character, request, done)
                }
                Command::StallAdvert(character, advert, reply) => {
                    let _ = reply.send(self.route_stall_advert(character, advert));
                }
                Command::ProfileReload {
                    stall_enabled,
                    mall_enabled,
                    done,
                } => {
                    self.set_stall_enabled(stall_enabled);
                    if !mall_enabled {
                        self.close_disabled_malls();
                    }
                    let _ = done.send(());
                }
                Command::Stalls(reply) => {
                    let _ = reply.send(self.list_stalls());
                }
                Command::CloseStall(character, reply) => {
                    let closed = self
                        .entity(character)
                        .is_ok_and(|entity| self.close_stall(entity));
                    let _ = reply.send(closed);
                }
                Command::ClanRequest(character, request) => self.clan_request(character, request),
                Command::ClanCounterReserve(id, reply) => {
                    let reservation = self.reserve_clan_counter(id);
                    let reserved = reservation.is_ok();
                    if reply.send(reservation).is_err() && reserved {
                        self.finish_clan_counter(id, None);
                    }
                }
                Command::ClanCounterFinish(id, counter, reply) => {
                    self.finish_clan_counter(id, counter);
                    let _ = reply.send(());
                }
                Command::SocialRequest(character, request) => self.social_request(character, request),
                Command::FlushClanTags(reply) => {
                    self.tick_clans();
                    let _ = reply.send(());
                }
                Command::NameChange(character, request) => self.name_change(character, request),
                Command::GmCloseRoom(owner, level, reply) => {
                    let _ = reply.send(self.gm_close_room(owner, level));
                }
                Command::GmRename(actor, target, level, name, reply) => {
                    self.gm_rename(actor, target, level, name, reply)
                }
                Command::MallRequest(character, request, done) => {
                    self.process_mall_request(character, request, done);
                }
                Command::MallGive(character, offer, by, reply) => self.mall_give(character, offer, by, reply),
                Command::NpcWindowRequest(character, request) => {
                    if !matches!(request, inventory::WindowRequest::Interact(_))
                        || self
                            .resident_in_zone(character)
                            .is_some_and(|player| player.inventory.stall.is_none())
                    {
                        self.npc_window_request(character, request).await;
                    }
                }
                Command::RunWorldEvent(event, reply) => {
                    let _ = reply.send(self.run_world_event(event).await);
                }
                Command::RunCharacterEvent(character, event, reply) => {
                    if let Ok(entity) = self.entity(character) {
                        self.start_event_with_reply(entity, None, event, events::Trigger::Gm, Some(reply));
                    } else {
                        let _ = reply.send(Err("character is unavailable"));
                    }
                }
                Command::GmVariable(scope, name, value, reply) => {
                    let _ = reply.send(self.gm_event_variable(scope, name, value).await);
                }
                Command::SaveBind(character, id, reply) => {
                    let result = match self.entity(character) {
                        Ok(entity) => self.save_bind(entity, id).await,
                        Err(error) => Err(error),
                    };
                    let _ = reply.send(result);
                }
                Command::QuestKills(character) => self.drain_quest_kills(character),
                Command::QuestRequest(character, request) => {
                    if let Ok(entity) = self.entity(character) {
                        self.quest_request(entity, request);
                    }
                }
                Command::PointAndClassRequest(character, request) => {
                    self.point_and_class_request(character, request)
                }
                Command::Ground(character, request) => self.ground_request(character, request).await,
                Command::SealLocations(serials, reply) => {
                    let _ = reply.send(self.seal_locations(&serials));
                }
                Command::Seal(character, request, done) => {
                    if let Some(entity) = self.resident_in_zone(character).map(|player| player.spawn.id) {
                        self.seal_request(entity, request, done);
                    } else {
                        let _ = done.send(());
                    }
                }
                Command::ItemExtras(character, request, done) => {
                    if let Some(entity) = self.resident_in_zone(character).map(|player| player.spawn.id) {
                        self.item_extra_request(entity, request, done).await;
                    } else {
                        let _ = done.send(());
                    }
                }
                Command::ItemRequest(character, request, done) => {
                    self.item_request(character, request, done).await
                }
                #[cfg(feature = "test-hooks")]
                Command::OpenService(character, npc, service, check_range, reply) => {
                    let _ = reply.send(self.open_service(character, npc, service, check_range));
                }
                Command::ServiceRequest(character, input, done) => {
                    self.service_request(character, input, done)
                }
                Command::RemoteTrade(command) => self.remote_trade_command(command),
                Command::SaleBoardRequest(character, request, done) => {
                    self.sale_board_request(character, request, done)
                }
                Command::TransferRequest(character, request, done) => {
                    self.transfer_request(character, request, done)
                }
                Command::OpenStorage(character, npc) => {
                    if self
                        .resident_in_zone(character)
                        .is_some_and(|player| player.inventory.stall.is_none())
                    {
                        self.open_storage(character, npc);
                    }
                }
                #[cfg(feature = "test-hooks")]
                Command::TestItemTransfers(character, hold, reply) => {
                    if let Some(hold) = hold {
                        self.hold_item_transfer_replies = hold;
                    }
                    let state = self
                        .entity(character)
                        .ok()
                        .and_then(|id| self.residents.get(&id))
                        // A queued warp (`warping`) waits for its own write (Q-2417).
                        .map(|player| (player.inventory.transfer_pending || player.warping, player.frozen));
                    let _ = reply.send(state);
                }
                #[cfg(feature = "test-hooks")]
                Command::ItemStorage(character, session, reply) => {
                    let _ = reply.send(self.install_item_storage(character, session));
                }
                Command::HasItems(character, item, count, reply) => {
                    let _ = reply.send(self.has_items(character, item, count));
                }
                Command::ItemTransfer(plan, reply) => self.begin_item_transfer(*plan, reply),
                Command::InventoryEdit(character, edit, seq, reply) => {
                    let result = self.edit_inventory(character, edit);
                    if result == Err(crate::inventory::ItemError::Other) {
                        warn!(%character, "inventory mutation failed");
                    }
                    if let Some(seq) = seq
                        && let Ok(player) = self.resident_mut(character)
                        && !player.frozen
                    {
                        let code = result.map_or_else(Into::into, |()| cs_proto::ItemCode::Ok);
                        player.output.send(
                            Role::World,
                            ServerMessage::ItemResult(cs_proto::ItemResult {
                                seq,
                                code,
                                detail: None,
                            }),
                        );
                    }
                    let _ = reply.send(result);
                }
                Command::Enter(admission, reply) => {
                    if !reply.is_closed() {
                        let entity = admission.spawn.id;
                        let first = admission.previous_inventory.is_none();
                        let familiar_serial = admission.follow_familiar;
                        let records = self.familiar_records(admission.character.id).await;
                        let result = match self.enter(*admission, records) {
                            Ok((admitted, summon)) => {
                                if let Some(destination) = summon
                                    && let Err(error) = self.place_destination(entity, destination).await
                                {
                                    warn!(entity, %error, "could not apply deferred GM summon");
                                }
                                self.restore_familiar(entity, first, familiar_serial).await;
                                Ok(admitted)
                            }
                            Err(error) => Err(error),
                        };
                        let entered = result.is_ok();
                        if reply.send(result).is_err() && entered {
                            let _ = self.remove(entity, EntityDespawnReason::Left).await;
                        }
                    }
                }
                Command::Remove(character, reply) => {
                    let result = match self.entity(character) {
                        Ok(entity) => self.remove(entity, EntityDespawnReason::Left).await.map(|_| ()),
                        Err(error) => Err(error),
                    };
                    let _ = reply.send(result);
                }
                Command::Freeze(character, reply) => {
                    if let Ok(entity) = self.entity(character) {
                        // SRV-003 (Q-1690): the leave's save holds where the character stopped.
                        self.apply_waiting_moves(entity).await;
                        // Answer held companion replies before the resident leaves (MSG-093).
                        self.release_held_replies(entity);
                        self.close_stall(entity);
                        self.leave_stall(entity, None);
                        self.interrupt_all_casts(entity, cs_proto::SkillInterruptedReason::Zone);
                        self.end_item_extras_silently(entity).await;
                        self.end_logout_statuses(entity);
                        self.dismiss_owner_companions(entity, cs_proto::CompanionGoneReason::Logout)
                            .await;
                        self.stash_quest_kills(entity);
                    }
                    if let Ok(entity) = self.entity(character)
                        && let Some(resident) = self.residents.get_mut(&entity)
                    {
                        resident.frozen = true;
                        let clock = skills::persistence::Clock::sample(self.tick, self.hz);
                        resident.skill_timers.advance(self.tick);
                        resident.publish_skill_timers(
                            &self.simulation.data.skills,
                            clock,
                            self.simulation.skill_cooldowns_persist,
                        );
                        resident.clear_npc_window();
                        resident.close_mall(None);
                        resident
                            .session
                            .mall_play
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .sampled = None;
                        resident.dialogue = events::Dialogue::default();
                        resident.pending_move = None;
                        resident.inbox.close();
                        resident.presence.take();
                        if let Some(seat) = resident.inventory.remote.seat() {
                            seat.cancel(cs_proto::TradeReason::Left);
                        }
                        if resident.inventory.transfer_pending {
                            resident.inventory.after_transfer_freeze.push(reply);
                        } else {
                            self.cancel_trade(entity, cs_proto::TradeReason::Left);
                            let _ = reply.send(());
                        }
                    } else {
                        let _ = reply.send(());
                    }
                }
                Command::WarSpawns(war, spawn, reply) => {
                    let _ = reply.send(self.war_spawns(war, spawn));
                }
                Command::PrepareWaveSpawn(template, count, reply) => {
                    let _ = reply.send(self.prepare_wave_spawn(template, count));
                }
                Command::SpawnWave(war, wave, ids, reply) => {
                    let _ = reply.send(self.spawn_wave(war, wave, ids));
                }
                Command::FinishWaveRemoval(entity, reply) => {
                    self.finish_wave_removal(entity).await;
                    let _ = reply.send(());
                }
                Command::DespawnWaves(war, reply) => {
                    self.despawn_waves(war).await;
                    let _ = reply.send(());
                }
                Command::ScriptMember(character, action) => self.script_member(character, *action).await,
                Command::Place(character, position, reply) => {
                    let result = match self.entity(character) {
                        Ok(entity) => self.place_unrestricted(entity, position).await,
                        Err(error) => Err(error),
                    };
                    let _ = reply.send(result);
                }
                Command::PlaceArrival(character, zone, reply) => {
                    let result = match self.entity(character) {
                        Ok(entity) => self.place_at_arrival(entity, zone).await,
                        Err(error) => Err(error),
                    };
                    let _ = reply.send(result);
                }
                Command::Speed(character, factor, reply) => {
                    let result = self.set_speed_factor(character, factor, false);
                    let _ = reply.send(result);
                }
                Command::GmSpeed(character, factor, reply) => {
                    let result = self.set_speed_factor(character, factor, true);
                    let _ = reply.send(result);
                }
                Command::Invisible(character, invisible, reply) => {
                    let result = self.set_invisible(character, invisible);
                    let _ = reply.send(result);
                }
                Command::SpendMp(character, percent, reply) => {
                    let _ = reply.send(
                        self.resident_mut(character)
                            .map(|resident| resident.spend_mp(percent)),
                    );
                }
                Command::Locks(character, locks, reply) => {
                    let was_locked = self
                        .entity(character)
                        .is_ok_and(|entity| self.movement_locked(entity));
                    let result = self.resident_mut(character).map(|resident| {
                        resident.locks = locks;
                        resident.spawn.id
                    });
                    if let Ok(entity) = result {
                        self.note_movement_lock(entity, was_locked);
                        self.check_main_interruption(entity);
                    }
                    let _ = reply.send(result.map(|_| ()));
                }
                Command::GmLevel(character, level, reply) => {
                    let result = self.set_gm_level(character, level);
                    let _ = reply.send(result);
                }
                Command::Fence(character, fence) => {
                    if let Ok(entity) = self.entity(character)
                        && let Some(resident) = self.residents.get_mut(&entity)
                    {
                        resident.inbox.fenced(fence);
                    }
                }
                Command::Posture(character, sitting) => {
                    if let Ok(entity) = self.entity(character) {
                        self.posture(entity, sitting);
                    } else {
                        debug!(%character, "ignored Posture after leaving the zone");
                    }
                }
                Command::Emote(character, emote) => {
                    if let Ok(entity) = self.entity(character) {
                        self.emote(entity, emote.action);
                    } else {
                        debug!(%character, "ignored Emote after leaving the zone");
                    }
                }
                Command::Entity(character, reply) => {
                    let _ = reply.send(self.entity(character));
                }
                Command::Interest(character, reply) => {
                    let _ = reply.send(self.entity(character).map(|entity| self.interest(entity)));
                }
                Command::Broadcast(message) => {
                    self.broadcast(&message);
                }
                Command::Gate(gate, closed) => {
                    if closed {
                        self.closed_gates.insert(gate);
                    } else {
                        self.closed_gates.remove(&gate);
                    }
                }
                Command::GmFamiliars(owner, level, action, reply) => {
                    let result = self.gm_companion(owner, level, action).await;
                    let _ = reply.send(result);
                }
                Command::CompanionRequest(character, request) => {
                    if let Some(owner) = self.resident_in_zone(character).map(|p| p.spawn.id) {
                        self.companion_request(owner, request).await;
                    }
                }
                Command::SkillRequest(character, request) => {
                    if let Some(caster) = self.resident_in_zone(character).map(|player| player.spawn.id) {
                        self.skill_request(caster, request).await;
                    }
                }
                Command::CombatRequest(character, request) => {
                    if let Ok(entity) = self.entity(character)
                        && self
                            .residents
                            .get(&entity)
                            .is_some_and(|resident| !resident.frozen)
                    {
                        npc::combat::request(entity, request, &mut self).await;
                    } else {
                        debug!(zone = self.map.server.id, %character, ?request, reason = "resident_absent_or_frozen", "combat request refused");
                    }
                }
                Command::SpawnCopies(caller, template, count, reply) => {
                    if !reply.is_closed() {
                        let result = self
                            .resident_in_zone(caller)
                            .map(|player| player.spawn.position)
                            .ok_or(ZoneError::Missing)
                            .and_then(|at| self.spawn_copies(template, count, at));
                        let _ = reply.send(result);
                    }
                }
                Command::GmQuests(target, caller, action, reply) => {
                    self.gm_quests(target, caller, action, reply)
                }
                Command::GmKill(caller, target, reply) => {
                    if !reply.is_closed() {
                        let _ = reply.send(self.gm_kill(caller, target).await);
                    }
                }
                Command::GmHold(caller, hold, reply) => {
                    let _ = reply.send(self.gm_hold(caller, hold));
                }
                Command::GmWeaken(caller, percent, reply) => {
                    let _ = reply.send(self.gm_weaken(caller, percent));
                }
                Command::GmVitals(target, level, action, reply) => {
                    if !reply.is_closed() {
                        let _ = reply.send(self.gm_vitals(target, level, action));
                    }
                }
                Command::GmStatReset(target, level, reply) => {
                    if !reply.is_closed() {
                        self.gm_stat_reset(target, level, reply);
                    }
                }
                Command::GmSkills(target, level, action, reply) => {
                    if !reply.is_closed() {
                        let _ = reply.send(self.gm_skills(target, level, action).await);
                    }
                }
                Command::GmItems(target, level, action, reply) => {
                    if !reply.is_closed() {
                        let _ = reply.send(self.gm_items(target, level, action));
                    }
                }
                #[cfg(feature = "test-hooks")]
                Command::Combat(character, event, reply) => {
                    let resident = self
                        .characters
                        .get(&character)
                        .and_then(|entity| self.residents.get(entity));
                    if let Some(resident) = resident {
                        resident.combat.send_modify(|state| match event {
                            CombatEvent::Set(active) => state.active = active,
                            CombatEvent::Hit => state.hit_sequence = state.hit_sequence.wrapping_add(1),
                        });
                    }
                    let _ = reply.send(resident.is_some());
                }
                #[cfg(feature = "test-hooks")]
                Command::TestCombat(command, reply) => {
                    if !reply.is_closed() {
                        let _ = reply.send(npc::combat::test_hooks::run(&mut self, command).await);
                    }
                }
                #[cfg(feature = "test-hooks")]
                Command::ReplaySpawn(spawn, reply) => {
                    if !reply.is_closed() {
                        let _ = reply.send(self.spawn_replay_npc(spawn));
                    }
                }
                #[cfg(feature = "test-hooks")]
                Command::ReplayAdopt(template, npc_type, reply) => {
                    if !reply.is_closed() {
                        let _ = reply.send(self.adopt_replay_npc(template, npc_type));
                    }
                }
                #[cfg(feature = "test-hooks")]
                Command::ReplayCharacter(character, action, reply) => {
                    if !reply.is_closed() {
                        let _ = reply.send(self.replay_character(character, action).await);
                    }
                }
                #[cfg(feature = "test-hooks")]
                Command::ReplayNpc(entity, action, reply) => {
                    if !reply.is_closed() {
                        let _ = reply.send(self.replay_npc(entity, action).await);
                    }
                }
                #[cfg(feature = "test-hooks")]
                Command::ReplayState(action, reply) => {
                    if !reply.is_closed() {
                        let _ = reply.send(self.replay_state(action));
                    }
                }
                #[cfg(feature = "test-hooks")]
                Command::Panic => panic_zone_for_test(),
                Command::Stop => {
                    debug!(zone = self.map.server.id, room = self.room, "event room stops");
                    break;
                }
                Command::Residents(reply) => {
                    let _ = reply.send(self.residents.len());
                }
                Command::EnterRoom(character, entry, reply) => {
                    self.queue_room_entry(character, entry, reply);
                }
                Command::RoomReward(grant, reply) => {
                    // Q-2693: queued; the commit answers `reply` on its own task.
                    self.queue_room_reward(*grant, reply).await;
                }
                Command::PlanStoredRoomReward(request, reply) => {
                    let (grant, character) = *request;
                    let _ = reply.send(self.plan_stored_room_reward(&grant, character).await);
                }
                Command::ReviveRoomDead(reply) => {
                    self.revive_room_dead();
                    let _ = reply.send(());
                }
            }
            self.finish_request().await;
            command_work = command_work.saturating_add(began.elapsed());
        }
    }

    /// SKS-034 (Q-2553): before the zone takes a command after waiting since `since`, what fell due in this tick period while it waited, whose timer has not woken yet,
    /// happens first, at its own moment, as the timer would have had it. None under manual ticks.
    async fn run_waited(&mut self, since: Instant, period: Duration) {
        if self.simulation.manual_ticks() {
            return;
        }
        let before = self.tick_due.checked_add(period).unwrap_or(self.tick_due);
        if self.run_due(DueRun::Waited { since, before }).await {
            self.finish_request().await;
        }
    }

    /// What follows each command, and each fire between ticks (SKS-034, Q-2534), before the
    /// zone waits again.
    async fn finish_request(&mut self) {
        // SKS-039 (Q-2565): a held skill the command dropped is answered now.
        npc::combat::settle_held_skills(self);
        self.finish_war_awards().await;
        self.finish_event_placements().await;
        self.flush_stall_changes();
        self.flush_item_gains();
        // NQS-024: a command's quest readiness changes start their save now, and the transfer loop
        // sends them once it commits, as an event run's are; not a tick or two later.
        if self
            .residents
            .values()
            .any(|player| player.inventory.quest_save_pending())
        {
            self.complete_quest_inventory_updates();
        }
        self.request_offset = Duration::ZERO;
    }

    /// #255 ([`REPLAY_TRACE`]): the tick just simulated, on the zone clock, with the zone's random sources (digest
    /// and draws so far) and digests of its NPCs and of its players' place, heading, HP and MP.
    fn trace_tick(&self) {
        let players = self.residents.iter().fold(TRACE_SEED, |hash, (&id, player)| {
            let [x, y, z] = player.spawn.position.map(f32::to_bits);
            [
                u64::from(id),
                u64::from(x),
                u64::from(y),
                u64::from(z),
                u64::from(player.spawn.heading.to_bits()),
                u64::from(player.character.state.hp),
                u64::from(player.character.state.mp),
                u64::from(player.spawn.state),
            ]
            .into_iter()
            .fold(hash, trace_mix)
        });
        debug!(
            target: REPLAY_TRACE,
            world = self.world,
            zone = self.map.server.id,
            tick = self.tick,
            at = format_args!("{:.6}", self.clock_seconds(self.tick_due)),
            rng = format_args!("{:016x}", self.npcs.rng.digest()),
            draws = self.npcs.rng.draws(),
            service_draws = self.service_rng.draws(),
            fortune_draws = self.fortune_rng.draws(),
            npcs = format_args!("{:016x}", self.npcs.trace_digest()),
            npc_count = self.npcs.entities.len(),
            players = format_args!("{players:016x}"),
            player_count = self.residents.len(),
            "zone tick"
        );
    }

    /// #255 ([`REPLAY_TRACE`]): a command taken at `began` on the zone clock, how far after the tick boundary it
    /// arrived (a requested cast counts from there, SKS-034), and the draws so far before it runs.
    fn trace_command(&self, began: Instant) {
        debug!(
            target: REPLAY_TRACE,
            world = self.world,
            zone = self.map.server.id,
            tick = self.tick,
            at = format_args!("{:.6}", self.clock_seconds(began)),
            offset_us = self.request_offset.as_micros(),
            draws = self.npcs.rng.draws(),
            "zone command"
        );
    }

    /// How long after the current tick's boundary a command handled at `now` arrived (Q-2367):
    /// the test clock's offset under manual ticks, else the time since the tick was due.
    fn arrival_offset(&self, now: Instant) -> Duration {
        #[cfg(feature = "test-hooks")]
        if self.simulation.clocked_manual_ticks() && self.test_request_offset.is_zero() {
            return now.saturating_duration_since(self.tick_due);
        }
        if self.simulation.manual_ticks() {
            self.test_request_offset
        } else {
            now.saturating_duration_since(self.tick_due)
        }
    }

    /// One simulation tick. When `timed`, the result splits its work by phase (SRV-010A); otherwise
    /// no clock is read and only `fanout` is counted.
    async fn simulate_tick(&mut self, timed: bool) -> simulation::TickPhases {
        let mut phases = simulation::TickPhases::default();
        let mut lap = simulation::PhaseLap::new(timed);
        // What a tick starts, it starts at its boundary (Q-2367).
        self.request_offset = Duration::ZERO;
        self.clock.tick.store(self.tick, Ordering::Relaxed);
        self.refresh_party_flags();
        self.refresh_quest_bits();
        self.tick_social().await;
        self.tick_clans();
        self.expire_protection();
        self.tick_statuses().await;
        self.tick_ground().await;
        self.tick_surfaces();
        lap.lap(&mut phases.before_moves);
        self.step().await;
        lap.lap(&mut phases.moves);
        self.broadcast_player_moves();
        lap.lap(&mut phases.move_broadcast);
        self.tick_casts().await;
        lap.lap(&mut phases.casts);
        self.tick_companions().await;
        self.tick_npcs().await;
        lap.lap(&mut phases.npcs);
        self.finish_war_awards().await;
        self.finish_event_placements().await;
        self.tick_room_respawns().await;
        self.tick_room_result();
        self.tick_room_stages();
        self.tick_stealth_interest();
        self.tick_inventory().await;
        self.flush_stall_changes();
        self.tick_stalls();
        let check_npc_range = self.tick_at >= self.next_npc_window_check;
        self.tick_npc_windows();
        self.tick_item_extras(check_npc_range).await;
        self.flush_item_gains();
        self.tick_mall();
        // SKS-039 (Q-2565): a held skill the tick dropped is answered in it.
        npc::combat::settle_held_skills(self);
        lap.lap(&mut phases.after_npcs);
        self.flush_npc_moves();
        lap.lap(&mut phases.npc_move_broadcast);
        self.clock.characters.store(
            u32::try_from(self.characters.len()).unwrap_or(u32::MAX),
            Ordering::Relaxed,
        );
        phases.fanout = self.fanout.swap(0, Ordering::Relaxed);
        phases
    }

    fn ruler_time_message(&self) -> ServerMessage {
        let zone = self.map.server.id;
        let Some(weather) = self.simulation.wars.royal_weather(self.world, zone) else {
            return self.time.message(zone);
        };
        let mut time = self.time.snapshot(zone);
        time.weather = weather.preset;
        time.intensity = weather.intensity;
        ServerMessage::TimeOfDay(time)
    }

    fn broadcast(&self, message: &ServerMessage) {
        for player in self.residents.values().filter(|player| !player.frozen) {
            player.output.send(Role::World, message.clone());
        }
    }

    fn refresh_rules(&self, player: Option<CharId>) {
        let provider = self.simulation.zone_rules_provider();
        let send = |player: &Resident| {
            let view = PlayerView::new(&player.character, player.spawn.id);
            player.output.send(
                Role::World,
                self.war_rules_message(provider.as_ref(), &view, || {
                    self.war_flags_view(&player.character, &player.spawn, &player.rule_stats)
                }),
            );
        };
        if let Some(player) = player {
            if let Some(resident) = self.resident_in_zone(player) {
                send(resident);
            }
        } else {
            self.residents
                .values()
                .filter(|player| !player.frozen)
                .for_each(send);
        }
    }

    fn entity(&self, character: CharId) -> Result<EntityId, ZoneError> {
        self.characters.get(&character).copied().ok_or(ZoneError::Missing)
    }

    fn resident_in_zone(&self, character: CharId) -> Option<&Resident> {
        let entity = self.entity(character).ok()?;
        self.residents.get(&entity).filter(|player| !player.frozen)
    }

    fn resident_mut(&mut self, character: CharId) -> Result<&mut Resident, ZoneError> {
        let entity = self.entity(character)?;
        self.residents
            .get_mut(&entity)
            .filter(|r| !r.frozen)
            .ok_or(ZoneError::Missing)
    }

    fn enter(
        &mut self,
        admission: Admission,
        records: Vec<cs_storage::FamiliarRecord>,
    ) -> Result<(Admitted, Option<Destination>), ZoneError> {
        self.refresh_party_claims();
        let Admission {
            mut character,
            expired,
            quest_updates,
            previous_inventory,
            told_durability,
            mut ended_fortunes,
            item_cooldowns,
            next_trade_ask,
            mut spawn,
            mut stats,
            mut rule_stats,
            move_speed_stat,
            base_speed,
            gm_revocations,
            session,
            output,
            combat,
            speed,
            locks,
            slot,
            protection,
            respawn_protection,
            follow_familiar: _,
            familiar_loot_filter,
            last_familiar_speech,
        } = admission;
        character.name = session.name();
        spawn.name.clone_from(&character.name);
        let now = self.protection_clock();
        let war_protection = (stats.hp != 0)
            .then(|| {
                self.simulation
                    .wars
                    .arrival_protection(self.world, self.map.server.id)
            })
            .and_then(|duration| respawn::protected_until(now, duration));
        let mut protected_until = respawn_protection
            .and_then(|duration| respawn::protected_until(now, duration))
            .or_else(|| protection.filter(|&until| until > now))
            .max(war_protection);
        if protected_until.is_some() {
            spawn.state |= cs_proto::entity_state_bits::PROTECTED;
        }
        if let Some(parties) = self.simulation.parties(self.world) {
            spawn.state |= parties.flags(character.id);
        }
        // EnterWorld holds no population slot yet; a zone change brings its own (SES-014, SES-020).
        let first_entry = slot.is_none();
        let clan_entry = self.simulation.clans(self.world).and_then(|clans| {
            spawn.social = Some(clans.tag(character.id));
            slot.is_none().then(|| clans.entry_messages(character.id))
        });
        let mut live = session.live();
        if !live.is_loading() {
            return Err(ZoneError::Missing);
        }
        let gm_level = live.gm.level;
        let gm_speed = live.gm.speed;
        let invisible = live.gm.invisible;
        let speed = if live.gm.revocations == gm_revocations {
            speed
        } else {
            SpeedHistory::new(base_speed * gm_speed)
        };
        let entity = spawn.id;
        let standing = self
            .simulation
            .wars
            .player_standing(&character, self.map.server.id);
        spawn.standing = Some(standing.clone());
        if self.residents.contains_key(&entity) || self.characters.contains_key(&character.id) {
            return Err(ZoneError::Duplicate);
        }
        let slot = match slot {
            Some(held) => held,
            None => Arc::new(self.population.reserve()?),
        };
        let send = |message| output.send(Role::World, message);
        let clock = skills::persistence::Clock::sample(self.tick, self.hz);
        let skill_tables = &self.simulation.data.skills;
        refund_pageless_skill_points(&mut character, skill_tables, &self.simulation.stats);
        let regen_clock = npc::combat::PlayerRegen::arrive(
            live.transfer_regen.take(),
            self.tick,
            session.client_messages(),
        );
        let mut skill_timers = live.transfer_skill_timers.take().unwrap_or_else(|| {
            skills::persistence::LiveTimers::restore(
                &character.state.skill_timers,
                skill_tables,
                clock,
                self.simulation.skill_cooldowns_persist,
            )
        });
        skill_timers.limit_statuses(&self.simulation.skills);
        skill_timers.rebase(self.tick);
        skill_timers.identify(&self.population);
        character.state.skill_timers =
            skill_timers.saved(skill_tables, clock, self.simulation.skill_cooldowns_persist);
        let status_effects = skill_timers.effects(skill_tables, self.hz, false);
        if !status_effects.statuses.is_empty() {
            spawn.state |= status_effects.bits();
            spawn.form = skill_timers.form();
            let view = self
                .simulation
                .stats
                .live_view(
                    &character,
                    spawn.id,
                    spawn.form,
                    spawn.state,
                    &self.rules,
                    &status_effects,
                )
                .map_err(|_| ZoneError::Placement)?;
            spawn.hp_pct = view.spawn.hp_pct;
            stats = view.stats;
            rule_stats = view.rule_stats;
        }
        rule_stats.clan_ranking = self
            .simulation
            .clans(self.world)
            .map_or(0, |clans| clans.ranking(character.id));
        // specs/32 "Stats" (Q-1539): after EnterWorld this SelfStats carries the attack interval; after a
        // zone change only when it changed since the last one sent. Q-1753: it carries the attack reach after
        // every entry, the world's or a zone's, and Q-1780 the centre limit with it.
        let mut entry_stats = live::speed_stats(&stats, move_speed_stat, gm_speed);
        entry_stats.attack_interval = session.attack_interval_change(stats.attack_interval);
        entry_stats.attack_reach = session.attack_reach_change(stats.attack_reach, true);
        entry_stats.attack_centre_limit = session.attack_centre_limit_change(stats.attack_centre_limit, true);
        if !send(self.ruler_time_message()) || !send(ServerMessage::SelfStats(entry_stats)) {
            return Err(ZoneError::Outbound);
        }
        character.state.hp = stats.hp;
        character.state.mp = stats.mp;
        let entered_at = if self.simulation.manual_ticks() {
            self.tick_at
        } else {
            Instant::now()
        };
        let mut inventory = inventory::ResidentInventory::new(
            &self.simulation.inventory,
            &character,
            &rule_stats,
            &spawn,
            gm_level,
            &self.rules,
            entered_at,
        );
        inventory.cooldowns = item_cooldowns;
        // A first entry sends the whole inventory below, so nothing differs then.
        inventory.told = if previous_inventory.is_some() {
            told_durability
        } else {
            BTreeMap::new()
        };
        inventory.next_trade_ask = next_trade_ask;
        inventory.remote = session.remote_trade.clone();
        if previous_inventory.is_none() {
            let records_shown = records.iter().map(|record| self.wire_familiar_record(record));
            for message in familiars::record_messages(records_shown, true, &[]) {
                if !send(message) {
                    return Err(ZoneError::Outbound);
                }
            }
        }
        if let Some(previous) = previous_inventory {
            let slots = &character.state.inventory;
            for update in inventory.summary.updates(
                &previous,
                &self.simulation.inventory,
                slots,
                slots,
                cs_proto::InventoryReason::Other,
                None,
            ) {
                if !send(ServerMessage::InventoryUpdate(update)) {
                    return Err(ZoneError::Outbound);
                }
            }
        } else if !send(ServerMessage::Inventory(
            inventory
                .summary
                .inventory(&self.simulation.inventory, &character.state.inventory),
        )) {
            return Err(ZoneError::Outbound);
        }
        for slot in &expired {
            if !send(ServerMessage::InventoryUpdate(inventory::entry_expiry(
                slot,
                &self.simulation.inventory,
            ))) {
                return Err(ZoneError::Outbound);
            }
        }
        let region = self.regions.at(spawn.position);
        let nearby = self.regions.nearby(region, entity);
        let detection = skill_timers.detection(skill_tables, false);
        let entering = rules::player_view(&character, &spawn, &rule_stats, gm_level, "standing").value();
        let mut hidden_on_entry = Vec::new();
        for id in &nearby {
            if !self.send_bundle_spawn(*id, character.id, send) {
                return Err(ZoneError::Outbound);
            }
            if let Some(peer) = self.entity_ref(*id)
                && peer.visible_to(gm_level)
            {
                if self.stealth_hidden(*id, entity, spawn.position, gm_level, detection, Some(&entering)) {
                    hidden_on_entry.push(*id);
                } else if !send(ServerMessage::EntitySpawn(peer.spawn()))
                    || self
                        .siege_standing_on_spawn(*id, &character)
                        .is_some_and(|message| !send(message))
                    || self.stall_sign(*id).is_some_and(|sign| !send(sign))
                    || !self.spawn_statuses(*id, send)
                {
                    return Err(ZoneError::Outbound);
                }
            }
        }
        if !skills::persistence::send_skill_state_on_entry(
            &character,
            &self.simulation.stats,
            skill_tables,
            &skill_timers,
            self.hz,
            send,
        ) {
            return Err(ZoneError::Outbound);
        }
        if let Some(messages) = clan_entry {
            for message in messages {
                if !send(message) {
                    return Err(ZoneError::Outbound);
                }
            }
        }
        let provider = self.simulation.zone_rules_provider();
        let player = PlayerView::new(&character, entity);
        if !send(self.war_rules_message(provider.as_ref(), &player, || {
            self.war_flags_view(&character, &spawn, &rule_stats)
        })) {
            return Err(ZoneError::Outbound);
        }
        if !live.event_login && !events::quests::send_list(&character.state.events.quests, send) {
            return Err(ZoneError::Outbound);
        }
        if !send(crate::war::standing_message(entity, standing))
            || !send(ServerMessage::ZoneEntered(ZoneEntered {
                zone: self.map.server.id,
            }))
        {
            return Err(ZoneError::Outbound);
        }
        if live.event_login
            && !quest_updates
                .into_iter()
                .all(|update| send(ServerMessage::QuestUpdate(update)))
        {
            return Err(ZoneError::Outbound);
        }
        if respawn_protection.is_some()
            && !send(ServerMessage::Respawn(cs_proto::Respawn {
                zone: self.map.server.id,
                position: spawn.position,
                heading: spawn.heading,
                hp: stats.hp,
                mp: stats.mp,
            }))
        {
            return Err(ZoneError::Outbound);
        }
        let (reports, inbox) = MoveReports::channel(self.simulation.input_cap, self.clock.clone());
        let presence = Residency(ZoneOutput::new(output.clone()));
        ended_fortunes.append(&mut live.transfer_fortunes);
        let summon = live.entered(self.key(), &output);
        drop(live);
        if !self
            .simulation
            .wars
            .on_arrival(self.world, self.map.server.id, send)
        {
            return Err(ZoneError::Outbound);
        }
        // WLD-097 arrival protection (Q-1468). A respawn arrival keeps its own; a dead arrival gets none.
        if respawn_protection.is_none() && stats.hp != 0 {
            let arrival = if first_entry {
                respawn::Arrival::Enter
            } else {
                respawn::Arrival::ZoneChange
            };
            let view = rules::player_view(&character, &spawn, &rule_stats, gm_level, "standing");
            if let Some(until) = respawn::protected_until(now, self.arrival_protection(arrival, &view)) {
                // A new protection restarts the time.
                protected_until = Some(until).max(war_protection);
                spawn.state |= cs_proto::entity_state_bits::PROTECTED;
            }
        }
        // WLD-096 entering dead (Q-1474): a character saved at hp 0 dies again once it is in the zone.
        let entered_dead = first_entry && stats.hp == 0;
        let position = spawn.position;
        let familiar = familiars::Owner::new(
            self.simulation.inventory.companion_area(),
            records,
            familiar_loot_filter,
            last_familiar_speech,
        );
        let resident = Resident {
            familiar,
            form_choice: None,
            fortune: None,
            ended_fortunes,
            item_gains: Vec::new(),
            last_striker: None,
            wars: self.simulation.wars.clone(),
            browsing: None,
            stall_items_changed: false,
            data: self.simulation.data.clone(),
            character,
            skill_timers,
            regen_clock,
            status_effects,
            casts: skills::Casts::default(),
            inventory,
            dialogue: events::Dialogue::default(),
            open_loot: BTreeSet::new(),
            rule_stats,
            spawn,
            output,
            combat,
            targeting: npc::combat::Targeting::default(),
            snapshot: session.snapshot.clone(),
            _slot: slot.clone(),
            gm_level,
            session,
            stats,
            move_speed_stat,
            base_speed,
            gm_speed,
            invisible,
            frozen: false,
            warping: false,
            warp_offer: None,
            npcless_class_offer: None,
            protected_until,
            movement: Movement::new(self.tick, self.tick_at, speed),
            locks,
            lock_started: None,
            pending_move: None,
            last_broadcast: None,
            inbox,
            presence: Some(presence),
        };
        self.simulation.wars.war_present(
            self.world,
            self.map.server.id,
            resident.character.id,
            resident.character.nation,
        );
        resident.publish_snapshot();
        self.characters.insert(resident.character.id, entity);
        let character = resident.character.id;
        self.residents.insert(entity, resident);
        self.settle_room_seat(character);
        self.may_be_stealthed(entity);
        if let Some(parties) = self.simulation.parties(self.world) {
            parties.entered(character, entity, self.status_layers(entity));
        }
        self.stealth_interest
            .extend(hidden_on_entry.into_iter().map(|id| ((id, entity), None)));
        // ENT-013, WLD-097 (Q-1473): a respawn through a zone change spawns as `respawn`, any other entry as `enter`.
        let arrival = if respawn_protection.is_some() {
            cs_proto::ArrivalKind::Respawn
        } else {
            cs_proto::ArrivalKind::Enter
        };
        self.add_interest_as(entity, position, Some(arrival));
        if protected_until.is_some() {
            self.publish_state_at(entity, position);
        }
        if entered_dead {
            // No new experience loss: the saved pending loss and last death stay (WLD-094, SKS-061).
            let message = ServerMessage::Death(cs_proto::Death {
                id: entity,
                killer: None,
            });
            if let Some(player) = self.residents.get(&entity) {
                player.output.send(Role::World, message.clone());
            }
            self.send_entity_update(entity, &self.neighbours(entity), &message);
        }
        if let Some(serials) = self.simulation.serials.get(&self.world) {
            serials.refill(&self.simulation.storage, self.world);
        }
        self.drain_quest_kills(character);
        // NQS-071, WAR-042: awards held while the character was changing zone.
        self.take_held_awards(character);
        self.event_login(entity);
        Ok((Admitted { slot, reports }, summon))
    }
}

#[cfg(feature = "test-hooks")]
#[allow(clippy::panic)]
fn panic_zone_for_test() -> ! {
    panic!("injected zone panic")
}

pub(crate) type Zones = BTreeMap<ZoneId, ZoneHandle>;

/// SKS-021 (Q-1691): points a stored character holds on a page with no `skill_pages` row (a content
/// update removed or renumbered it) go back to the free pool when the character is loaded, logged
/// once. They are gone from the page map afterwards, so a later entry finds nothing to move.
fn refund_pageless_skill_points(
    character: &mut Character,
    skill_tables: &crate::data::skills::SkillTables,
    stats: &crate::world::Stats,
) {
    let mut refunded: Vec<(u8, u16)> = Vec::new();
    character.state.skill_points.retain(|&page, &mut points| {
        let kept = skill_tables.page(page).is_some();
        if !kept && points > 0 {
            refunded.push((page, points));
        }
        kept
    });
    if refunded.is_empty() {
        return;
    }
    let returned: u16 = refunded
        .iter()
        .fold(0, |sum, &(_, points)| sum.saturating_add(points));
    let free = stats.free_skill_points(&character.state).saturating_add(returned);
    if stats.set_free_skill_points(&mut character.state, free) {
        tracing::info!(
            character = %character.name,
            pages = ?refunded,
            returned,
            free,
            "skill points on pages with no skill_pages row returned to the free pool"
        );
    } else {
        tracing::warn!(
            character = %character.name,
            pages = ?refunded,
            returned,
            "skill points on pages with no skill_pages row dropped: the profile has no free_skill_points stat"
        );
    }
}

#[cfg(test)]
#[path = "entity_ids_tests.rs"]
mod entity_ids_tests;
