//! World-list controls, notices and world connection selection (GST-050 to GST-063).

use std::collections::BTreeSet;

use cs_formats::{
    layout::{NodeKind, Rect},
    strings::format::Value,
};
use cs_profile::{Profile, ProfileValue};
use cs_ui::{NodeId, UiEvent, UiFrame, input::NamedKey, tree::ButtonVisual, windows::WindowId};

use crate::front::{
    FrontCommand, FrontRuntime, ScreenAction,
    actions::{Direction, ListEdge},
    messages::{ClientMessage, Population, SessionRole, WorldRuler, WorldStatus, WorldSummary},
};

#[derive(Default)]
pub(in crate::front) struct WorldList {
    worlds: Vec<WorldSummary>,
    groups: Vec<Group>,
    rulers: Vec<WorldRuler>,
    notices: Vec<(String, String)>,
    notice_open: bool,
    ready: bool,
    group: usize,
    open: bool,
    selected: Option<u16>,
    entries: Vec<(u16, WindowId)>,
    failed: BTreeSet<u16>,
    wheel: f32,
}

struct Group {
    name: String,
    worlds: Vec<u16>,
}

impl WorldList {
    pub(in crate::front) fn reset(&mut self) {
        *self = Self {
            failed: std::mem::take(&mut self.failed),
            ..Self::default()
        };
    }

    pub(in crate::front) fn worlds(&self) -> &[WorldSummary] {
        &self.worlds
    }

    pub(in crate::front) fn drop_entries(&mut self, windows: &mut cs_ui::windows::WindowManager) {
        for (_, id) in self.entries.drain(..) {
            windows.drop_window(id);
        }
    }
}

fn pair(profile: &Profile, key: &str, default: [i32; 2]) -> [i32; 2] {
    match profile.list(key) {
        Some([ProfileValue::Int(x), ProfileValue::Int(y)]) => [*x as i32, *y as i32],
        _ => default,
    }
}

fn size([left, top, right, bottom]: Rect) -> [i32; 2] {
    [right.saturating_sub(left), bottom.saturating_sub(top)]
}

impl FrontRuntime {
    fn group_slots(&mut self) -> usize {
        let max = self
            .content
            .profile
            .int("front.world_list.max_groups")
            .unwrap_or(20) as usize;
        let Some(window) = self.ui.windows.named_window("login") else {
            return max;
        };
        // An inert window still accepts GST-196 actions.
        if self
            .ui
            .windows
            .window(window)
            .is_none_or(|window| window.tree.root().is_none())
        {
            return max;
        }
        (1..=max)
            .take_while(|n| self.control(window, &format!("group_name.{n}")).is_some())
            .count()
    }

    pub(in crate::front) fn place_world_panels(&mut self, window: WindowId) {
        let [width, height] = self
            .ui
            .windows
            .viewport()
            .map(|pixels| i32::try_from(pixels).unwrap_or(i32::MAX));
        let scale = self.ui.windows.scale();
        let [intro_x, intro_y] =
            pair(&self.content.profile, "front.introduction.offset", [-25, 30]).map(|n| scale.pixels(n));
        let list_offset = scale.pixels(
            self.content
                .profile
                .int("front.world_list.offset_x")
                .unwrap_or(20) as i32,
        );
        let list = self.control(window, "world_list");
        let intro = self.control(window, "introduction");
        let notices = (1..=3)
            .filter_map(|i| self.control(window, &format!("notice.{i}")))
            .collect::<Vec<_>>();
        let Some(tree) = self.ui.windows.window_mut(window).map(|window| &mut window.tree) else {
            return;
        };
        let dimensions =
            |id: Option<NodeId>| id.and_then(|id| tree.node(id)).map_or([0; 2], |n| size(n.rect));
        let [list_w, list_h] = dimensions(list);
        let [intro_w, _] = dimensions(intro);
        let x = (width / 2 - intro_w.saturating_add(list_w) / 2).saturating_add(list_offset);
        let y = (height - list_h) / 2;
        if let Some(list) = list {
            translate_to(tree, list, [x, y]);
        }
        if let Some(intro) = intro {
            translate_to(
                tree,
                intro,
                [
                    x.saturating_add(intro_w / 2).saturating_add(intro_x),
                    y.saturating_add(intro_y),
                ],
            );
        }
        for notice in notices {
            if let Some(node) = tree.node(notice) {
                let [w, h] = size(node.rect);
                translate_to(tree, notice, [(width - w) / 2, (height - h) / 2]);
            }
        }
    }

