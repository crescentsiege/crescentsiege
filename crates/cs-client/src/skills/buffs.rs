//! Status instances, buff bar and visual states (SKC-070–074).

use cs_formats::{
    strings::format::Value as Arg,
    table::{RowRef, Value},
};
use cs_profile::engine::{
    hud::{HudSettings, HudString},
    skills_ui::Settings,
};
use cs_ui::{
    draw::{UiDrawList, UiFilter, UiQuad, UiTexture},
    input::CursorPosition,
};
use cs_world::entities::{StatusEffect, StatusVisuals};

use crate::{
    hud::{Line, Text},
    items::{
        core::Data,
        hotkey::{item_skill, skill_row},
    },
    session::messages::{StatusEntry, state_bits},
};

#[derive(Debug, Clone, Copy)]
struct Held {
    entry: StatusEntry,
    received: f64,
}

impl Held {
    fn remaining(self, now: f64) -> Option<f32> {
        self.entry
            .remaining
            .map(|seconds| seconds - (now - self.received) as f32)
    }
}

#[derive(Debug, Clone, Copy)]
struct Tint {
    instance: u32,
    colour: u32,
    rate: f32,
    ended: Option<f64>,
}

#[derive(Debug, Default)]
pub(crate) struct Buffs {
    held: Vec<Held>,
    tints: Vec<Tint>,
    pub(crate) hide_others: bool,
    icons: Vec<Icon>,
    pub(crate) layers: Vec<u8>,
    pub(crate) layer_effects: Vec<u32>,
    hover: Option<(u32, CursorPosition, f64)>,
    pub(crate) layer_targets: Vec<Option<i32>>,
}

#[derive(Debug)]
pub(crate) struct Icon {
    pub(crate) instance: u32,
    pub(crate) rect: [i32; 4],
    asset: Option<String>,
}

impl Buffs {
    pub(crate) fn update(
        &mut self,
        full: bool,
        set: &[StatusEntry],
        removed: &[u32],
        data: &Data<'_>,
        text: Text<'_>,
        now: f64,
    ) -> Vec<Line> {
        let old = self.held.clone();
        if full {
            self.held.clear();
        } else {
            self.held.retain(|held| !removed.contains(&held.entry.instance));
        }
        for &entry in set {
            let held = Held { entry, received: now };
            if let Some(previous) = self.held.iter_mut().find(|h| h.entry.instance == entry.instance) {
                *previous = held;
            } else {
                self.held.push(held);
            }
        }
        let mut lines = Vec::new();
        let colour = Settings::from_profile(data.profile).colour_state;
        for held in &old {
            if !self.held.iter().any(|h| same_instance(*h, *held))
                && let Some(value) = string(status(data, held.entry.status), "end_message")
                    .and_then(|id| text.optional_format(id, &[]))
            {
                lines.push(Line { text: value, colour });
            }
        }
        for &held in &self.held {
            let previous = old.iter().find(|&&old| same_instance(old, held));
            if previous.is_none()
                && let Some(value) = string(status(data, held.entry.status), "start_message")
                    .and_then(|id| text.optional_format(id, &[]))
            {
                lines.push(Line { text: value, colour });
            }
            if held.entry.extended && previous.is_some_and(|old| !old.entry.extended) {
                let name = entry_name(held.entry, data, text);
                lines.push(Line {
                    text: text.format(HudString::BuffExtended.id(), &[("name", Arg::Text(&name))]),
                    colour: HudSettings::from_profile(data.profile).buffs_pick_colour,
                });
            }
        }
        let layers: Vec<_> = self
            .held
            .iter()
            .filter(|held| !held.entry.beneficial)
            .filter_map(|held| number(status(data, held.entry.status), "layer"))
            .filter_map(|layer| u8::try_from(layer).ok().filter(|&layer| layer != 0))
            .collect();
        self.layer_effects.extend(
            cs_profile::engine::hud::vitals_layers(data.profile)
                .into_iter()
                .filter(|layer| {
                    layers.contains(&layer.layer) && (full || !self.layers.contains(&layer.layer))
                })
                .filter_map(|layer| layer.effect),
        );
        self.layers = layers;
        self.hide_others = self
            .held
            .iter()
            .any(|h| boolean(status(data, h.entry.status), "hide_others"));
        self.update_tints(data, now);
        lines
    }

