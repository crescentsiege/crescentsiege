//! Experience, level changes and the first SelfStats after a level change.

use cs_formats::{
    strings::format::{Formatter, Value},
    table::{KeyRef, Table, Value as Column},
};
use cs_profile::{Profile, engine::hud::HudString};
use cs_ui::tree::UiTree;

use super::{
    Line, Text,
    bars::{self, Update},
    windows::{Lookup, set_text},
};
use crate::session::messages::LevelExperience;

/// HUD-032: `progress_exp` runs 0 to 10,000.
const BAR_RANGE: u32 = 10_000;
/// HUD-032 (Q-1961): `progress_exp_tenth` runs 0 to 100.
const TENTH_RANGE: u32 = 100;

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

    /// HUD-181: a level change from `levels.0` to `levels.1` prints the change in the character's total experience
    /// and stores the new experience and experience_next.
    pub fn level_change(
        &mut self,
        levels: (u16, u16),
        own: Option<LevelExperience>,
        rows: LevelRows<'_>,
        text: Text<'_>,
        colour: u32,
    ) -> Option<Line> {
        self.level_changed = true;
        own.map(|own| {
            let (old, new) = levels;
            let amount = rows.change(
                old,
                new,
                (self.value, self.next),
                (own.experience, own.experience_next),
            );
            self.value = own.experience;
            self.next = own.experience_next;
            difference(text, new > old, amount, colour)
        })
    }

    pub fn percent(self) -> f64 {
        if self.next == 0 {
            0.0
        } else {
            self.value as f64 / self.next as f64 * 100.0
        }
    }

    /// HUD-032: ⌊experience × 10,000 / experience_next⌋, 0 when experience_next is 0.
    pub fn bar(self) -> i32 {
        bars::ratio(self.value, self.next, BAR_RANGE)
    }

    /// HUD-032 (Q-1961): the progress inside the current tenth of the level, 0 to 100. With t = ⌊experience_next ÷
    /// 10⌋, ⌊(experience mod t) × 100 ÷ t⌋, and 0 when experience_next ≤ 10.
    pub fn tenth(self) -> i32 {
        if self.next <= 10 {
            return 0;
        }
        let tenth = self.next / 10;
        let within = u128::from(self.value % tenth) * u128::from(TENTH_RANGE) / u128::from(tenth);
        i32::try_from(within).unwrap_or_default()
    }

    /// HUD-032 (Q-1961): the experience roles of one window (or task-bar variant), the same in every window in which
    /// they resolve. `progress_exp` follows `update`; `progress_exp_tenth`, which only the status bar may hold, is set
    /// at once, since HUD-032 gives it no delay or rate.
    ///
    /// `controls` are the bars and texts to update, looked up by `lookup` as `progress_exp` and `str_exp` are: those two
    /// by default, or the task bar's `hud.taskbar.exp_bars` and `exp_texts` (HUD-031A, Q-2400), shown or not.
    pub fn render(
        self,
        tree: &mut UiTree,
        lookup: &Lookup<'_>,
        text: Text<'_>,
        update: Update,
        tenth: bool,
        (bar_ids, text_ids): (&[impl AsRef<str>], &[impl AsRef<str>]),
    ) {
        for bar in bar_ids {
            bars::update(
                tree,
                lookup.find(tree, bar.as_ref()),
                BAR_RANGE as i32,
                self.bar(),
                update,
            );
        }
        if tenth {
            bars::update(
                tree,
                lookup.find(tree, "progress_exp_tenth"),
                TENTH_RANGE as i32,
                self.tenth(),
                Update::Immediate,
            );
        }
        let template = text.catalog.resolve(text.language, HudString::ExpValue.id());
        let percent = ("percent", Value::Float(self.percent()));
        super::arguments::check_kinds(HudString::ExpValue.id(), &[percent]);
        let label = Formatter::new(template.language)
            .with_default_float_precision(2)
            .format(&template.text, |name| (name == percent.0).then_some(percent.1));
        for id in text_ids {
            set_text(tree, lookup.find(tree, id.as_ref()), label.clone());
        }
    }
}

/// WLD-094's `level.experience_mode` and the `levels` rows, as HUD-181 reads them from the package.
#[derive(Clone, Copy)]
pub(super) struct LevelRows<'a> {
    per_level: bool,
    table: Option<&'a Table>,
}

