//! Skill references and gestures for the shared item and skill hotkey bar.

mod rules;

use std::collections::BTreeMap;

use cs_formats::{
    layout::{Font, NodeKind},
    strings::format::Value as Format,
    table::{RowRef, Value},
};
use cs_profile::engine::{
    items_ui::WindowBindings,
    skills_ui::{HotkeyPolicy, Options, Settings, SkillString, Window},
};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::Controls,
    draw::{UiDrawList, UiQuad, UiTexture},
    input::CursorPosition,
    tree::UiTree,
    windows::WindowManager,
};

use crate::{
    items::{
        core::{self, Copy, Data},
        hotkey::{self, column_name, integer, skill_row},
    },
    session::messages::{EntityId, ServerMessage, SkillResetCode, state_bits as state},
};

use rules::RuleContext;

#[derive(Debug, Default)]
pub(crate) struct Skills {
    pub rules: RuleContext,
    sources: BTreeMap<NodeId, u32>,
    first_slot: Option<NodeId>,
    drag: Option<Drag>,
    right: Option<(NodeId, u32)>,
}

#[derive(Debug, Clone, Copy)]
struct Drag {
    skill: u32,
    size: [i32; 2],
}

pub(crate) enum Drop {
    None,
    Captured,
    AtCursor(u32),
    FirstEmpty(u32),
}

impl Skills {
    /// Replace the source slots with those from the skill window's latest fill.
    pub(crate) fn set_sources(
        &mut self,
        first_slot: Option<NodeId>,
        sources: impl IntoIterator<Item = (NodeId, u32)>,
    ) {
        self.first_slot = first_slot;
        self.sources = sources.into_iter().collect();
    }

    pub(crate) fn cancel_pointer(&mut self) -> bool {
        self.right = None;
        self.drag.take().is_some()
    }

    pub(crate) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub(crate) fn observe(
        &mut self,
        data: &Data<'_>,
        message: &ServerMessage,
        own: Option<EntityId>,
    ) -> Option<HotkeyPolicy> {
        match message {
            ServerMessage::ClassChanged { id, .. } if Some(*id) == own => {
                Some(Options::from_profile(data.profile).class_change_hotkeys)
            }
            ServerMessage::SkillResetResult {
                query: false,
                code: SkillResetCode::Ok,
                ..
            } => {
                self.rules.pages.clear();
                Some(Options::from_profile(data.profile).reset_hotkeys)
            }
            ServerMessage::ZoneChange { .. } => {
                self.cancel_pointer();
                self.sources.clear();
                None
            }
            _ => None,
        }
    }

    /// `copy` is the local inventory where the caller has one: without it, the rules' `equipment` and
    /// `carried_counts` are empty.
    pub(crate) fn keep(
        &self,
        copy: Option<&Copy>,
        data: &Data<'_>,
        skill: u32,
        policy: HotkeyPolicy,
    ) -> bool {
        match policy {
            HotkeyPolicy::Keep => true,
            HotkeyPolicy::Clear => false,
            HotkeyPolicy::Validate => skill_row(data, skill).is_some_and(|row| {
                !familiar(row)
                    && (flag(row, "hidden") || nonempty(row, "forms") || self.rules.known(copy, data, row))
            }),
        }
    }

