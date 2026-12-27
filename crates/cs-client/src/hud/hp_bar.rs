//! Vitals, the location group and HP-bar snapping (HUD-020 to HUD-027).

use cs_formats::strings::format::Value;
use cs_profile::engine::hud::{HudSettings, HudString, MpSet, WindowRole};
use cs_ui::{tree::UiTree, windows::WindowManager};

use super::{
    Line, Text,
    bars::{self, Update},
    windows::{Lookup, Windows, set_text},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Vital {
    pub current: u32,
    pub max: u32,
}

impl Vital {
    pub fn new(current: u32, max: u32) -> Self {
        Self { current, max }
    }

    pub fn render(self, tree: &mut UiTree, lookup: &Lookup<'_>, hp: bool, mode: Update, text: Text<'_>) {
        if self.max == 0 {
            return;
        }
        let (progress, label) = if hp {
            ("Progress_HP", "Text_HP")
        } else {
            ("Progress_MSP", "Text_MSP")
        };
        let value = bars::ratio(self.current.into(), self.max.into(), 100);
        let progress = lookup.find(tree, progress);
        bars::update(tree, progress, 100, value, mode);
        set_text(
            tree,
            lookup.find(tree, label),
            text.hud(
                HudString::VitalsValue,
                &[
                    ("cur", Value::UInt(self.current.into())),
                    ("max", Value::UInt(self.max.into())),
                ],
            ),
        );
    }

    /// HUD-022's line for a change, and the ID of the string it is made from (HUD-109's groups, Q-2401).
    pub fn line(self, previous: Self, context: VitalLine<'_>) -> Option<(String, Line)> {
        let VitalLine {
            hp,
            source,
            mp_set,
            settings,
            text,
        } = context;
        if self.current == previous.current {
            return None;
        }
        let amount = Value::UInt(self.current.abs_diff(previous.current).into());
        let gained = self.current > previous.current;
        let colour = if gained {
            settings.vitals_gain_colour
        } else {
            settings.vitals_loss_colour
        };
        let (string, value) = if hp {
            let (string, value) = match (gained, source) {
                (true, _) => (
                    HudString::HpGained,
                    text.hud(HudString::HpGained, &[("amount", amount)]),
                ),
                (false, Some(name)) => (
                    HudString::HpLostFrom,
                    text.hud(
                        HudString::HpLostFrom,
                        &[("name", Value::Text(name)), ("amount", amount)],
                    ),
                ),
                (false, None) => (
                    HudString::HpLost,
                    text.hud(HudString::HpLost, &[("amount", amount)]),
                ),
            };
            (string.id().to_owned(), value)
        } else if let Some(set) = mp_set {
            let id = if gained { &set.gained } else { &set.used };
            (id.clone(), text.format(id, &[("amount", amount)]))
        } else {
            let string = if gained {
                HudString::MpGained
            } else {
                HudString::MpUsed
            };
            (string.id().to_owned(), text.hud(string, &[("amount", amount)]))
        };
        Some((string, Line { text: value, colour }))
    }
}

pub(super) struct VitalLine<'a> {
    pub hp: bool,
    pub source: Option<&'a str>,
    pub mp_set: Option<&'a MpSet>,
    pub settings: &'a HudSettings,
    pub text: Text<'a>,
}

#[derive(Debug, Default)]
pub(super) struct Placement {
    pub minimap_shown: bool,
    region_changed: bool,
    last_hp_origin: Option<[i32; 2]>,
}

impl Placement {
    pub fn reset_layout(&mut self) {
        self.last_hp_origin = None;
    }

    pub fn update(
        &mut self,
        ui: &mut WindowManager,
        windows: &Windows,
        text: Text<'_>,
        config: &HudSettings,
    ) {
        use WindowRole::{HpBar, Minimap};

        let shown = windows.visible(ui, Minimap);
        let changed = self.minimap_shown != shown;
        self.minimap_shown = shown;
        self.region_changed |= changed;
        let Some(hp) = windows.id(HpBar) else { return };
        let Some(window) = ui.window_mut(hp) else { return };
        let tree = &mut window.tree;
        let lookup = Lookup::new(text.profile, HpBar, tree, None);
        let group = lookup.find(tree, "group_minimap");
        if let Some(group) = group {
            tree.set_hidden(group, shown);
        }
        let group_height = group
            .and_then(|id| tree.node(id))
            .map_or(0, |node| node.rect[3].saturating_sub(node.rect[1]));
        let area = lookup
            .find(tree, "area_HPBar")
            .and_then(|id| tree.node_mut(id))
            .map(|node| {
                // The area defines geometry. It must leave presses in the drag rectangle to the window.
                node.disabled = true;
                node.rect
            });
        let area_height = area.map(|[_, t, _, b]| b.saturating_sub(t));
        if self.region_changed
            && (changed || self.last_hp_origin.is_none())
            && let Some([l, t, r, b]) = area
        {
            let bottom = if shown { b } else { b.saturating_add(group_height) };
            ui.set_region(hp, [l, t, r, bottom]);
        }
        let Some(window) = ui.window(hp) else { return };
        let [left, top, right, bottom] = window.rect();
        let mut origin = [left, top];
        if ui.dragged_window() == Some(hp) {
            let [w, h] = ui.viewport().map(|size| size.min(i32::MAX as u32) as i32);
            let snap = scaled(ui, config.hp_bar_snap);
            let bottom = if shown && config.minimap_attached {
                bottom.saturating_add(group_height)
            } else {
                bottom
            };
            origin = [snap_axis(left, right, w, snap), snap_axis(top, bottom, h, snap)];
            if origin != [left, top] {
                ui.move_to(hp, origin);
            }
        }
        let previous = self.last_hp_origin.replace(origin);
        if config.minimap_attached
            && let Some(map) = windows.id(Minimap)
        {
            let [x, y] = origin;
            if shown
                && (changed || previous.is_none())
                && let Some(height) = area_height
            {
                ui.move_to(map, [x, y.saturating_add(height)]);
            } else if let (Some([old_x, old_y]), Some(map_window)) = (previous, ui.window(map))
                && origin != [old_x, old_y]
            {
                let [map_x, map_y, _, _] = map_window.rect();
                ui.move_to(
                    map,
                    [
                        map_x.saturating_add(x.saturating_sub(old_x)),
                        map_y.saturating_add(y.saturating_sub(old_y)),
                    ],
                );
            }
        }
    }
}

pub(super) fn snap_axis(start: i32, end: i32, viewport: i32, snap: i32) -> i32 {
    if start <= snap {
        0
    } else if end > viewport.saturating_sub(snap) {
        viewport.saturating_sub(end.saturating_sub(start))
    } else {
        start
    }
}

pub(super) fn scaled(ui: &WindowManager, value: f32) -> i32 {
    (f64::from(value) * ui.scale().factor()).round() as i32
}

pub(super) fn coordinates(position: [f32; 3], z_sign: i8) -> [i64; 2] {
    let [x, _, z] = position;
    [x as i64, (z * f32::from(z_sign)) as i64]
}
