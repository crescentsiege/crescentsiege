use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, TryLockError, Weak};
use std::time::Duration;

use cs_proto::{ChatFailReason, ChatReceive, DisconnectReason, EntityId, Role, ServerMessage, TownCode};
use cs_storage::{AccountId, CharId, Character, CharacterState, GmLevel, WorldId, ZoneId, fold_name};
use tokio::{sync::watch, time::Instant};

use crate::config::ServerConfig;
use crate::content::{ContentBundle, ContentError, RuleSource};
use crate::data::ServerData;
use crate::net::SessionOutput;
use crate::world::{
    Stats, board,
    party::{Parties, Vitals},
};

use super::rules_provider::ZoneRulesProvider;
use super::{Destination, Placement, ZoneError, ZoneHandle, ground, helper, movement, npc, respawn};

#[derive(Debug)]
pub(crate) struct Simulation {
    pub(crate) board_settings: board::Settings,
    boards: BTreeMap<WorldId, board::Board>,
    pub(crate) wars: Arc<crate::war::Wars>,
    pub(super) movement: movement::Settings,
    pub(super) region_size: f64,
    pub(super) radius: i64,
    pub(super) emotes: Vec<u16>,
    pub(super) input_cap: usize,
    seeds: BTreeMap<WorldId, u64>,
    pub(crate) data: Arc<ServerData>,
    pub(crate) storage: Arc<cs_storage::StorageHandle>,
    pub(super) service_hash: cs_storage::PasswordHashConfig,
    pub(super) service_hash_slots: Arc<tokio::sync::Semaphore>,
    pub(crate) inventory: Arc<crate::inventory::InventoryProfile>,
    pub(super) serials: BTreeMap<WorldId, crate::inventory::Serials>,
    pub(super) npc: npc::Settings,
    pub(super) familiars: super::familiars::Settings,
    pub(super) familiar_cooldowns: std::sync::Mutex<super::familiars::Cooldowns>,
    pub(super) preview_npcs: BTreeSet<u32>,
    pub(super) seals: super::inventory::seals::Settings,
    pub(crate) seal_records: super::item_extras::records::Records,
    pub(crate) item_extras: super::item_extras::Settings,
    pub(crate) mall: crate::mall::Settings,
    stall_settings: RwLock<super::stalls::Settings>,
    pub(super) shops: super::inventory::ShopSettings,
    pub(super) shop_stock: super::inventory::WorldStock,
    pub(super) ground: ground::Settings,
    pub(super) combat: npc::combat::Settings,
    pub(super) respawn: respawn::Settings,
    pub(super) objects: super::objects::Settings,
    pub(super) creation: crate::world::Characters,
    pub(super) helper: helper::Settings,
    pub(crate) stats: Arc<Stats>,
    pub(super) skill_cooldowns_persist: bool,
    /// GM-002 `invisible` (Q-1585): `gm.start_invisible`, a GM's session starts invisible.
    gm_start_invisible: bool,
    pub(super) skills: super::skills::Settings,
    pub(super) skills_forms: Option<Arc<cs_formats::table::Table>>,
    pub(super) rule_source: Arc<RuleSource>,
    zone_rules_provider: RwLock<Arc<dyn ZoneRulesProvider>>,
    parties: BTreeMap<WorldId, Parties>,
    clans: BTreeMap<WorldId, crate::clans::api::ClanService>,
    pub(super) tick_rates: BTreeMap<WorldId, u16>,
    /// Every running zone task, event rooms included (ROM-001).
    zones: Mutex<BTreeMap<(WorldId, super::ZoneKey), ZoneHandle>>,
    /// Each hosted world's event rooms (specs/4H).
    rooms: BTreeMap<WorldId, crate::event_rooms::Registry>,
    /// Where room starts go: the zone supervisor, set once it exists (ROM-003).
    room_starter: std::sync::OnceLock<tokio::sync::mpsc::UnboundedSender<super::StartRoom>>,
    sessions: Mutex<SessionDirectory>,
    #[cfg(feature = "test-hooks")]
    manual_ticks: bool,
    #[cfg(feature = "test-hooks")]
    clocked_manual_ticks: bool,
    #[cfg(feature = "test-hooks")]
    pub(crate) fortune_test_time: std::sync::atomic::AtomicI64,
    #[cfg(feature = "test-hooks")]
    pub(crate) item_expiry_test_time: std::sync::atomic::AtomicI64,
    #[cfg(feature = "test-hooks")]
    quest_test_clock: Option<cs_storage::ManualClock>,
    #[cfg(feature = "test-hooks")]
    pub(crate) drop_outcomes: tokio::sync::broadcast::Sender<crate::server::DropOutcome>,
    #[cfg(feature = "test-hooks")]
    pub(crate) award_race: AwardRaceGates,
    /// While set, world sessions leave a zone change the zone has already made unannounced:
    /// the character stays between zones, detached from the old zone with no `ZoneChange`
    /// sent, as when the session task has not yet woken for it.
    #[cfg(feature = "test-hooks")]
    pub(crate) hold_zone_changes: std::sync::atomic::AtomicBool,
}

#[derive(Debug, Default)]
struct SessionDirectory {
    by_name: HashMap<(WorldId, String), ZoneSession>,
    selecting: HashMap<(WorldId, CharId), Vec<u32>>,
    /// WAR-042 (Q-1671): war kill awards handed back to a character that was selected again
    /// while their offline write waited; the session it registers holds them.
    selecting_war_awards: HashMap<(WorldId, CharId), Vec<super::war_hooks::HeldWarAward>>,
    offline_kills: HashMap<(WorldId, CharId), Vec<u32>>,
    /// REF-020A (Q-1801): quests a character's next login counts as already offered (NQS-051), set by a replay
    /// before the character enters; the session that login registers takes them.
    offered_on_login: HashMap<(WorldId, CharId), std::collections::BTreeSet<u32>>,
    /// REF-030 (Q-2224): characters whose next login's own triggers drop their `story_scene` actions, set by a
    /// replay before the character enters; the session that login registers takes the mark. Test builds only.
    #[cfg(feature = "test-hooks")]
    skip_login_scenes: std::collections::HashSet<(WorldId, CharId)>,
}

/// Test gates that hold a war kill award's offline write and a character selection, to force the
/// race of WAR-042's offline write against a login (Q-1671).
#[cfg(feature = "test-hooks")]
#[derive(Debug, Default)]
pub(crate) struct AwardRaceGates {
    /// Holds an offline write before it starts, and again before each round it writes again.
    /// Its `finished` counts the offline writes that have ended.
    pub(crate) offline: TestGate,
    /// Holds a character selection once it is listed as selecting. Its `finished` counts the
    /// selections that ended without registering a session.
    pub(crate) selection: TestGate,
    /// Holds an offline write that found its character selected or present, before it hands
    /// the awards back to that login.
    pub(crate) hand_back: TestGate,
    /// The character whose next selection fails once it is listed as selecting and its stored
    /// character is loaded: the connection is closed with `Disconnect { other }` and the
    /// selection ends without registering a session.
    pub(crate) failing_selection: Mutex<Option<CharId>>,
}

#[cfg(feature = "test-hooks")]
impl AwardRaceGates {
    /// Whether this selection of `id` is the one [`Self::failing_selection`] names; it is
    /// cleared when it is.
    pub(crate) fn fails_selection(&self, id: CharId) -> bool {
        self.failing_selection
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take_if(|failing| *failing == id)
            .is_some()
    }
}

/// A gate that holds whoever passes it while it is closed: whether it is closed, how many wait
/// at it, and how many have finished the work behind it.
#[cfg(feature = "test-hooks")]
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct TestGateState {
    pub(crate) held: bool,
    pub(crate) waiting: usize,
    pub(crate) finished: usize,
}

#[cfg(feature = "test-hooks")]
#[derive(Debug)]
pub(crate) struct TestGate(watch::Sender<TestGateState>);

#[cfg(feature = "test-hooks")]
impl Default for TestGate {
    fn default() -> Self {
        Self(watch::channel(TestGateState::default()).0)
    }
}

#[cfg(feature = "test-hooks")]
impl TestGate {
    /// Waits while the gate is closed.
    pub(crate) async fn pass(&self) {
        let mut held = false;
        self.0.send_if_modified(|state| {
            held = state.held;
            if held {
                state.waiting += 1;
            }
            held
        });
        if held {
            let _ = self.0.subscribe().wait_for(|state| !state.held).await;
            self.0
                .send_modify(|state| state.waiting = state.waiting.saturating_sub(1));
        }
    }

    /// Counts one finished piece of the work behind the gate.
    pub(crate) fn finished(&self) {
        self.0.send_modify(|state| state.finished += 1);
    }

    /// Closes or opens the gate when `held` says so; the state after.
    pub(crate) fn set(&self, held: Option<bool>) -> TestGateState {
        if let Some(held) = held {
            self.0.send_modify(|state| state.held = held);
        }
        *self.0.borrow()
    }
}

impl Simulation {
    pub(crate) fn fortune_time(&self) -> i64 {
        #[cfg(feature = "test-hooks")]
        {
            let now = self.fortune_test_time.load(Ordering::Relaxed);
            if now != i64::MIN {
                return now;
            }
        }
        crate::login::now()
    }

