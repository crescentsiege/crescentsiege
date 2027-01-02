//! World-owned wars and their zone-side event hooks (4A).

mod arenas;
pub(crate) mod battles;
mod board;
mod castles;
mod cloaks;
mod commanders;
mod data;
mod duels;
mod election;
mod entry;
mod events;
mod map_vote;
pub(crate) mod moderation;
mod notices;
mod objectives;
pub(crate) mod points;
mod questions;
#[cfg(feature = "test-hooks")]
mod replay_hooks;
mod reports;
mod rewards;
pub(crate) mod room_rewards;
mod ruler_commands;
pub(crate) mod rulers;
mod rules;
mod schedule;
pub(crate) mod siege;
mod state;
pub(crate) mod treasury;
mod victory;
mod waves;

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::Duration,
};

use cs_storage::{CharId, StoredWars, WarInstance, WorldId, ZoneId};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::{
    config::{ContentConfig, ServerConfig},
    content::{ContentBundle, ContentError, ContentProblem, record_problem},
};

pub(crate) use board::ranking_metric;
pub(crate) use castles::{fee_refusal, monument_standing};
pub(crate) use data::Wave;
use data::{Data, Definition};
pub use election::ElectionSchedule;
pub(crate) use entry::{EntryRefusal, Traveller};
pub(crate) use objectives::ObjectiveCredit;
pub(crate) use points::{Adjustment, insert_stats, standing, standing_message};
pub(crate) use questions::rate_limited as question_rate_limited;
pub(crate) use ruler_commands::CommandCaller;
pub(crate) use rules::{Fighter, standing_view};
pub use schedule::Schedule;
pub use siege::SiegeSchedule;
pub(crate) use state::{Context, Error, TICK};

pub(crate) struct Wars {
    data: Data,
    settings: Settings,
    notices: notices::Notices,
    rules: Option<Arc<tokio::sync::Mutex<cs_script::ScriptHost>>>,
    worlds: BTreeMap<WorldId, World>,
    character_entries: Arc<CharacterEntries>,
    /// Set when the server's shutdown starts saving and disconnecting (SRV-003): from then on no
    /// war outcome is decided, since members leave because the server stops, not by choice.
    stopping: std::sync::atomic::AtomicBool,
}

/// Configuration for the world war clock.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    pub utc_offset_minutes: i16,
    pub schedule: Vec<Schedule>,
    pub siege: BTreeMap<u8, SiegeSchedule>,
    pub election: Option<ElectionSchedule>,
    election_error: Option<&'static str>,
    schedule_error: Option<String>,
    #[cfg(feature = "test-hooks")]
    test_clock: Option<TestClock>,
}

/// A stepped war clock: UTC seconds from `0`, and the monotonic clock ([`Wars::instant`])
/// moved by the same steps from where both stood when the clock was set.
#[cfg(feature = "test-hooks")]
#[derive(Debug, Clone)]
struct TestClock(Arc<cs_storage::ManualClock>, Instant, i64);

#[cfg(feature = "test-hooks")]
impl TestClock {
    fn new(clock: Arc<cs_storage::ManualClock>) -> Self {
        let now = clock.now();
        Self(clock, Instant::now(), now)
    }

    fn instant(&self) -> Instant {
        let stepped = u64::try_from(self.0.now().saturating_sub(self.2)).unwrap_or(0);
        self.1 + Duration::from_secs(stepped)
    }
}

#[cfg(feature = "test-hooks")]
impl PartialEq for TestClock {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[cfg(feature = "test-hooks")]
impl Eq for TestClock {}

impl Settings {
    pub(crate) fn from_config(cfg: &cs_platform::config::Config) -> Result<Self, String> {
        let offset = cfg
            .get("war.utc_offset_minutes")
            .and_then(|entry| match entry.value() {
                cs_platform::config::Value::Integer(value) => i16::try_from(*value).ok(),
                _ => None,
            });
        let election = match cfg.get("war.election").map(cs_platform::config::Entry::value) {
            Some(cs_platform::config::Value::Table(table)) if !table.is_empty() => {
                ElectionSchedule::from_table(table).map(Some)
            }
            _ => Ok(None),
        };
        let (schedule, schedule_error) = match cfg.get("war.schedule").map(cs_platform::config::Entry::value)
        {
            Some(cs_platform::config::Value::Table(table)) => match schedule::from_table(table) {
                Ok(rows) => (rows, None),
                Err(error) => (Vec::new(), Some(error)),
            },
            _ => (Vec::new(), None),
        };
        Ok(Self {
            utc_offset_minutes: offset.unwrap_or_default(),
            siege: siege::load_schedules(cfg)?,
            election: election.unwrap_or_default(),
            election_error: election.err(),
            schedule,
            schedule_error,
            #[cfg(feature = "test-hooks")]
            test_clock: None,
        })
    }