    pub(in crate::front) fn set_notices(&mut self, motd: Option<&str>) {
        let literal = self.port.notices();
        self.world_list.notices = if !literal.is_empty() {
            literal.iter().take(3).cloned().collect()
        } else if let Some(id) = motd {
            let text = self.content.strings.resolve(&self.options.language, id);
            let separator = self.content.profile.str("front.notice.separator").unwrap_or("#");
            let mut fields = text.text.split(separator);
            std::iter::from_fn(|| Some((fields.next()?.to_owned(), fields.next()?.to_owned())))
                .take(3)
                .collect()
        } else {
            Vec::new()
        };
        for (title, _) in &mut self.world_list.notices {
            title.retain(|ch| !matches!(ch, '\r' | '\n'));
        }
    }

    pub(in crate::front) fn install_world_list(
        &mut self,
        mut worlds: Vec<WorldSummary>,
        rulers: Vec<WorldRuler>,
    ) {
        worlds.truncate(64);
        let cap = self.group_slots();
        let separator = self
            .content
            .profile
            .str("front.world_list.separator")
            .unwrap_or_default();
        let mut groups: Vec<Group> = Vec::new();
        for world in &mut worlds {
            let (group, name) = if separator.is_empty() {
                (world.name.as_str(), world.name.as_str())
            } else {
                world
                    .name
                    .split_once(separator)
                    .unwrap_or((&world.name, &world.name))
            };
            if let Some(group) = groups.iter_mut().find(|row| row.name == group) {
                group.worlds.push(world.id);
            } else if groups.len() < cap {
                groups.push(Group {
                    name: group.to_owned(),
                    worlds: vec![world.id],
                });
            }
            world.name = name.to_owned();
        }
        self.world_list.drop_entries(&mut self.ui.windows);
        self.world_list.open = false;
        self.world_list.selected = None;
        self.world_list.worlds = worlds;
        self.world_list.rulers = rulers;
        self.world_list.group = usize::from(self.last_world_group).min(groups.len().saturating_sub(1));
        self.world_list.groups = groups;
        self.world_list.ready = true;
        self.world_list.notice_open = !self.world_list.notices.is_empty();
        if let Some(window) = self.ui.windows.named_window("login") {
            for n in 1..=cap {
                let text = self
                    .world_list
                    .groups
                    .get(n - 1)
                    .map_or_else(String::new, |group| group.name.clone());
                self.set_role_text(window, &format!("group_name.{n}"), text);
            }
            let k = self.world_list.notices.len();
            for (i, (title, body)) in self.world_list.notices.clone().into_iter().enumerate() {
                self.set_role_text(window, &format!("notice_title.{k}.{}", i + 1), title);
                self.set_role_text(window, &format!("notice_body.{k}.{}", i + 1), body);
            }
        }
        self.refresh_world_panels();
        self.refresh_world_selection();
    }

    pub(in crate::front) fn refresh_world_panels(&mut self) {
        if let Some(window) = self.ui.windows.named_window("login") {
            let show = self.world_list.ready && !self.world_list.notice_open;
            self.hide_role(window, "world_list", !show);
            self.hide_role(window, "introduction", !show);
            for k in 1..=3 {
                self.hide_role(
                    window,
                    &format!("notice.{k}"),
                    !self.world_list.notice_open || k != self.world_list.notices.len(),
                );
            }
        }
    }