    pub(crate) fn item_expiry_time(&self) -> i64 {
        #[cfg(feature = "test-hooks")]
        {
            let now = self.item_expiry_test_time.load(Ordering::Relaxed);
            if now != i64::MIN {
                return now;
            }
        }
        crate::login::now()
    }

    /// UTC seconds of quest times: `started_at`, `completed_at`, repeat cooldowns and the
    /// quest payment's item log (the system clock; under test hooks, the configured clock).
    pub(crate) fn quest_time(&self) -> i64 {
        #[cfg(feature = "test-hooks")]
        if let Some(clock) = &self.quest_test_clock {
            return clock.now();
        }
        crate::login::now()
    }

    pub(crate) fn new(
        content: &ContentBundle,
        config: &ServerConfig,
        stats: Arc<Stats>,
        wars: Arc<crate::war::Wars>,
        storage: cs_storage::StorageHandle,
    ) -> Result<Self, ContentError> {
        let profile = &content.profile;
        let rule_source = content
            .zone_rules
            .clone()
            .ok_or_else(|| ContentError::Profile("zone rule loader is unavailable".into()))?;
        let storage = Arc::new(storage);
        let social_settings = Arc::new(crate::social::Settings::load(content, &content.inventory)?);
        let clan_settings = Arc::new(crate::clans::Settings::load(content)?);
        let clans = config
            .worlds
            .iter()
            .map(|world| {
                let social = Arc::new(crate::social::Social::new(
                    world.id,
                    social_settings.clone(),
                    &storage,
                    stats.clone(),
                    &rule_source,
                )?);
                crate::clans::api::ClanService::new(
                    world.id,
                    &storage,
                    clan_settings.clone(),
                    &rule_source,
                    social,
                    wars.clone(),
                )
                .map(|clans| (world.id, clans))
            })
            .collect::<Result<BTreeMap<_, _>, _>>()
            .map_err(|error| ContentError::Profile(error.to_string()))?;
        // CSS-078: the party rules see the clan views and `clan_relation` of their world.
        let parties = config
            .worlds
            .iter()
            .map(|world| {
                Parties::new(
                    profile,
                    &rule_source,
                    stats.max_level(),
                    clans.get(&world.id).cloned(),
                )
                .map(|parties| (world.id, parties))
            })
            .collect::<Result<_, _>>()
            .map_err(|error| ContentError::Profile(error.to_string()))?;
        Ok(Self {
            zone_rules_provider: RwLock::new(wars.clone()),
            board_settings: board::Settings::load(profile),
            boards: config
                .worlds
                .iter()
                .map(|world| (world.id, Default::default()))
                .collect(),
            wars,
            parties,
            clans,
            movement: movement::Settings::load(profile),
            region_size: profile.float("interest.region_size").unwrap_or(48.0),
            radius: profile.int("interest.radius").unwrap_or(1),
            emotes: cs_profile::engine::entities::emote_allowed(profile),
            input_cap: config.limits.max_inputs_per_tick.max(1) as usize,
            seeds: config
                .worlds
                .iter()
                .map(|world| {
                    let seed = world
                        .simulation_seed
                        // Every drawn seed must fit the replay key's signed TOML integer range.
                        .unwrap_or_else(|| getrandom::u64().unwrap_or(0) >> 1);
                    (world.id, seed)
                })
                .collect(),
            data: content.server_data.clone(),
            seals: super::inventory::seals::Settings::load(profile),
            seal_records: super::item_extras::records::Records::load(&storage, &stats)?,
            storage,
            service_hash: config.login.password_hash,
            service_hash_slots: Arc::new(tokio::sync::Semaphore::new(config.login.hash_threads)),
            inventory: content.inventory.clone(),
            serials: config
                .worlds
                .iter()
                .map(|world| (world.id, Default::default()))
                .collect(),
            npc: npc::Settings::load(profile)?,
            familiars: super::familiars::Settings::load(content),
            familiar_cooldowns: Default::default(),
            preview_npcs: profile
                .list("preview.npcs")
                .into_iter()
                .flatten()
                .filter_map(|value| match value {
                    cs_profile::ProfileValue::Int(id) => u32::try_from(*id).ok(),
                    _ => None,
                })
                .collect(),
            item_extras: super::item_extras::Settings::load(profile),
            mall: crate::mall::Settings::load(profile),
            stall_settings: RwLock::new(super::stalls::Settings::load(profile)),
            shops: super::inventory::ShopSettings::load(profile),
            shop_stock: config
                .worlds
                .iter()
                .flat_map(|world| {
                    content
                        .server_data
                        .shops
                        .keys()
                        .map(|&shop| ((world.id, shop), Mutex::default()))
                })
                .collect(),
            ground: ground::Settings::load(profile),
            combat: npc::combat::Settings::load(profile),
            respawn: respawn::Settings::load(profile),
            objects: super::objects::Settings::load(profile),
            creation: crate::world::Characters::new(content),
            helper: helper::Settings::load(profile),
            stats,
            skill_cooldowns_persist: profile.bool("skills.cooldowns_persist").unwrap_or(true),
            gm_start_invisible: profile.bool("gm.start_invisible").unwrap_or(false),
            skills: super::skills::Settings::load(profile),
            skills_forms: content.tables.get("forms").cloned(),
            rule_source,
            tick_rates: config
                .worlds
                .iter()
                .map(|world| (world.id, world.tick_rate_hz.max(1)))
                .collect(),
            zones: Mutex::default(),
            rooms: {
                let settings = crate::event_rooms::Settings::load(profile);
                let definitions = crate::event_rooms::events::load(profile);
                let schedule = crate::event_rooms::events::load_schedule(profile);
                config
                    .worlds
                    .iter()
                    .map(|world| {
                        (
                            world.id,
                            crate::event_rooms::Registry::with_events(
                                settings,
                                definitions.clone(),
                                schedule.clone(),
                            ),
                        )
                    })
                    .collect()
            },
            room_starter: std::sync::OnceLock::new(),
            sessions: Mutex::default(),
            #[cfg(feature = "test-hooks")]
            manual_ticks: config.manual_zone_ticks_for_test,
            #[cfg(feature = "test-hooks")]
            clocked_manual_ticks: config.clocked_manual_zone_ticks_for_test,
            #[cfg(feature = "test-hooks")]
            fortune_test_time: std::sync::atomic::AtomicI64::new(i64::MIN),
            #[cfg(feature = "test-hooks")]
            item_expiry_test_time: std::sync::atomic::AtomicI64::new(i64::MIN),
            #[cfg(feature = "test-hooks")]
            quest_test_clock: config.quest_clock_for_test.0.clone(),
            #[cfg(feature = "test-hooks")]
            drop_outcomes: tokio::sync::broadcast::channel(256).0,
            #[cfg(feature = "test-hooks")]
            award_race: AwardRaceGates::default(),
            #[cfg(feature = "test-hooks")]
            hold_zone_changes: std::sync::atomic::AtomicBool::new(false),
        })
    }

    pub(super) fn manual_ticks(&self) -> bool {
        #[cfg(feature = "test-hooks")]
        {
            self.manual_ticks
        }
        #[cfg(not(feature = "test-hooks"))]
        {
            false
        }
    }

    /// Manual ticks whose boundaries and request arrivals are on Tokio's clock
    /// (`clocked_manual_zone_ticks_for_test`).
    #[cfg(feature = "test-hooks")]
    pub(super) fn clocked_manual_ticks(&self) -> bool {
        self.manual_ticks && self.clocked_manual_ticks
    }

    pub(crate) fn board(&self, world: WorldId) -> Option<&board::Board> {
        self.boards.get(&world)
    }

    pub(crate) fn remove_board_posts(&self, world: WorldId, owner: CharId) {
        if let Some(board) = self.board(world) {
            board.posts().prune(|id| id != owner);
        }
    }

    pub(super) fn board_sessions(&self, world: WorldId) -> BTreeMap<CharId, ZoneSession> {
        self.world_sessions(world)
            .into_iter()
            .filter(|session| !matches!(session.live().phase, Phase::Offline))
            .map(|session| (session.char_id, session))
            .collect()
    }

    pub(crate) fn clans(&self, world: WorldId) -> Option<&crate::clans::api::ClanService> {
        self.clans.get(&world)
    }

    pub(crate) fn social(&self, world: WorldId) -> Option<&Arc<crate::social::Social>> {
        self.clans(world).map(crate::clans::api::ClanService::social)
    }

    /// Seed for independent world simulation random streams.
    pub(crate) fn allocate_item_serial(
        &self,
        storage: &cs_storage::StorageHandle,
        world: WorldId,
    ) -> Option<u64> {
        let serials = self.serials.get(&world)?;
        serials.refill(storage, world);
        serials.allocate(world, 1).ok()?.into_iter().next()
    }

    pub(crate) fn seed(&self, world: WorldId) -> u64 {
        self.seeds.get(&world).copied().unwrap_or(0)
    }

    pub(crate) fn register(&self, world: WorldId, key: super::ZoneKey, handle: ZoneHandle) {
        self.zones
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((world, key), handle);
    }

    /// The event rooms of `world` (specs/4H).
    pub(crate) fn rooms(&self, world: WorldId) -> Option<&crate::event_rooms::Registry> {
        self.rooms.get(&world)
    }