    pub(crate) fn validate_election(&self) -> Result<(), &'static str> {
        self.election_error.map_or(Ok(()), Err)
    }

    pub(crate) fn validate_schedule_fields(&self) -> Result<(), &str> {
        self.schedule_error.as_deref().map_or(Ok(()), Err)
    }

    fn validate_schedule(&self, definitions: &BTreeMap<u16, Definition>) -> Result<(), ContentError> {
        if !(-720..=840).contains(&self.utc_offset_minutes)
            || self.schedule.len() > 64
            || self
                .schedule
                .iter()
                .any(|schedule| !definitions.contains_key(&schedule.war()))
        {
            return Err(ContentError::Profile(
                "invalid [war] schedule or UTC offset".into(),
            ));
        }
        Ok(())
    }

    fn validate_siege_schedule(&self, castles: &castles::Settings) -> Result<(), ContentError> {
        if self.siege.keys().any(|id| !castles.definitions.contains_key(id)) {
            return Err(ContentError::Profile("unknown castle in [war.siege]".into()));
        }
        Ok(())
    }

    /// Supply a shared UTC clock for war acceptance tests, including server restarts.
    #[cfg(feature = "test-hooks")]
    pub fn set_clock_for_test(&mut self, now: i64) -> Arc<cs_storage::ManualClock> {
        let clock = Arc::new(cs_storage::ManualClock::new(now));
        self.test_clock = Some(TestClock::new(clock.clone()));
        clock
    }

    /// Use `clock` as the war clock unless a test already set one ([`Self::set_clock_for_test`]).
    #[cfg(feature = "test-hooks")]
    pub(crate) fn default_clock_for_test(&mut self, clock: cs_storage::ManualClock) {
        if self.test_clock.is_none() {
            self.test_clock = Some(TestClock::new(Arc::new(clock)));
        }
    }
}

pub(crate) fn validate_content(
    profile: &cs_profile::Profile,
    tables: &BTreeMap<String, Arc<cs_formats::table::Table>>,
    config: &ContentConfig,
    settings: &Settings,
    problems: &mut Vec<ContentProblem>,
) {
    record_problem(settings.validate_election(), problems);
    record_problem(settings.validate_schedule_fields(), problems);
    if let Some(definitions) = record_problem(Data::load_definitions(profile), problems) {
        record_problem(settings.validate_schedule(&definitions), problems);
        let objectives = Data::load_objectives(tables);
        if let Some(castles) = record_problem(
            castles::Settings::load(profile, tables, &definitions, &objectives),
            problems,
        ) {
            record_problem(settings.validate_siege_schedule(&castles), problems);
        }
    }
    record_problem(cloaks::Settings::load(profile, tables), problems);
    record_problem(points::Points::load(profile), problems);
    record_problem(points::validate_start_points(profile), problems);
    record_problem(board::Settings::load(profile, tables), problems);
    record_problem(battles::Settings::load(profile), problems);
    record_problem(arenas::Settings::load(profile, tables), problems);
    record_problem(
        duels::Settings::load(profile, tables.get("hostility").map(Arc::as_ref)),
        problems,
    );
    record_problem(questions::Settings::load(profile), problems);
    validate_ruler_profile(profile, tables, problems);
    notices::Notices::validate_content(profile, config, problems);
}