impl<'a> LevelRows<'a> {
    pub fn new(profile: &Profile, table: Option<&'a Table>) -> Self {
        Self {
            per_level: profile.str("level.experience_mode") == Some("per_level"),
            table,
        }
    }

    /// A level's `levels` row; 0 for a level without one.
    fn row(self, level: u16) -> u64 {
        self.table
            .and_then(|table| table.get(KeyRef::U32(u32::from(level))))
            .and_then(|row| match row.get("experience") {
                Some(Column::UInt(experience)) => Some(experience),
                _ => None,
            })
            .unwrap_or(0)
    }

    /// HUD-181 (Q-1921): the change in total experience from `old` (level, experience and experience_next) to
    /// `new`. Cumulative: the difference of the totals. Per level: the remainder of the level left, the experience
    /// within the level reached and the rows of every level strictly between.
    fn change(self, old: u16, new: u16, (old_value, old_next): (u64, u64), (value, next): (u64, u64)) -> u64 {
        if !self.per_level {
            return value.abs_diff(old_value);
        }
        let between: u128 = (old.min(new).saturating_add(1)..old.max(new))
            .map(|level| u128::from(self.row(level)))
            .sum();
        let (threshold, start, end) = if new > old {
            (old_next, value, old_value)
        } else {
            (next, old_value, value)
        };
        let total = (u128::from(threshold) + u128::from(start) + between).saturating_sub(u128::from(end));
        u64::try_from(total).unwrap_or(u64::MAX)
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

#[cfg(test)]
mod tests {
    use super::Experience;

    fn tenth(value: u64, next: u64) -> i32 {
        Experience::new(value, next).tenth()
    }

    // HUD-032 (Q-1961): with experience_next ≤ 10 the tenth bar is empty, whatever the experience.
    #[test]
    fn hud_032_tenth_is_zero_when_next_is_at_most_ten() {
        for (value, next) in [(0, 0), (7, 0), (9, 1), (5, 10), (10, 10), (u64::MAX, 10)] {
            assert_eq!(tenth(value, next), 0, "{value}/{next}");
        }
        assert_eq!(tenth(5, 11), 0, "t = 1: every experience is a whole tenth");
    }

    // HUD-032 (Q-1961): experience on a tenth's boundary starts the tenth again; t is ⌊next ÷ 10⌋.
    #[test]
    fn hud_032_tenth_restarts_on_exact_multiples_of_the_tenth() {
        for value in [0, 100, 500, 900, 1000] {
            assert_eq!(tenth(value, 1000), 0, "{value}/1000");
        }
        assert_eq!(tenth(50, 1000), 50);
        assert_eq!(tenth(325, 1000), 25);
        // ⌊1009 ÷ 10⌋ = 100: the remainder of the division does not widen the tenth.
        assert_eq!(tenth(300, 1009), 0);
        assert_eq!(tenth(1004, 1009), 4);
    }

    // HUD-032 (Q-1961): the bar is floored, so the last point of a tenth shows 99, never 100.
    #[test]
    fn hud_032_tenth_floors_just_below_the_next_tenth() {
        assert_eq!(tenth(99, 1000), 99);
        assert_eq!(tenth(199, 1000), 99);
        assert_eq!(tenth(1233, 12_345), 99);
        assert_eq!(tenth(1234, 12_345), 0);
        assert_eq!(tenth(2467, 12_345), 99);
        assert_eq!(tenth(1222, 12_345), 99);
        assert_eq!(tenth(1221, 12_345), 98);
    }

    // HUD-032 (Q-1961): (experience mod t) × 100 is computed without overflow for any u64 experience.
    #[test]
    fn hud_032_tenth_of_large_values_does_not_overflow() {
        let t = u64::MAX / 10;
        assert_eq!(tenth(10 * t - 1, u64::MAX), 99);
        assert_eq!(
            tenth(u64::MAX, u64::MAX),
            0,
            "u64::MAX = 10t + 5, 5 × 100 ÷ t floors to 0"
        );
        assert_eq!(tenth(t / 2, u64::MAX), 49);
        assert_eq!(tenth(u64::MAX - 1, 100), 40);
        assert_eq!(Experience::new(u64::MAX - 1, u64::MAX).bar(), 9_999);
    }
}