    /// Hands the zone supervisor's room starter to the room registries (ROM-003).
    pub(crate) fn set_room_starter(&self, starter: tokio::sync::mpsc::UnboundedSender<super::StartRoom>) {
        let _ = self.room_starter.set(starter);
    }

    /// Asks the zone supervisor to start a room's task; false when there is none (the server is stopping).
    pub(crate) fn start_room(&self, request: super::StartRoom) -> bool {
        self.room_starter
            .get()
            .is_some_and(|starter| starter.send(request).is_ok())
    }

    /// A room's zone is built and its spawns exist (ROM-003): it is registered and takes players. False when the
    /// room was closed meanwhile.
    pub(super) fn room_ready(&self, world: WorldId, key: super::ZoneKey, handle: ZoneHandle) -> bool {
        let Some(rooms) = self.rooms(world) else {
            return false;
        };
        self.register(world, key, handle.clone());
        if rooms.ready(key, handle, self.wars.instant()) {
            return true;
        }
        self.unregister(world, key);
        false
    }

    /// A room's zone could not be built (ROM-006).
    pub(super) fn room_failed(&self, world: WorldId, key: super::ZoneKey) {
        if let Some(rooms) = self.rooms(world) {
            rooms.failed(key);
        }
    }

    /// A room's task ended: whether it was closed on purpose (ROM-003) rather than stopped (ROM-006).
    pub(super) fn room_exited(&self, world: WorldId, key: super::ZoneKey) -> bool {
        self.unregister(world, key);
        let Some(rooms) = self.rooms(world) else {
            return true;
        };
        let closed = rooms.exited(key);
        if !closed {
            // ROM-006: its players hear that their room failed; they go back to their return places.
            for (character, seat) in rooms.seated_in(key) {
                if let Some(session) = self.session_by_character(world, character) {
                    session.output.send(
                        Role::World,
                        crate::event_rooms::no_phase(seat.event, cs_proto::WkcCode::Failed),
                    );
                }
            }
        }
        closed
    }