pub(crate) fn validate_ruler_profile(
    profile: &cs_profile::Profile,
    tables: &BTreeMap<String, Arc<cs_formats::table::Table>>,
    problems: &mut Vec<ContentProblem>,
) {
    record_problem(
        map_vote::Settings::load(profile, tables.get("zones").map(Arc::as_ref)),
        problems,
    );
    record_problem(rulers::Settings::validate_treasury_limits(profile), problems);
    record_problem(rulers::Settings::validate_ruler_limits(profile), problems);
}

struct World {
    // Serialize durable transitions without holding the synchronous lock across storage awaits.
    actor: tokio::sync::Mutex<Clock>,
    castle_writer: tokio::sync::Mutex<()>,
    state: Mutex<State>,
    ruler_writes: tokio::sync::Mutex<()>,
    rulers: Mutex<cs_storage::rulers::Snapshot>,
    ruler_names: Mutex<BTreeMap<CharId, String>>,
    board: Mutex<board::Cache>,
    battles: battles::Places,
    places: Mutex<BTreeMap<CharId, Weak<Place>>>,
    placement_rng: Option<cs_script::Rng>,
    /// GM-010: the running mutes, which the world's chat reads.
    mutes: Arc<moderation::MuteBook>,
}

type CharacterEntries = Mutex<BTreeMap<CharId, Weak<CharacterEntry>>>;

pub(crate) struct CharacterEntry {
    entries: Weak<CharacterEntries>,
    character: CharId,
    mutex: tokio::sync::Mutex<()>,
}

impl CharacterEntry {
    pub(crate) async fn lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.mutex.lock().await
    }
}

impl Drop for CharacterEntry {
    fn drop(&mut self) {
        if let Some(entries) = self.entries.upgrade() {
            let mut entries = entries.lock().unwrap_or_else(PoisonError::into_inner);
            // A caller may already have installed a new entry for this character.
            if entries
                .get(&self.character)
                .is_some_and(|entry| entry.strong_count() == 0)
            {
                entries.remove(&self.character);
            }
        }
    }
}

#[derive(Default)]
struct Clock {
    last_month: Option<i32>,
    last_minute: Option<i64>,
    last_clock_hour: i64,
    next_count: BTreeMap<u16, Instant>,
    schedule_windows: BTreeMap<usize, i64>,
    recovering: BTreeSet<u16>,
    pending_gather: BTreeMap<u16, BTreeSet<CharId>>,
    next_report_sweep: Option<i64>,
}

#[derive(Default)]
struct State {
    wars: StoredWars,
    castles: BTreeMap<u8, cs_storage::castles::Castle>,
    joined: BTreeMap<u16, BTreeSet<CharId>>,
    event_marks: BTreeMap<u16, cs_proto::EventMarks>,
    duels: duels::Duels,
    arenas: arenas::Rooms,
    questions: BTreeMap<CharId, questions::Pending>,
    detentions: BTreeMap<CharId, cs_storage::moderation::Detention>,
    pending_detentions: BTreeSet<CharId>,
    pending_report_flags: BTreeMap<CharId, bool>,
    head_counts: BTreeMap<u16, BTreeMap<ZoneId, BTreeMap<u8, u16>>>,
    points_month: i32,
    present: BTreeMap<u16, BTreeMap<CharId, rewards::Presence>>,
    dirty: BTreeSet<u16>,
    sealed: BTreeSet<u16>,
    pending_monuments: VecDeque<objectives::PendingMonument>,
    objective_changes: BTreeMap<u16, Vec<objectives::Change>>,
    decisions: BTreeMap<u16, (u8, victory::Victory)>,
    pairs: BTreeMap<u16, points::Pairs>,
    info_readers: BTreeMap<(u16, CharId), Instant>,
    #[cfg(feature = "test-hooks")]
    replay_rulers: BTreeMap<u8, CharId>,
    #[cfg(feature = "test-hooks")]
    replay_wars: BTreeMap<u16, replay_hooks::ReplayWar>,
    board_dirty: bool,
    commander_deaths: BTreeMap<CharId, watch::Receiver<bool>>,
    pending_home: BTreeMap<CharId, crate::zone::Placement>,
    wave_removals: BTreeMap<u16, VecDeque<waves::Removal>>,
    wave_zones: BTreeMap<u16, BTreeMap<ZoneId, u16>>,
}

