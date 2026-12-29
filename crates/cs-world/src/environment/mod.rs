//! Clock, schedule, sky and weather state (spec 18). The renderer consumes frame data.

mod clock;
mod interpolate;
mod particles;
mod random;
mod schedule;
mod sky;
mod weather;

use cs_formats::environment::{
    Colour, Environment as Asset, FogMeasure, FogMode, LightColours, Sky, SunPart, Weather,
};
use cs_profile::{Profile, engine::environment as keys};
use glam::DVec3;

pub use clock::{Clock, ClockSettings, Date};
pub use interpolate::{Interpolator, Mix};
pub use particles::{
    PETAL_UVS, ParticleFade, ParticleGeometry, ParticleKind, ParticleSystem, SNOW_UVS, WeatherSound,
};
pub use random::{PresentationRandom, STAR_STREAM, WEATHER_STREAM};
pub use sky::{CloudBlend, CloudChanges, CloudLayer, Star, cloud_phase_offsets, wrap_cloud_offset};
pub use weather::{PendingChange as PendingDarkening, ScheduleLookup, Transitions, WeatherState};

use schedule::Schedule;
use sky::Visuals;
use weather::WeatherRuntime;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ZoneHolds {
    pub sun_hour: Option<f64>,
    pub clock_lock: Option<f64>,
    pub clock_lock_date: Option<Date>,
    pub weather_lock: Option<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub clock: ClockSettings,
    pub transitions: Transitions,
    pub weather_fog: bool,
    pub cloud_changes: CloudChanges,
    pub time_set_skips: bool,
    pub schedule_lookup: ScheduleLookup,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            clock: ClockSettings::default(),
            transitions: Transitions::default(),
            weather_fog: keys::DEFAULT_FOG,
            cloud_changes: CloudChanges::ByLayer,
            time_set_skips: keys::DEFAULT_TIME_SET_SKIPS,
            schedule_lookup: ScheduleLookup::Now,
        }
    }
}