    /// Forgets a closed event room (ROM-003); its handle stops answering once its task ends.
    pub(crate) fn unregister(&self, world: WorldId, key: super::ZoneKey) -> Option<ZoneHandle> {
        self.zones
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&(world, key))
    }

    /// The ordinary copy (room 0) of `zone`.
    pub(crate) fn zone(&self, world: WorldId, zone: ZoneId) -> Option<ZoneHandle> {
        self.zone_at(world, super::ZoneKey::base(zone))
    }

    /// One running zone task, an event room included.
    pub(crate) fn zone_at(&self, world: WorldId, key: super::ZoneKey) -> Option<ZoneHandle> {
        self.zones
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&(world, key))
            .cloned()
    }

    /// Every running copy of `zone` in `world`, room 0 first: for what reaches all of a zone's residents by its
    /// ID (time, weather, clan tags, GM broadcasts; ROM-001).
    pub(crate) fn rooms_of(&self, world: WorldId, zone: ZoneId) -> Vec<ZoneHandle> {
        self.zones
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .range((world, super::ZoneKey::new(zone, 0))..=(world, super::ZoneKey::new(zone, u16::MAX)))
            .map(|(_, handle)| handle.clone())
            .collect()
    }

    /// The open event rooms of `world` (room 0 of every zone left out), in key order.
    pub(crate) fn event_rooms(&self, world: WorldId) -> Vec<(super::ZoneKey, ZoneHandle)> {
        self.zones
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|((id, key), _)| *id == world && key.is_room())
            .map(|((_, key), handle)| (*key, handle.clone()))
            .collect()
    }

    pub(super) fn stall_settings(&self) -> super::stalls::Settings {
        self.stall_settings
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) async fn reload_market_availability(&self, stall_enabled: bool, mall_enabled: bool) {
        self.mall.set_enabled(mall_enabled);
        self.stall_settings
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .enabled = stall_enabled;
        let zones: Vec<_> = self
            .zones
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        for zone in zones {
            if let Err(error) = zone
                .request(|done| super::Command::ProfileReload {
                    stall_enabled,
                    mall_enabled,
                    done,
                })
                .await
            {
                tracing::warn!(%error, "could not apply market availability in zone");
            }
        }
    }

    pub(crate) fn register_zone_rules_provider(&self, provider: Arc<dyn ZoneRulesProvider>) {
        let previous = std::mem::replace(
            &mut *self
                .zone_rules_provider
                .write()
                .unwrap_or_else(PoisonError::into_inner),
            provider,
        );
        drop(previous);
    }

    pub(super) fn zone_rules_provider(&self) -> Arc<dyn ZoneRulesProvider> {
        self.zone_rules_provider
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub(crate) async fn rules_changed(&self, zone: ZoneId) {
        self.refresh_zone_rules(zone, None).await;
    }

    pub(crate) async fn player_rules_changed(&self, zone: ZoneId, player: CharId) {
        self.refresh_zone_rules(zone, Some(player)).await;
    }

    async fn refresh_zone_rules(&self, zone: ZoneId, player: Option<CharId>) {
        for &world in self.tick_rates.keys() {
            if let Some(handle) = self.zone(world, zone) {
                handle.refresh_rules(player).await;
            }
        }
    }

    pub(crate) fn tick_stats(&self) -> Vec<ZoneTickStats> {
        self.zones
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(&(world, key), handle)| handle.clock.stats(world, key))
            .collect()
    }

    pub(crate) fn parties(&self, world: WorldId) -> Option<&Parties> {
        self.parties.get(&world)
    }

    pub(crate) async fn party_rule_view(
        &self,
        world: WorldId,
        session: &ZoneSession,
    ) -> Option<cs_script::Value> {
        let zone = self.zone_at(world, session.resident_key()?)?;
        zone.party_rule_view(session.char_id).await
    }

    /// NQS-061 step 5 (Q-1441): whether the character is alive and busy, from its zone.
    pub(crate) async fn party_candidate(
        &self,
        world: WorldId,
        session: &ZoneSession,
    ) -> Option<super::PartyCandidate> {
        let zone = self.zone_at(world, session.resident_key()?)?;
        zone.party_candidate(session.char_id).await
    }

    /// Route quest kills to the session being selected and defer offline war payouts.
    pub(crate) async fn begin_character_selection(
        self: &Arc<Self>,
        world: WorldId,
        id: CharId,
    ) -> CharacterSelection<'_> {
        let key = (world, id);
        let selection = loop {
            {
                let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
                if !sessions.offline_kills.contains_key(&key) && !sessions.selecting.contains_key(&key) {
                    sessions.selecting.insert(key, Vec::new());
                    break CharacterSelection {
                        simulation: self,
                        key,
                        registered: false,
                    };
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        #[cfg(feature = "test-hooks")]
        self.award_race.selection.pass().await;
        selection
    }

    /// REF-020A (Q-1801): `quests` count as already offered for the character's next login, so NQS-051's automatic
    /// offer skips them until the login after it. Replay and test builds only.
    #[cfg(feature = "test-hooks")]
    pub(crate) fn offer_on_next_login(
        &self,
        world: WorldId,
        id: CharId,
        quests: impl IntoIterator<Item = u32>,
    ) {
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        sessions
            .offered_on_login
            .entry((world, id))
            .or_default()
            .extend(quests);
    }

    /// REF-030 (Q-2224): the character's next login drops every `story_scene` that its own triggers run (the
    /// `on_login` event and the automatic quest offer), for that one login; later logins send them as usual.
    /// In memory only. Replay and test builds only.
    #[cfg(feature = "test-hooks")]
    pub(crate) fn skip_login_story_scenes(&self, world: WorldId, id: CharId) {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .skip_login_scenes
            .insert((world, id));
    }

    pub(crate) fn selecting_or_present(&self, world: WorldId, id: CharId) -> bool {
        let sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        // Registration replaces the selection marker with a session under the same lock.
        sessions.selecting.contains_key(&(world, id))
            || sessions
                .by_name
                .iter()
                .any(|((w, _), session)| *w == world && session.char_id == id)
    }

    pub(crate) fn session_by_character(&self, world: WorldId, id: CharId) -> Option<ZoneSession> {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .by_name
            .iter()
            .find(|((w, _), session)| *w == world && session.char_id == id)
            .map(|(_, session)| session.clone())
    }

    /// Register a character from EnterWorld through logout, including every zone load.
    pub(crate) fn register_session(
        self: &Arc<Self>,
        mut selection: CharacterSelection<'_>,
        character: &mut Character,
        player_entity: super::PlayerEntity,
        level: GmLevel,
        output: SessionOutput,
    ) -> WorldPresence {
        let entity = player_entity.id();
        let world = selection.key.0;
        let key = (world, fold_name(&character.name));
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        if !character.state.inventory.is_empty() {
            let mut seen = std::collections::HashSet::new();
            seen.extend(character.storage_serial_conflicts.iter().copied());
            for ((id, _), session) in &sessions.by_name {
                if *id == world && session.char_id != character.id {
                    seen.extend(
                        session
                            .state
                            .borrow()
                            .inventory
                            .iter()
                            .map(|slot| slot.item.serial),
                    );
                }
            }
            for slot in Arc::make_mut(&mut character.state.inventory) {
                if !seen.insert(slot.item.serial) {
                    tracing::warn!(world, character = %character.id, serial = slot.item.serial, "duplicate item serial loaded");
                    if self.inventory.duplicate_state != 0 {
                        slot.item.state = self.inventory.duplicate_state;
                    }
                }
            }
        }
        let (snapshot, state) = watch::channel(character.state.clone());
        output.set_gm_level(level);
        let session = ZoneSession {
            client_messages: Arc::new(AtomicU64::new(0)),
            char_id: character.id,
            account: character.account_id,
            nation: character.nation,
            name: Arc::new(Mutex::new(character.name.clone())),
            block_names: Arc::default(),
            blocks: Arc::new(Mutex::new(character.blocked_characters.clone())),
            social_limits: Arc::default(),
            fortune_day_count: Arc::default(),
            mall: Arc::default(),
            mall_play: Arc::default(),
            clan_list: Arc::new(Mutex::default()),
            after_clan_tag: Arc::new(Mutex::default()),
            snapshot,
            state,
            entity,
            output,
            remote_trade: Default::default(),
            party_vitals: Arc::new(Mutex::new(Vitals {
                class: character.class,
                hp_max: 0,
                mp_max: 0,
            })),
            sent_attack_interval: Arc::default(),
            sent_attack_reach: Arc::default(),
            sent_attack_centre_limit: Arc::default(),
            live: Arc::new(Mutex::new(LiveSession {
                event_answer: Default::default(),
                event_runs: VecDeque::new(),
                invalid_event_answers: 0,
                dropped_event_runs: 0,
                event_login: false,
                event_session_vars: BTreeMap::new(),
                quest_checks: Default::default(),
                quest_kills: sessions.selecting.remove(&selection.key).unwrap_or_default(),
                offered_quests: sessions
                    .offered_on_login
                    .remove(&selection.key)
                    .unwrap_or_default(),
                #[cfg(feature = "test-hooks")]
                skip_login_scenes: sessions.skip_login_scenes.remove(&selection.key),
                #[cfg(feature = "test-hooks")]
                login_scene_cascade: false,
                phase: Phase::Loading,
                gm: GmState {
                    level,
                    // GM-002 (Q-1585, Q-1632): with `gm.start_invisible` a GM of `invisible`'s
                    // own level (2) or above enters as after `invisible on`, so a session never
                    // starts hidden without the command to undo it.
                    invisible: self.gm_start_invisible && level >= GmLevel::GameMaster,
                    immortal: false,
                    speed: 1.0,
                    revocations: 0,
                },
                whispers: VecDeque::new(),
                summon: None,
                transfer_skill_timers: None,
                transfer_regen: None,
                transfer_fortunes: Vec::new(),
                party_awards: Vec::new(),
                war_awards: sessions
                    .selecting_war_awards
                    .remove(&selection.key)
                    .unwrap_or_default(),
                last_death: super::respawn::LastDeath::from_saved(&character.state),
                next_town_return: None,
                next_recommend: None,
            })),
        };
        sessions.by_name.insert(key.clone(), session.clone());
        selection.registered = true;
        WorldPresence {
            world,
            session,
            directory: Arc::downgrade(self),
            departing: false,
            grace: true,
            _entity: player_entity,
        }
    }

    pub(crate) async fn flush_clan_tags(&self, world: WorldId, zones: std::collections::BTreeSet<ZoneId>) {
        for zone in zones {
            for handle in self.rooms_of(world, zone) {
                handle.flush_clan_tags().await;
            }
        }
    }

    pub(crate) fn rename_session(&self, world: WorldId, session: &ZoneSession, name: &str) {
        self.remove_board_posts(world, session.char_id);
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let old = (world, fold_name(&session.name()));
        if sessions
            .by_name
            .get(&old)
            .is_some_and(|active| Arc::ptr_eq(&active.live, &session.live))
        {
            sessions.by_name.remove(&old);
        }
        *session.name.lock().unwrap_or_else(PoisonError::into_inner) = name.to_owned();
        if !matches!(session.live().phase, Phase::Offline) {
            sessions.by_name.insert((world, fold_name(name)), session.clone());
        }
    }

    pub(crate) fn publish_contact_rename(&self, world: WorldId, id: CharId, name: &str) {
        if let Some(social) = self.social(world) {
            social.renamed(id, name);
        }
        for session in self.world_sessions(world) {
            session.block_contact_renamed(id, name);
        }
    }

    /// Indexed lookup by CHA-003 folded name, including the client's zone-loading window.
    pub(crate) fn session_by_name(&self, world: WorldId, name: &str) -> Option<ZoneSession> {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .by_name
            .get(&(world, fold_name(name)))
            .cloned()
            .filter(|session| !matches!(session.live().phase, Phase::Offline))
    }

    pub(crate) fn publish_mall_balance(&self, account: AccountId, balance: cs_storage::mall::Balance) {
        let sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        for session in sessions
            .by_name
            .values()
            .filter(|session| session.account == Some(account))
        {
            session
                .mall
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .balance(&session.output, balance);
        }
    }

    pub(crate) async fn set_account_gm_level(&self, account: AccountId, level: GmLevel) {
        let entry = self
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .by_name
            .iter()
            .find(|(_, session)| session.account == Some(account))
            .map(|((world, _), session)| (*world, session.clone()));
        if let Some((world, session)) = entry {
            self.update_gm_level(world, &session, level).await;
        }
    }

    pub(crate) async fn update_gm_level(
        &self,
        world: WorldId,
        session: &ZoneSession,
        level: GmLevel,
    ) -> bool {
        loop {
            let zone = {
                let mut live = session.live();
                match live.phase {
                    Phase::Loading => {
                        live.gm.set_level(level);
                        session.output.set_gm_level(level);
                        return true;
                    }
                    Phase::Resident(zone) => zone,
                    Phase::Offline => return false,
                }
            };
            let Some(handle) = self.zone_at(world, zone) else {
                return false;
            };
            match handle.set_gm_level(session.char_id, level).await {
                Ok(()) => {
                    session.output.set_gm_level(level);
                    return true;
                }
                Err(ZoneError::Missing) if session.resident_key() != Some(zone) => {}
                Err(_) => return false,
            }
        }
    }

    /// Snapshot of world sessions, including characters loading a zone.
    pub(crate) fn world_sessions(&self, world: WorldId) -> Vec<ZoneSession> {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .by_name
            .iter()
            .filter(|((id, _), _)| *id == world)
            .map(|(_, session)| session.clone())
            .collect()
    }

    #[cfg(feature = "test-hooks")]
    pub(crate) fn replay_character_zone(&self, character: CharId) -> Option<ZoneHandle> {
        let (world, session) = self
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .by_name
            .iter()
            .find(|(_, session)| session.char_id == character)
            .map(|((world, _), session)| (*world, session.clone()))?;
        self.zone_at(world, session.resident_key()?)
    }

    /// NQS-071, WAR-042: holds award rows with `id`'s world session, which follows the character
    /// through a zone transfer. A zone takes them when the character is resident there and applies
    /// them; on arrival after a zone change the new zone takes them, and on leaving the world the
    /// departure does. `Ok` names the zone the character is resident in now, if any, to be told;
    /// `Err` gives the rows back when the character has no world session.
    pub(super) fn hold_awards<T>(
        &self,
        world: WorldId,
        id: CharId,
        rows: T,
        hold: impl FnOnce(&mut LiveSession, T),
    ) -> Result<Option<super::ZoneKey>, T> {
        // Under the directory lock: a departure takes the held rows under it too, after removing
        // the session, so a row is held either before that or not at all.
        let sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(session) = sessions
            .by_name
            .iter()
            .find(|((w, _), session)| *w == world && session.char_id == id)
            .map(|(_, session)| session)
        else {
            return Err(rows);
        };
        let mut live = session.live();
        hold(&mut live, rows);
        Ok(live.resident())
    }

    /// WAR-042 (Q-1671): gives war kill awards, whose offline write found `id` selected or present
    /// again, to that login. A world session holds them as [`Self::hold_awards`] does; a
    /// selection keeps them for the session it registers, or hands them to the offline write
    /// again when it ends unregistered. `Ok` names the zone to be told, as `hold_awards` does;
    /// `Err` gives them back when the character is neither selecting nor present any more.
    pub(super) fn hand_back_war_awards(
        &self,
        world: WorldId,
        id: CharId,
        awards: Vec<super::war_hooks::HeldWarAward>,
        mut hold: impl FnMut(&mut Vec<super::war_hooks::HeldWarAward>, super::war_hooks::HeldWarAward),
    ) -> Result<Option<super::ZoneKey>, Vec<super::war_hooks::HeldWarAward>> {
        // Under the directory lock, as registration moves the selection's rows into the session
        // and a departure takes the session's rows.
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(session) = sessions
            .by_name
            .iter()
            .find(|((w, _), session)| *w == world && session.char_id == id)
            .map(|(_, session)| session)
        {
            let mut live = session.live();
            for award in awards {
                hold(&mut live.war_awards, award);
            }
            return Ok(live.resident());
        }
        if !sessions.selecting.contains_key(&(world, id)) {
            return Err(awards);
        }
        let held = sessions.selecting_war_awards.entry((world, id)).or_default();
        for award in awards {
            hold(held, award);
        }
        Ok(None)
    }

    pub(super) fn deliver_quest_kill(self: &Arc<Self>, world: WorldId, id: CharId, template: u32) {
        let zone = {
            // Queue before selection can begin its ordered load, or give the
            // credit to the loading, resident or departing session.
            let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(kills) = sessions.selecting.get_mut(&(world, id)) {
                kills.push(template);
                return;
            }
            let Some(session) = sessions.by_name.values().find(|session| session.char_id == id) else {
                self.enqueue_offline_kills(&mut sessions, (world, id), vec![template]);
                return;
            };
            let mut live = session.live();
            live.quest_kills.push(template);
            match live.phase {
                Phase::Resident(zone) => Some(zone),
                Phase::Loading | Phase::Offline => None,
            }
        };
        if let Some(zone) = zone.and_then(|zone| self.zone_at(world, zone)) {
            zone.deliver_quest_kills(id);
        }
    }

    fn enqueue_offline_kills(
        self: &Arc<Self>,
        directory: &mut SessionDirectory,
        key: (WorldId, CharId),
        mut kills: Vec<u32>,
    ) {
        if kills.is_empty() {
            return;
        }
        if let Some(pending) = directory.offline_kills.get_mut(&key) {
            pending.append(&mut kills);
            return;
        }
        if super::events::quests::store_offline_kills(self, key.0, key.1, &kills) {
            return;
        }
        directory.offline_kills.insert(key, kills);
        let simulation = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_millis(10)).await;
                let Some(simulation) = simulation.upgrade() else {
                    return;
                };
                let mut sessions = simulation.sessions.lock().unwrap_or_else(PoisonError::into_inner);
                let Some(kills) = sessions.offline_kills.get(&key) else {
                    return;
                };
                if super::events::quests::store_offline_kills(&simulation, key.0, key.1, kills) {
                    sessions.offline_kills.remove(&key);
                    return;
                }
            }
        });
    }
}