    pub(crate) fn pointer(
        &mut self,
        ui: &WindowManager,
        copy: &Copy,
        data: &Data<'_>,
        frame: &UiFrame,
        available: bool,
    ) -> Drop {
        let left = frame.input.left;
        let right = frame.input.right;
        if !available {
            self.cancel_pointer();
            return Drop::None;
        }
        if self.dragging() {
            return if left.release {
                self.drag
                    .take()
                    .filter(|drag| self.placeable(copy, data, drag.skill))
                    .map_or(Drop::Captured, |drag| Drop::AtCursor(drag.skill))
            } else {
                Drop::Captured
            };
        }

        let hovered = frame.input.cursor.and_then(|point| {
            let window = ui.named_window(Window::Skills.name())?;
            if core::window_at(ui, point, |_| true) != Some(window) {
                return None;
            }
            let tree = &ui.window(window)?.tree;
            let first_rect = self.first_slot.and_then(|id| tree.node(id)).map(|node| node.rect);
            self.sources.iter().find_map(|(&node, &skill)| {
                let slot = tree.node(node)?;
                (tree.is_visible(node) && slot.icon_hit_test(point)).then_some((
                    node,
                    skill,
                    first_rect.unwrap_or(slot.rect),
                ))
            })
        });
        if right.release
            && let Some((node, skill)) = self.right.take()
        {
            return if hovered.is_some_and(|(id, shown, _)| id == node && shown == skill)
                && self.placeable(copy, data, skill)
            {
                Drop::FirstEmpty(skill)
            } else {
                Drop::Captured
            };
        }
        if let Some((node, skill, rect)) = hovered
            && (left.press || right.press)
            && self.placeable(copy, data, skill)
        {
            if left.press {
                self.drag = Some(Drag {
                    skill,
                    size: core::rect_size(rect),
                });
            } else {
                self.right = Some((node, skill));
            }
            return Drop::Captured;
        }
        Drop::None
    }

    fn placeable(&self, copy: &Copy, data: &Data<'_>, skill: u32) -> bool {
        skill_row(data, skill).is_some_and(|row| {
            !flag(row, "fixed") && !familiar(row) && self.rules.known(Some(copy), data, row)
        })
    }

    pub(crate) fn draw_hand(
        &self,
        data: &Data<'_>,
        cursor: Option<CursorPosition>,
        controls: &mut Controls,
        list: &mut UiDrawList,
    ) -> Result<(), cs_ui::text::TextError> {
        let Some((drag, cursor)) = self.drag.zip(cursor) else {
            return Ok(());
        };
        let Some(row) = skill_row(data, drag.skill) else {
            return Ok(());
        };
        let [x, y] = [cursor.x as f32, cursor.y as f32];
        let [w, h] = drag.size.map(|size| size as f32 / 2.0);
        if let Some(id) = icon(row) {
            draw_skill_icon(data.profile, list, id, [x - w, y - h, x + w, y + h], u32::MAX);
        }
        let name = localized(data, row, "name").unwrap_or_default();
        let description = localized(data, row, "description").unwrap_or_default();
        if let Some(text) = data.text(
            SkillString::TooltipDrag.id(),
            &[
                ("name", Format::Text(&name)),
                ("description", Format::Text(&description)),
            ],
        ) {
            controls.draw_overlay_text(
                list,
                &Font {
                    role: "ui".into(),
                    size: 12.0,
                    bold: false,
                    italic: false,
                },
                1.0,
                &text,
                (
                    cs_ui::text::TextDraw {
                        origin: [x + w + 4.0, y + h + 4.0],
                        colour: Settings::from_profile(data.profile).drag_colour,
                        ..Default::default()
                    },
                    None,
                ),
            )?;
        }
        Ok(())
    }