impl Settings {
    pub fn from_profile(profile: &Profile) -> Self {
        Self {
            clock: ClockSettings::from_profile(profile),
            transitions: if profile.str(keys::TRANSITIONS) == Some("strict") {
                Transitions::Strict
            } else {
                Transitions::Full
            },
            weather_fog: profile.bool(keys::FOG).unwrap_or(keys::DEFAULT_FOG),
            cloud_changes: if profile.str(cs_profile::engine::sky::CLOUD_CHANGES) == Some("by_set") {
                CloudChanges::BySet
            } else {
                CloudChanges::ByLayer
            },
            time_set_skips: profile
                .bool(keys::TIME_SET_SKIPS)
                .unwrap_or(keys::DEFAULT_TIME_SET_SKIPS),
            schedule_lookup: if profile.str(keys::SCHEDULE_LOOKUP) == Some("ahead") {
                ScheduleLookup::Ahead {
                    lookahead: profile.float(keys::LOOKAHEAD).unwrap_or(keys::DEFAULT_LOOKAHEAD),
                }
            } else {
                ScheduleLookup::Now
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ServerTime {
    pub game_time: f64,
    pub date: Date,
    pub weather: WeatherState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Camera {
    pub eye: [f64; 3],
    pub look_at: [f64; 3],
    /// INP-102 camera anchor, including the sitting pose offset.
    pub player: Option<[f64; 3]>,
}

impl Camera {
    fn validate(self) -> Result<(), Error> {
        let finite = |p: [f64; 3]| p.iter().all(|v| v.is_finite());
        if finite(self.eye) && finite(self.look_at) && self.player.is_none_or(finite) {
            Ok(())
        } else {
            Err(Error::Camera)
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid time.scale {0}")]
    Scale(f64),
    #[error("game time {0} is outside the day")]
    GameTime(f64),
    #[error("date is outside the profile calendar: {0:?}")]
    Date(Date),
    #[error("nonfinite or backwards monotonic time {0}")]
    MonotonicTime(f64),
    #[error("clock advance exceeds the representable number of days")]
    ClockAdvance,
    #[error("sun hour {0} is outside 1..=23")]
    SunHour(f64),
    #[error("clock_lock and clock_lock_date must be set together")]
    ClockLockPair,
    #[error("camera input must contain finite positions")]
    Camera,
    #[error("weather intensity {0} is not finite")]
    Intensity(f32),
    #[error("environment has no base weather preset")]
    BaseWeather,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Moon {
    pub direction: [f32; 3],
    pub size: f32,
    pub phase: u64,
    pub column: u8,
    pub row: u8,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LightSource {
    Directional {
        direction: [f32; 3],
    },
    Point {
        position: [f64; 3],
        range: f32,
        attenuation: [f32; 3],
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Light {
    pub source: LightSource,
    pub diffuse: [f32; 3],
    pub ambient: [f32; 3],
    pub specular: [f32; 3],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FogCurve {
    Linear { start: f64, end: f64 },
    Exp { density: f32 },
    Exp2 { density: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FogFrame {
    pub colour: [u8; 3],
    pub curve: FogCurve,
    pub measure: FogMeasure,
}

#[derive(Debug)]
pub struct Frame<'a> {
    pub sky: &'a Sky,
    pub weather_asset: &'a Weather,
    pub sky_colour: Colour,
    /// The scheduled colour also used by the sky's horizon panels.
    pub fog_colour: Colour,
    pub sun_direction: [f32; 3],
    /// Disc, glow, flare.
    pub sun_parts: [SunPart; 3],
    pub moon: Moon,
    pub stars: &'a [Star],
    pub star_count: u16,
    pub clouds: [CloudLayer; 2],
    pub global_ambient: Colour,
    /// Slots 0, 1 and 2.
    pub lights: [Light; 3],
    pub visibility: f64,
    pub far_plane: f64,
    pub fog: FogFrame,
    pub weather_fog: bool,
    pub weather: WeatherState,
    /// Controls draw submission; the weather systems continue to update independently.
    pub draw_weather_particles: bool,
    systems: &'a particles::Systems,
}

impl Frame<'_> {
    pub fn visible_stars(&self) -> impl Iterator<Item = &Star> {
        self.stars.iter().take(usize::from(self.star_count))
    }

    pub fn lights_with_zone<'a>(&'a self, zone: &'a [Light]) -> impl Iterator<Item = &'a Light> {
        self.lights.iter().chain(zone)
    }

    pub fn particle_systems(&self) -> impl Iterator<Item = &ParticleSystem> {
        self.systems.iter()
    }

    /// Visible geometry with box-local x/z and world-space y.
    pub fn particles(&self) -> impl Iterator<Item = ParticleGeometry> {
        self.systems
            .iter()
            .flat_map(|system| system.geometry(self.weather_asset))
    }

    /// All particle origins with box-local x/z and world-space y, before drawing offsets.
    pub fn particle_origins(&self) -> impl Iterator<Item = (ParticleKind, [f64; 3])> {
        self.systems
            .iter()
            .flat_map(|system| system.origins().map(|p| (system.kind(), p)))
    }
}

#[derive(Debug)]
pub struct Environment {
    asset: Asset,
    settings: Settings,
    holds: ZoneHolds,
    clock: Clock,
    schedule: Schedule,
    visuals: Visuals,
    weather: WeatherRuntime,
    stars: Vec<Star>,
    camera: Camera,
}

impl Environment {
    /// Initializes the parsed asset and exposes its texture IDs through the frame.
    /// A prior server sample supplies the current time and date. The new zone starts at base weather.
    pub fn load(
        asset: Asset,
        settings: Settings,
        now: f64,
        holds: ZoneHolds,
        server: Option<ServerTime>,
        camera: Camera,
        random: &mut PresentationRandom,
    ) -> Result<Self, Error> {
        camera.validate()?;
        let (time, date) = holds.clock_lock.zip(holds.clock_lock_date).unwrap_or_else(|| {
            server.map_or((f64::from(settings.clock.initial), Date::default()), |server| {
                (server.game_time, server.date)
            })
        });
        let clock = Clock::new(settings.clock, now, time, date)?;
        let schedule = Schedule::new(&asset, settings.clock.day_length, settings.clock.scale)?;
        let mut visuals = Visuals::new(asset.initial, &asset.sky, settings.cloud_changes);
        if server.is_some() {
            schedule.seek(time, false, false, &mut visuals);
        }
        let weather = WeatherRuntime::new(&asset.weather).ok_or(Error::BaseWeather)?;
        let stars = sky::stars(asset.sky.stars_max, &mut random.stars());
        let mut environment = Self {
            asset,
            settings,
            holds: ZoneHolds::default(),
            clock,
            schedule,
            visuals,
            weather,
            stars,
            camera,
        };
        environment.apply_holds(holds)?;
        environment
            .weather
            .init_lightning(&environment.asset.weather, &mut random.weather);
        Ok(environment)
    }

    pub fn clock(&self) -> &Clock {
        &self.clock
    }

    /// Changes the rate at the current frame boundary without jumping the game clock.
    pub fn set_clock_scale(&mut self, scale: f64) -> Result<(), Error> {
        if !scale.is_finite() || scale <= 0.0 {
            return Err(Error::Scale(scale));
        }
        self.settings.clock.scale = scale;
        self.clock.set_scale(scale);
        self.schedule.set_scale(scale);
        Ok(())
    }

    /// Projects ENV-061 visibility for early frame stages without advancing environment state.
    pub fn visibility_after(&self, elapsed: f64) -> f64 {
        self.weather.visibility_after(elapsed, &self.asset.weather)
    }

    /// Restore the client's visibility factor when the previous scene has been dropped.
    pub fn carry_visibility(&mut self, visibility: f64) {
        self.weather.visibility = visibility;
    }

    pub fn visibility(&self) -> f64 {
        self.weather.visibility
    }

    pub fn weather(&self) -> WeatherState {
        self.weather.state
    }

    pub fn pending_darkening(&self) -> Option<&PendingDarkening> {
        self.weather.pending.as_ref()
    }

    /// Marks the current weather sound events consumed by the caller.
    pub fn drain_weather_sounds(&mut self) -> impl Iterator<Item = WeatherSound> + '_ {
        self.weather.sounds.drain(..)
    }

    /// Applies new holds on a zone change that keeps the same environment asset.
    pub fn change_zone(&mut self, holds: ZoneHolds) -> Result<(), Error> {
        self.apply_holds(holds)
    }

    fn apply_holds(&mut self, holds: ZoneHolds) -> Result<(), Error> {
        if let Some(hour) = holds.sun_hour
            && !(1.0..=23.0).contains(&hour)
        {
            return Err(Error::SunHour(hour));
        }
        if holds.clock_lock.is_some() != holds.clock_lock_date.is_some() {
            return Err(Error::ClockLockPair);
        }
        if let Some((time, date)) = holds.clock_lock.zip(holds.clock_lock_date) {
            self.settings.clock.check_time(time)?;
            self.settings.clock.check_date(date)?;
        }
        let was_held = self.clock.is_locked() || self.held_sun_time().is_some();
        self.holds = holds;
        self.clock.set_locked(holds.clock_lock.is_some());
        if self.clock.is_locked() {
            self.apply_clock_lock();
        } else if let Some(time) = self.held_sun_time() {
            self.clock.seek(time);
            self.seek_sky();
        } else if was_held {
            self.seek_sky();
        }
        Ok(())
    }

    fn apply_clock_lock(&mut self) {
        if let Some((time, date)) = self.holds.clock_lock.zip(self.holds.clock_lock_date) {
            self.clock.seek(time);
            self.clock.set_date(date);
            self.sync_moon_phase_to_date();
            self.seek_sky();
        }
    }

    fn held_sun_time(&self) -> Option<f64> {
        self.holds
            .sun_hour
            .filter(|_| !self.clock.is_locked())
            .map(|hour| hour * f64::from(self.settings.clock.day_length) / 24.0)
    }

    fn sky_time(&self) -> f64 {
        self.held_sun_time().unwrap_or_else(|| self.clock.time())
    }

    fn seek_sky(&mut self) {
        self.schedule.seek(
            self.sky_time(),
            self.settings.time_set_skips && self.weather.non_base(),
            self.clock.is_locked() || self.held_sun_time().is_some(),
            &mut self.visuals,
        );
    }

    /// Initialise the moon cell for a capture whose starting phase is defined by its date.
    pub fn sync_moon_phase_to_date(&mut self) {
        self.visuals.moon_phase = self.clock.date().moon_phase(self.asset.sky.moon_phase_per_month);
    }

    /// ENV-043: both cloud UV sets' offsets, o₀ then o₁.
    pub fn cloud_offsets(&self) -> [[f64; 2]; 2] {
        self.visuals.cloud_offsets()
    }

    /// ENV-043: sets both cloud UV sets' offsets at the most recent monotonic frame boundary and restarts the scroll
    /// accumulator, so the scroll continues from them. A capture replay fixes them at its t = 0 (REF-030, Q-1880);
    /// the game never sets them.
    pub fn set_cloud_offsets(&mut self, offsets: [[f64; 2]; 2]) {
        self.visuals.set_cloud_offsets(offsets);
    }

    /// ENV-043: the sky's scroll rates, `cloud_scroll` (UV units per second, UV sets 0 and 1), and its
    /// `cloud_scroll_step` in seconds.
    pub fn cloud_scroll(&self) -> ([[f32; 2]; 2], f32) {
        (self.asset.sky.cloud_scroll, self.asset.sky.cloud_scroll_step)
    }

    /// Q-2037 (ENV-043): sets both cloud UV sets' offsets to those of `seconds` of scroll from (0, 0)
    /// ([`cloud_phase_offsets`]), whatever the scroll accumulator held, and restarts the accumulator; returns the
    /// offsets set. A capture replay's `[[cloud_phase]]` (REF-033); the game never sets them.
    pub fn set_cloud_phase(&mut self, seconds: f64) -> [[f64; 2]; 2] {
        self.visuals.set_cloud_phase(seconds, &self.asset.sky)
    }

    /// Sets the game time at the most recent monotonic frame boundary.
    pub fn set_time(&mut self, time: f64) -> Result<(), Error> {
        self.settings.clock.check_time(time)?;
        if !self.clock.is_locked() {
            self.clock.seek(time);
            self.seek_sky();
        }
        Ok(())
    }

    /// Applies a server packet at the most recent monotonic frame boundary.
    pub fn receive_server_time(
        &mut self,
        server: ServerTime,
        random: &mut PresentationRandom,
    ) -> Result<(), Error> {
        check_intensity(server.weather)?;
        self.set_server_clock(server.game_time, server.date)?;
        self.receive_weather(server.weather, random)?;
        Ok(())
    }

    /// Stores a server date and sets the time (ENV-003 without its weather, ENV-004) at the most
    /// recent monotonic frame boundary. A clock lock keeps its own time and date (ENV-005).
    pub fn set_server_clock(&mut self, game_time: f64, date: Date) -> Result<(), Error> {
        if !self.clock.is_locked() {
            self.settings.clock.check_date(date)?;
            self.settings.clock.check_time(game_time)?;
            self.clock.set_date(date);
            self.set_time(game_time)?;
        }
        Ok(())
    }

    pub fn receive_weather(
        &mut self,
        mut state: WeatherState,
        random: &mut PresentationRandom,
    ) -> Result<(), Error> {
        check_intensity(state)?;
        state.preset = self.holds.weather_lock.unwrap_or(state.preset);
        let sky_time = self.sky_time();
        let sun_held = self.held_sun_time().is_some();
        self.weather.receive(
            state,
            self.settings,
            &self.asset.weather,
            self.asset.initial,
            &mut self.visuals,
            &self.schedule,
            sky_time,
            self.clock.time(),
            sun_held,
            DVec3::from_array(self.camera.eye),
            random,
        );
        Ok(())
    }

    pub fn flash_lightning(&mut self) {
        self.weather.flash(self.asset.lights.lightning);
    }

    /// Advances the environment to a monotonic timestamp with this frame's camera.
    pub fn advance(
        &mut self,
        now: f64,
        camera: Camera,
        random: &mut PresentationRandom,
    ) -> Result<(), Error> {
        camera.validate()?;
        let tick = self.clock.tick(now)?;
        self.camera = camera;
        self.visuals.update(tick.delta, &self.asset.sky);
        let clock_settings = self.settings.clock;
        let phases = self.asset.sky.moon_phase_per_month;
        // At each midnight the phase uses the incremented day in the old month.
        let midnight = |n| tick.previous_date.after(n - 1, clock_settings).moon_phase(phases) + 1;
        let game_delta = self.schedule.elapsed_game(tick);
        if self.clock.is_locked() {
            self.apply_clock_lock();
        } else if let Some(hour) = self.held_sun_time() {
            if tick.days > 0 {
                self.visuals.moon_phase = midnight(tick.days);
                self.seek_sky();
            }
            self.weather
                .apply_held_changes(hour, game_delta, clock_settings.scale, &mut self.visuals);
        } else {
            self.weather
                .apply_pending_restore(game_delta, clock_settings.scale, &mut self.visuals);
            let pending = self.weather.take_due(game_delta);
            self.schedule.frame(
                tick,
                self.weather.non_base(),
                &mut self.visuals,
                midnight,
                pending,
            );
        }
        self.weather.update(
            tick.delta,
            DVec3::from_array(camera.eye),
            &self.asset.weather,
            self.asset.lights.lightning,
            random,
        );
        Ok(())
    }

    /// The environment's global ambient colour (REN-022).
    pub fn global_ambient(&self) -> Colour {
        self.asset.lights.ambient
    }

    /// ENV-051: the support light as it is now, its colours those of this moment, a lightning flash's included
    /// (ENV-052): the frame's second sky light.
    pub fn support_light(&self) -> Light {
        let [sun, _] = sky::angles(self.sky_time(), self.settings.clock.day_length, &self.asset.sky);
        let [_, support, _] = self.lights(sun);
        support
    }

    /// Produces renderer inputs for the supplied far plane before the visibility multiplier.
    pub fn frame(&self, unscaled_far_plane: f64) -> Frame<'_> {
        let [sun, moon] = sky::angles(self.sky_time(), self.settings.clock.day_length, &self.asset.sky);
        let [columns, rows] = self.asset.sky.moon_grid.map(u64::from);
        let phase = self.visuals.moon_phase;
        let cell = phase.checked_rem(columns * rows).unwrap_or(0);
        let far_plane = unscaled_far_plane * self.weather.visibility;
        Frame {
            sky: &self.asset.sky,
            weather_asset: &self.asset.weather,
            sky_colour: self.visuals.sky.value(),
            fog_colour: self.visuals.fog.value(),
            sun_direction: sky::direction(sun),
            sun_parts: self.visuals.parts(),
            moon: Moon {
                direction: sky::direction(moon),
                size: self.asset.sky.moon_size,
                phase,
                column: cell.checked_rem(columns).unwrap_or(0) as u8,
                row: cell.checked_div(columns).unwrap_or(0) as u8,
            },
            stars: &self.stars,
            star_count: self.visuals.star_count(),
            clouds: self.visuals.layers(),
            global_ambient: self.global_ambient(),
            lights: self.lights(sun),
            visibility: self.weather.visibility,
            far_plane,
            fog: self.fog(far_plane),
            weather_fog: self.settings.weather_fog,
            weather: self.weather.state,
            draw_weather_particles: true,
            systems: &self.weather.systems,
        }
    }

    fn lights(&self, sun: f64) -> [Light; 3] {
        let config = self.asset.lights;
        let (sin, cos) = sun.sin_cos();
        let [x, y, z] = config.sun_base.map(f64::from);
        let sun_direction = DVec3::new(x * cos - y * sin, x * sin + y * cos, z).normalize_or_zero();
        let support = DVec3::from_array(config.support_direction.map(f64::from)).normalize_or_zero();
        let anchor = DVec3::from_array(self.camera.player.unwrap_or(self.camera.look_at));
        let horizontal = DVec3::from_array(self.camera.look_at) - DVec3::from_array(self.camera.eye);
        let h = DVec3::new(horizontal.x, 0.0, horizontal.z).normalize_or_zero();
        let [x, y, z] = config.camera_offset.map(f64::from);
        let sources = [
            LightSource::Directional {
                direction: sun_direction.as_vec3().to_array(),
            },
            LightSource::Directional {
                direction: support.as_vec3().to_array(),
            },
            LightSource::Point {
                position: (anchor + DVec3::new(x * h.x, y, z * h.z)).to_array(),
                range: config.camera_range,
                attenuation: config.camera_attenuation,
            },
        ];
        let make_light = |source, colours: LightColours, flash: f64| {
            let [r, g, b, _] = colours.diffuse.0;
            let mut diffuse = [r, g, b].map(|c| f32::from(c) / 255.0);
            for (c, gain) in diffuse.iter_mut().zip(config.lightning.gain) {
                *c += (1.0 - *c) * (flash as f32) * gain;
            }
            let [r, g, b, _] = colours.ambient.0;
            Light {
                source,
                diffuse,
                ambient: [r, g, b].map(|c| f32::from(c) / 255.0),
                specular: [0.0; 3],
            }
        };
        let [sun_source, support_source, camera_source] = sources;
        let [sun, support, camera] = self.visuals.light_colours();
        let [sun_flash, support_flash, camera_flash] = self.weather.flash;
        [
            make_light(sun_source, sun, sun_flash),
            make_light(support_source, support, support_flash),
            make_light(camera_source, camera, camera_flash),
        ]
    }

    fn fog(&self, far: f64) -> FogFrame {
        let [r, g, b, _] = self.visuals.fog.value().0;
        let fog = self.asset.fog;
        let curve = match fog.mode {
            FogMode::Linear => FogCurve::Linear {
                start: f64::from(fog.start) * far,
                end: far,
            },
            FogMode::Exp => FogCurve::Exp { density: fog.density },
            FogMode::Exp2 => FogCurve::Exp2 { density: fog.density },
        };
        FogFrame {
            colour: [r, g, b],
            curve,
            measure: fog.measure,
        }
    }
}

fn check_intensity(state: WeatherState) -> Result<(), Error> {
    if state.intensity.is_finite() {
        Ok(())
    } else {
        Err(Error::Intensity(state.intensity))
    }
}
