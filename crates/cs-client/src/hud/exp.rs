//! Experience, level changes and the first SelfStats after a level change.

use cs_formats::strings::format::Value;
use cs_profile::engine::hud::HudString;

use super::{Line, Text};
use crate::session::messages::LevelExperience;

#[derive(Debug, Clone, Copy)]
pub(super) struct Experience {
    pub value: u64,
    pub next: u64,
    level_changed: bool,
}

impl Experience {
    pub fn new(value: u64, next: u64) -> Self {
        Self {
            value,
            next,
            level_changed: false,
        }
    }

    pub fn update(&mut self, value: u64, text: Text<'_>, colour: u32) -> (bool, Option<Line>) {
        let skip = std::mem::take(&mut self.level_changed);
        let previous = std::mem::replace(&mut self.value, value);
        let changed = value != previous;
        let line =
            (changed && !skip).then(|| difference(text, value > previous, value.abs_diff(previous), colour));
        (changed, line)
    }

    pub fn level_change(
        &mut self,
        up: bool,
        own: Option<LevelExperience>,
        text: Text<'_>,
        colour: u32,
    ) -> Option<Line> {
        self.level_changed = true;
        own.map(|own| {
            let (threshold, start, end) = if up {
                (self.next, own.experience, self.value)
            } else {
                (own.experience_next, self.value, own.experience)
            };
            let diff = (u128::from(threshold) + u128::from(start)).saturating_sub(u128::from(end));
            let amount = u64::try_from(diff).unwrap_or(u64::MAX);
            self.value = own.experience;
            self.next = own.experience_next;
            difference(text, up, amount, colour)
        })
    }

    pub fn percent(self) -> f64 {
        if self.next == 0 {
            0.0
        } else {
            self.value as f64 / self.next as f64 * 100.0
        }
    }
}

fn difference(text: Text<'_>, gained: bool, amount: u64, colour: u32) -> Line {
    let id = if gained {
        HudString::ExpGained
    } else {
        HudString::ExpLost
    };
    Line {
        text: text.hud(id, &[("amount", Value::UInt(amount))]),
        colour,
    }
}