    fn update_tints(&mut self, data: &Data<'_>, now: f64) {
        let active = self
            .held
            .iter()
            .filter_map(|held| {
                let row = status(data, held.entry.status)?;
                Some(Tint {
                    instance: held.entry.instance,
                    colour: number(Some(row), "tint")?,
                    rate: real(Some(row), "tint_fade").unwrap_or_default(),
                    ended: None,
                })
            })
            .collect::<Vec<_>>();
        self.tints.retain_mut(|tint| {
            if active.iter().any(|new| new.instance == tint.instance) {
                return false;
            }
            tint.ended.get_or_insert(now);
            tint.alpha(now) > 0
        });
        self.tints.extend(active);
    }

    pub(crate) fn draw_tint(&self, list: &mut UiDrawList, viewport: [u32; 2], now: f64) {
        for tint in &self.tints {
            let alpha = tint.alpha(now);
            if alpha > 0 {
                list.quads.push(UiQuad {
                    texture: UiTexture::Solid,
                    rect: [0.0, 0.0, viewport[0] as f32, viewport[1] as f32],
                    uv: [0.0; 4],
                    colour: alpha << 24 | tint.colour & 0x00ff_ffff,
                    filter: UiFilter::Point,
                });
            }
        }
    }

    pub(crate) fn states(&self, data: &Data<'_>) -> (u32, bool) {
        self.held
            .iter()
            .filter_map(|h| status(data, h.entry.status))
            .fold((0, false), |(bits, blind), row| {
                let (mask, blinded) = state(row);
                (bits | mask, blind || blinded)
            })
    }

    pub(crate) fn visuals(&self, table: Option<&cs_formats::table::Table>) -> StatusVisuals {
        visuals(
            self.held
                .iter()
                .filter_map(|held| Some((held.entry.instance, table?.get(u32::from(held.entry.status))?))),
        )
    }

    pub(crate) fn shown<'a>(&'a self, data: &'a Data<'_>) -> impl Iterator<Item = StatusEntry> + 'a {
        self.held
            .iter()
            .map(|held| held.entry)
            .filter(move |entry| {
                !matches!(
                    status(data, entry.status).and_then(|row| row.get("shown")),
                    Some(Value::Bool(false))
                )
            })
            .take(usize::from(HudSettings::from_profile(data.profile).buffs_max))
    }

    pub(crate) fn place(&mut self, entries: Vec<Icon>) {
        self.icons = entries;
    }

    pub(crate) fn draw(&self, list: &mut UiDrawList, now: f64, profile: &cs_profile::Profile) {
        let settings = HudSettings::from_profile(profile);
        let threshold = settings.buffs_blink_below;
        let period = settings.buffs_blink_period;
        for icon in &self.icons {
            let Some(asset) = &icon.asset else { continue };
            let remaining = self.get(icon.instance).and_then(|held| held.remaining(now));
            let alpha = blink_alpha(remaining, threshold, period);
            super::hotbar::draw_skill_icon(
                profile,
                list,
                asset,
                icon.rect.map(|v| v as f32),
                ((alpha * 255.0).round() as u32) << 24 | 0x00ff_ffff,
            );
        }
    }

    pub(crate) fn entry_at(&self, point: CursorPosition) -> Option<StatusEntry> {
        let icon = self
            .icons
            .iter()
            .find(|icon| cs_ui::placement::contains_exclusive(icon.rect, point))?;
        Some(self.get(icon.instance)?.entry)
    }

    fn get(&self, instance: u32) -> Option<Held> {
        self.held.iter().find(|h| h.entry.instance == instance).copied()
    }

    pub(crate) fn remaining(&self, instance: u32, now: f64) -> Option<f32> {
        self.get(instance)?.remaining(now).map(|seconds| seconds.max(0.0))
    }

    pub(crate) fn track_hover(&mut self, hit: Option<(StatusEntry, CursorPosition)>, now: f64) {
        self.hover = hit.map(|(entry, point)| {
            self.hover
                .filter(|&(instance, old, _)| instance == entry.instance && old == point)
                .unwrap_or((entry.instance, point, now))
        });
    }

    pub(crate) fn tooltip(
        &self,
        data: &Data<'_>,
        text: Text<'_>,
        now: f64,
        delay: f64,
    ) -> Option<(CursorPosition, String, u32)> {
        let (instance, point, since) = self.hover?;
        let held = self.get(instance)?;
        if now - since < delay {
            return None;
        }
        let name = entry_name(held.entry, data, text);
        let settings = HudSettings::from_profile(data.profile);
        let time = tooltip_time(self.remaining(instance, now), settings.buffs_minutes_plus_one);
        let title = match time {
            TooltipTime::Minutes(minutes) => text.format(
                HudString::BuffMinutes.id(),
                &[("name", Arg::Text(&name)), ("minutes", Arg::UInt(minutes))],
            ),
            TooltipTime::Seconds(seconds) => text.format(
                HudString::BuffSeconds.id(),
                &[("name", Arg::Text(&name)), ("seconds", Arg::UInt(seconds))],
            ),
            TooltipTime::Untimed => name,
        };
        Some((point, title, tooltip_colour(held.entry.beneficial, &settings)))
    }
}

