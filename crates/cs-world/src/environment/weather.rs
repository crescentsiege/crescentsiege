use std::collections::BTreeSet;

use cs_formats::environment::{ChangeKind, Colour, Initial, Lightning, Role, Target, Weather};
use glam::DVec3;

use super::{
    PresentationRandom, Settings, WeatherSound, particles::Systems, random::Pcg32, schedule::Schedule,
    sky::Visuals,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Transitions {
    Strict,
    #[default]
    Full,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum ScheduleLookup {
    #[default]
    Now,
    Ahead {
        lookahead: f64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeatherState {
    pub preset: u8,
    pub intensity: f32,
}

#[derive(Clone, Debug)]
pub struct PendingChange {
    /// Remaining delay, in game seconds.
    pub delay: f64,
    /// Ramp duration, in real seconds.
    pub duration: f64,
    pub targets: Vec<Target>,
    at: f64,
}

impl PendingChange {
    pub(super) fn apply(&self, visuals: &mut Visuals, elapsed: f64) {
        for &target in &self.targets {
            if elapsed >= self.duration {
                visuals.apply(target, 0.0, 0.0);
            } else {
                visuals.apply(target, self.duration, elapsed);
            }
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct WeatherRuntime {
    pub state: WeatherState,
    pub systems: Systems,
    pub sounds: Vec<WeatherSound>,
    pub pending: Option<PendingChange>,
    pending_restore: Option<PendingChange>,
    pub visibility: f64,
    pub flash: [f64; 3],
    base: usize,
    current: usize,
    unknown: BTreeSet<u8>,
    next_flash: Option<f64>,
    flash_remaining: f64,
}

impl WeatherRuntime {
    pub fn new(weather: &Weather) -> Option<Self> {
        let base = weather.presets.iter().position(|p| p.role == Role::Base)?;
        let preset = weather.presets.get(base)?;
        let [low, _] = preset.intensity;
        Some(Self {
            state: WeatherState {
                preset: preset.id,
                intensity: low,
            },
            systems: Systems::default(),
            sounds: Vec::new(),
            pending: None,
            pending_restore: None,
            visibility: 1.0,
            flash: [0.0; 3],
            base,
            current: base,
            unknown: BTreeSet::new(),
            next_flash: None,
            flash_remaining: 0.0,
        })
    }

    pub fn init_lightning(&mut self, weather: &Weather, rng: &mut Pcg32) {
        self.next_flash = weather
            .presets
            .get(self.current)
            .and_then(|preset| preset.lightning)
            .map(|i| rng.interval(i));
    }

    pub fn non_base(&self) -> bool {
        self.current != self.base
    }

    #[allow(clippy::too_many_arguments)]
    pub fn receive(
        &mut self,
        state: WeatherState,
        settings: Settings,
        weather: &Weather,
        initial: Initial,
        visuals: &mut Visuals,
        schedule: &Schedule,
        sky_time: f64,
        clock_time: f64,
        sun_held: bool,
        eye: DVec3,
        random: &mut PresentationRandom,
    ) {
        let next = weather
            .presets
            .iter()
            .position(|p| p.id == state.preset)
            .unwrap_or_else(|| {
                if self.unknown.insert(state.preset) {
                    tracing::warn!(
                        preset = state.preset,
                        "unknown environment weather preset, using base"
                    );
                }
                self.base
            });
        let Some(preset) = weather.presets.get(next) else {
            return;
        };
        let [low, high] = preset.intensity;
        let intensity = state.intensity.clamp(low, high);
        let next_state = WeatherState {
            preset: preset.id,
            intensity,
        };
        let transitions = settings.transitions;
        if transitions == Transitions::Full && next_state == self.state {
            return;
        }
        let non_base = self.non_base();
        let wet = preset.role == Role::Wet;
        let (restore, darken, start) = match transitions {
            Transitions::Strict => {
                let restore = !wet && non_base;
                let darken = wet && !non_base;
                (restore, darken, restore || darken)
            }
            Transitions::Full => (non_base, wet, true),
        };
        let lookup = schedule.weather_lookup(sky_time, settings.schedule_lookup);
        let darkening = darken.then(|| {
            let support_diffuse = match settings.schedule_lookup {
                ScheduleLookup::Now => visuals.light_colours()[1].diffuse,
                ScheduleLookup::Ahead { .. } => match lookup(ChangeKind::LightSupport) {
                    Some(Target::LightSupport { colour, .. }) => colour,
                    _ => Colour::WHITE,
                },
            };
            let delay = f64::from(weather.change_delay);
            PendingChange {
                delay,
                duration: f64::from(weather.change_duration),
                targets: darken_targets(weather, visuals, intensity, support_diffuse),
                at: schedule.time_after(clock_time, delay),
            }
        });
        if restore {
            self.pending = None;
            self.pending_restore = None;
            let change = PendingChange {
                delay: 0.0,
                duration: f64::from(weather.restore_duration),
                targets: restore_targets(weather, initial, lookup),
                at: clock_time,
            };
            if sun_held {
                self.pending_restore = Some(change);
            } else {
                change.apply(visuals, 0.0);
            }
        }
        if restore || (transitions == Transitions::Strict && darken) {
            self.systems.fade_out(weather.fade_out, &mut self.sounds);
        }
        if let Some(pending) = darkening {
            if pending.delay == 0.0 && !sun_held {
                pending.apply(visuals, 0.0);
            } else {
                self.pending = Some(pending);
            }
        }
        if start {
            self.systems.start(
                preset,
                intensity,
                weather,
                eye,
                &mut random.weather,
                &mut self.sounds,
            );
        }
        let changed_preset = self.current != next;
        self.current = next;
        self.state = next_state;
        if changed_preset {
            self.init_lightning(weather, &mut random.weather);
        }
    }

    pub fn take_due(&mut self, game_delta: f64) -> Option<PendingChange> {
        let pending = self.pending.as_mut()?;
        if pending.delay <= game_delta {
            self.pending.take()
        } else {
            pending.delay -= game_delta;
            None
        }
    }

    pub fn apply_held_changes(&mut self, hour: f64, game_delta: f64, scale: f64, visuals: &mut Visuals) {
        for entry in [&mut self.pending_restore, &mut self.pending] {
            if entry.as_ref().is_some_and(|change| change.at < hour) {
                if let Some(change) = entry.take() {
                    change.apply(visuals, (hour - change.at) / scale);
                }
            } else if let Some(change) = entry {
                change.delay -= game_delta;
            }
        }
    }

    pub fn apply_pending_restore(&mut self, game_delta: f64, scale: f64, visuals: &mut Visuals) {
        if let Some(change) = self.pending_restore.take() {
            change.apply(visuals, (game_delta - change.delay) / scale);
        }
    }

    pub fn flash(&mut self, lightning: Lightning) {
        self.flash_remaining = f64::from(lightning.duration);
        self.update_flash(0.0, lightning);
    }

    pub fn update(
        &mut self,
        delta: f64,
        eye: DVec3,
        weather: &Weather,
        lightning: Lightning,
        random: &mut PresentationRandom,
    ) {
        self.visibility = self.visibility_after(delta, weather);
        if let Some(preset) = weather.presets.get(self.current)
            && let (Some(interval), Some(remaining)) = (preset.lightning, &mut self.next_flash)
        {
            *remaining -= delta;
            if *remaining <= 0.0 {
                self.next_flash = Some(random.weather.interval(interval));
                self.flash(lightning);
            }
        }
        self.update_flash(delta, lightning);
        self.systems.update(delta, eye, weather, &mut random.weather);
    }

    fn update_flash(&mut self, delta: f64, lightning: Lightning) {
        let split = f64::from(lightning.split);
        for flash in &mut self.flash {
            let t = self.flash_remaining;
            *flash = if t > split {
                (t - split) / (f64::from(lightning.duration) - split)
            } else {
                t / split
            };
            self.flash_remaining = (t - delta).max(0.0);
        }
    }

    pub fn visibility_after(&self, delta: f64, weather: &Weather) -> f64 {
        let Some(preset) = weather.presets.get(self.current) else {
            return self.visibility;
        };
        let [v0, v1] = preset.visibility.map(f64::from);
        let q = f64::from(self.state.intensity) / 100.0;
        let target = (v0 + (1.0 - q) * v1).clamp(f64::from(weather.visibility_min), 1.0);
        self.visibility + (target - self.visibility) * delta / f64::from(weather.visibility_ease)
    }
}

fn restore_targets(
    weather: &Weather,
    initial: Initial,
    lookup: impl Fn(ChangeKind) -> Option<Target>,
) -> Vec<Target> {
    let mut targets = Vec::with_capacity(weather.restore.len());
    for &kind in &weather.restore {
        if kind == ChangeKind::CloudTextures {
            continue;
        }
        if let Some(target) = lookup(kind).or_else(|| initial_target(kind, initial, weather.restore_size)) {
            targets.push(target);
        }
    }
    let textures = lookup(ChangeKind::CloudTextures).unwrap_or(Target::CloudTextures {
        textures: initial.cloud_textures,
    });
    targets.push(textures);
    targets
}

fn initial_target(kind: ChangeKind, initial: Initial, size: f32) -> Option<Target> {
    use ChangeKind::*;
    Some(match kind {
        SkyColour => Target::SkyColour {
            colour: initial.sky_colour,
        },
        FogColour => Target::FogColour {
            colour: initial.fog_colour,
        },
        Stars => Target::Stars { count: initial.stars },
        MoonPhase => return None,
        SunDisc => Target::SunDisc {
            colour: initial.sun_disc.colour,
            size,
        },
        SunGlow => Target::SunGlow {
            colour: initial.sun_glow.colour,
            size,
        },
        SunFlare => Target::SunFlare {
            colour: initial.sun_flare.colour,
            size,
        },
        CloudColour1 => Target::CloudColour1 {
            colour: initial.cloud_colour_1,
        },
        CloudColour2 => Target::CloudColour2 {
            colour: initial.cloud_colour_2,
        },
        CloudTextures => Target::CloudTextures {
            textures: initial.cloud_textures,
        },
        LightSun => Target::LightSun {
            colour: initial.light_sun.diffuse,
            ambient: initial.light_sun.ambient,
        },
        LightSupport => Target::LightSupport {
            colour: initial.light_support.diffuse,
            ambient: initial.light_support.ambient,
        },
        LightCamera => Target::LightCamera {
            colour: initial.light_camera.diffuse,
            ambient: initial.light_camera.ambient,
        },
    })
}

fn darken_targets(
    weather: &Weather,
    visuals: &Visuals,
    intensity: f32,
    support_diffuse: Colour,
) -> Vec<Target> {
    let x = f64::from(intensity);
    let [a, b] = weather.darken_sky.map(f64::from);
    let d = a + b * (100.0 - x);
    let [sun, support, camera] = visuals.light_colours();
    let [r, g, b, _] = support_diffuse.0.map(f64::from);
    let d2 = 1.0 - (r + g + b) / 765.0 * (x / 100.0) * f64::from(weather.darken_light);
    let [disc, glow, flare] = visuals.parts();
    let [cloud1, cloud2] = visuals.cloud_colours();
    let [c1, c2] = weather.darken_clouds.map(f64::from);
    let mut targets = vec![
        Target::SunDisc {
            colour: Colour::BLACK,
            size: disc.size,
        },
        Target::SunGlow {
            colour: Colour::BLACK,
            size: glow.size,
        },
        Target::SunFlare {
            colour: Colour::BLACK,
            size: flare.size,
        },
        Target::SkyColour {
            colour: darken(visuals.sky.value(), d, true),
        },
        Target::FogColour {
            colour: darken(visuals.fog.value(), d2, true),
        },
        Target::CloudColour1 {
            colour: darken(cloud1, d * c1, true),
        },
        Target::CloudColour2 {
            colour: darken(cloud2, d * c2, true),
        },
        Target::LightSun {
            colour: darken(sun.diffuse, d2, false),
            ambient: darken(sun.ambient, d2, false),
        },
        Target::LightSupport {
            colour: darken(support.diffuse, d2, false),
            ambient: darken(support.ambient, d2, false),
        },
        Target::LightCamera {
            colour: darken(camera.diffuse, d2, false),
            ambient: darken(camera.ambient, d2, false),
        },
    ];
    if let Some(cloud) = weather.clouds.iter().find(|cloud| intensity > cloud.above) {
        targets.push(Target::CloudTextures {
            textures: cloud.textures,
        });
    }
    targets
}

fn darken(Colour(channels): Colour, factor: f64, opaque: bool) -> Colour {
    let [r, g, b, a] = channels.map(|v| (f64::from(v) * factor) as u8);
    Colour([r, g, b, if opaque { 255 } else { a }])
}