pub(crate) struct CharacterSelection<'a> {
    simulation: &'a Arc<Simulation>,
    key: (WorldId, CharId),
    registered: bool,
}

impl Drop for CharacterSelection<'_> {
    fn drop(&mut self) {
        if self.registered {
            return;
        }
        let mut sessions = self
            .simulation
            .sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(kills) = sessions.selecting.remove(&self.key) {
            self.simulation
                .enqueue_offline_kills(&mut sessions, self.key, kills);
        }
        // WAR-042 (Q-1671): rows handed to this selection go back to the offline write.
        let war_awards = sessions
            .selecting_war_awards
            .remove(&self.key)
            .unwrap_or_default();
        drop(sessions);
        super::war_hooks::award_offline(self.simulation, self.key.0, self.key.1, war_awards);
        #[cfg(feature = "test-hooks")]
        self.simulation.award_race.selection.finished();
    }
}

const MAX_PENDING_WHISPERS: usize = 32;

#[derive(Clone, Copy)]
enum Phase {
    Loading,
    Resident(super::ZoneKey),
    Offline,
}

#[derive(Clone, Copy)]
pub(super) struct GmState {
    pub(super) level: GmLevel,
    pub(super) invisible: bool,
    /// GM-002 `immortal` (Q-1779): off at the session's start, never stored.
    pub(super) immortal: bool,
    pub(super) speed: f32,
    pub(super) revocations: u64,
}

impl GmState {
    pub(super) fn set_level(&mut self, level: GmLevel) {
        let previous = std::mem::replace(&mut self.level, level);
        if previous >= GmLevel::GameMaster && level < GmLevel::GameMaster {
            self.revocations = self.revocations.wrapping_add(1);
            self.invisible = false;
            self.speed = 1.0;
        }
    }
}

pub(super) struct LiveSession {
    pub(super) event_answer: super::events::Answer,
    pub(super) event_runs: VecDeque<tokio::time::Instant>,
    pub(super) invalid_event_answers: u64,
    pub(super) dropped_event_runs: u64,
    pub(super) event_login: bool,
    /// specs/48 NQS-021 `var` (Q-2074): the `session.` variables, kept here only (never saved), so
    /// they follow the character through zone changes and start empty at each entry to the world.
    pub(super) event_session_vars: BTreeMap<String, i64>,
    pub(super) quest_checks: BTreeMap<u32, tokio::time::Instant>,
    pub(super) quest_kills: Vec<u32>,
    pub(super) offered_quests: std::collections::BTreeSet<u32>,
    /// REF-030 (Q-2224): this session's login drops the `story_scene` actions of its own triggers (the
    /// `on_login` event and the automatic quest offer); the login takes it. Test builds only.
    #[cfg(feature = "test-hooks")]
    pub(super) skip_login_scenes: bool,
    /// Raised only while an armed login builds its own triggers' runs, and while a run so marked sets off its
    /// follow-up runs (level events, automatic offers): every run built for the session meanwhile is marked and
    /// drops its `story_scene` actions, and a queued run keeps its mark (Q-2224). Test builds only.
    #[cfg(feature = "test-hooks")]
    pub(super) login_scene_cascade: bool,
    phase: Phase,
    pub(super) gm: GmState,
    whispers: VecDeque<ChatReceive>,
    summon: Option<Destination>,
    pub(super) last_death: Option<super::respawn::LastDeath>,
    pub(super) next_town_return: Option<tokio::time::Instant>,
    pub(super) next_recommend: Option<tokio::time::Instant>,
    pub(super) transfer_fortunes: Vec<u16>,
    pub(super) transfer_skill_timers: Option<super::skills::persistence::LiveTimers>,
    /// WLD-098 (Q-2008): the player's regeneration clock, carried to the next zone.
    pub(super) transfer_regen: Option<super::npc::combat::PlayerRegen>,
    /// NQS-071 rows for this character, held until a zone it is resident in applies them.
    pub(super) party_awards: Vec<super::party_award::Award>,
    /// WAR-042 kill awards for this character, held as `party_awards`.
    pub(super) war_awards: Vec<super::war_hooks::HeldWarAward>,
}

impl LiveSession {
    pub(super) fn is_loading(&self) -> bool {
        matches!(self.phase, Phase::Loading)
    }

    fn resident(&self) -> Option<super::ZoneKey> {
        match self.phase {
            Phase::Resident(zone) => Some(zone),
            Phase::Loading | Phase::Offline => None,
        }
    }

    /// Call after sending ZoneEntered, while still holding the phase lock.
    pub(super) fn entered(&mut self, key: super::ZoneKey, output: &SessionOutput) -> Option<Destination> {
        self.phase = Phase::Resident(key);
        for line in self.whispers.drain(..) {
            if !output.send(Role::World, ServerMessage::ChatReceive(line)) {
                break;
            }
        }
        self.summon.take()
    }
}

/// Identity and output for one in-world character session across zone residencies.
#[derive(Clone)]
pub(crate) struct ZoneSession {
    pub(crate) char_id: CharId,
    #[cfg_attr(not(unix), allow(dead_code, reason = "live admin socket is Unix-only"))]
    account: Option<AccountId>,
    pub(crate) nation: u8,
    name: Arc<Mutex<String>>,
    block_names: Arc<Mutex<Vec<cs_storage::social::Contact>>>,
    blocks: Arc<Mutex<Vec<CharId>>>,
    pub(super) mall: Arc<Mutex<super::mall::Window>>,
    pub(super) mall_play: Arc<Mutex<super::mall::PlayTime>>,
    pub(super) social_limits: Arc<Mutex<super::social::Limits>>,
    clan_list: Arc<Mutex<Option<Instant>>>,
    fortune_day_count: Arc<Mutex<(i64, u32)>>,
    after_clan_tag: Arc<Mutex<VecDeque<(u64, ServerMessage)>>>,
    pub(super) snapshot: watch::Sender<CharacterState>,
    pub(crate) state: watch::Receiver<CharacterState>,
    pub(crate) entity: EntityId,
    pub(super) output: SessionOutput,
    pub(super) remote_trade: super::inventory::trade::remote::Slot,
    party_vitals: Arc<Mutex<Vitals>>,
    /// The last `SelfStats.attack_interval` sent in this world session (Q-1539), kept across zones.
    sent_attack_interval: Arc<Mutex<Option<f32>>>,
    /// The last `SelfStats.attack_reach` sent in this world session (Q-1753); every zone entry sends it again.
    sent_attack_reach: Arc<Mutex<Option<f32>>>,
    /// The last `SelfStats.attack_centre_limit` sent in this world session (Q-1780), as `sent_attack_reach`.
    sent_attack_centre_limit: Arc<Mutex<Option<f32>>>,
    live: Arc<Mutex<LiveSession>>,
    /// WLD-098 (Q-2008): how many messages this player's client has sent the world server.
    client_messages: Arc<AtomicU64>,
}

/// The `SelfStats` presence rule of Q-1753 and Q-1780: with `entry` the current value, otherwise the current
/// value only when it differs from the last one sent; either way the current value is recorded as sent.
fn entry_or_change(sent: &Mutex<Option<f32>>, current: Option<f32>, entry: bool) -> Option<f32> {
    let mut sent = sent.lock().unwrap_or_else(PoisonError::into_inner);
    let changed = entry || *sent != current;
    *sent = current;
    current.filter(|_| changed)
}

impl std::fmt::Debug for ZoneSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ZoneSession")
            .field("char_id", &self.char_id)
            .finish_non_exhaustive()
    }
}

