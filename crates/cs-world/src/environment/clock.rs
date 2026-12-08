use cs_profile::{Profile, engine::environment as keys};

use super::Error;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClockSettings {
    pub day_length: u32,
    pub scale: f64,
    pub day_max: u16,
    pub month_max: u16,
    pub initial: u32,
}

impl Default for ClockSettings {
    fn default() -> Self {
        Self {
            day_length: keys::DEFAULT_DAY_LENGTH,
            scale: keys::DEFAULT_SCALE,
            day_max: keys::DEFAULT_DAY_MAX,
            month_max: keys::DEFAULT_MONTH_MAX,
            initial: keys::DEFAULT_INITIAL,
        }
    }
}

impl ClockSettings {
    pub fn from_profile(profile: &Profile) -> Self {
        let defaults = Self::default();
        Self {
            day_length: profile
                .int(keys::DAY_LENGTH)
                .map_or(defaults.day_length, |v| v as u32),
            scale: profile.float(keys::SCALE).unwrap_or(defaults.scale),
            day_max: profile.int(keys::DAY_MAX).map_or(defaults.day_max, |v| v as u16),
            month_max: profile
                .int(keys::MONTH_MAX)
                .map_or(defaults.month_max, |v| v as u16),
            initial: profile.int(keys::INITIAL).map_or(defaults.initial, |v| v as u32),
        }
    }

    pub(super) fn check_time(self, time: f64) -> Result<(), Error> {
        if (0.0..f64::from(self.day_length)).contains(&time) {
            Ok(())
        } else {
            Err(Error::GameTime(time))
        }
    }

    pub(super) fn check_date(self, date: Date) -> Result<(), Error> {
        if date.month <= self.month_max && date.day <= self.day_max {
            Ok(())
        } else {
            Err(Error::Date(date))
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Date {
    pub year: u64,
    pub month: u16,
    pub day: u16,
}

impl Date {
    pub(super) fn moon_phase(self, per_month: u16) -> u64 {
        u64::from(self.month) * u64::from(per_month) + u64::from(self.day)
    }

    pub(super) fn after(self, days: u64, settings: ClockSettings) -> Self {
        let days_in_month = u128::from(settings.day_max) + 1;
        let months_in_year = u128::from(settings.month_max) + 1;
        let day = u128::from(self.day) + u128::from(days);
        let month = u128::from(self.month) + day / days_in_month;
        Self {
            year: self.year.saturating_add((month / months_in_year) as u64),
            month: (month % months_in_year) as u16,
            day: (day % days_in_month) as u16,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Clock {
    settings: ClockSettings,
    reference_time: f64,
    reference_now: f64,
    time: f64,
    now: f64,
    date: Date,
    locked: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Tick {
    pub delta: f64,
    pub from: f64,
    pub to: f64,
    pub days: u64,
    pub previous_date: Date,
}

impl Clock {
    pub fn new(settings: ClockSettings, now: f64, time: f64, date: Date) -> Result<Self, Error> {
        if !settings.scale.is_finite() || settings.scale <= 0.0 {
            return Err(Error::Scale(settings.scale));
        }
        if !now.is_finite() {
            return Err(Error::MonotonicTime(now));
        }
        settings.check_time(time)?;
        settings.check_date(date)?;
        Ok(Self {
            settings,
            reference_time: time,
            reference_now: now,
            time,
            now,
            date,
            locked: false,
        })
    }

    pub fn time(&self) -> f64 {
        self.time
    }

    pub fn date(&self) -> Date {
        self.date
    }

    pub fn is_locked(&self) -> bool {
        self.locked
    }

    /// Drives a standalone clock from monotonic time, returning the days crossed.
    pub fn advance(&mut self, now: f64) -> Result<u64, Error> {
        self.tick(now).map(|tick| tick.days)
    }

    pub(super) fn tick(&mut self, now: f64) -> Result<Tick, Error> {
        let delta = now - self.now;
        if !delta.is_finite() || delta < 0.0 {
            return Err(Error::MonotonicTime(now));
        }

        let from = self.time;
        let previous_date = self.date;
        let mut days = 0;
        if !self.locked {
            let day_length = f64::from(self.settings.day_length);
            let total = self.reference_time + (now - self.reference_now) * self.settings.scale;
            let elapsed_days = (total / day_length).floor();
            if !(0.0..u64::MAX as f64).contains(&elapsed_days) {
                return Err(Error::ClockAdvance);
            }
            days = elapsed_days as u64;
            self.time = total % day_length;
            if days > 0 {
                self.reference_time = self.time;
                self.reference_now = now;
                self.date = self.date.after(days, self.settings);
            }
        }
        self.now = now;
        Ok(Tick {
            delta,
            from,
            to: self.time,
            days,
            previous_date,
        })
    }

    pub(super) fn seek(&mut self, time: f64) {
        self.reference_time = time;
        self.reference_now = self.now;
        self.time = time;
    }

    pub(super) fn set_date(&mut self, date: Date) {
        self.date = date;
    }

    pub(super) fn set_scale(&mut self, scale: f64) {
        self.seek(self.time);
        self.settings.scale = scale;
    }

    pub(super) fn set_locked(&mut self, locked: bool) {
        self.seek(self.time);
        self.locked = locked;
    }
}
