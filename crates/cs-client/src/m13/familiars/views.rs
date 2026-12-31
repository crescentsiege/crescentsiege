use cs_formats::{
    layout::Rect,
    strings::format::{Formatter, Value},
    table::{KeyRef, RowRef, Value as Column},
};
use cs_profile::{
    Profile,
    engine::{companion_tables::COMPANION_KINDS, npcs::NPC_TEMPLATES, ui_bindings::Kind as BindingKind},
};
use cs_ui::{
    NodeId, UiBehaviour,
    controls::{ControlState, list::Row},
    draw::{UiDrawList, UiFilter, UiQuad, UiTexture},
    input::CursorPosition,
    tree::UiTree,
    windows::{WindowId, WindowManager},
};

use crate::{
    hud::Text,
    items::{
        core::{self, Cell, Core, Data, Source},
        moves::AreaKind,
    },
    session::{
        m13::{CompanionCommand, Stance},
        messages::{EntityStatus, ItemInst},
    },
};

use super::{
    super::{Windows, field, paths, string},
    model::{Companion, Dock, Familiars, Page, parse_stance, stance_name},
};

pub(super) const FRAME: &str = "familiar";
pub(super) const ITEMS: &str = "familiar_items";
pub(super) const SKILLS: &str = "familiar_skills";
pub(crate) const VITALS: &str = "familiar_vitals";
pub(crate) const BAR: &str = "familiar_bar";
pub(super) const COMMANDS: &str = "companion_commands";

pub(super) struct View<'a> {
    pub ui: &'a mut WindowManager,
    pub bindings: &'a Windows,
}