impl ZoneSession {
    /// WLD-098 (Q-2008): a message from this player's client arrived.
    pub(crate) fn client_message(&self) {
        self.client_messages.fetch_add(1, Ordering::Relaxed);
    }

    /// WLD-098 (Q-2171): the counter itself, for the zone to count a message in queue order.
    pub(crate) fn message_counter(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.client_messages)
    }

    pub(super) fn client_messages(&self) -> u64 {
        self.client_messages.load(Ordering::Relaxed)
    }

    pub(super) fn fortune_count(&self, day: i64) -> u32 {
        let current = self
            .fortune_day_count
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if current.0 == day { current.1 } else { 0 }
    }

    pub(crate) fn set_fortune_count(&self, day: i64, count: u32) {
        *self
            .fortune_day_count
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = (day, count);
    }

    pub(crate) fn account(&self) -> Option<AccountId> {
        self.account
    }

    pub(crate) fn name(&self) -> String {
        self.name.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(crate) fn set_block_contacts(&self, contacts: Vec<cs_storage::social::Contact>) {
        self.set_blocks(contacts.iter().map(|contact| contact.id).collect());
        *self.block_names.lock().unwrap_or_else(PoisonError::into_inner) = contacts;
    }

    fn block_contact_renamed(&self, id: CharId, name: &str) {
        let mut contacts = self.block_names.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(contact) = contacts.iter_mut().find(|contact| contact.id == id) {
            contact.name = name.to_owned();
            self.send_clan(super::social::block_list(contacts.clone()));
        }
    }

    pub(crate) fn count_interaction_drop(&self) {
        self.output.count_interaction_drop();
    }

    /// See [`SessionOutput::set_full_for_test`].
    #[cfg(feature = "test-hooks")]
    pub(crate) fn set_outbound_full_for_test(&self, full: bool) {
        self.output.set_full_for_test(full);
    }

    #[cfg(feature = "test-hooks")]
    pub(crate) fn connection_stats_for_test(&self) -> cs_net::ConnectionStats {
        self.output.connection_stats()
    }

    pub(crate) fn send_clan(&self, message: ServerMessage) -> bool {
        self.output.send(Role::World, message)
    }

    pub(crate) fn queue_after_clan_tag(&self, revision: u64, message: ServerMessage) {
        let mut events = self.after_clan_tag.lock().unwrap_or_else(PoisonError::into_inner);
        if events.len() < 64 {
            events.push_back((revision, message));
        } else {
            tracing::warn!(character = %self.char_id, "clan event queue is full");
        }
    }

    pub(super) fn flush_clan_events(&self, revision: u64) {
        let mut events = self.after_clan_tag.lock().unwrap_or_else(PoisonError::into_inner);
        while events
            .front()
            .is_some_and(|(required, _)| revision.wrapping_sub(*required) <= i64::MAX as u64)
        {
            if let Some((_, message)) = events.pop_front()
                && !self.send_clan(message)
            {
                break;
            }
        }
    }

    /// CSS-101: whether this character declines a request from `sender` without asking. Every path that
    /// honours block lists (whispers, invitations, join asks, trades, rooms, challenges) asks this; letters
    /// apply the same [`super::social::block_limit`] in storage because the receiver may be offline.
    pub(crate) fn declines(&self, sender: CharId, sender_level: GmLevel, max: usize) -> bool {
        self.blocks_character(sender, super::social::block_limit(sender_level, max))
    }

    fn blocks_character(&self, other: CharId, max: usize) -> bool {
        self.blocks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .take(max)
            .any(|id| *id == other)
    }

    pub(crate) fn set_blocks(&self, ids: Vec<CharId>) {
        *self.blocks.lock().unwrap_or_else(PoisonError::into_inner) = ids;
    }

    pub(crate) fn set_whisper_block(&self, blocked: bool) {
        self.output.set_whisper_block(blocked);
    }

    pub(crate) fn allow_clan_list(&self, now: Instant, interval: std::time::Duration) -> bool {
        let mut last = self.clan_list.lock().unwrap_or_else(PoisonError::into_inner);
        if last.is_some_and(|last| now.duration_since(last) < interval) {
            // Ignored and counted (CSS-175, specs/32 note "49, ClanMembers").
            self.count_interaction_drop();
            tracing::debug!(character = %self.char_id, "ignored clan members request inside interval");
            return false;
        }
        *last = Some(now);
        true
    }

    pub(crate) fn party_vitals(&self) -> Vitals {
        *self.party_vitals.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn set_party_vitals(&self, vitals: Vitals) {
        *self.party_vitals.lock().unwrap_or_else(PoisonError::into_inner) = vitals;
    }

    /// specs/32 "Stats" (Q-1539): what an outgoing `SelfStats.attack_interval` carries, given the
    /// character's current wire interval. It is present when it differs from the last one sent in this
    /// world session (always on the first, after `EnterWorld`), and is then recorded as sent.
    pub(crate) fn attack_interval_change(&self, current: Option<f32>) -> Option<f32> {
        let current = current?;
        let mut sent = self
            .sent_attack_interval
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        (*sent != Some(current)).then(|| {
            *sent = Some(current);
            current
        })
    }

    /// specs/32 "Stats" (Q-1753): what an outgoing `SelfStats.attack_reach` carries, given the character's
    /// current wire reach. With `entry` (the first `SelfStats` after entering the world or a zone) it is always
    /// the current value; otherwise it is present only when it differs from the last one sent. Either way the
    /// current value is recorded as sent.
    pub(crate) fn attack_reach_change(&self, current: Option<f32>, entry: bool) -> Option<f32> {
        entry_or_change(&self.sent_attack_reach, current, entry)
    }

    /// specs/32 "Stats" (Q-1780): what an outgoing `SelfStats.attack_centre_limit` carries, on the same
    /// occasions as `attack_reach` ([`Self::attack_reach_change`]): always after an entry, otherwise only when
    /// it differs from the last one sent. 0 (off) is a value like any other.
    pub(crate) fn attack_centre_limit_change(&self, current: Option<f32>, entry: bool) -> Option<f32> {
        entry_or_change(&self.sent_attack_centre_limit, current, entry)
    }

    pub(crate) fn send_party(&self, message: ServerMessage) {
        self.output.send(Role::World, message);
    }

    /// Sends an unreliable party message (`PartyVitals`) and says whether it was queued: false when
    /// the transport dropped it under load (MSG-066) or could not take it.
    pub(crate) fn send_party_unreliable(&self, message: ServerMessage) -> bool {
        self.output.send_outcome(Role::World, message) == Some(cs_net::SendOutcome::Queued)
    }

    pub(crate) fn send_war(&self, message: ServerMessage) -> bool {
        message.states().contains(&self.output.state()) && self.output.send(Role::World, message)
    }

    pub(crate) fn queue_party_chat(&self, mut line: ChatReceive) {
        line.from_id = None;
        self.queue_chat(line);
    }

    pub(crate) fn queue_chat(&self, mut line: ChatReceive) {
        let mut live = self.live();
        match live.phase {
            Phase::Resident(_) => self.send_party(ServerMessage::ChatReceive(line)),
            Phase::Loading if live.whispers.len() < MAX_PENDING_WHISPERS => {
                line.from_id = None;
                live.whispers.push_back(line);
            }
            _ => {}
        }
    }

    pub(super) fn live(&self) -> MutexGuard<'_, LiveSession> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn gm_level(&self) -> GmLevel {
        self.live().gm.level
    }

    pub(crate) fn invisible(&self) -> bool {
        self.live().gm.invisible
    }

    /// GM-002 `immortal` (Q-1779): no damage takes this session's character below 1 hp.
    pub(crate) fn immortal(&self) -> bool {
        self.live().gm.immortal
    }

    pub(crate) fn set_immortal(&self, immortal: bool) {
        self.live().gm.immortal = immortal;
    }

    /// The zone (its own ID) the character is resident in; an event room answers as its zone does.
    pub(crate) fn resident_zone(&self) -> Option<ZoneId> {
        self.resident_key().map(|key| key.zone)
    }

    /// The running zone task the character is resident in, its event room included (ROM-001): what routes a
    /// request to the character's zone and what two characters compare to share a zone.
    pub(crate) fn resident_key(&self) -> Option<super::ZoneKey> {
        match self.live().phase {
            Phase::Resident(key) => Some(key),
            _ => None,
        }
    }

    pub(crate) fn online(&self) -> bool {
        !matches!(self.live().phase, Phase::Offline)
    }

    /// Switch audiences and the position used by GM lookups together.
    pub(super) fn begin_transfer(
        &self,
        destination: CharacterState,
        timers: super::skills::persistence::LiveTimers,
        regen: super::npc::combat::PlayerRegen,
    ) -> u64 {
        let mut live = self.live();
        self.snapshot.send_replace(destination);
        live.transfer_skill_timers = Some(timers);
        live.transfer_regen = Some(regen);
        if matches!(live.phase, Phase::Resident(_)) {
            live.phase = Phase::Loading;
        }
        live.gm.revocations
    }

    /// Defer a summon until ZoneReady. A newer summon supersedes the previous destination.
    pub(crate) fn summon_after_loading(&self, placement: Placement) -> bool {
        self.defer_until_loaded(Destination::At(placement))
    }

    /// Defer a move to `zone`'s arrival point for the character's nation until ZoneReady; the zone
    /// it enters then finds the point (Q-2335). Supersedes a deferred summon as a newer one does.
    pub(crate) fn arrive_after_loading(&self, zone: ZoneId) -> bool {
        self.defer_until_loaded(Destination::Arrival(zone))
    }

    fn defer_until_loaded(&self, destination: Destination) -> bool {
        let mut live = self.live();
        if !matches!(live.phase, Phase::Loading) {
            return false;
        }
        live.summon = Some(destination);
        true
    }

    pub(crate) fn blocks_whispers_from(&self, level: GmLevel) -> bool {
        level < GmLevel::GameMaster && self.output.blocks_whispers()
    }

    /// A bounded whisper queue follows the character until the server sends ZoneEntered.
    pub(crate) fn send_whisper(
        &self,
        sender_level: GmLevel,
        source: super::ZoneKey,
        sender: CharId,
        blocks_max: usize,
        mut line: ChatReceive,
    ) -> Result<(), ChatFailReason> {
        let mut live = self.live();
        if matches!(live.phase, Phase::Offline) || (live.gm.invisible && sender_level == GmLevel::Player) {
            return Err(ChatFailReason::NoSuchPlayer);
        }
        if self.blocks_whispers_from(sender_level) || self.declines(sender, sender_level, blocks_max) {
            return Err(ChatFailReason::Blocked);
        }
        match live.phase {
            Phase::Resident(zone) => {
                if zone != source {
                    line.from_id = None;
                }
                if self.output.send(Role::World, ServerMessage::ChatReceive(line)) {
                    Ok(())
                } else {
                    Err(ChatFailReason::NoSuchPlayer)
                }
            }
            Phase::Loading if live.whispers.len() < MAX_PENDING_WHISPERS => {
                line.from_id = None;
                live.whispers.push_back(line);
                Ok(())
            }
            Phase::Loading => Err(ChatFailReason::RateLimited),
            Phase::Offline => Err(ChatFailReason::NoSuchPlayer),
        }
    }

    pub(crate) fn send_if_resident(&self, message: ServerMessage) -> bool {
        let live = self.live();
        matches!(live.phase, Phase::Resident(_)) && self.output.send(Role::World, message)
    }

    pub(crate) fn kick(&self) -> bool {
        let mut live = self.live();
        if matches!(live.phase, Phase::Offline) || !self.output.close_after_flush(DisconnectReason::Kicked) {
            return false;
        }
        live.phase = Phase::Offline;
        true
    }
}