    pub(in crate::front) fn close_notice(&mut self) -> bool {
        if !self.world_list.notice_open {
            return false;
        }
        self.world_list.notice_open = false;
        self.refresh_world_panels();
        true
    }

    fn selected_group_worlds(&self) -> &[u16] {
        self.world_list
            .groups
            .get(self.world_list.group)
            .map_or(&[], |group| &group.worlds)
    }

    fn refresh_world_selection(&mut self) {
        let Some(window) = self.ui.windows.named_window("login") else {
            return;
        };
        let profile = &self.content.profile;
        let selected_colour = profile
            .int("front.world_list.selected_colour")
            .unwrap_or(0xff00_ff00) as u32;
        let colour = profile.int("front.world_list.colour").unwrap_or(0xffff_ffff) as u32;
        for n in 1..=self.group_slots() {
            let selected = n - 1 == self.world_list.group && self.world_list.groups.get(n - 1).is_some();
            self.colour_role(
                window,
                &format!("group_name.{n}"),
                if selected { selected_colour } else { colour },
            );
            for side in ["left", "right"] {
                if let Some(node) = self.optional_world_control(window, &format!("group_mark_{side}.{n}")) {
                    node.hidden = !selected;
                }
            }
        }
        for (world, entry) in self.world_list.entries.clone() {
            self.colour_role(
                entry,
                "name",
                if Some(world) == self.world_list.selected {
                    selected_colour
                } else {
                    colour
                },
            );
        }
        self.refresh_introduction(window);
        self.update_world_connect();
    }

    fn colour_role(&mut self, window: WindowId, role: &str, colour: u32) {
        if let Some(node) = self.role_node_mut(window, role)
            && let NodeKind::Text(text) = &mut node.kind
        {
            text.colour = colour;
        }
    }

    fn refresh_introduction(&mut self, window: WindowId) {
        let world = self
            .world_list
            .selected
            .or_else(|| self.selected_group_worlds().first().copied());
        let nations = self.content.profile.front_data().creation.nation_ids();
        let default = self
            .content
            .profile
            .str("front.introduction.default")
            .unwrap_or("front.introduction.default");
        let default = self.content.format(&self.options.language, default, &[]);
        for nation in nations {
            let mut label = self.nation_string(nation, "king_label");
            let ruler = self
                .world_list
                .rulers
                .iter()
                .find(|row| Some(row.world) == world && u32::from(row.nation) == nation);
            let introduction = ruler
                .filter(|row| !row.introduction.is_empty())
                .map_or_else(|| default.clone(), |row| row.introduction.clone());
            if let Some(ruler) = ruler.filter(|row| !row.name.is_empty()) {
                if !label.is_empty() && !label.ends_with(char::is_whitespace) {
                    label.push(' ');
                }
                label.push_str(&ruler.name);
            }
            self.set_role_text(window, &format!("king.{nation}"), label);
            self.set_role_text(window, &format!("intro_text.{nation}"), introduction);
        }
    }

    pub(in crate::front) fn update_world_connect(&mut self) {
        let enabled = self.world_list.open && self.login.world_target.is_none();
        if let Some(window) = self.ui.windows.named_window("login")
            && let Some(node) = self.role_node_mut(window, "connect")
        {
            node.button_visual = if enabled {
                ButtonVisual::Normal
            } else {
                ButtonVisual::Disabled
            };
        }
    }

    fn open_world_group(&mut self, open: bool, select_first: bool) {
        self.world_list.drop_entries(&mut self.ui.windows);
        self.world_list.open = open && !self.selected_group_worlds().is_empty();
        self.world_list.selected = None;
        if self.world_list.open {
            if select_first {
                self.world_list.selected = self.selected_group_worlds().first().copied();
            }
            let nation = self.default_nation();
            for world in self.selected_group_worlds().to_vec() {
                if let Some(id) = self.ui.windows.instantiate_layout("world_entry", nation) {
                    self.ui.windows.show(id, true);
                    self.init_world_entry(id, world);
                    self.world_list.entries.push((world, id));
                }
            }
            self.place_world_entries();
        }
        self.refresh_world_selection();
    }