impl View<'_> {
    pub fn id(&self, window: &str) -> Option<WindowId> {
        self.bindings.id(self.ui, window)
    }

    pub fn visible(&self, window: &str) -> bool {
        self.id(window)
            .and_then(|id| self.ui.window(id))
            .is_some_and(|window| window.accepts_input())
    }

    pub fn node(&self, window: &str, path: &str) -> Option<NodeId> {
        self.bindings.control(window, path)
    }

    pub fn hide(&mut self, window: &str) {
        if let Some(id) = self.id(window) {
            self.ui.hide(id);
        }
    }

    pub fn text(&mut self, window: &str, path: &str, value: String) {
        if let Some(node) = self.node(window, path)
            && let Some(node) = self
                .id(window)
                .and_then(|id| self.ui.window_mut(id))
                .and_then(|window| window.tree.node_mut(node))
        {
            node.text = Some(value);
        }
    }

    pub(super) fn text_effect(
        &mut self,
        window: &str,
        path: &str,
        effect: cs_profile::engine::hud::TextEffect,
    ) {
        if let Some(node) = self.node(window, path)
            && let Some(node) = self
                .id(window)
                .and_then(|id| self.ui.window_mut(id))
                .and_then(|window| window.tree.node_mut(node))
        {
            crate::hud::set_text_effect(node, effect);
        }
    }

    pub(super) fn state_effects(&mut self, window: &str, profile: &Profile) {
        use cs_profile::engine::{familiar_profile::state_text_effects, hud::TextEffect};

        // Apply rows back to front so the first matching row controls each node, including aliases.
        if let Some(tree) = self
            .id(window)
            .and_then(|id| self.ui.window_mut(id))
            .map(|window| &mut window.tree)
        {
            let visible: Vec<_> = tree.visible_nodes().map(|(id, _)| id).collect();
            for id in visible {
                if let Some(node) = tree.node_mut(id) {
                    crate::hud::set_text_effect(node, TextEffect::None);
                }
            }
        }
        for row in state_text_effects(profile).into_iter().rev() {
            for path in row.controls {
                self.text_effect(window, &path, row.effect);
            }
        }
    }

    pub fn hidden(&mut self, window: &str, path: &str, hidden: bool) {
        if let Some(node) = self.node(window, path)
            && let Some(window) = self.id(window).and_then(|id| self.ui.window_mut(id))
        {
            window.tree.set_hidden(node, hidden);
        }
    }

    pub fn close_frame(&mut self) {
        self.hide(FRAME);
        for page in Page::ALL {
            self.hide(page.window());
        }
    }

    pub fn page(&mut self, page: Page, profile: &Profile) {
        let Some(rect) = self
            .id(FRAME)
            .and_then(|id| self.ui.window(id))
            .map(|window| window.rect())
        else {
            return;
        };
        let [x, y] = match profile.list("fam.window.page_offset") {
            Some([cs_profile::ProfileValue::Int(x), cs_profile::ProfileValue::Int(y)]) => {
                [*x as f64, *y as f64].map(|n| (n * self.ui.scale().factor()).round() as i32)
            }
            _ => [0; 2],
        };
        for tab in Page::ALL {
            let active = tab.name() == page.name();
            self.hidden(FRAME, &format!("btn_{}", tab.name()), active);
            self.hidden(FRAME, &format!("btn_{}_active", tab.name()), !active);
            if active {
                if let Some(id) = self.id(tab.window()) {
                    let pos = [rect[0].saturating_add(x), rect[1].saturating_add(y)];
                    if self.ui.window(id).is_some_and(|window| window.rect()[..2] != pos) {
                        self.ui.move_to(id, pos);
                    }
                    if !self.visible(tab.window()) {
                        self.ui.show(id, true);
                    }
                }
            } else if self.visible(tab.window()) {
                self.hide(tab.window());
            }
        }
    }

    pub(super) fn anchor_vitals(&mut self, profile: &Profile) {
        let Some(id) = self.id(VITALS) else { return };
        let anchor = profile.get("fam.vitals.anchor");
        let name = anchor
            .and_then(|value| field(value, "window"))
            .and_then(string)
            .unwrap_or("hp_bar");
        let Some(window) = self.ui.named_window(name).and_then(|id| self.ui.window(id)) else {
            return;
        };
        let rect = anchor
            .and_then(|value| field(value, "control"))
            .and_then(string)
            .and_then(|path| window.tree.find_from(window.tree.root()?, path.split('/')))
            .and_then(|node| window.tree.node(node))
            .map_or_else(|| window.rect(), |node| node.rect);
        self.ui.move_to(id, [rect[2], rect[1]]);
        self.clamp_vitals();
    }

    pub(super) fn clamp_vitals(&mut self) {
        let Some(id) = self.id(VITALS) else { return };
        let Some(window) = self.ui.window(id) else { return };
        let [l, t, r, b] = window.rect();
        let [vr, vb] = self.ui.viewport().map(|n| n.min(i32::MAX as u32) as i32);
        let (vl, vt) = (0, 0);
        let snap = (10.0 * self.ui.scale().factor()).round() as i32;
        let snap_edge = |a: i32, min: i32, max: i32| {
            let max = max.max(min);
            if a.saturating_sub(min) <= snap {
                min
            } else if max.saturating_sub(a) <= snap {
                max
            } else {
                a
            }
        };
        let target = [
            snap_edge(l, vl, vr.saturating_sub(r.saturating_sub(l))),
            snap_edge(t, vt, vb.saturating_sub(b.saturating_sub(t))),
        ];
        if target != [l, t] {
            self.ui.move_to(id, target);
        }
    }

    pub(super) fn values(&mut self, window: &str, data: &Data<'_>, pet: &Companion, show: bool) {
        let text = |value| if show { value } else { String::new() };
        // MSG-009A: an unnamed companion (a guard, an unnamed familiar) shows its kind's template name.
        let name = if let Some(Column::UInt(template)) = data
            .tables
            .get(COMPANION_KINDS)
            .and_then(|kinds| kinds.get(u32::from(pet.kind)))
            .and_then(|row| row.get("template"))
            && let Ok(template) = u32::try_from(template)
        {
            Text {
                profile: data.profile,
                catalog: data.catalog,
                language: data.language,
            }
            .template_named(&pet.name, template, data.tables.get(NPC_TEMPLATES))
            .into_owned()
        } else {
            pet.name.clone()
        };
        self.text(window, "txt_name", text(name));
        self.text(window, "txt_level", text(pet.level.to_string()));
        self.text(window, "txt_hp", text(vital(data, pet.hp)));
        self.text(window, "txt_mp", text(vital(data, pet.mp)));
        self.text(
            window,
            "txt_progress",
            text(pet.progress.map_or_else(String::new, |n| {
                percent(data.profile, data.language, "fam.percent_format", n)
            })),
        );
        self.text(
            window,
            "txt_satiety",
            text(pet.satiety.map_or_else(String::new, |n| {
                percent(
                    data.profile,
                    data.language,
                    if window == VITALS {
                        "fam.vitals.satiety"
                    } else {
                        "fam.percent_format"
                    },
                    n,
                )
            })),
        );
    }

    pub(super) fn bars(
        &mut self,
        window: &str,
        data: &Data<'_>,
        pet: &Companion,
        previous: Option<&mut [Option<i32>; 4]>,
    ) {
        let values = [
            ratio(pet.hp),
            ratio(pet.mp),
            pet.satiety.map(|n| i32::from(n / 100)),
            pet.progress.map(|n| i32::from(n / 100)),
        ];
        if let Some(previous) = previous {
            for ((path, value), previous) in ["bar_hp", "bar_mp", "bar_satiety", "bar_progress"]
                .into_iter()
                .zip(values)
                .zip(previous)
            {
                if *previous != value {
                    self.bar(window, path, value, previous.is_some().then_some(data.profile));
                    *previous = value;
                }
            }
        } else {
            for (path, value) in ["bar_hp", "bar_mp", "bar_satiety", "bar_progress"]
                .into_iter()
                .zip(values)
            {
                self.bar(window, path, value, None);
            }
        }
    }

    fn bar(&mut self, window: &str, path: &str, value: Option<i32>, animated: Option<&Profile>) {
        if let Some(node) = self.node(window, path)
            && let Some(ControlState::Progress(bar)) = self
                .id(window)
                .and_then(|id| self.ui.window_mut(id))
                .and_then(|window| window.tree.node_mut(node))
                .map(|node| &mut node.control)
        {
            if let (Some(value), Some(profile)) = (value, animated) {
                bar.move_to(
                    value,
                    profile.float("fam.vitals.rate").unwrap_or(100.0),
                    profile.float("fam.vitals.delay").unwrap_or(0.3),
                );
            } else {
                bar.set(0, 100, value.unwrap_or_default());
            }
        }
    }

    pub(super) fn commands(&mut self, data: &Data<'_>, pet: &Companion) {
        self.values(
            COMMANDS,
            data,
            pet,
            data.profile.bool("fam.commands.show_values").unwrap_or(true),
        );
        for n in 0..8 {
            self.hidden(COMMANDS, &format!("img_nation_{n}"), n != data.player.nation);
        }
        let stance = stance_text(data, pet.stance);
        let mode = data
            .profile
            .str("fam.commands.mode")
            .unwrap_or("fam.commands.mode");
        self.text(
            COMMANDS,
            "txt_message",
            localize(data, mode, &[("stance", Value::Text(&stance))]).unwrap_or_default(),
        );
        if let Some(node) = self.node(COMMANDS, "list_commands")
            && let Some(ControlState::List(list)) = self
                .id(COMMANDS)
                .and_then(|id| self.ui.window_mut(id))
                .and_then(|window| window.tree.node_mut(node))
                .map(|node| &mut node.control)
        {
            let rows: Vec<_> = commands(data, pet)
                .into_iter()
                .map(|(label, _, _)| Row::new(label))
                .collect();
            if list.rows() != rows {
                list.set_rows(rows);
            }
        }
    }

    fn hotkey_rect(&self) -> Option<Rect> {
        // The saved target is named hotkey_bar, while the item UI registers it as hotkeys.
        self.ui
            .named_window(crate::items::hotkey::NAME)
            .and_then(|id| self.ui.window(id))
            .filter(|window| window.tree.root().is_some())
            .map(|window| window.rect())
    }

    /// FAM-051 (Q-2246): a saved row wins; without a saved `layout` the bar starts in `fam.bar.start_layout`, and
    /// with neither a saved `dock` nor a saved `x` or `y` it starts docked at `fam.bar.start_dock`.
    pub(super) fn restore_bar(
        &mut self,
        id: WindowId,
        model: &mut Familiars,
        profile: &Profile,
        row: Option<&toml::Value>,
    ) {
        let saved = |key| row.and_then(|row| row.get(key));
        let layout = saved("layout").map_or_else(
            || profile.int("fam.bar.start_layout").unwrap_or_default(),
            |layout| layout.as_integer().unwrap_or_default(),
        );
        model.bar_layout = usize::from(layout == 1 && self.node(BAR, "group_layout_1").is_some());
        let dock = if saved("dock").is_some() || saved("x").is_some() || saved("y").is_some() {
            saved("dock").and_then(Dock::from_setting)
        } else {
            profile.str("fam.bar.start_dock").and_then(Dock::from_name)
        };
        model.dock = dock.filter(|_| self.hotkey_rect().is_some());
        let position = ["x", "y"].map(|key| {
            saved(key)
                .and_then(toml::Value::as_integer)
                .and_then(|value| i32::try_from(value).ok())
        });
        self.ui.restore_position(id, position);
    }

    pub(super) fn bar_drag(
        &mut self,
        model: &mut Familiars,
        profile: &Profile,
        released: bool,
        snap: u32,
    ) -> Option<[i32; 2]> {
        let origin = model.bar_drag_origin.take();
        let id = self.id(BAR).filter(|_| self.visible(BAR))?;
        let layout = model.bar_layout;
        let ([x, y, _, _], [bl, bt, br, bb]) = self.bar_rect(id, layout)?;
        let position = [x, y];
        if self.ui.dragged_window() == Some(id) {
            model.bar_drag_origin = origin.or(Some(position));
            return None;
        }
        let origin = origin.filter(|&origin| released && origin != position)?;
        let dock = self.hotkey_rect().and_then(|[l, t, r, b]| {
            let snap = (f64::from(snap) * self.ui.scale().factor()).round() as u32;
            let vertical_overlap = bt < b && bb > t;
            let horizontal_overlap = bl < r && br > l;
            [
                (Dock::Above, bb.abs_diff(t), horizontal_overlap),
                (Dock::Below, bt.abs_diff(b), horizontal_overlap),
                (Dock::Left, br.abs_diff(l), vertical_overlap),
                (Dock::Right, bl.abs_diff(r), vertical_overlap),
            ]
            .into_iter()
            .filter(|(side, dist, overlap)| *overlap && *dist <= snap && side.allowed(profile, layout))
            .min_by_key(|(_, dist, _)| *dist)
            .map(|(edge, _, _)| edge)
        });
        let previous = std::mem::replace(&mut model.dock, dock);
        self.follow_bar(dock, layout);
        let [x, y, _, _] = self.ui.window(id)?.rect();
        (origin != [x, y] || previous != dock).then_some([x, y])
    }

    /// The bar window's rectangle and the shown layout group's, which docking places (FAM-051).
    fn bar_rect(&self, id: WindowId, layout: usize) -> Option<(Rect, Rect)> {
        let window = self.ui.window(id)?;
        let rect = window.rect();
        let shown = self
            .node(BAR, &format!("group_layout_{layout}"))
            .and_then(|node| window.tree.node(node))
            .map(|node| node.rect)
            .filter(|&[l, t, r, b]| r > l && b > t)
            .unwrap_or(rect);
        Some((rect, shown))
    }

    /// FAM-051 (Q-2246): docked, the bars touch, above and below with their left edges level and left and right with
    /// their top edges level.
    pub(super) fn follow_bar(&mut self, dock: Option<Dock>, layout: usize) {
        let Some(dock) = dock else { return };
        let Some(id) = self.id(BAR).filter(|_| self.visible(BAR)) else {
            return;
        };
        if self.ui.dragged_window() == Some(id) {
            return;
        }
        let Some([l, t, r, b]) = self.hotkey_rect() else {
            return;
        };
        let Some(([x, y, _, _], [bl, bt, br, bb])) = self.bar_rect(id, layout) else {
            return;
        };
        let [px, py] = match dock {
            Dock::Above => [l, t.saturating_sub(bb.saturating_sub(bt))],
            Dock::Below => [l, b],
            Dock::Left => [l.saturating_sub(br.saturating_sub(bl)), t],
            Dock::Right => [r, t],
        };
        let point = [
            x.saturating_add(px.saturating_sub(bl)),
            y.saturating_add(py.saturating_sub(bt)),
        ];
        if point != [x, y] {
            self.ui.move_to(id, point);
        }
    }

    pub(super) fn bar_slot_at(&self, limit: usize, layout: usize, point: CursorPosition) -> Option<usize> {
        let window = self.ui.window(self.id(BAR)?)?;
        (0..limit).find(|index| {
            self.node(BAR, &format!("group_layout_{layout}/area_slot_{index}"))
                .filter(|id| window.tree.is_visible(*id))
                .and_then(|id| window.tree.node(id))
                .is_some_and(|node| core::hit(node.rect, point))
        })
    }

    pub(super) fn skill_page(
        &mut self,
        data: &Data<'_>,
        pet: &Companion,
        page: &mut usize,
        hover: Option<u32>,
    ) {
        let rows = known_skills(data, pet);
        let limit = data.integer("fam.skills.per_page", 10) as usize;
        let last = rows.len().saturating_sub(1) / limit;
        *page = (*page).min(last);
        for (path, disabled) in [("btn_prev", *page == 0), ("btn_next", *page == last)] {
            if let Some(node) = self.node(SKILLS, path)
                && let Some(node) = self
                    .id(SKILLS)
                    .and_then(|id| self.ui.window_mut(id))
                    .and_then(|window| window.tree.node_mut(node))
            {
                node.disabled = disabled;
            }
        }
        let row = rows
            .iter()
            .skip(*page * limit)
            .take(limit)
            .find_map(|(id, row)| (Some(*id) == hover).then_some(*row));
        let text = |column| {
            row.and_then(|row| name(row, column))
                .and_then(|id| data.text(id, &[]))
                .unwrap_or_default()
        };
        let localized = |id: &str, value: Option<u32>| {
            if row.is_none() {
                return String::new();
            }
            let arg = value.map(|value| [("value", Value::UInt(u64::from(value)))]);
            localize(data, id, arg.as_ref().map_or(&[], |args| &args[..])).unwrap_or_default()
        };
        let mp = row.and_then(|row| number(row, "mp_cost")).unwrap_or_default();
        let item = row
            .and_then(|row| number(row, "item"))
            .and_then(|item| data.item(item));
        let item_name = item.and_then(|item| match item.get("name") {
            Some(cs_world::items::ItemValue::Text(id)) => data.text(id, &[]),
            _ => None,
        });
        let auto = if row.is_some_and(|row| row.get("familiar_auto") == Some(Column::Bool(true))) {
            "fam.skills.auto"
        } else {
            "fam.skills.no_auto"
        };
        self.text(SKILLS, "txt_name", text("name"));
        self.text(SKILLS, "txt_info", text("description"));
        self.text(
            SKILLS,
            "txt_mp",
            if mp == 0 {
                localized("skills.tooltip.no_mp", None)
            } else {
                localized("skills.tooltip.mp", Some(mp))
            },
        );
        self.text(
            SKILLS,
            "txt_level",
            localized(
                "skills.tooltip.level",
                row.and_then(|row| number(row, "required")),
            ),
        );
        self.text(
            SKILLS,
            "txt_auto",
            localized(data.profile.str(auto).unwrap_or(auto), None),
        );
        self.hidden(SKILLS, "txt_item", item_name.is_none());
        self.text(SKILLS, "txt_item", item_name.unwrap_or_default());
    }

    pub(super) fn status_at(
        &self,
        data: &Data<'_>,
        pet: &Companion,
        point: CursorPosition,
    ) -> Option<EntityStatus> {
        status_at(self.ui, self.bindings, data, pet, point)
    }
}