    /// SKC-045: the light check (grey icons): SKC-040's `state`, `form`, `zone`, `mp`, `hp`, `weapon` and
    /// `item` checks, without messages. Skill slots run it as they draw; item slots naming a skill run it
    /// at each re-check (IWN-092) with `item_cast`, which skips `item` and `known` as the item use's
    /// trigger does (SKC-040, Q-1568). `known` is never among the light checks, so an item slot naming a
    /// skill the player does not know stays lit.
    pub(crate) fn light_check(
        &self,
        copy: &Copy,
        data: &Data<'_>,
        skill: u32,
        zone: u16,
        item_cast: bool,
    ) -> bool {
        let Some(row) = skill_row(data, skill) else {
            return false;
        };
        let (mp, hp, item, count) = self.rules.cost(copy, data, row);
        let form = data.player.form;
        let form_ok = if nonempty(row, "forms") {
            super::listed_forms_allow(
                contains(row, "forms", form),
                form,
                row.get("no_form") == Some(Value::Bool(true)),
            )
        } else {
            let mode = data
                .tables
                .get("forms")
                .and_then(|table| table.row(table.find(form)?))
                .and_then(|row| column_name(row.get("skill_mode")));
            form == 0 || (row.get("no_form") != Some(Value::Bool(true)) && mode != Some("listed"))
        };
        let stunned =
            self.rules.state & state::STUNNED != 0 || self.rules.has_status_state(data.tables, "stunned");
        let silenced =
            self.rules.state & state::SILENCED != 0 || self.rules.has_status_state(data.tables, "silenced");
        let disarmed = (nonempty(row, "weapon") || row.get("weapon_any") == Some(Value::Bool(true)))
            && self.rules.has_status_state(data.tables, "disarmed");
        !stunned
            && (!silenced || flag(row, "usable_silenced"))
            && !disarmed
            && (!nonempty(row, "zones") || contains(row, "zones", zone.into()))
            && form_ok
            && self.rules.mp >= mp
            && (hp == 0 || data.player.hp > hp)
            && hotkey::weapon_matches(copy, data, row)
            && (item_cast
                || item.is_none_or(|item| carried_count(copy, data, item) >= count.into())
                    && integer(row.get("require_item"))
                        .is_none_or(|item| carried_count(copy, data, item) > 0))
    }
}

pub(crate) fn icon(row: RowRef<'_>) -> Option<&str> {
    match row.get("icon") {
        Some(Value::Asset(id)) => Some(id),
        _ => None,
    }
}

pub(crate) fn localized(data: &Data<'_>, row: RowRef<'_>, column: &str) -> Option<String> {
    match row.get(column) {
        Some(Value::Text(id)) => data.text(id, &[]),
        _ => None,
    }
}

fn flag(row: RowRef<'_>, name: &str) -> bool {
    matches!(row.get("flags"), Some(Value::Flags(flags)) if flags.contains(name))
}

fn familiar(row: RowRef<'_>) -> bool {
    column_name(row.get("caster")) == Some("familiar")
}

fn nonempty(row: RowRef<'_>, column: &str) -> bool {
    matches!(row.get(column), Some(Value::List(values)) if !values.is_empty())
}

fn contains(row: RowRef<'_>, column: &str, id: u32) -> bool {
    match row.get(column) {
        Some(Value::List(values)) => values.into_iter().any(|value| integer(Some(value)) == Some(id)),
        _ => false,
    }
}

/// ISV-034's count of item `id` over the carried places, the places the rules' `carried_counts` counts.
pub(crate) fn carried_count(copy: &Copy, data: &Data<'_>, id: u32) -> u64 {
    super::window::rules::carried(data, copy)
        .filter(|item| item.item == id)
        .map(|item| u64::from(item.count))
        .sum()
}

pub(crate) fn draw_texture(list: &mut UiDrawList, id: &str, rect: [f32; 4], colour: u32) {
    draw_mapped(list, id, rect, colour, [0.0, 0.0, 1.0, 1.0]);
}

pub(crate) fn draw_skill_icon(
    profile: &cs_profile::Profile,
    list: &mut UiDrawList,
    id: &str,
    rect: [f32; 4],
    colour: u32,
) {
    draw_mapped(
        list,
        id,
        rect,
        colour,
        cs_profile::engine::skills_ui::icon_uv(profile),
    );
}

fn draw_mapped(list: &mut UiDrawList, id: &str, rect: [f32; 4], colour: u32, uv: [f32; 4]) {
    list.quads.push(UiQuad {
        texture: UiTexture::MappedAsset {
            id: id.into(),
            angle: 0.0,
        },
        rect,
        uv,
        colour,
        filter: cs_ui::draw::UiFilter::Point,
    });
}

pub(crate) fn draw_mouse(data: &Data<'_>, list: &mut UiDrawList, rect: [f32; 4], elapsed: f64) {
    let options = Options::from_profile(data.profile);
    let settings = Settings::from_profile(data.profile);
    let frame = if settings.mouse_frame_time > 0.0 {
        (elapsed.max(0.0) / f64::from(settings.mouse_frame_time)) as usize
    } else {
        0
    };
    if let Some(index) = frame.checked_rem(options.mouse_frames.len())
        && let Some(id) = options.mouse_frames.get(index)
    {
        let alpha = (settings.mouse_alpha * 255.0).round() as u32;
        draw_texture(list, id, rect, (alpha << 24) | 0x00ff_ffff);
    }
}