    pub(in crate::front) fn place_world_entries(&mut self) {
        let windows = &mut self.ui.windows;
        let [width, height] = windows.viewport().map(|n| n.min(i32::MAX as u32) as i32);
        let scale = windows.scale();
        let profile = &self.content.profile;
        let [x, y] = pair(profile, "front.world_entry.origin", [-40, -245]);
        let step = profile.int("front.world_entry.entry_step").unwrap_or(24) as i32;
        let group_step = profile.int("front.world_entry.group_step").unwrap_or(25) as i32;
        let group_y = y + self.world_list.group as i32 * group_step;
        for (i, &(_, id)) in self.world_list.entries.iter().enumerate() {
            if let Some(entry) = windows.window(id) {
                let [w, h] = size(entry.rect());
                windows.move_to(
                    id,
                    [
                        (width - w).div_euclid(2).saturating_add(scale.pixels(x)),
                        (height - h)
                            .div_euclid(2)
                            .saturating_add(scale.pixels(group_y + i as i32 * step)),
                    ],
                );
            }
        }
    }

    fn init_world_entry(&mut self, window: WindowId, world: u16) {
        let Some(world) = self.world_list.worlds.iter().find(|row| row.id == world) else {
            return;
        };
        let (band, default) = match world.population {
            Population::Low => ("low", 1),
            Population::Medium => ("medium", 4),
            Population::High => ("high", 8),
            Population::Full => ("full", 12),
        };
        let gauge = if world.status == WorldStatus::Maintenance {
            0
        } else {
            self.content
                .profile
                .int(&format!("front.world_entry.gauge.{band}"))
                .unwrap_or(default)
        };
        self.set_role_text(window, "name", world.name.clone());
        for n in 1..=cs_formats::layout::MAX_NODES as i64 {
            let Some(node) = self.optional_world_control(window, &format!("gauge.{n}")) else {
                break;
            };
            node.hidden = n != gauge;
        }
    }

    fn optional_world_control(&mut self, window: WindowId, role: &str) -> Option<&mut cs_ui::tree::UiNode> {
        let window = self.ui.windows.window_mut(window)?;
        let path = cs_profile::engine::front::screen_path(&self.content.profile, window.name(), role)?;
        if path.is_empty() {
            return None;
        }
        let id = window.tree.find(path.split('/'))?;
        window.tree.node_mut(id)
    }

    fn move_world_list(&mut self, direction: Direction, count: u32) {
        let offset = i64::from(count) * if direction == Direction::Up { -1 } else { 1 };
        if self.world_list.open {
            let worlds = self.selected_group_worlds();
            let current = self
                .world_list
                .selected
                .and_then(|id| worlds.iter().position(|&world| world == id));
            let base = current.map_or(if direction == Direction::Up { 0 } else { -1 }, |index| {
                index as i64
            });
            self.world_list.selected = worlds
                .get((base + offset).rem_euclid(worlds.len() as i64) as usize)
                .copied();
        } else if !self.world_list.groups.is_empty() {
            self.world_list.group = (self.world_list.group as i64 + offset)
                .rem_euclid(self.world_list.groups.len() as i64) as usize;
        }
        self.refresh_world_selection();
    }