pub(crate) fn status_tooltip(
    ui: &WindowManager,
    bindings: &Windows,
    data: &Data<'_>,
    model: &Familiars,
    point: CursorPosition,
) -> Option<String> {
    let id = bindings.id(ui, VITALS)?;
    if core::window_at(ui, point, |_| true) != Some(id) {
        return None;
    }
    let status = status_at(ui, bindings, data, model.own()?, point)?;
    let skill = data
        .tables
        .get("skills")
        .and_then(|table| table.get(status.skill?));
    let status_row = data
        .tables
        .get("statuses")
        .and_then(|table| table.get(u32::from(status.status)));
    let id = if status.skill.is_some() {
        skill.and_then(|row| name(row, "name"))
    } else {
        status_row.and_then(|row| name(row, "name"))
    }?;
    data.text(id, &[])
}

fn status_at(
    ui: &WindowManager,
    bindings: &Windows,
    data: &Data<'_>,
    pet: &Companion,
    point: CursorPosition,
) -> Option<EntityStatus> {
    let window = ui.window(bindings.id(ui, VITALS)?)?;
    let area = window.tree.node(bindings.control(VITALS, "area_statuses")?)?;
    core::hit(area.rect, point).then_some(())?;
    status_cells(data, &window.tree, area.rect, pet)
        .find_map(|(status, _, rect)| core::hit(rect, point).then_some(status))
}