/// Owned by the world session rather than a zone actor.
pub(crate) struct WorldPresence {
    world: WorldId,
    pub(crate) session: ZoneSession,
    directory: Weak<Simulation>,
    departing: bool,
    /// Whether the party keeps the departing member for `party.disconnect_grace` (NQS-064); a
    /// ban takes it out at once (GM-010, Q-1700).
    grace: bool,
    /// The player's entity id, free again once the character has left the world (SVD-012).
    _entity: super::PlayerEntity,
}

impl Drop for WorldPresence {
    fn drop(&mut self) {
        self.departing();
        if let Some(directory) = self.directory.upgrade() {
            let mut sessions = directory.sessions.lock().unwrap_or_else(PoisonError::into_inner);
            let key = (self.world, fold_name(&self.session.name()));
            if sessions
                .by_name
                .get(&key)
                .is_some_and(|session| Arc::ptr_eq(&session.live, &self.session.live))
            {
                sessions.by_name.remove(&key);
                let kills = std::mem::take(&mut self.session.live().quest_kills);
                directory.enqueue_offline_kills(&mut sessions, (self.world, self.session.char_id), kills);
            }
            // Taken under the directory lock, which `hold_awards` holds too. The final save is done:
            // the rows still held were never applied to the resident.
            let (party_awards, war_awards) = {
                let mut live = self.session.live();
                (
                    std::mem::take(&mut live.party_awards),
                    std::mem::take(&mut live.war_awards),
                )
            };
            drop(sessions);
            super::party_award::drop_held(self.session.char_id, party_awards);
            super::war_hooks::award_offline(&directory, self.world, self.session.char_id, war_awards);
        }
    }
}

impl WorldPresence {
    /// GM-010 (Q-1700): the character was banned; its departure leaves the party at once, with
    /// no disconnect grace (a kick keeps it).
    pub(crate) fn without_grace(&mut self) {
        self.grace = false;
    }

    pub(crate) fn departing(&mut self) {
        if std::mem::replace(&mut self.departing, true) {
            return;
        }
        self.session.live().phase = Phase::Offline;
        if let Some(seat) = self.session.remote_trade.seat() {
            seat.cancel(cs_proto::TradeReason::Left);
        }
        if let Some(directory) = self.directory.upgrade() {
            directory.remove_board_posts(self.world, self.session.char_id);
            if let Some(clans) = directory.clans(self.world) {
                clans.departed(&self.session);
                clans.social().departed(&self.session);
            }
            if let Some(parties) = directory.parties(self.world) {
                parties.disconnected(&self.session, self.grace);
            }
        }
    }
}

/// Send handle for a single residency. A retained handle cannot send after a transfer or exit.
#[derive(Clone)]
pub(crate) struct ZoneOutput(Arc<Mutex<Option<SessionOutput>>>);

impl std::fmt::Debug for ZoneOutput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ZoneOutput").finish_non_exhaustive()
    }
}

impl ZoneOutput {
    pub(super) fn new(output: SessionOutput) -> Self {
        Self(Arc::new(Mutex::new(Some(output))))
    }

    #[allow(dead_code, reason = "chat-gm integration API")]
    pub(crate) fn send(&self, message: ServerMessage) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|output| output.send(Role::World, message))
    }
    /// Expire every retained copy at the end of this zone residency.
    pub(super) fn deactivate(&self) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take();
    }
}

pub(super) struct Residency(pub(super) ZoneOutput);

impl Drop for Residency {
    fn drop(&mut self) {
        self.0.deactivate();
    }
}

/// Cumulative measurements for one zone actor (ARCH-080, ARCH-082).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZoneTickStats {
    pub world: WorldId,
    pub zone: ZoneId,
    /// The event room, 0 for the ordinary zone (ROM-043).
    pub room: u16,
    pub ticks: u64,
    pub mean: Duration,
    pub worst: Duration,
    /// Inputs discarded by the LIM-012 per-tick cap.
    pub dropped_inputs: u64,
    /// Inputs that waited for room in their session queue (SRV-010A: none is refused).
    pub input_overflow: u64,
    pub dropped_audits: u64,
    /// HLS-004 refusal counters since the zone worker started, by TownResult code.
    pub town_refusals: Vec<(TownCode, u64)>,
}

/// Whether the `cs_server::zone::tick` event is on: a log filter enables that target at `debug`
/// or finer. Then a tick also times its phases ([`TickPhases`]).
pub(super) fn tick_event_enabled() -> bool {
    tracing::enabled!(target: "cs_server::zone::tick", tracing::Level::DEBUG)
}

/// One tick's work split by phase (SRV-010A), for finding what grows with a crowd: the commands
/// handled since the previous tick (requests such as attacks, casts and posture), then the tick's
/// own steps in their order. `fanout` counts the entity updates the zone queued for viewers
/// (moves, actions, states, combat results), which grows with movers × viewers.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TickPhases {
    /// Requests handled between the previous tick and this one.
    pub commands: Duration,
    /// Party and quest bits, social and clan work, protection, statuses and ground items.
    pub before_moves: Duration,
    /// The players' move reports applied, with the spawns and despawns their interest changes send.
    pub moves: Duration,
    /// The players' due moves sent to the players around them.
    pub move_broadcast: Duration,
    /// Casts and their effects.
    pub casts: Duration,
    /// Companions and NPCs: their decisions, strikes and deaths.
    pub npcs: Duration,
    /// War awards, stealth interest, inventory, stalls, item extras and the mall.
    pub after_npcs: Duration,
    /// The NPCs' due moves sent to the players around them.
    pub npc_move_broadcast: Duration,
    /// Entity updates queued for viewers since the previous tick.
    pub fanout: u64,
}

/// Times consecutive phases of a tick when on, and does nothing (no clock read) when off.
pub(super) struct PhaseLap(Option<std::time::Instant>);

impl PhaseLap {
    pub(super) fn new(on: bool) -> Self {
        Self(on.then(std::time::Instant::now))
    }

    /// Adds the time since the previous lap (or the start) to `phase`.
    pub(super) fn lap(&mut self, phase: &mut Duration) {
        if let Some(last) = &mut self.0 {
            let now = std::time::Instant::now();
            *phase = phase.saturating_add(now.saturating_duration_since(*last));
            *last = now;
        }
    }
}

fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

/// Logs one zone tick's duration under the `cs_server::zone::tick` target at `debug`, for load
/// checks that need percentiles beyond SRV-030's mean and worst, with its phases (SRV-010A). Off
/// unless a log filter enables that target at `debug` or finer, and then free apart from the
/// level check.
pub(super) fn log_tick(
    world: WorldId,
    key: super::ZoneKey,
    tick: u64,
    duration: Duration,
    budget: Duration,
    phases: &TickPhases,
) {
    if tick_event_enabled() {
        tracing::debug!(
            target: "cs_server::zone::tick",
            world,
            zone = key.zone,
            room = key.room,
            tick,
            micros = micros(duration),
            budget_micros = micros(budget),
            command_micros = micros(phases.commands),
            before_move_micros = micros(phases.before_moves),
            move_micros = micros(phases.moves),
            move_broadcast_micros = micros(phases.move_broadcast),
            cast_micros = micros(phases.casts),
            npc_micros = micros(phases.npcs),
            after_npc_micros = micros(phases.after_npcs),
            npc_move_broadcast_micros = micros(phases.npc_move_broadcast),
            fanout = phases.fanout,
            "zone tick"
        );
    }
}