/// The time argument of a buff tooltip (HUD-043).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TooltipTime {
    /// `hud.buffs.minutes`: ⌊t / 60⌋, + 1 with `hud.buffs.minutes_plus_one`.
    Minutes(u64),
    /// `hud.buffs.seconds`: ⌊t⌋.
    Seconds(u64),
    /// An infinite entry: the name only.
    Untimed,
}

/// HUD-043: which tooltip string a status with `remaining` seconds left uses, and its number.
fn tooltip_time(remaining: Option<f32>, minutes_plus_one: bool) -> TooltipTime {
    match remaining {
        Some(seconds) if seconds >= 60.0 => {
            TooltipTime::Minutes((seconds / 60.0) as u64 + u64::from(minutes_plus_one))
        }
        Some(seconds) => TooltipTime::Seconds(seconds as u64),
        None => TooltipTime::Untimed,
    }
}

/// HUD-043: `hud.buffs.good_colour` for a beneficial entry, else `hud.buffs.bad_colour`.
fn tooltip_colour(beneficial: bool, settings: &HudSettings) -> u32 {
    if beneficial {
        settings.buffs_good_colour
    } else {
        settings.buffs_bad_colour
    }
}

/// HUD-044: a buff icon's alpha. At or above `threshold` seconds left (or untimed) it is 1; below, a
/// triangle wave of `period` seconds from 1 down to 0 and back, starting when the threshold is crossed.
fn blink_alpha(remaining: Option<f32>, threshold: f32, period: f32) -> f32 {
    remaining
        .filter(|&remaining| remaining < threshold)
        .map_or(1.0, |remaining| {
            let phase = ((threshold - remaining) / period).fract();
            (2.0 * phase - 1.0).abs()
        })
}

impl Icon {
    pub(crate) fn new(entry: StatusEntry, rect: [i32; 4], data: &Data<'_>) -> Self {
        let icon = |skill| super::hotbar::icon(skill_row(data, skill)?);
        let item_icon = entry
            .item
            .filter(|_| Settings::from_profile(data.profile).buffs_item_icon)
            .and_then(|item| icon(item_skill(data, item)?));
        let asset = string(status(data, entry.status), "icon")
            .or(item_icon)
            .or_else(|| entry.skill.and_then(icon))
            .map(str::to_owned);
        Self {
            instance: entry.instance,
            rect,
            asset,
        }
    }
}

impl Tint {
    fn alpha(self, now: f64) -> u32 {
        let alpha = (self.colour >> 24) as f32;
        self.ended
            .map_or(alpha, |time| {
                if self.rate <= 0.0 {
                    return 0.0;
                }
                (alpha - self.rate * (now - time) as f32).max(0.0)
            })
            .round() as u32
    }
}

fn same_instance(a: Held, b: Held) -> bool {
    (a.entry.instance, a.entry.status) == (b.entry.instance, b.entry.status)
}

pub(crate) fn entry_name(entry: StatusEntry, data: &Data<'_>, text: Text<'_>) -> String {
    if let Some(skill) = entry.skill {
        skill_row(data, skill).and_then(|row| super::hotbar::localized(data, row, "name"))
    } else {
        string(status(data, entry.status), "name").and_then(|name| text.optional_format(name, &[]))
    }
    .unwrap_or_default()
}

pub(crate) fn status<'a>(data: &'a Data<'_>, id: u16) -> Option<RowRef<'a>> {
    data.tables.get("statuses")?.get(u32::from(id))
}

pub(crate) fn string<'a>(row: Option<RowRef<'a>>, column: &str) -> Option<&'a str> {
    match row?.get(column)? {
        Value::Asset(value) | Value::Text(value) | Value::Str(value) => Some(value),
        _ => None,
    }
}

pub(crate) fn number(row: Option<RowRef<'_>>, column: &str) -> Option<u32> {
    let value = row?.get(column)?;
    crate::items::hotkey::integer(Some(value))
}

pub(crate) fn real(row: Option<RowRef<'_>>, column: &str) -> Option<f32> {
    match row?.get(column)? {
        Value::F32(value) => Some(value),
        Value::F64(value) => Some(value as f32),
        _ => None,
    }
}

fn boolean(row: Option<RowRef<'_>>, column: &str) -> bool {
    matches!(row.and_then(|row| row.get(column)), Some(Value::Bool(true)))
}