fn ratio([cur, max]: [u32; 2]) -> Option<i32> {
    (max != 0).then(|| (u64::from(cur) * 100 / u64::from(max)).min(100) as i32)
}

fn vital(data: &Data<'_>, [cur, max]: [u32; 2]) -> String {
    Formatter::new(data.language).format(
        data.profile.str("fam.vitals.value").unwrap_or("{cur}/{max}"),
        |arg| match arg {
            "cur" => Some(Value::UInt(u64::from(cur))),
            "max" => Some(Value::UInt(u64::from(max))),
            _ => None,
        },
    )
}

pub(crate) fn percent(profile: &Profile, language: &str, key: &str, value: u16) -> String {
    let template = profile
        .str(key)
        .or_else(|| profile.str("fam.percent_format"))
        .unwrap_or("{value:.2}");
    let mut normalized = String::with_capacity(template.len());
    let mut tail = template;
    while let Some((literal, rest)) = tail.split_once('{') {
        normalized.push_str(literal);
        normalized.push('{');
        if let Some(escaped) = rest.strip_prefix('{') {
            normalized.push('{');
            tail = escaped;
        } else if let Some((slot, trailing)) = rest.split_once('}') {
            if let Some((arg, digits)) = slot.split_once(":.")
                && !digits.is_empty()
                && digits.bytes().all(|byte| byte.is_ascii_digit())
            {
                normalized.push_str(arg);
                normalized.push_str(":float:");
                normalized.push_str(digits);
            } else {
                normalized.push_str(slot);
            }
            normalized.push('}');
            tail = trailing;
        } else {
            tail = rest;
            break;
        }
    }
    normalized.push_str(tail);
    Formatter::new(language)
        .with_default_float_precision(2)
        .format(&normalized, |arg| match arg {
            "value" => Some(Value::Float(f64::from(value) / 100.0)),
            "cur" => Some(Value::UInt(u64::from(value / 100))),
            "max" => Some(Value::UInt(100)),
            _ => None,
        })
}

