//! Per-character state for registered windows (UIS-026).

use std::collections::HashMap;

use cs_profile::{engine::hud::WindowRole, settings_schema::SettingType};
use cs_ui::windows::{SavedWindow, SavedWindowFields, WindowId};
use toml::{Table, Value};

use super::{FrontRuntime, Screen};
use crate::{
    items::inventory,
    m13::familiars::{BAR, VITALS},
};

const KEY: &str = "state.windows";

#[derive(Default)]
pub(super) struct WindowSettings {
    applied: HashMap<WindowId, SavedWindow>,
}

impl FrontRuntime {
    pub(super) fn restore_registered_windows(&mut self, opening: Option<WindowId>) {
        if self.screen != Screen::World || !self.settings.store.character_ready() {
            self.window_settings.applied.clear();
            return;
        }
        let ui = &mut self.ui.windows;
        let applied = &mut self.window_settings.applied;
        applied.retain(|id, _| ui.window(*id).is_some());
        let familiar_bar = self.hud.as_ref().and_then(|hud| hud.windows.m13.id(ui, BAR));
        let familiar_vitals = self.hud.as_ref().and_then(|hud| hud.windows.m13.id(ui, VITALS));
        let order = &self.content.profile.front_data().window_order;
        let rows = self
            .settings
            .store
            .effective(KEY)
            .and_then(|entry| entry.value.as_table());
        let mut pending: Vec<_> = ui
            .saved_windows()
            .filter_map(|(name, _)| {
                let id = ui.named_window(name)?;
                let row = rows?.get(name)?;
                (opening.is_none_or(|target| target == id) && !applied.contains_key(&id)).then(|| {
                    let rank = order.iter().position(|listed| listed == name);
                    (
                        (rank.unwrap_or(order.len()), name.to_owned()),
                        id,
                        read_fields(row),
                    )
                })
            })
            .collect();
        // Saved rows apply in registry (file) order, so a later window the restore shows draws on top (Q-1778).
        // Names the file does not list follow, by name.
        pending.sort_unstable_by(|(left, ..), (right, ..)| left.cmp(right));
        for (_, id, mut fields) in pending {
            // Chat lays out its children to match its own resize limits.
            if self.hud.as_ref().is_some_and(|hud| {
                [WindowRole::Chat, WindowRole::InfoBox]
                    .into_iter()
                    .any(|role| hud.windows.id(role) == Some(id))
            }) {
                fields = SavedWindowFields {
                    visible: fields.visible,
                    ..Default::default()
                };
            }
            if opening == Some(id) {
                fields.visible = None;
            }
            if familiar_bar == Some(id) {
                // The companion lifecycle owns visibility, and docking owns position.
                fields.visible = None;
                fields.x = None;
                fields.y = None;
            } else if familiar_vitals == Some(id) {
                // FAM-002: the vitals open and close with the own familiar (FAM-022, FAM-023).
                fields.visible = None;
            }
            ui.restore_fields(id, fields);
        }
        for (name, saved) in ui.saved_windows() {
            if let Some(id) = ui
                .named_window(name)
                .filter(|&id| opening.is_none_or(|target| target == id))
            {
                applied.entry(id).or_insert(saved);
            }
        }
    }

    pub(super) fn save_registered_windows(&mut self) {
        if self.screen != Screen::World || !self.settings.store.character_ready() {
            return;
        }
        let ui = &self.ui.windows;
        let applied = &mut self.window_settings.applied;
        let familiar_bar = self.hud.as_ref().and_then(|hud| hud.windows.m13.id(ui, BAR));
        let familiar_vitals = self.hud.as_ref().and_then(|hud| hud.windows.m13.id(ui, VITALS));
        let inventory = self.hud.as_ref().and_then(|hud| {
            Some((
                hud.item_windows.id(inventory::NAME)?,
                hud.items.inventory.region_growth(),
            ))
        });
        let dirty: Vec<_> = ui
            .saved_windows()
            .filter_map(|(name, mut current)| {
                let id = ui.named_window(name)?;
                let previous = *applied.get(&id)?;
                if ui.dragged_window() == Some(id) {
                    return None;
                }
                if let Some((_, growth)) = inventory.filter(|(inventory, _)| *inventory == id) {
                    // IWN-021: the extra panel grows the region, not the window (Q-1557).
                    current.x = current.x.saturating_add(growth);
                    current.w = current.w.saturating_sub(growth);
                }
                if familiar_bar == Some(id) {
                    current.x = previous.x;
                    current.y = previous.y;
                    current.visible = previous.visible;
                } else if familiar_vitals == Some(id)
                    || ui.window(id).is_some_and(|window| window.hidden_by_hide_all())
                {
                    current.visible = previous.visible;
                }
                (current != previous).then_some((name, id, previous, current))
            })
            .collect();
        if dirty.is_empty() {
            return;
        }
        let Some(SettingType::Records { max_items, .. }) =
            self.settings.store.schema().get(KEY).map(|setting| &setting.ty)
        else {
            return;
        };
        let mut rows = self
            .settings
            .store
            .effective(KEY)
            .and_then(|entry| entry.value.as_table())
            .cloned()
            .unwrap_or_default();
        let mut changed = false;
        let mut saved = Vec::new();
        for (name, id, previous, current) in dirty {
            if rows.len() < *max_items || rows.contains_key(name) {
                let mut row = rows
                    .get(name)
                    .and_then(Value::as_table)
                    .cloned()
                    .unwrap_or_default();
                write_changes(&mut row, previous, current);
                let row = Value::Table(row);
                changed |= rows.get(name) != Some(&row);
                rows.insert(name.to_owned(), row);
                saved.push((id, current));
            }
        }
        if changed && let Err(error) = self.settings.store.commit(KEY, Value::Table(rows)) {
            tracing::warn!(%error, "window state was not saved");
            return;
        }
        applied.extend(saved);
    }
}

fn read_fields(row: &Value) -> SavedWindowFields {
    let integer = |key| i32::try_from(row.get(key)?.as_integer()?).ok();
    let boolean = |key| row.get(key).and_then(Value::as_bool);
    SavedWindowFields {
        x: integer("x"),
        y: integer("y"),
        w: integer("w"),
        h: integer("h"),
        visible: boolean("visible"),
        locked: boolean("locked"),
    }
}

fn write_changes(row: &mut Table, previous: SavedWindow, current: SavedWindow) {
    for (key, before, after) in [
        ("x", Value::from(previous.x), current.x.into()),
        ("y", previous.y.into(), current.y.into()),
        ("w", previous.w.into(), current.w.into()),
        ("h", previous.h.into(), current.h.into()),
        ("visible", previous.visible.into(), current.visible.into()),
        ("locked", previous.locked.into(), current.locked.into()),
    ] {
        if before != after {
            row.insert(key.to_owned(), after);
        }
    }
}