impl State {
    fn instance(&self, war: u16) -> Option<&WarInstance> {
        self.wars.instances.iter().find(|instance| instance.war == war)
    }

    fn active(&mut self, war: u16) -> Option<&mut WarInstance> {
        if self.sealed.contains(&war) {
            return None;
        }
        self.wars
            .instances
            .iter_mut()
            .find(|row| row.war == war && row.state == cs_storage::WarPhase::Open)
    }

    fn set_instance(&mut self, instance: WarInstance) {
        if let Some(current) = self.wars.instances.iter_mut().find(|row| row.war == instance.war) {
            *current = instance;
        } else {
            self.wars.instances.push(instance);
        }
    }
}

impl World {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A place belongs to the inbound transfer while it is queued or in the loading handshake.
#[derive(Debug)]
pub(crate) struct Place {
    war: u16,
    nation: u8,
    zone: ZoneId,
}

impl std::fmt::Debug for Wars {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wars")
            .field("definitions", &self.data.definitions)
            .finish_non_exhaustive()
    }
}

impl Wars {
    fn wall_time(&self) -> i64 {
        #[cfg(feature = "test-hooks")]
        if let Some(clock) = &self.settings.test_clock {
            return clock.0.now();
        }
        crate::login::now()
    }

    /// The war's own monotonic clock (WAR-013): every in-memory war timing reads it (participation
    /// seconds, the head-count interval, duel, arena and question deadlines, kill-pair history,
    /// clan battle start times, the information interval and audience). Tokio's clock, or, under
    /// a test war clock, that clock's steps.
    pub(crate) fn instant(&self) -> Instant {
        #[cfg(feature = "test-hooks")]
        if let Some(clock) = &self.settings.test_clock {
            return clock.instant();
        }
        Instant::now()
    }