pub(super) fn list<'a>(profile: &'a Profile, key: &str) -> impl Iterator<Item = &'a str> {
    paths(profile.get(key), None)
}

pub(super) fn localize(data: &Data<'_>, id: &str, args: &[(&str, Value<'_>)]) -> Option<String> {
    super::localized(
        crate::hud::Text {
            profile: data.profile,
            catalog: data.catalog,
            language: data.language,
        },
        id,
        args,
    )
}

pub(super) fn stance_text(data: &Data<'_>, stance: Stance) -> String {
    let key = stance_name(stance);
    let id = format!("fam.stance_names.{key}");
    localize(
        data,
        data.profile
            .get("fam.stance_names")
            .and_then(|value| field(value, key))
            .and_then(string)
            .unwrap_or(&id),
        &[],
    )
    .unwrap_or_default()
}

pub(super) fn parse_command(arg: &str) -> Option<(CompanionCommand, Option<Stance>)> {
    Some(match arg {
        "attack" => (CompanionCommand::Attack, None),
        "stop" => (CompanionCommand::Stop, None),
        "dismiss" => (CompanionCommand::Dismiss, None),
        arg => (
            CompanionCommand::Stance,
            Some(parse_stance(arg.strip_prefix("stance:")?)?),
        ),
    })
}

