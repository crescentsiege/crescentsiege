use std::time::Duration;

use super::SAMPLE_RATE;

/// Volume groups (AUD-002, SET-024).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Music,
    Effects,
    Ambience,
}

impl Group {
    pub(super) const ALL: [Self; 3] = [Self::Music, Self::Effects, Self::Ambience];

    pub(super) fn select<T>(self, [music, effects, ambience]: [T; 3]) -> T {
        match self {
            Self::Music => music,
            Self::Effects => effects,
            Self::Ambience => ambience,
        }
    }
}

/// The current player settings and window state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Settings {
    pub master_volume: f32,
    pub music: bool,
    pub music_volume: f32,
    pub effects: bool,
    pub effects_volume: f32,
    pub ambience_volume: f32,
    pub effect_distance: u8,
    pub mute_in_background: bool,
    /// True while the window is unfocused or minimised.
    pub background: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            master_volume: 1.0,
            music: true,
            music_volume: 1.0,
            effects: true,
            effects_volume: 1.0,
            ambience_volume: 1.0,
            effect_distance: 48,
            mute_in_background: false,
            background: false,
        }
    }
}

impl Settings {
    pub(super) fn enabled(self, group: Group) -> bool {
        match group {
            Group::Music => self.music,
            Group::Effects | Group::Ambience => self.effects,
        }
    }

    pub(super) fn checked(self) -> Self {
        Self {
            master_volume: unit_gain(self.master_volume),
            music_volume: unit_gain(self.music_volume),
            effects_volume: unit_gain(self.effects_volume),
            ambience_volume: unit_gain(self.ambience_volume),
            effect_distance: self.effect_distance.clamp(20, 48),
            ..self
        }
    }
}

pub(super) fn unit_gain(gain: f32) -> f32 {
    if gain.is_finite() {
        gain.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

pub(super) fn fade_frames(duration: Duration) -> u64 {
    let frames = (duration.as_nanos() * u128::from(SAMPLE_RATE)).div_ceil(1_000_000_000);
    u64::try_from(frames).unwrap_or(u64::MAX)
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Ramp {
    start: f32,
    end: f32,
    length: u64,
    elapsed: u64,
}

impl Ramp {
    pub(super) fn new(start: f32, end: f32, length: u64) -> Self {
        Self {
            start,
            end,
            length,
            elapsed: 0,
        }
    }

    pub(super) fn value(self) -> f32 {
        if self.finished() {
            self.end
        } else {
            let t = (self.elapsed as f64 / self.length as f64) as f32;
            self.start * (1.0 - t) + self.end * t
        }
    }

    pub(super) fn next(&mut self) -> f32 {
        let value = self.value();
        if !self.finished() {
            self.elapsed += 1;
        }
        value
    }

    pub(super) fn finished(self) -> bool {
        self.elapsed == self.length
    }
}

#[derive(Debug)]
pub(super) struct GroupGains {
    master: f64,
    volumes: [f64; 3],
    background: Ramp,
    background_target: f32,
}

impl GroupGains {
    pub(super) fn new(settings: Settings) -> Self {
        let background = f32::from(!(settings.background && settings.mute_in_background));
        Self {
            master: f64::from(settings.master_volume),
            volumes: group_volumes(settings),
            background: Ramp::new(background, background, 0),
            background_target: background,
        }
    }

    pub(super) fn set_background(&mut self, settings: Settings) {
        let target = f32::from(!(settings.background && settings.mute_in_background));
        if self.background_target != target {
            self.background = Ramp::new(
                self.background.value(),
                target,
                fade_frames(Duration::from_millis(200)),
            );
            self.background_target = target;
        }
    }

    pub(super) fn next(&mut self, settings: Settings) -> [f32; 3] {
        self.master = approach(self.master, f64::from(settings.master_volume));
        for (value, target) in self.volumes.iter_mut().zip(group_volumes(settings)) {
            *value = approach(*value, target);
        }
        let master = self.master as f32 * self.background.next();
        Group::ALL
            .map(|group| f32::from(settings.enabled(group)) * master * group.select(self.volumes) as f32)
    }

    pub(super) fn volume(&self, group: Group) -> f32 {
        // Shared master/background gain cancels out when ranking voices.
        group.select(self.volumes) as f32
    }
}

fn group_volumes(settings: Settings) -> [f64; 3] {
    [
        settings.music_volume,
        settings.effects_volume,
        settings.ambience_volume,
    ]
    .map(f64::from)
}

fn approach(value: f64, target: f64) -> f64 {
    const STEP: f64 = 1.0 / SAMPLE_RATE as f64;
    value + (target - value).clamp(-STEP, STEP)
}