    /// The server is saving and disconnecting everyone (SRV-003): war ticks stop, so that the
    /// departures it causes decide nothing. A battle the shutdown interrupts stays stored and
    /// ends as a draw at the next start (WAR-082).
    pub(crate) fn begin_stop(&self) {
        self.stopping.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub(crate) fn stopping(&self) -> bool {
        self.stopping.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn new(content: &ContentBundle, config: &ServerConfig) -> Result<Self, ContentError> {
        let data = Data::load(content)?;
        let settings = config.war.clone();
        settings.validate_schedule(&data.definitions)?;
        settings.validate_siege_schedule(&data.castles)?;
        let mut wars = Self::with_worlds(data, settings, config.worlds.iter().map(|world| world.id));
        for world in &config.worlds {
            if let Some(runtime) = wars.worlds.get_mut(&world.id) {
                runtime.placement_rng = world.simulation_seed.map(cs_script::Rng::seeded);
            }
        }
        wars.notices = notices::Notices::load(&content.profile, &config.content)?;
        wars.rules.clone_from(&content.rules);
        Ok(wars)
    }

    fn with_worlds(data: Data, settings: Settings, worlds: impl IntoIterator<Item = WorldId>) -> Self {
        Self {
            data,
            settings,
            notices: Default::default(),
            rules: None,
            character_entries: Arc::default(),
            stopping: std::sync::atomic::AtomicBool::new(false),
            worlds: worlds
                .into_iter()
                .map(|id| {
                    (
                        id,
                        World {
                            actor: Default::default(),
                            castle_writer: Default::default(),
                            state: Default::default(),
                            ruler_writes: Default::default(),
                            rulers: Default::default(),
                            ruler_names: Default::default(),
                            board: Default::default(),
                            battles: Default::default(),
                            places: Default::default(),
                            placement_rng: None,
                            mutes: Arc::default(),
                        },
                    )
                })
                .collect(),
        }
    }

    pub(crate) fn reload_notices(&self) -> Result<(), ContentError> {
        self.notices.reload()
    }

    fn open_in(&self, state: &State, zone: ZoneId) -> Option<&Definition> {
        state
            .wars
            .instances
            .iter()
            .filter(|instance| instance.state == cs_storage::WarPhase::Open)
            .filter_map(|instance| {
                self.data
                    .definitions
                    .get(&instance.war)
                    .map(|war| self.active_definition(war, instance))
            })
            .find(|war| war.zones.contains(&zone))
    }

    pub(crate) fn character_entry(&self, character: CharId) -> Arc<CharacterEntry> {
        let mut entries = self
            .character_entries
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = entries.get(&character).and_then(Weak::upgrade) {
            return entry;
        }
        let entry = Arc::new(CharacterEntry {
            entries: Arc::downgrade(&self.character_entries),
            character,
            mutex: tokio::sync::Mutex::new(()),
        });
        entries.insert(character, Arc::downgrade(&entry));
        entry
    }

    pub(crate) fn apply_points(&self, standing: &mut cs_storage::WarStanding, delta: i32) {
        self.data.points.apply(standing, delta);
    }

    pub(crate) fn open_id(&self, world: WorldId, zone: ZoneId) -> Option<u16> {
        self.open_in(&self.worlds.get(&world)?.state(), zone)
            .map(|war| war.id)
    }

    pub(crate) fn arrival_protection(&self, world: WorldId, zone: ZoneId) -> Duration {
        self.worlds
            .get(&world)
            .and_then(|world| self.open_in(&world.state(), zone))
            .map_or(Duration::ZERO, |war| {
                Duration::from_secs(u64::from(war.arrival_protect))
            })
    }

    pub(crate) fn spawn_enabled(&self, world: WorldId, war: u16, zone: ZoneId) -> bool {
        self.worlds.get(&world).is_some_and(|world| {
            self.data.definitions.get(&war).is_some_and(|definition| {
                world.state().instance(war).is_some_and(|instance| {
                    instance.state == cs_storage::WarPhase::Open
                        && self.active_definition(definition, instance).zones.contains(&zone)
                })
            })
        })
    }

    /// The war clock's UTC time in seconds (a test's stepped clock), for the event room schedule (ROM-011).
    pub(crate) fn utc_now(&self) -> i64 {
        self.wall_time()
    }

    /// The realm's offset from UTC in minutes (WAR-113), which the event room schedule uses too (ROM-011).
    pub(crate) fn utc_offset_minutes(&self) -> i16 {
        self.settings.utc_offset_minutes
    }

    /// ROM-011: `open_room_event(event, time)` on the war rule host; false when not scripted or failing.
    pub(crate) async fn open_room_event(&self, event: u16, time: i64) -> bool {
        let Ok(realm) = time::OffsetDateTime::from_unix_timestamp(
            time + i64::from(self.settings.utc_offset_minutes) * 60,
        ) else {
            return false;
        };
        let realm_view = cs_script::Value::record([
            ("year", cs_script::Value::Int(i64::from(realm.year()))),
            ("month", cs_script::Value::Int(i64::from(u8::from(realm.month())))),
            ("day", cs_script::Value::Int(i64::from(realm.day()))),
            ("hour", cs_script::Value::Int(i64::from(realm.hour()))),
            ("minute", cs_script::Value::Int(i64::from(realm.minute()))),
        ]);
        let event = cs_script::Value::record([("id", cs_script::Value::Int(i64::from(event)))]);
        self.call_rule("open_room_event", &[event, realm_view])
            .await
            .and_then(|result| result.as_bool().or_else(|| result.field("open")?.as_bool()))
            .unwrap_or(false)
    }

    async fn call_rule(&self, name: &str, args: &[cs_script::Value]) -> Option<cs_script::Value> {
        let mut host = self.rules.as_ref()?.lock().await;
        if !host.is_scripted(name) {
            return None;
        }
        let result = host.call(name, args).ok()?;
        (host.consecutive_failures(name) == 0 && !host.is_disabled(name)).then_some(result)
    }
}

pub(crate) fn gated_spawn_count(map: Option<&Arc<crate::zone::ZoneMap>>) -> usize {
    map.into_iter()
        .flat_map(|map| &map.server.data.spawns)
        .filter(|spawn| spawn.war.is_some())
        .map(|spawn| usize::from(spawn.count))
        .sum()
}

#[cfg(test)]
mod tests;