pub(super) fn commands(data: &Data<'_>, pet: &Companion) -> Vec<(String, CompanionCommand, Option<Stance>)> {
    if let Some(rows) = data.profile.list("fam.commands.list") {
        return rows
            .iter()
            .filter_map(|row| {
                let name = field(row, "command").and_then(string)?;
                let (command, stance) = if name == "stance" {
                    (
                        CompanionCommand::Stance,
                        Some(parse_stance(field(row, "stance").and_then(string)?)?),
                    )
                } else {
                    parse_command(name)?
                };
                let id = field(row, "label").and_then(string)?;
                Some((localize(data, id, &[]).unwrap_or_default(), command, stance))
            })
            .collect();
    }
    pet.stances
        .iter()
        .map(|&stance| (stance_text(data, stance), CompanionCommand::Stance, Some(stance)))
        .chain(std::iter::once((
            localize(data, "fam.commands.dismiss", &[]).unwrap_or_default(),
            CompanionCommand::Dismiss,
            None,
        )))
        .take(16)
        .collect()
}

pub(super) fn cells(core: &Core, data: &Data<'_>, bindings: &Windows, window: WindowId) -> Vec<Cell> {
    core.copy
        .areas(data)
        .iter()
        .filter_map(|area| {
            let (prefix, count) = match area.kind {
                AreaKind::Bag => ("area_bag_", true),
                AreaKind::Companion => ("area_place_", false),
                _ => return None,
            };
            Some((0..area.size).map_while(move |index| {
                Some(Cell {
                    window,
                    node: bindings.control_as(ITEMS, &format!("{prefix}{index}"), BindingKind::Area)?,
                    count: count
                        .then(|| bindings.control_as(ITEMS, &format!("txt_count_{index}"), BindingKind::Text))
                        .flatten(),
                    role: cs_profile::engine::items_ui::CellRole::Copy,
                    source: Source::Place((area.id, index)),
                })
            }))
        })
        .flatten()
        .collect()
}

pub(super) fn name<'a>(row: RowRef<'a>, column: &str) -> Option<&'a str> {
    match row.get(column)? {
        Column::Text(value)
        | Column::Str(value)
        | Column::Asset(value)
        | Column::Enum { name: value, .. } => Some(value),
        _ => None,
    }
}

pub(super) fn number(row: RowRef<'_>, column: &str) -> Option<u32> {
    match row.get(column)? {
        Column::UInt(value) => u32::try_from(value).ok(),
        _ => None,
    }
}

pub(crate) fn skill_count(core: &Core, data: &Data<'_>, item: u32) -> u64 {
    let areas = core.copy.areas(data);
    areas
        .iter()
        .filter(|area| matches!(area.kind, AreaKind::Bag | AreaKind::Companion))
        .flat_map(|area| core.copy.slots.range((area.id, 0)..(area.id, area.size)))
        .filter(|(_, inst)| inst.item == item)
        .map(|(_, inst)| u64::from(inst.count))
        .sum()
}

pub(super) fn known_skills<'a>(data: &'a Data<'_>, pet: &Companion) -> Vec<(u32, RowRef<'a>)> {
    let Some(table) = data.tables.get("skills") else {
        return Vec::new();
    };
    let mut rows: Vec<_> = table
        .rows()
        .filter_map(|row| {
            let KeyRef::U32(id) = row.key() else { return None };
            let kinds = match row.get("familiar_kinds") {
                Some(Column::List(kinds)) => kinds,
                _ => return None,
            };
            (name(row, "caster") == Some("familiar")
                && (kinds.is_empty() || kinds.contains(&Column::UInt(u64::from(pet.kind)))))
            .then_some((id, row))
        })
        .collect();
    rows.sort_by_key(|(id, row)| (number(*row, "order").unwrap_or_default(), *id));
    rows
}

