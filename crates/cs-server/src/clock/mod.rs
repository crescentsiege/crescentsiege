//! Authoritative game time and weather (WLD-041, NQS-110, NQS-112).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use cs_formats::environment;
use cs_formats::table::Value;
use cs_formats::zone_server::Weather;
use cs_profile::{
    ProfileValue,
    engine::environment::{SCOPE, TIMING, WORLD_WEATHER_FILE},
};
use cs_proto::{ServerMessage, TimeOfDay};
use cs_storage::world::{WorldRequest, WorldResponse};
use cs_storage::{EnqueueError, ReplyError, StorageHandle, WorldId, ZoneId};
use cs_world::effects::random::Pcg32;
use cs_world::environment::{Clock, ClockSettings, Date};
use serde::{Deserialize, Serialize};
use tokio::sync::{Notify, watch};
use tokio::time::{Instant, sleep_until};
use tracing::warn;

use crate::content::{ContentBundle, ContentError};
use crate::zone::Zones;

const START: &str = "time.start";
const WEATHER_STREAM: u64 = 4;

pub(crate) struct Settings {
    clock: ClockSettings,
    date: Date,
    hour: u8,
    hourly: bool,
    scope: WeatherScope,
    zones: BTreeMap<ZoneId, ZoneWeather>,
}

enum WeatherScope {
    Zone,
    World(Option<Weather>),
}

#[derive(Clone)]
struct ZoneWeather {
    lock: Option<u8>,
    roll: Option<Weather>,
    base: u8,
    presets: BTreeSet<u8>,
}

impl Settings {
    pub(crate) fn load(content: &ContentBundle) -> Result<Self, ContentError> {
        let mut clock = ClockSettings::from_profile(&content.profile);
        // The wire date has one byte each for month and day.
        clock.month_max = clock.month_max.min(u16::from(u8::MAX));
        clock.day_max = clock.day_max.min(u16::from(u8::MAX));
        let field = |name, default| match content.profile.get(START) {
            Some(ProfileValue::Record(fields)) => match fields.get(name) {
                Some(ProfileValue::Int(value)) => *value as u16,
                _ => default,
            },
            _ => default,
        };
        let date = Date {
            year: u64::from(field("year", 1)),
            month: field("month", 1).min(clock.month_max),
            day: field("day", 1).min(clock.day_max),
        };
        let hourly = content.profile.str(TIMING) == Some("game_hour");
        let world_weather = content.profile.world_weather();
        // NQS-112, Q-1530: the world file's `interval` is optional only under `weather.timing = game_hour`.
        if !hourly && world_weather.is_some_and(|weather| weather.interval.is_none()) {
            return Err(ContentError::Validation(format!(
                "{WORLD_WEATHER_FILE}: weather.interval is required when {TIMING} = interval (NQS-112)"
            )));
        }
        let scope = if content.profile.str(SCOPE) == Some("world") {
            WeatherScope::World(world_weather.cloned())
        } else {
            WeatherScope::Zone
        };
        let mut environments = BTreeMap::new();
        let mut zones = BTreeMap::new();
        for (&id, zone) in &content.hosted_zones {
            let row = content
                .tables
                .get("zones")
                .and_then(|table| table.get(u32::from(id)));
            let lock = match row.as_ref().and_then(|row| row.get("weather_lock")) {
                Some(Value::UInt(id)) => u8::try_from(id).ok(),
                _ => None,
            };
            let (base, presets) = match row.and_then(|row| row.get("environment")) {
                Some(Value::Asset(asset)) => {
                    if !environments.contains_key(asset) {
                        let info = load_presets(content, asset, clock.day_length)?;
                        environments.insert(asset.to_owned(), info);
                    }
                    environments.get(asset).cloned().unwrap_or_default()
                }
                _ => (0, BTreeSet::new()),
            };
            zones.insert(
                id,
                ZoneWeather {
                    lock,
                    base,
                    presets,
                    roll: zone.data.weather.clone(),
                },
            );
        }
        Ok(Self {
            clock,
            date,
            hour: field("hour", 0) as u8,
            hourly,
            scope,
            zones,
        })
    }
}

