//! Character skill advancement, casts, and timers.

pub(super) mod casting;
mod checks;
mod effects;
mod flight;
mod known;
pub(super) mod persistence;
mod requests;
pub(crate) mod script;
mod settings;
pub(crate) mod statuses;
mod warps;

pub(crate) use known::install_defaults;
pub use known::{SkillPointValues, SpendCode, SpendResult, skill_known, skill_point_spend};
pub(super) use requests::NpclessOffer;
pub(crate) use requests::Request as PointAndClassRequest;

pub(crate) use casting::Request;
pub(super) use casting::{Automatic, Casts, DueRun, Input};
pub(super) use flight::Flights;
pub(super) use settings::Settings;

use super::{Resident, rules::cell_value};
use cs_formats::table::RowRef;
use cs_script::{Value, View};

pub(super) fn row_view(row: RowRef<'_>) -> Value {
    Value::View(View::new(
        row.table()
            .schema()
            .columns()
            .iter()
            .enumerate()
            .filter_map(|(index, column)| Some((column.name.as_str(), cell_value(row.value(index)?)?))),
    ))
}

fn distance([x, _, z]: [f32; 3], [tx, _, tz]: [f32; 3]) -> f64 {
    (f64::from(x) - f64::from(tx)).hypot(f64::from(z) - f64::from(tz))
}

pub(super) fn ticks(duration: f64, hz: u16) -> u64 {
    if duration > 0.0 {
        (duration as f32 * f32::from(hz)).ceil().max(1.0) as u64
    } else {
        0
    }
}

/// The ticks after the current one at which `duration` seconds from a moment `offset` into it
/// have run: the first boundary at or after that moment + the duration, never rounded down
/// (SKS-034, Q-2534: "the fire tick + ⌈x × 20⌉" counts from the fire's own moment). A moment on
/// the boundary (offset zero) keeps [`ticks`]; no duration is no wait. Over a boundary by less
/// than 10 µs, or a millionth of the time, counts as on it, as the cast times do (Q-2435).
pub(super) fn ticks_from(offset: std::time::Duration, duration: f64, hz: u16) -> u64 {
    if offset.is_zero() || duration.is_nan() || duration <= 0.0 {
        return ticks(duration, hz);
    }
    super::npc::ticks(offset.as_secs_f64() + duration, hz).max(1)
}

fn seconds(ticks: u64, hz: u16) -> f32 {
    ticks as f32 / f32::from(hz)
}

pub(super) fn factor(player: &Resident, key: &str) -> f64 {
    let status = player.status_effects.factor(key);
    if key == "cast_speed" && player.status_effects.override_factor(key).is_none() {
        // Without a status override, a profile's derive_stats rule may supply a cast factor.
        return status
            * player
                .rule_stats
                .derived
                .get(key)
                .and_then(Value::as_real)
                .filter(|value| value.is_finite() && *value >= 0.0)
                .unwrap_or(1.0);
    }
    status
}