    pub(in crate::front) fn world_action(&mut self, action: ScreenAction) -> bool {
        use ScreenAction::*;
        if !self.world_list.ready || self.world_list.notice_open || self.login.world_target.is_some() {
            return false;
        }
        match action {
            WorldListSelectGroup { group } if group < self.world_list.groups.len() => {
                self.world_list.group = group;
                self.open_world_group(true, false);
            }
            WorldListSelectWorld { world }
                if self.world_list.open && self.selected_group_worlds().contains(&world) =>
            {
                self.world_list.selected = Some(world);
                self.refresh_world_selection();
            }
            WorldListConnect { world } => {
                if self.world_list.failed.contains(&world) {
                    return false;
                }
                let Some(group) = self
                    .world_list
                    .groups
                    .iter()
                    .position(|group| group.worlds.contains(&world))
                else {
                    return false;
                };
                if group != self.world_list.group || !self.world_list.open {
                    self.world_list.group = group;
                    self.open_world_group(true, false);
                }
                if self.world_list.selected != Some(world) {
                    self.world_list.selected = Some(world);
                    self.refresh_world_selection();
                }
                return self.connect_world(world);
            }
            WorldListConnectButton if self.world_list.open => {
                return self
                    .world_list
                    .selected
                    .or_else(|| self.selected_group_worlds().first().copied())
                    .is_some_and(|world| self.connect_world(world));
            }
            WorldListOpenGroup => self.open_world_group(true, true),
            WorldListCloseGroup => self.open_world_group(false, false),
            WorldListMove { direction } => self.move_world_list(direction, 1),
            WorldListWheel { notches } if notches != 0 => self.move_world_list(
                if notches > 0 {
                    Direction::Up
                } else {
                    Direction::Down
                },
                notches.unsigned_abs(),
            ),
            WorldListJump { edge } => {
                if self.world_list.open {
                    self.world_list.selected = match edge {
                        ListEdge::First => self.selected_group_worlds().first(),
                        ListEdge::Last => self.selected_group_worlds().last(),
                    }
                    .copied();
                    self.refresh_world_selection();
                }
            }
            WorldListEnter => {
                if let Some(world) = self.world_list.selected {
                    return self.connect_world(world);
                }
                self.open_world_group(true, true);
            }
            _ => return false,
        }
        true
    }

    fn connect_world(&mut self, id: u16) -> bool {
        if self.world_list.failed.contains(&id) {
            return false;
        }
        let Some(world) = self.world_list.worlds.iter().find(|world| world.id == id) else {
            return false;
        };
        let failure = match (world.population, world.status) {
            (Population::Full, _) => Some("world.full"),
            (_, WorldStatus::Locked | WorldStatus::Maintenance) => Some("world.closed"),
            _ => None,
        };
        if let Some(role) = failure {
            self.post_box(role, &[]);
        } else if !self.login_connected && self.login.kept.is_none() {
            self.return_to_account();
        } else {
            self.login.world_target = Some(id);
            self.post_box("world.connecting", &[]);
            self.update_world_connect();
            if self.login_connected {
                self.request_world_ticket();
            } else {
                self.start_reentry();
            }
        }
        true
    }

    pub(in crate::front) fn request_world_ticket(&mut self) {
        if let Some(world) = self.login.world_target {
            self.outbox
                .push((SessionRole::Login, ClientMessage::SelectServer { world }));
        }
    }

    pub(in crate::front) fn finish_world_login(&mut self, success: bool, failed: bool) {
        if let Some(world) = self.login.world_target.take() {
            if success {
                self.last_world_group = self.world_list.group as u8;
                self.commands
                    .push(FrontCommand::SaveWorldGroup(self.last_world_group));
            }
            if failed {
                self.world_list.failed.insert(world);
            }
        }
        self.update_world_connect();
    }

    pub(in crate::front) fn world_name(&self) -> String {
        self.login
            .world_target
            .and_then(|id| self.world_list.worlds.iter().find(|row| row.id == id))
            .map_or_else(String::new, |world| world.name.clone())
    }

    pub(in crate::front) fn refuse_world(&mut self, role: &str, code: u64, failed: bool) {
        let name = self.world_name();
        self.close_session(SessionRole::World);
        self.clear_boxes();
        self.finish_world_login(false, failed);
        self.post_box(
            role,
            &[("server", Value::Text(&name)), ("code", Value::UInt(code))],
        );
    }