fn load_presets(
    content: &ContentBundle,
    name: &str,
    day_length: u32,
) -> Result<(u8, BTreeSet<u8>), ContentError> {
    let invalid = |reason: &dyn std::fmt::Display| ContentError::Validation(format!("{name}: {reason}"));
    let id = name.parse().map_err(|error| invalid(&error))?;
    if !content
        .resolver
        .get(&id)
        .is_some_and(|asset| asset.entry().role != cs_pack_core::Role::Client)
    {
        return Ok((0, BTreeSet::new()));
    }
    let bytes = content.resolver.read(&id).map_err(|error| invalid(&error))?;
    let env = environment::parse(name, &bytes, day_length).map_err(|error| invalid(&error))?;
    let base = env
        .weather
        .presets
        .iter()
        .find(|p| p.role == environment::Role::Base)
        .map_or(0, |p| p.id);
    Ok((base, env.weather.presets.into_iter().map(|p| p.id).collect()))
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Conditions {
    preset: u8,
    intensity: u8,
}

struct WeatherState {
    config: Option<Weather>,
    hourly: bool,
    current: Conditions,
    next: f64,
    rng: Pcg32,
}

impl WeatherState {
    fn new(
        config: Option<Weather>,
        hourly: bool,
        base: u8,
        restored: Option<Conditions>,
        mut rng: Pcg32,
    ) -> Self {
        let current = restored
            .or_else(|| config.as_ref().map(|config| roll(config, &mut rng)))
            .unwrap_or(Conditions {
                preset: base,
                intensity: 0,
            });
        let mut state = Self {
            config,
            hourly,
            current,
            next: f64::INFINITY,
            rng,
        };
        state.schedule(0.0);
        state
    }

    /// Under `weather.timing = game_hour` the interval is never read (NQS-112, Q-1530); `Settings::load` refuses a
    /// world file without one under `interval` timing, and zone files always carry one (ZON-101).
    fn schedule(&mut self, now: f64) {
        if self.hourly {
            return;
        }
        if let Some(interval) = self.config.as_ref().and_then(|config| config.interval) {
            self.next = now + self.rng.interval(interval);
        }
    }

    fn update(&mut self, now: f64, new_hour: bool) -> bool {
        if let Some(config) = &self.config
            && if self.hourly { new_hour } else { now >= self.next }
        {
            let current = roll(config, &mut self.rng);
            self.schedule(now);
            return std::mem::replace(&mut self.current, current) != current;
        }
        false
    }
}

fn roll(config: &Weather, rng: &mut Pcg32) -> Conditions {
    let total = config.presets.iter().map(|preset| f64::from(preset.weight)).sum();
    let mut draw = rng.between(0.0, total);
    for preset in &config.presets {
        draw -= f64::from(preset.weight);
        if draw < 0.0 {
            return Conditions {
                preset: preset.id,
                intensity: rng.interval(preset.intensity).round() as u8,
            };
        }
    }
    Conditions::default()
}

#[derive(Serialize, Deserialize)]
struct Saved {
    time: f64,
    year: u64,
    month: u16,
    day: u16,
    world: Option<Conditions>,
    zones: BTreeMap<ZoneId, Conditions>,
}

struct State {
    clock: Clock,
    hour: u8,
    world: Option<WeatherState>,
    zones: BTreeMap<ZoneId, WeatherState>,
    checkpoint: u64,
}

impl State {
    fn saved(&self, clock: &Clock) -> Saved {
        let date = clock.date();
        Saved {
            time: clock.time(),
            year: date.year,
            month: date.month,
            day: date.day,
            world: self.world.as_ref().map(|weather| weather.current),
            zones: self
                .zones
                .iter()
                .map(|(&id, weather)| (id, weather.current))
                .collect(),
        }
    }
}

pub(crate) struct WorldClock {
    key: String,
    epoch: Instant,
    settings: ClockSettings,
    zones: BTreeMap<ZoneId, ZoneWeather>,
    state: Mutex<State>,
    checkpoint_ready: Notify,
    writer: tokio::sync::Mutex<()>,
    pub(crate) event_vars: Mutex<BTreeMap<String, i64>>,
    #[cfg(feature = "test-hooks")]
    test_clock: Option<TestClock>,
}

#[cfg(feature = "test-hooks")]
struct TestClock {
    started: i64,
    offsets: Mutex<(Duration, Duration)>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid world clock state or date")]
    State,
    #[error(transparent)]
    Enqueue(#[from] EnqueueError),
    #[error(transparent)]
    Reply(#[from] ReplyError),
    #[error(transparent)]
    Codec(#[from] serde_json::Error),
    #[error(transparent)]
    Clock(#[from] cs_world::environment::Error),
}

impl Error {
    pub(crate) fn retryable(&self) -> bool {
        match self {
            Self::Enqueue(EnqueueError::QueueFull) => true,
            Self::Reply(ReplyError::Storage(error)) => error.is_retryable(),
            _ => false,
        }
    }
}

impl WorldClock {
    pub(crate) async fn restore(
        settings: &Settings,
        storage: &StorageHandle,
        world_id: WorldId,
        seed: u64,
    ) -> Result<Self, Error> {
        let key = format!("world.{world_id}.clock");
        let WorldResponse::State(saved) = storage
            .world_request(WorldRequest::ReadState(key.clone()))?
            .await?
        else {
            return Err(Error::State);
        };
        let saved = saved
            .map(|text| serde_json::from_str::<Saved>(&text))
            .transpose()?;
        let length = f64::from(settings.clock.day_length);
        let (time, date) = match &saved {
            Some(saved) => (
                saved.time.rem_euclid(length),
                Date {
                    year: saved.year,
                    month: saved.month.min(settings.clock.month_max),
                    day: saved.day.min(settings.clock.day_max),
                },
            ),
            None => (f64::from(settings.hour) * length / 24.0, settings.date),
        };
        let clock = Clock::new(settings.clock, 0.0, time, date)?;
        let world = match &settings.scope {
            WeatherScope::World(config) => Some(WeatherState::new(
                config.clone(),
                settings.hourly,
                0,
                saved.as_ref().and_then(|s| s.world),
                Pcg32::new(seed, WEATHER_STREAM),
            )),
            WeatherScope::Zone => None,
        };
        let zones = settings
            .zones
            .iter()
            .filter(|(_, zone)| zone.lock.is_none() && world.is_none())
            .map(|(&id, zone)| {
                let restored = saved.as_ref().and_then(|s| s.zones.get(&id).copied());
                let rng = Pcg32::new(seed, WEATHER_STREAM + u64::from(id));
                (
                    id,
                    WeatherState::new(zone.roll.clone(), settings.hourly, zone.base, restored, rng),
                )
            })
            .collect();
        Ok(Self {
            key,
            epoch: Instant::now(),
            settings: settings.clock,
            zones: settings.zones.clone(),
            state: Mutex::new(State {
                clock,
                hour: hour(time, settings.clock),
                world,
                zones,
                checkpoint: 0,
            }),
            checkpoint_ready: Notify::new(),
            writer: tokio::sync::Mutex::new(()),
            event_vars: Mutex::new(storage.world_variables(world_id)?.await?),
            #[cfg(feature = "test-hooks")]
            test_clock: None,
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn elapsed(&self) -> f64 {
        #[cfg(feature = "test-hooks")]
        if let Some(clock) = &self.test_clock {
            let (_, game) = *clock.offsets.lock().unwrap_or_else(PoisonError::into_inner);
            return game.as_secs_f64();
        }
        self.epoch.elapsed().as_secs_f64()
    }

    #[cfg(feature = "test-hooks")]
    pub(crate) fn freeze_for_test(&mut self) {
        self.test_clock = Some(TestClock {
            started: crate::login::now(),
            offsets: Mutex::default(),
        });
    }

    #[cfg(feature = "test-hooks")]
    pub(crate) fn advance_for_test(&self, elapsed: Duration, game: Duration) -> Option<i64> {
        let clock = self.test_clock.as_ref()?;
        let mut offsets = clock.offsets.lock().unwrap_or_else(PoisonError::into_inner);
        let elapsed = offsets.0.checked_add(elapsed)?;
        let game = offsets.1.checked_add(game)?;
        *offsets = (elapsed, game);
        Some(test_utc(clock.started, elapsed))
    }

    /// The monotonic time per-action request intervals are measured on (CSS-175). Tokio's clock,
    /// or, on a test-hooks clock, this clock's start plus the elapsed time `Harness::advance` has
    /// stepped (TST-007), so a test steps an interval without waiting.
    pub(crate) fn instant(&self) -> Instant {
        #[cfg(feature = "test-hooks")]
        if let Some(clock) = &self.test_clock {
            let (elapsed, _) = *clock.offsets.lock().unwrap_or_else(PoisonError::into_inner);
            return self.epoch.checked_add(elapsed).unwrap_or(self.epoch);
        }
        Instant::now()
    }

    pub(crate) fn ranking_now(&self) -> i64 {
        #[cfg(feature = "test-hooks")]
        if let Some(clock) = &self.test_clock {
            let (elapsed, _) = *clock.offsets.lock().unwrap_or_else(PoisonError::into_inner);
            return test_utc(clock.started, elapsed);
        }
        crate::login::now()
    }

    pub(crate) fn game_hour(&self) -> u8 {
        let mut clock = self.state().clock.clone();
        let _ = clock.advance(self.elapsed());
        hour(clock.time(), self.settings)
    }

    pub(crate) fn snapshot(&self, zone: ZoneId) -> TimeOfDay {
        let state = self.state();
        let mut clock = state.clock.clone();
        let _ = clock.advance(self.elapsed());
        let date = clock.date();
        let conditions = self
            .zones
            .get(&zone)
            .and_then(|zone| zone.lock)
            .map(|preset| Conditions {
                preset,
                intensity: 100,
            })
            .or_else(|| {
                state
                    .world
                    .as_ref()
                    .or_else(|| state.zones.get(&zone))
                    .map(|weather| weather.current)
            })
            .unwrap_or_default();
        TimeOfDay {
            time: clock.time() as u32,
            year: date.year.min(u64::from(u16::MAX)) as u16,
            month: date.month as u8,
            day: date.day as u8,
            weather: conditions.preset.into(),
            intensity: conditions.intensity.min(100),
        }
    }

    pub(crate) fn tick(&self, zones: &Zones) -> Result<(), Error> {
        let (world_changed, changed, checkpoint) = {
            let mut state = self.state();
            let now = self.elapsed();
            let days = state.clock.advance(now)?;
            let hour = hour(state.clock.time(), self.settings);
            let previous_hour = std::mem::replace(&mut state.hour, hour);
            let new_hour = days > 0 || previous_hour != hour;
            if new_hour {
                state.checkpoint = state.checkpoint.wrapping_add(1);
            }
            let world_changed = state
                .world
                .as_mut()
                .is_some_and(|weather| weather.update(now, new_hour));
            let changed = state
                .zones
                .iter_mut()
                .filter_map(|(&id, weather)| weather.update(now, new_hour).then_some(id))
                .collect::<BTreeSet<_>>();
            (world_changed, changed, new_hour)
        };
        self.publish(zones, |id| {
            (world_changed && self.unlocked(id)) || changed.contains(&id)
        });
        if checkpoint {
            self.checkpoint_ready.notify_one();
        }
        Ok(())
    }

    pub(crate) fn set_time(&self, hours: f64, zones: &Zones) -> Result<(), Error> {
        {
            let mut state = self.state();
            let now = self.elapsed();
            state.clock.advance(now)?;
            let time = hours * f64::from(self.settings.day_length) / 24.0;
            state.clock = Clock::new(self.settings, now, time, state.clock.date())?;
            state.hour = hour(time, self.settings);
            state.checkpoint = state.checkpoint.wrapping_add(1);
        }
        self.publish(zones, |_| true);
        self.checkpoint_ready.notify_one();
        Ok(())
    }

    pub(crate) fn game_stamp(&self) -> (Date, u8, u8) {
        let mut clock = self.state().clock.clone();
        let _ = clock.advance(self.elapsed());
        let minutes = (clock.time() * 1440.0 / f64::from(self.settings.day_length)) as u16;
        (clock.date(), (minutes / 60) as u8, (minutes % 60) as u8)
    }

    pub(crate) async fn set_date(
        &self,
        [year, month, day, hour, minute]: [u16; 5],
        zones: &Zones,
        storage: &StorageHandle,
    ) -> Result<(), Error> {
        if year == 0
            || !(1..=self.settings.month_max).contains(&month)
            || !(1..=self.settings.day_max).contains(&day)
            || hour >= 24
            || minute >= 60
        {
            return Err(Error::State);
        }
        let hours = f64::from(hour) + f64::from(minute) / 60.0;
        let time = hours * f64::from(self.settings.day_length) / 24.0;
        let date = Date {
            year: year.into(),
            month,
            day,
        };
        let _writer = self.writer.lock().await;
        let clock = Clock::new(self.settings, self.elapsed(), time, date)?;
        let saved = self.state().saved(&clock);
        self.persist(storage, &saved).await?;
        {
            let mut state = self.state();
            state.clock = Clock::new(self.settings, self.elapsed(), time, date)?;
            state.hour = hour as u8;
            state.checkpoint = state.checkpoint.wrapping_add(1);
        }
        self.publish(zones, |_| true);
        self.checkpoint_ready.notify_one();
        Ok(())
    }

    pub(crate) fn set_weather(
        &self,
        zone: ZoneId,
        preset: u8,
        intensity: u8,
        zones: &Zones,
    ) -> Result<(), &'static str> {
        let (global, changed) = {
            let mut state = self.state();
            let global = state.world.is_some();
            let targets = self
                .zones
                .iter()
                .filter(|&(&id, setting)| (global || id == zone) && setting.lock.is_none());
            if !global && !self.unlocked(zone) {
                return Err("zone weather is locked");
            }
            if targets
                .filter(|(_, setting)| !setting.presets.is_empty())
                .any(|(_, setting)| !setting.presets.contains(&preset))
            {
                return Err("unknown weather preset");
            }
            let weather = match &mut state.world {
                Some(weather) => weather,
                None => state.zones.get_mut(&zone).ok_or("zone has no weather")?,
            };
            let next = Conditions { preset, intensity };
            let changed = std::mem::replace(&mut weather.current, next) != next;
            (global, changed)
        };
        if changed {
            self.publish(zones, |id| if global { self.unlocked(id) } else { id == zone });
        }
        Ok(())
    }

    fn unlocked(&self, zone: ZoneId) -> bool {
        self.zones.get(&zone).is_some_and(|zone| zone.lock.is_none())
    }

    fn publish(&self, zones: &Zones, include: impl Fn(ZoneId) -> bool) {
        for (&id, zone) in zones {
            if include(id) {
                zone.refresh_time();
            }
        }
    }

    /// One writer per world. Revisions preserve newer requests made during an in-flight write.
    pub(crate) async fn checkpoint_worker(
        &self,
        storage: &StorageHandle,
        mut stop: watch::Receiver<bool>,
    ) -> Result<(), Error> {
        let mut saved = 0;
        let mut retry = CheckpointRetry::default();
        loop {
            if *stop.borrow() {
                return match self.write(storage).await {
                    Ok(_) => Ok(()),
                    Err(error) => {
                        self.checkpoint_failed(&mut retry, &error);
                        if error.retryable() { Ok(()) } else { Err(error) }
                    }
                };
            }
            let dirty = self.state().checkpoint != saved;
            if dirty && retry.next.is_none_or(|next| next <= Instant::now()) {
                match self.write(storage).await {
                    Ok(revision) => {
                        saved = revision;
                        retry.succeeded();
                    }
                    Err(error) => self.checkpoint_failed(&mut retry, &error),
                }
                continue;
            }
            tokio::select! {
                result = stop.changed() => {
                    if result.is_err() {
                        return Ok(());
                    }
                }
                () = self.checkpoint_ready.notified() => {}
                () = async {
                    if let Some(at) = retry.next.filter(|_| dirty) {
                        sleep_until(at).await;
                    } else {
                        std::future::pending().await
                    }
                } => {}
            }
        }
    }

    fn checkpoint_failed(&self, retry: &mut CheckpointRetry, error: &Error) {
        if retry.failed(Instant::now()) {
            warn!(key = %self.key, %error, "world clock checkpoint failed");
        }
    }

    async fn write(&self, storage: &StorageHandle) -> Result<u64, Error> {
        let _writer = self.writer.lock().await;
        let (revision, saved) = {
            let state = self.state();
            let mut clock = state.clock.clone();
            clock.advance(self.elapsed())?;
            (state.checkpoint, state.saved(&clock))
        };
        self.persist(storage, &saved).await?;
        Ok(revision)
    }

    async fn persist(&self, storage: &StorageHandle, saved: &Saved) -> Result<(), Error> {
        storage
            .world_request(WorldRequest::WriteState(
                self.key.clone(),
                serde_json::to_string(saved)?,
            ))?
            .await?;
        Ok(())
    }

    pub(crate) fn hours(&self, zone: ZoneId) -> f32 {
        self.snapshot(zone).time as f32 * 24.0 / self.settings.day_length as f32
    }

    pub(crate) fn message(&self, zone: ZoneId) -> ServerMessage {
        ServerMessage::TimeOfDay(self.snapshot(zone))
    }
}

#[cfg(feature = "test-hooks")]
fn test_utc(started: i64, elapsed: Duration) -> i64 {
    started.saturating_add(i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX))
}

#[derive(Default)]
struct CheckpointRetry {
    next: Option<Instant>,
    delay: Duration,
    last_log: Option<Instant>,
}

impl CheckpointRetry {
    fn failed(&mut self, now: Instant) -> bool {
        let second = Duration::from_secs(1);
        let minute = Duration::from_secs(60);
        self.delay = (self.delay * 2).clamp(second, minute);
        self.next = Some(now + self.delay);
        if self
            .last_log
            .is_some_and(|last| now.duration_since(last) < minute)
        {
            return false;
        }
        self.last_log = Some(now);
        true
    }

    fn succeeded(&mut self) {
        self.delay = Duration::ZERO;
        self.next = None;
    }
}

fn hour(time: f64, settings: ClockSettings) -> u8 {
    (time * 24.0 / f64::from(settings.day_length)) as u8
}

pub(crate) const TICK: Duration = Duration::from_millis(100);

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn checkpoint_failures_double_the_retry_delay_and_throttle_logs() {
        let mut retry = CheckpointRetry::default();
        let start = Instant::now();
        let mut now = start;
        let mut logged = Vec::new();
        for seconds in [1, 2, 4, 8, 16, 32, 60, 60] {
            if retry.failed(now) {
                logged.push((now - start).as_secs());
            }
            now += Duration::from_secs(seconds);
            assert_eq!(retry.next, Some(now));
        }
        assert_eq!(logged, [0, 63, 123]);
        retry.succeeded();
        assert_eq!(retry.next, None);
        assert!(!retry.failed(now - Duration::from_secs(1)));
        assert_eq!(retry.next, Some(now));
    }

    #[test]
    fn weather_rolls_repeat_with_the_engine_seed() {
        let config = Weather {
            presets: vec![
                cs_formats::zone_server::WeatherPreset {
                    id: 1,
                    weight: 1.,
                    intensity: [10., 20.],
                },
                cs_formats::zone_server::WeatherPreset {
                    id: 3,
                    weight: 4.,
                    intensity: [72., 75.],
                },
            ],
            interval: Some([10., 20.]),
        };
        let seed = Pcg32::new(73, WEATHER_STREAM);
        let mut first = WeatherState::new(Some(config.clone()), false, 0, None, seed.clone());
        let mut second = WeatherState::new(Some(config), false, 0, None, seed);
        for _ in 0..32 {
            assert_eq!(
                (first.current.preset, first.current.intensity),
                (second.current.preset, second.current.intensity)
            );
            assert_eq!(first.next, second.next);
            let next = first.next;
            assert!(!first.update(next - 1.0, false));
            assert_eq!(first.update(next, false), second.update(next, false));
        }
    }

    #[test]
    fn nqs_112_game_hour_weather_never_reads_the_interval() {
        // Q-1530: with `weather.timing = game_hour` the world file may omit `interval`, and a present one is ignored.
        let preset = |id, intensity| cs_formats::zone_server::WeatherPreset {
            id,
            weight: 1.,
            intensity: [intensity, intensity],
        };
        let config = |interval| Weather {
            presets: vec![preset(1, 10.), preset(2, 20.), preset(3, 30.)],
            interval,
        };
        let seed = Pcg32::new(73, WEATHER_STREAM);
        let mut without = WeatherState::new(Some(config(None)), true, 0, None, seed.clone());
        let mut with = WeatherState::new(Some(config(Some([1., 2.]))), true, 0, None, seed);
        assert_eq!(without.next, f64::INFINITY);
        assert_eq!(with.next, f64::INFINITY);
        let mut rolled = BTreeSet::new();
        for step in 0..64 {
            let now = f64::from(step) * 1_000.0;
            assert!(!without.update(now, false));
            assert!(!with.update(now, false));
            without.update(now, true);
            with.update(now, true);
            assert!(without.current == with.current);
            rolled.insert(without.current.preset);
        }
        assert_eq!(rolled, BTreeSet::from([1, 2, 3]));
    }
}