pub(super) fn status_cells<'a>(
    data: &'a Data<'_>,
    tree: &UiTree,
    area: cs_formats::layout::Rect,
    pet: &'a Companion,
) -> impl Iterator<Item = (EntityStatus, &'a str, cs_formats::layout::Rect)> + 'a {
    let [l, t, r, b] = area;
    let size = (f64::from(data.integer("fam.vitals.status_size", 16)) * tree.scale().factor()).round() as i32;
    pet.statuses
        .iter()
        .copied()
        .enumerate()
        .map_while(move |(index, status)| {
            let x = l.saturating_add(size.saturating_mul(index as i32));
            let right = x.saturating_add(size);
            (size > 0 && right <= r && t < b).then_some((status, [x, t, right, t.saturating_add(size)]))
        })
        .filter_map(move |(status, rect)| {
            let row = data
                .tables
                .get("statuses")
                .and_then(|table| table.get(u32::from(status.status)));
            let skill = data
                .tables
                .get("skills")
                .and_then(|table| table.get(status.skill?));
            let asset = row
                .and_then(|row| name(row, "icon"))
                .or_else(|| skill.and_then(|row| name(row, "icon")))?;
            Some((status, asset, rect))
        })
}

/// FAM-032: the item worn in `familiars.slot` whose serial is the summoned familiar's, if any.
fn worn_familiar_item<'a>(core: &'a Core, data: &Data<'_>, pet: &Companion) -> Option<&'a ItemInst> {
    let worn = core
        .copy
        .areas(data)
        .into_iter()
        .find(|area| area.kind == AreaKind::Worn)?;
    let slot = u16::try_from(data.profile.int("familiars.slot")?).ok()?;
    core.copy
        .slots
        .get(&(worn.id, slot))
        .filter(|item| Some(item.serial) == pet.serial)
}

/// FAM-032 and FAM-033: draws the worn familiar item's icon in `image`'s rect; without a match nothing is drawn.
fn draw_familiar_item(
    core: &Core,
    data: &Data<'_>,
    pet: &Companion,
    (tree, image): (&UiTree, Option<NodeId>),
    window: &str,
    draw: &mut UiDrawList,
) {
    if let Some(item) = worn_familiar_item(core, data, pet)
        && let Some(rect) = image.and_then(|node| tree.node(node)).map(|node| node.rect)
    {
        data.draw_icon(draw, item, window, rect.map(|n| n as f32), false);
    }
}

/// FAM-032A (Q-2416): the area of the familiar page `window` named by `fam.model_area`, in which the own familiar's
/// model stands: none while the page names none or its area is hidden, and none without a matching worn familiar item
/// (FAM-032), which leaves the area empty.
pub(crate) fn model_area(
    core: &Core,
    data: &Data<'_>,
    pet: &Companion,
    (tree, bindings): (&UiTree, &Windows),
    window: &str,
) -> Option<NodeId> {
    let path = cs_profile::engine::familiar_profile::model_area(data.profile, window)?;
    worn_familiar_item(core, data, pet)?;
    bindings
        .control(window, path)
        .filter(|&area| tree.is_visible(area))
}

/// FAM-032A (Q-2416): the model's picture over `area`, drawn at the area's place in the page's drawing order (IWN-023).
fn model_quad(tree: &UiTree, area: NodeId) -> Option<(NodeId, UiQuad)> {
    let rect = tree.node(area)?.rect.map(|n| n as f32);
    Some((
        area,
        UiQuad {
            texture: UiTexture::MappedAsset {
                id: crate::items::preview::FAMILIAR_TEXTURE.into(),
                angle: 0.0,
            },
            rect,
            uv: [0.0, 0.0, 1.0, 1.0],
            colour: u32::MAX,
            filter: UiFilter::Point,
        },
    ))
}

/// FAM-032, FAM-033 and FAM-032A: draws a familiar page's controls, skipping `img_familiar` and `later` (the controls
/// the caller draws itself afterwards), with the familiar's model in the page's model area, then the worn familiar
/// item's icon in `img_familiar`.
fn draw_page(
    core: &Core,
    data: &Data<'_>,
    pet: &Companion,
    (tree, bindings): (&UiTree, &Windows),
    (window, later): (&str, &[NodeId]),
    (controls, draw): (&mut cs_ui::controls::Controls, &mut UiDrawList),
) -> Option<Result<(), cs_ui::text::TextError>> {
    let image = bindings.control(window, "img_familiar");
    let model = model_area(core, data, pet, (tree, bindings), window).and_then(|area| model_quad(tree, area));
    let skip: Vec<_> = image.into_iter().chain(later.iter().copied()).collect();
    if let Err(error) =
        crate::items::preview::draw_with_model(controls, tree, (tree.root()?, &skip), model, draw)
    {
        return Some(Err(error));
    }
    draw_familiar_item(core, data, pet, (tree, image), window, draw);
    Some(Ok(()))
}

/// FAM-035, FAM-052 and the vitals' status icons: a skill or status icon over `rect`, through `skills.icon_uv` as
/// every skill slot draws one (SKC-032). The uv is a fraction of the texture (0 to 1), so the quad maps the texture
/// (`MappedAsset`); a plain `Asset` quad would read it as texels.
fn icon(data: &Data<'_>, list: &mut UiDrawList, asset: &str, rect: cs_formats::layout::Rect) {
    crate::skills::hotbar::draw_skill_icon(data.profile, list, asset, rect.map(|n| n as f32), u32::MAX);
}

impl Familiars {
    pub(crate) fn draw(
        &self,
        core: &Core,
        (ui, bindings): (&WindowManager, &Windows),
        (data, now): (&Data<'_>, f64),
        controls: &mut cs_ui::controls::Controls,
        tree: &UiTree,
        draw: &mut UiDrawList,
    ) -> Option<Result<(), cs_ui::text::TextError>> {
        let owns = |name| {
            bindings.id(ui, name).filter(|id| {
                ui.window(*id)
                    .is_some_and(|window| window.tree.root() == tree.root())
            })
        };
        let pet = self.own()?;
        let rect = |name: &str, id: &str| {
            bindings
                .control(name, id)
                .filter(|node| tree.is_visible(*node))
                .and_then(|node| tree.node(node))
                .map(|node| node.rect)
        };
        if owns(BAR).is_some() {
            // FAM-052 (Q-2603): the count texts draw last, over the slots' icons, cooldowns and marks.
            let counts: Vec<_> = (0..2)
                .flat_map(|layout| {
                    (0..self.slots.len()).filter_map(move |index| {
                        bindings.control(BAR, &format!("group_layout_{layout}/txt_count_{index}"))
                    })
                })
                .collect();
            if let Err(error) = controls.draw_control_tree(tree, tree.root()?, &counts, draw) {
                return Some(Err(error));
            }
            let style = crate::skills::cooldown::Style::new(data.profile, now);
            for (index, skill) in self.slots.iter().enumerate() {
                let Some(row) = skill.and_then(|id| crate::items::hotkey::skill_row(data, id)) else {
                    continue;
                };
                let path = format!("group_layout_{}/area_slot_{index}", self.bar_layout);
                let Some(rect) = rect(BAR, &path) else { continue };
                if let Some(asset) = name(row, "icon") {
                    icon(data, draw, asset, rect);
                }
                self.cooldowns.draw(&style, row, rect.map(|n| n as f32), draw);
                let flash = f64::from(data.integer("fam.bar.flash", 20)) * 0.04;
                if self.automatic.contains(&index) && (flash == 0.0 || now.rem_euclid(flash * 2.0) < flash) {
                    let [l, t, r, b] = rect;
                    let mark = (0.25 * (r - l).min(b - t) as f32).max(1.0);
                    draw.quads.push(UiQuad {
                        texture: UiTexture::Solid,
                        rect: [r as f32 - mark, t as f32, r as f32, t as f32 + mark],
                        uv: [0.0; 4],
                        colour: 0xffffffff,
                        filter: UiFilter::Point,
                    });
                }
            }
            return Some(draw_counts(controls, tree, &counts, draw));
        }
        if owns(VITALS).is_some() {
            controls.draw_tree(tree, draw);
            if let Some(area) = rect(VITALS, "area_statuses") {
                for (_, asset, rect) in status_cells(data, tree, area, pet) {
                    icon(data, draw, asset, rect);
                }
            }
            return Some(Ok(()));
        }
        if owns(SKILLS).is_some() {
            controls.draw_tree(tree, draw);
            let limit = data.integer("fam.skills.per_page", 10) as usize;
            for (index, (_, row)) in known_skills(data, pet)
                .into_iter()
                .skip(self.skill_page * limit)
                .take(limit)
                .enumerate()
            {
                let asset = if number(row, "required").unwrap_or_default() > u32::from(pet.level) {
                    data.profile.str("fam.skills.locked_icon")
                } else {
                    name(row, "icon")
                };
                if let (Some(asset), Some(rect)) = (asset, rect(SKILLS, &format!("area_skill_{index}"))) {
                    icon(data, draw, asset, rect);
                }
            }
            return Some(Ok(()));
        }
        let state = Page::State.window();
        if owns(state).is_some() {
            return draw_page(core, data, pet, (tree, bindings), (state, &[]), (controls, draw));
        }
        let window = owns(ITEMS)?;
        let cells = cells(core, data, bindings, window);
        // FAM-033 (Q-2603): the counts draw after the item icons, over them, as in the other item windows.
        let counts: Vec<_> = cells.iter().filter_map(|cell| cell.count).collect();
        // FAM-034 (Q-2604): the feeding question draws last, over the icons, the counts and the staged food.
        let confirm = bindings.control(ITEMS, "group_feed_confirm");
        let later: Vec<_> = counts.iter().copied().chain(confirm).collect();
        // FAM-033 (Q-2244): `img_familiar` shows the worn familiar item, never the layout's placeholder picture.
        match draw_page(
            core,
            data,
            pet,
            (tree, bindings),
            (ITEMS, &later),
            (controls, draw),
        ) {
            Some(Ok(())) => {}
            other => return other,
        }
        for cell in &cells {
            if let (Some((at, serial)), Source::Place(place)) = (self.feed, cell.source)
                && at == place
                && core.copy.slots.get(&at).is_some_and(|item| item.serial == serial)
            {
                continue;
            }
            core.draw_cell(ui, data, cell, draw);
        }
        if let Some((at, serial)) = self.feed
            && let Some(item) = core.copy.slots.get(&at).filter(|item| item.serial == serial)
            && let Some(node) = bindings.control(ITEMS, "area_feed").and_then(|id| tree.node(id))
        {
            data.draw_icon(draw, item, ITEMS, node.rect.map(|n| n as f32), false);
        }
        if let Err(error) = draw_counts(controls, tree, &counts, draw) {
            return Some(Err(error));
        }
        Some(draw_counts(controls, tree, confirm.as_slice(), draw))
    }
}

/// FAM-033 and FAM-052 (Q-2603): the shown count texts, each with its subtree, drawn after what they label. The items
/// page draws its feeding question the same way, after them (FAM-034, Q-2604).
fn draw_counts(
    controls: &mut cs_ui::controls::Controls,
    tree: &UiTree,
    counts: &[NodeId],
    draw: &mut UiDrawList,
) -> Result<(), cs_ui::text::TextError> {
    for &count in counts.iter().filter(|&&count| tree.is_visible(count)) {
        controls.draw_control_tree(tree, count, &[], draw)?;
    }
    Ok(())
}