    pub(in crate::front) fn world_list_key(&self, key: &NamedKey) -> Option<ScreenAction> {
        use ScreenAction::*;
        if self.world_list.notice_open {
            return (*key == NamedKey::Enter).then_some(NoticeClose);
        }
        if !self.world_list.ready {
            return None;
        }
        Some(match key {
            NamedKey::ArrowUp => WorldListMove {
                direction: Direction::Up,
            },
            NamedKey::ArrowDown => WorldListMove {
                direction: Direction::Down,
            },
            NamedKey::ArrowRight => WorldListOpenGroup,
            NamedKey::ArrowLeft | NamedKey::Escape => WorldListCloseGroup,
            NamedKey::PageUp => WorldListJump {
                edge: ListEdge::First,
            },
            NamedKey::PageDown => WorldListJump { edge: ListEdge::Last },
            NamedKey::Enter => WorldListEnter,
            _ => return None,
        })
    }

    pub(in crate::front) fn world_list_input(&mut self, window: WindowId, frame: &UiFrame) {
        if self.world_list.notice_open {
            let k = self.world_list.notices.len();
            if let Some(node) = self.control(window, &format!("notice_close.{k}"))
                && clicked(frame, node)
            {
                self.queue_action(ScreenAction::NoticeClose);
            }
            return;
        }
        if !self.world_list.ready || self.login.world_target.is_some() {
            return;
        }
        let [_, wheel] = frame.input.wheel;
        if wheel.is_finite() && wheel != 0.0 {
            self.world_list.wheel += wheel;
            let notches = self.world_list.wheel.trunc();
            self.world_list.wheel -= notches;
            if notches != 0.0 {
                self.queue_action(ScreenAction::WorldListWheel {
                    notches: notches as i32,
                });
            }
        }
        for group in 0..self.world_list.groups.len() {
            if let Some(node) = self.control(window, &format!("group_name.{}", group + 1))
                && clicked(frame, node)
            {
                self.queue_action(ScreenAction::WorldListSelectGroup { group });
                return;
            }
        }
        if let Some(node) = self.control(window, "connect")
            && clicked(frame, node)
        {
            self.queue_action(ScreenAction::WorldListConnectButton);
            return;
        }
        let world = frame.input.cursor.and_then(|pointer| {
            self.ui.windows.visible().find_map(|(id, window)| {
                if !window.tree.hit_root(pointer) {
                    return None;
                }
                self.world_list
                    .entries
                    .iter()
                    .find_map(|&(world, entry)| (entry == id).then_some(world))
            })
        });
        if (frame.input.left.press || frame.input.left.double)
            && let Some(world) = world
        {
            self.queue_action(ScreenAction::WorldListSelectWorld { world });
            if frame.input.left.double {
                self.queue_action(ScreenAction::WorldListConnect { world });
            }
        }
    }
}

pub(super) fn clicked(frame: &UiFrame, id: NodeId) -> bool {
    frame
        .events
        .iter()
        .any(|event| matches!(event, UiEvent::Click { node } if *node == id))
}

fn translate_to(tree: &mut cs_ui::tree::UiTree, id: NodeId, [x, y]: [i32; 2]) {
    let Some(node) = tree.node(id) else { return };
    let [left, top, _, _] = node.rect;
    let dx = x.saturating_sub(left);
    let dy = y.saturating_sub(top);
    let mut pending = vec![id];
    while let Some(id) = pending.pop() {
        if let Some(node) = tree.node_mut(id) {
            pending.extend_from_slice(node.children());
            for rect in std::iter::once(&mut node.rect)
                .chain(node.drag.iter_mut())
                .chain(node.hit.iter_mut())
            {
                let [l, t, r, b] = *rect;
                *rect = [
                    l.saturating_add(dx),
                    t.saturating_add(dy),
                    r.saturating_add(dx),
                    b.saturating_add(dy),
                ];
            }
        }
    }
}