fn state(row: RowRef<'_>) -> (u32, bool) {
    let Some(Value::Flags(flags)) = row.get("states") else {
        return (0, false);
    };
    let bits = [
        ("stunned", state_bits::STUNNED),
        ("rooted", state_bits::ROOTED),
        ("silenced", state_bits::SILENCED),
    ]
    .into_iter()
    .filter(|(name, _)| flags.contains(name))
    .fold(0, |bits, (_, bit)| bits | bit);
    (bits, flags.contains("blind"))
}

pub(crate) fn visuals<'a>(rows: impl Iterator<Item = (u32, RowRef<'a>)>) -> StatusVisuals {
    let mut visual = StatusVisuals::default();
    for (instance, row) in rows {
        let row = Some(row);
        visual.scale *= real(row, "scale").filter(|&v| v > 0.0).unwrap_or(1.0);
        visual.scale_rate = visual.scale_rate.max(real(row, "scale_rate").unwrap_or_default());
        visual.flicker = visual
            .flicker
            .min(real(row, "flicker").filter(|&v| v > 0.0).unwrap_or(1.0));
        visual.hide_hands |= boolean(row, "hide_hands");
        if let Some(effect) = number(row, "effect") {
            let joint = match row.and_then(|row| row.get("effect_joint")) {
                Some(Value::Int(value)) => usize::try_from(value).ok(),
                _ => None,
            };
            visual.effects.push(StatusEffect {
                instance,
                effect,
                joint,
            });
        }
    }
    if !visual.scale.is_finite() {
        visual.scale = f32::MAX;
    }
    visual
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_043_tooltip_uses_minutes_from_60_s_seconds_below_and_the_name_when_untimed() {
        assert_eq!(tooltip_time(Some(60.0), false), TooltipTime::Minutes(1));
        assert_eq!(tooltip_time(Some(119.9), false), TooltipTime::Minutes(1));
        assert_eq!(tooltip_time(Some(600.0), false), TooltipTime::Minutes(10));
        // `hud.buffs.minutes_plus_one` adds one to the whole minutes only.
        assert_eq!(tooltip_time(Some(60.0), true), TooltipTime::Minutes(2));
        assert_eq!(tooltip_time(Some(119.9), true), TooltipTime::Minutes(2));
        assert_eq!(tooltip_time(Some(59.9), true), TooltipTime::Seconds(59));
        assert_eq!(tooltip_time(Some(59.9), false), TooltipTime::Seconds(59));
        assert_eq!(tooltip_time(Some(0.4), false), TooltipTime::Seconds(0));
        assert_eq!(tooltip_time(None, true), TooltipTime::Untimed);
    }

    #[test]
    fn hud_043_tooltip_colour_is_good_for_beneficial_and_bad_otherwise() {
        let defaults = HudSettings::default();
        assert_eq!(tooltip_colour(true, &defaults), 0xff80_80ff);
        assert_eq!(tooltip_colour(false, &defaults), 0xffff_00ff);
        let settings = HudSettings {
            buffs_good_colour: 0x1122_3344,
            buffs_bad_colour: 0x5566_7788,
            ..HudSettings::default()
        };
        assert_eq!(tooltip_colour(true, &settings), 0x1122_3344);
        assert_eq!(tooltip_colour(false, &settings), 0x5566_7788);
    }

    #[test]
    fn hud_044_blink_alpha_is_a_triangle_wave_below_the_threshold() {
        let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
        // Untimed, or at and above the threshold: opaque.
        assert_eq!(blink_alpha(None, 9.0, 1.0), 1.0);
        assert_eq!(blink_alpha(Some(30.0), 9.0, 1.0), 1.0);
        assert_eq!(blink_alpha(Some(9.0), 9.0, 1.0), 1.0);
        // Below: starts at 1 as the threshold is crossed, reaches 0 at half a period, 1 again at a full one.
        assert!(near(blink_alpha(Some(8.9999), 9.0, 1.0), 1.0));
        assert!(near(blink_alpha(Some(8.75), 9.0, 1.0), 0.5));
        assert!(near(blink_alpha(Some(8.5), 9.0, 1.0), 0.0));
        assert!(near(blink_alpha(Some(8.25), 9.0, 1.0), 0.5));
        assert!(near(blink_alpha(Some(7.5), 9.0, 1.0), 0.0));
        assert!(near(blink_alpha(Some(7.25), 9.0, 1.0), 0.5));
        // The period scales the wave.
        assert!(near(blink_alpha(Some(9.0), 10.0, 2.0), 0.0));
        assert!(near(blink_alpha(Some(9.5), 10.0, 2.0), 0.5));
    }
}
