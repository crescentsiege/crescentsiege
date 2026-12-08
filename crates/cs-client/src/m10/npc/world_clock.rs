//! The client's game clock, set by the server's `TimeOfDay` (ENV-001, ENV-003, ENV-004).
//!
//! The front keeps the latest server time and runs it at `time.scale` between messages, so a zone
//! that loads later starts at the current game time. The live world applies each sample once.

use cs_world::environment::{Clock, ClockSettings, Date, WeatherState};

/// The server time the live environment applies.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ServerClock {
    /// Changes with each accepted `TimeOfDay`, so the environment applies each one once.
    pub serial: u64,
    /// Game seconds since 00:00 at the time asked for (ENV-001).
    pub time: f64,
    pub date: Date,
    /// The message's weather while it is the current zone's; `None` after a zone change, where the
    /// new zone starts at its base weather until its own `TimeOfDay` (ENV-004).
    pub weather: Option<WeatherState>,
}

#[derive(Debug, Default)]
pub(crate) struct WorldClock {
    clock: Option<Clock>,
    weather: Option<WeatherState>,
    serial: u64,
}

impl WorldClock {
    /// ENV-003: T₀ is the message's time at real time `now`. A time or date outside the profile's
    /// day or calendar is logged and ignored; the clock keeps running from the previous message.
    pub(crate) fn receive(
        &mut self,
        settings: ClockSettings,
        now: f64,
        (time, date): (u32, Date),
        (preset, intensity): (u16, u8),
    ) {
        match Clock::new(settings, now, f64::from(time), date) {
            Ok(clock) => {
                self.clock = Some(clock);
                // Preset IDs are 1 to 255; any other counts as unknown, which is the base (ENV-070).
                self.weather = Some(WeatherState {
                    preset: u8::try_from(preset).unwrap_or(0),
                    intensity: f32::from(intensity),
                });
                self.serial += 1;
            }
            Err(error) => tracing::warn!(%error, time, ?date, "TimeOfDay ignored"),
        }
    }

    /// The received weather belonged to the zone being left (ENV-004).
    pub(crate) fn zone_changed(&mut self) {
        self.weather = None;
    }

    /// The server time run on to `now` at the clock's scale (ENV-001, ENV-002), or `None` before
    /// the first `TimeOfDay`.
    pub(crate) fn at(&self, now: f64) -> Option<ServerClock> {
        let mut clock = self.clock.clone()?;
        if let Err(error) = clock.advance(now) {
            tracing::warn!(%error, "world clock not advanced");
        }
        Some(ServerClock {
            serial: self.serial,
            time: clock.time(),
            date: clock.date(),
            weather: self.weather,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DATE: Date = Date {
        year: 3,
        month: 12,
        day: 30,
    };

    fn settings(scale: f64) -> ClockSettings {
        ClockSettings {
            scale,
            ..ClockSettings::default()
        }
    }

    #[test]
    fn env_001_003_server_time_runs_at_the_scale_and_rolls_the_date() {
        let mut clock = WorldClock::default();
        assert_eq!(clock.at(5.0), None);
        clock.receive(settings(10.0), 5.0, (86_390, DATE), (3, 40));
        let rain = Some(WeatherState {
            preset: 3,
            intensity: 40.0,
        });
        assert_eq!(
            clock.at(5.0),
            Some(ServerClock {
                serial: 1,
                time: 86_390.0,
                date: DATE,
                weather: rain,
            })
        );
        let later = clock.at(5.5).unwrap();
        assert_eq!(later.time, 86_395.0);
        assert_eq!(later.date, DATE);
        // ENV-002: day 30 is the last of month 12, so midnight starts year 4.
        let next_day = clock.at(6.25).unwrap();
        assert_eq!(next_day.time, 2.5);
        assert_eq!(
            next_day.date,
            Date {
                year: 4,
                month: 0,
                day: 0
            }
        );
        // Reading the clock does not move it: T₀ and t₀ stay those of the message.
        assert_eq!(clock.at(5.5).unwrap().time, 86_395.0);

        // A new message sets T₀ and t₀ again and is applied once more.
        clock.receive(settings(10.0), 7.0, (100, DATE), (2, 0));
        let reset = clock.at(7.0).unwrap();
        assert_eq!((reset.serial, reset.time), (2, 100.0));
    }

    #[test]
    fn env_004_zone_change_keeps_the_time_and_drops_the_weather() {
        let mut clock = WorldClock::default();
        clock.receive(settings(1.0), 0.0, (36_000, DATE), (300, 100));
        // ENV-070: a preset ID that no environment can hold counts as unknown.
        assert_eq!(
            clock.at(0.0).unwrap().weather,
            Some(WeatherState {
                preset: 0,
                intensity: 100.0,
            })
        );
        clock.zone_changed();
        let after = clock.at(4.0).unwrap();
        assert_eq!((after.serial, after.time, after.weather), (1, 36_004.0, None));
        clock.receive(settings(1.0), 4.0, (40_000, DATE), (2, 50));
        assert_eq!(
            clock.at(4.0).unwrap().weather.map(|weather| weather.preset),
            Some(2)
        );
    }

    #[test]
    fn env_003_out_of_range_server_time_is_ignored() {
        let mut clock = WorldClock::default();
        clock.receive(settings(1.0), 0.0, (86_400, DATE), (1, 0));
        assert_eq!(clock.at(0.0), None);
        clock.receive(settings(1.0), 0.0, (10, DATE), (1, 0));
        let bad_month = Date { month: 13, ..DATE };
        clock.receive(settings(1.0), 1.0, (20, bad_month), (1, 0));
        let kept = clock.at(1.0).unwrap();
        assert_eq!((kept.serial, kept.time, kept.date), (1, 11.0, DATE));
    }
}
