use cs_formats::environment::{ChangeKind, Environment as Asset, Target};

use super::{
    Error,
    clock::Tick,
    sky::Visuals,
    weather::{PendingChange, ScheduleLookup},
};

#[derive(Clone, Copy, Debug)]
struct Entry {
    at: f64,
    duration: f64,
    target: Target,
}

#[derive(Clone, Debug)]
pub(super) struct Schedule {
    entries: Vec<Entry>,
    day_length: f64,
    scale: f64,
}

impl Schedule {
    pub fn new(asset: &Asset, day_length: u32, scale: f64) -> Result<Self, Error> {
        let day_length_f64 = f64::from(day_length);
        let mut entries = Vec::with_capacity(asset.changes.len());
        for change in &asset.changes {
            let at = change.at.game_seconds(day_length);
            if !(0.0..day_length_f64).contains(&at) {
                return Err(Error::GameTime(at));
            }
            entries.push(Entry {
                at,
                duration: f64::from(change.duration),
                target: change.target,
            });
        }
        entries.sort_by(|a, b| a.at.total_cmp(&b.at));
        Ok(Self {
            entries,
            day_length: day_length_f64,
            scale,
        })
    }

    fn latest(&self, kind: ChangeKind, time: f64) -> Option<(usize, Entry)> {
        let split = self.entries.partition_point(|entry| entry.at <= time);
        self.preceding(split, kind)
    }

    fn preceding(&self, split: usize, kind: ChangeKind) -> Option<(usize, Entry)> {
        (0..split)
            .rev()
            .chain((split..self.entries.len()).rev())
            .filter_map(|i| self.entries.get(i).map(|entry| (i, *entry)))
            .find(|(_, entry)| entry.target.kind() == kind)
    }

    pub fn weather_lookup(
        &self,
        time: f64,
        lookup: ScheduleLookup,
    ) -> impl Fn(ChangeKind) -> Option<Target> + '_ {
        let next = self.entries.partition_point(|entry| entry.at <= time);
        let split = match lookup {
            ScheduleLookup::Now => next,
            ScheduleLookup::Ahead { lookahead } => {
                let limit = time + lookahead;
                if limit >= self.day_length {
                    0
                } else if self.entries.get(next).is_none_or(|entry| entry.at < limit) {
                    self.entries.len().saturating_sub(1)
                } else {
                    next
                }
            }
        };
        move |kind| self.preceding(split, kind).map(|(_, entry)| entry.target)
    }

    pub fn seek(&self, time: f64, wet: bool, held: bool, visuals: &mut Visuals) {
        use ChangeKind::*;
        for kind in [
            SkyColour,
            FogColour,
            Stars,
            SunDisc,
            SunGlow,
            SunFlare,
            CloudColour1,
            CloudColour2,
            CloudTextures,
            LightSun,
            LightSupport,
            LightCamera,
        ] {
            if wet && weather_controls(kind) {
                continue;
            }
            let Some((index, entry)) = self.latest(kind, time) else {
                continue;
            };
            let elapsed = self.elapsed(time, entry.at);
            if elapsed >= entry.duration {
                visuals.apply(entry.target, 0.0, 0.0);
            } else {
                if let Some((_, previous)) = self.preceding(index, kind) {
                    visuals.apply(previous.target, 0.0, 0.0);
                }
                visuals.apply_at(entry.target, entry.duration, elapsed, held);
            }
        }
    }

    pub fn elapsed_game(&self, tick: Tick) -> f64 {
        tick.days as f64 * self.day_length + (tick.to - tick.from)
    }

    pub fn time_after(&self, time: f64, delay: f64) -> f64 {
        (time + delay).rem_euclid(self.day_length)
    }

    pub fn frame(
        &self,
        tick: Tick,
        non_base: bool,
        visuals: &mut Visuals,
        mut midnight: impl FnMut(u64) -> u64,
        mut pending: Option<PendingChange>,
    ) {
        let game_delta = self.elapsed_game(tick);
        if self.entries.is_empty() {
            if tick.days > 0 {
                visuals.moon_phase = midnight(tick.days);
            }
        } else {
            for day in 0..=tick.days {
                if day > 0 {
                    visuals.moon_phase = midnight(day);
                }
                let start = if day == 0 {
                    self.entries.partition_point(|entry| entry.at <= tick.from)
                } else {
                    0
                };
                let end = if day == tick.days {
                    self.entries.partition_point(|entry| entry.at <= tick.to)
                } else {
                    self.entries.len()
                };
                if let Some(entries) = self.entries.get(start..end) {
                    for entry in entries {
                        let offset = day as f64 * self.day_length + (entry.at - tick.from);
                        if pending.as_ref().is_some_and(|p| p.delay <= offset)
                            && let Some(p) = pending.take()
                        {
                            p.apply(visuals, (game_delta - p.delay) / self.scale);
                        }
                        if !(non_base && weather_controls(entry.target.kind())) {
                            visuals.apply(entry.target, entry.duration, self.elapsed(tick.to, entry.at));
                        }
                    }
                }
            }
        }
        if let Some(p) = pending {
            p.apply(visuals, (game_delta - p.delay) / self.scale);
        }
    }

    pub fn set_scale(&mut self, scale: f64) {
        self.scale = scale;
    }

    fn elapsed(&self, now: f64, due: f64) -> f64 {
        (now - due).rem_euclid(self.day_length) / self.scale
    }
}

fn weather_controls(kind: ChangeKind) -> bool {
    use ChangeKind::*;
    matches!(
        kind,
        SkyColour | FogColour | SunDisc | SunGlow | SunFlare | CloudColour1 | CloudColour2 | CloudTextures
    )
}