pub(crate) fn bindings(profile: &cs_profile::Profile) -> WindowBindings {
    let mut bindings = Window::Hotkeys.bindings(profile);
    if let Some(previous) =
        cs_profile::engine::items_ui::window_bindings(profile).remove(Window::Hotkeys.name())
    {
        for (id, control) in previous.ids {
            bindings.ids.entry(id).or_insert(control);
        }
        if !matches!(
            profile.origin("hotkeys.window.search"),
            Some(cs_profile::Origin::File(_))
        ) {
            bindings.search = previous.search.or(bindings.search);
        }
    }
    bindings
}

pub(crate) fn group(tree: &UiTree, bindings: &WindowBindings, name: &str) -> Option<NodeId> {
    lookup(tree, bindings, None, name, |kind| {
        matches!(kind, NodeKind::Window { .. })
    })
}

pub(crate) fn lookup(
    tree: &UiTree,
    bindings: &WindowBindings,
    group: Option<NodeId>,
    name: &str,
    kind: impl Fn(&NodeKind) -> bool,
) -> Option<NodeId> {
    use crate::hud::windows::child_path;

    let root = tree.root()?;
    let qualified = group
        .and_then(|id| tree.node(id))
        .map(|node| format!("{}/{name}", node.control_id));
    let canonical = qualified
        .as_deref()
        .filter(|id| bindings.has_id(id))
        .unwrap_or(name);
    let id = bindings.id(canonical);
    if id.is_empty() || bindings.search.as_ref().is_some_and(Vec::is_empty) {
        return None;
    }
    if id.contains('/') || canonical.contains('/') {
        return child_path(tree, root, id, kind);
    }
    if let Some(group) = group {
        return child_path(tree, group, id, kind);
    }
    let Some(selectors) = &bindings.search else {
        return child_path(tree, root, id, kind);
    };
    let mut discovered = vec![root];
    for selector in selectors {
        let parent = if selector.is_empty() || selector.eq_ignore_ascii_case("root") {
            Some(root)
        } else {
            let path = bindings.id(selector);
            let group_kind = |kind: &NodeKind| matches!(kind, NodeKind::Window { .. });
            let node = if path.contains('/') {
                child_path(tree, root, path, group_kind)
            } else {
                discovered
                    .iter()
                    .find_map(|&parent| child_path(tree, parent, path, group_kind))
            };
            discovered.extend(node);
            node
        };
        if let Some(control) = parent.and_then(|parent| child_path(tree, parent, id, &kind)) {
            return Some(control);
        }
    }
    None
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Navigation {
    Layout,
    Prev,
    Next,
}

pub(crate) fn navigation(tree: &UiTree, data: &Data<'_>, layout: u8, frame: &UiFrame) -> Option<Navigation> {
    let row = data.rows.hotkey_layouts.get(usize::from(layout));
    let bindings = bindings(data.profile);
    let group = match row.and_then(|row| row.group.as_deref()) {
        Some(name) => Some(group(tree, &bindings, name)?),
        None => None,
    };
    let options = Options::from_profile(data.profile);
    [
        (options.layout_button, Navigation::Layout),
        (options.page_up, Navigation::Prev),
        (options.page_down, Navigation::Next),
    ]
    .into_iter()
    .find_map(|(name, action)| {
        let node = lookup(tree, &bindings, group, name.as_deref()?, |kind| {
            matches!(kind, NodeKind::Button { .. })
        })?;
        let event = match action {
            Navigation::Layout => UiEvent::Click { node },
            Navigation::Prev | Navigation::Next => UiEvent::Down { node },
        };
        (tree.is_visible(node) && frame.events.contains(&event)).then_some(action)
    })
}