#[derive(Default, Debug)]
pub(super) struct TickClock {
    pub(super) tick: AtomicU64,
    pub(super) characters: AtomicU32,
    ticks: AtomicU64,
    total_nanos: AtomicU64,
    worst_nanos: AtomicU64,
    status_window: Mutex<TickWindow>,
    pub(super) dropped_inputs: AtomicU64,
    pub(super) input_overflow: AtomicU64,
    pub(super) dropped_audits: AtomicU64,
    town_refusals: [AtomicU64; helper::TOWN_CODES.len()],
}

#[derive(Default, Debug, Clone, Copy)]
pub(super) struct TickWindow {
    count: u64,
    total_nanos: u64,
    worst_nanos: u64,
}

impl TickWindow {
    fn merge(&mut self, other: Self) {
        self.count = self.count.saturating_add(other.count);
        self.total_nanos = self.total_nanos.saturating_add(other.total_nanos);
        self.worst_nanos = self.worst_nanos.max(other.worst_nanos);
    }

    fn times(self) -> Option<(Duration, Duration)> {
        Some((
            Duration::from_nanos(self.total_nanos.checked_div(self.count)?),
            Duration::from_nanos(self.worst_nanos),
        ))
    }
}

impl TickClock {
    pub(super) fn record_town_refusal(&self, code: TownCode) {
        if let Some(counter) = self.town_refusals.get(code as usize) {
            counter.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Adds one tick's work (the commands handled since the last tick and the step) and returns it.
    pub(super) fn record(
        &self,
        command_work: &mut Duration,
        step_work: Duration,
        pending: &mut TickWindow,
    ) -> Duration {
        let duration = std::mem::take(command_work).saturating_add(step_work);
        let nanos = u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
        self.total_nanos.fetch_add(nanos, Ordering::Relaxed);
        self.worst_nanos.fetch_max(nanos, Ordering::Relaxed);
        self.ticks.fetch_add(1, Ordering::Release);

        pending.merge(TickWindow {
            count: 1,
            total_nanos: nanos,
            worst_nanos: nanos,
        });
        // Keep samples locally until the next tick if a status reader holds the window.
        let mut window = match self.status_window.try_lock() {
            Ok(window) => window,
            Err(TryLockError::Poisoned(error)) => error.into_inner(),
            Err(TryLockError::WouldBlock) => return duration,
        };
        window.merge(std::mem::take(pending));
        duration
    }

    pub(super) fn status_tick_times(&self, reset: bool) -> Option<(Duration, Duration)> {
        let snapshot = {
            let mut window = self.status_window.lock().unwrap_or_else(PoisonError::into_inner);
            if reset {
                std::mem::take(&mut *window)
            } else {
                *window
            }
        };
        snapshot.times()
    }

    fn stats(&self, world: WorldId, key: super::ZoneKey) -> ZoneTickStats {
        let ticks = self.ticks.load(Ordering::Acquire);
        ZoneTickStats {
            world,
            zone: key.zone,
            room: key.room,
            ticks,
            mean: Duration::from_nanos(
                self.total_nanos
                    .load(Ordering::Relaxed)
                    .checked_div(ticks)
                    .unwrap_or(0),
            ),
            worst: Duration::from_nanos(self.worst_nanos.load(Ordering::Relaxed)),
            dropped_inputs: self.dropped_inputs.load(Ordering::Relaxed),
            input_overflow: self.input_overflow.load(Ordering::Relaxed),
            dropped_audits: self.dropped_audits.load(Ordering::Relaxed),
            town_refusals: helper::TOWN_CODES
                .iter()
                .filter(|(code, _)| *code != TownCode::Ok)
                .filter_map(|&(code, _)| {
                    Some((
                        code,
                        self.town_refusals.get(code as usize)?.load(Ordering::Relaxed),
                    ))
                })
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tick_stats_include_command_and_step_work_and_reset_each_iteration() {
        let clock = TickClock::default();
        let mut pending = TickWindow::default();
        let mut commands = Duration::from_millis(7);
        clock.record(&mut commands, Duration::from_millis(3), &mut pending);
        assert_eq!(commands, Duration::ZERO);
        clock.record(&mut commands, Duration::from_millis(2), &mut pending);
        let stats = clock.stats(1, super::super::ZoneKey::base(1));
        assert_eq!(
            (stats.ticks, stats.mean, stats.worst),
            (2, Duration::from_millis(6), Duration::from_millis(10))
        );
    }

    /// The per-tick event: absent at the default `info`, one line per tick with the duration,
    /// budget and phases (SRV-010A) once the `cs_server::zone::tick` target is enabled at `debug`.
    #[test]
    fn srv_010_tick_event_is_opt_in_at_debug_and_carries_duration_and_budget() {
        #[derive(Clone, Default)]
        struct Log(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Log {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let run = |filter: &str| {
            let log = Log::default();
            let writer = log.clone();
            let subscriber = tracing_subscriber::fmt()
                .with_env_filter(tracing_subscriber::EnvFilter::new(filter))
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .finish();
            tracing::subscriber::with_default(subscriber, || {
                let clock = TickClock::default();
                let mut pending = TickWindow::default();
                let mut commands = Duration::from_micros(250);
                let duration = clock.record(&mut commands, Duration::from_micros(1_000), &mut pending);
                assert_eq!(duration, Duration::from_micros(1_250));
                let phases = TickPhases {
                    commands: Duration::from_micros(250),
                    before_moves: Duration::from_micros(11),
                    moves: Duration::from_micros(300),
                    move_broadcast: Duration::from_micros(400),
                    casts: Duration::from_micros(12),
                    npcs: Duration::from_micros(200),
                    after_npcs: Duration::from_micros(13),
                    npc_move_broadcast: Duration::from_micros(64),
                    fanout: 9900,
                };
                log_tick(
                    1,
                    super::super::ZoneKey::base(7),
                    42,
                    duration,
                    Duration::from_millis(50),
                    &phases,
                );
            });
            String::from_utf8(log.0.lock().unwrap().clone()).unwrap()
        };
        assert_eq!(run("info"), "");
        assert_eq!(run("debug,cs_server::zone::tick=info"), "");
        let line = run("info,cs_server::zone::tick=debug");
        assert_eq!(line.lines().count(), 1, "{line}");
        assert!(line.contains("DEBUG cs_server::zone::tick: zone tick"), "{line}");
        for field in [
            "world=1",
            "zone=7",
            "room=0",
            "tick=42",
            " micros=1250",
            "budget_micros=50000",
            "command_micros=250",
            "before_move_micros=11",
            " move_micros=300",
            "move_broadcast_micros=400",
            "cast_micros=12",
            " npc_micros=200",
            "after_npc_micros=13",
            "npc_move_broadcast_micros=64",
            "fanout=9900",
        ] {
            assert!(line.contains(field), "{field} missing from {line}");
        }
    }

    /// SRV-010A: a lap adds the time since the previous one to its phase when on, and reads no
    /// clock and changes nothing when off.
    #[test]
    fn srv_010a_phase_laps_time_consecutive_phases_only_when_on() {
        let mut off = PhaseLap::new(false);
        let mut phase = Duration::from_micros(5);
        off.lap(&mut phase);
        assert!(off.0.is_none());
        assert_eq!(phase, Duration::from_micros(5));

        let mut on = PhaseLap::new(true);
        let started = on.0.unwrap();
        let (mut first, mut second) = (Duration::ZERO, Duration::ZERO);
        on.lap(&mut first);
        let between = on.0.unwrap();
        on.lap(&mut second);
        let end = on.0.unwrap();
        assert_eq!(first, between - started);
        assert_eq!(second, end - between);
    }

    #[test]
    fn status_windows_reset_without_clearing_lifetime_stats_or_losing_contended_ticks() {
        let clock = TickClock::default();
        let mut pending = TickWindow::default();
        let mut commands = Duration::ZERO;
        clock.record(&mut commands, Duration::from_millis(10), &mut pending);
        let first = Some((Duration::from_millis(10), Duration::from_millis(10)));
        assert_eq!(clock.status_tick_times(false), first);
        assert_eq!(clock.status_tick_times(true), first);
        assert_eq!(clock.status_tick_times(false), None);

        let reader = clock.status_window.lock().unwrap();
        clock.record(&mut commands, Duration::from_millis(2), &mut pending);
        drop(reader);
        clock.record(&mut commands, Duration::from_millis(4), &mut pending);
        assert_eq!(
            clock.status_tick_times(true),
            Some((Duration::from_millis(3), Duration::from_millis(4)))
        );
        assert_eq!(clock.stats(1, super::super::ZoneKey::base(1)).ticks, 3);
        assert_eq!(
            clock.stats(1, super::super::ZoneKey::base(1)).worst,
            Duration::from_millis(10)
        );
    }
}
