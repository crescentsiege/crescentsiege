//! M4 bindings, input, window views and saved chat geometry.

use std::collections::BTreeMap;

use cs_formats::layout::{NodeKind, Rect, TextValue};
use cs_profile::engine::hud::{self, ChatProtocolChannel, HudString, WindowRole};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::ControlState,
    input::{ButtonState, CursorPosition, KeyboardEvent, LogicalKey, NamedKey},
    text::TextMetrics,
    tree::UiTree,
    windows::{WindowId, WindowManager, WindowPointer},
};

use super::{
    super::{
        Line, Player, Text,
        windows::{Lookup, Windows, set_text},
    },
    Chat, Intent, Preferences, ROLES,
};

const ENTRIES: [&str; 2] = ["text0", "text_message"];
const LOCKS: [&str; 2] = ["btn_chat_lock", "btn_msgwnd_lock"];

#[derive(Debug, Default)]
pub(in crate::hud) struct Window {
    pub view: usize,
    enabled: bool,
    root: Option<NodeId>,
    hidden: BTreeMap<NodeId, bool>,
    entry_hidden: BTreeMap<NodeId, bool>,
    entry_typing: Option<bool>,
    geometry: BTreeMap<NodeId, Geometry>,
    original: [i32; 2],
    resize: Option<(CursorPosition, Rect)>,
    locked: bool,
    applied: Option<Rect>,
    last_saved: Option<[i32; 5]>,
    moved: bool,
    before_input: Option<Rect>,
}

#[derive(Debug, Clone, Copy)]
struct Geometry {
    rect: Rect,
    hit: Option<Rect>,
    drag: Option<Rect>,
    stretch: bool,
    handle: bool,
}

impl Chat {
    pub fn view_indices(&self) -> [usize; 2] {
        self.windows.each_ref().map(|window| window.view)
    }

    pub fn bind(&mut self, ui: &mut WindowManager, windows: &Windows, text: Text<'_>) {
        for ((index, role), state) in ROLES.into_iter().enumerate().zip(&mut self.windows) {
            let Some(id) = windows.id(role) else { continue };
            let Some(window) = ui.window_mut(id) else { continue };
            let region = window.rect();
            let tree = &mut window.tree;
            let lookup = Lookup::new(text.profile, role, tree, None);
            let Some(root) = tree.root() else { continue };
            let replaced = state.root != Some(root);
            if replaced {
                state.hidden.clear();
                state.entry_hidden.clear();
                state.entry_typing = None;
            }
            let handle = lookup.find(tree, "img_sizechange");
            let stretch = hud::chat_stretch(text.profile)
                .iter()
                .filter_map(|control| lookup.find(tree, control))
                .collect::<Vec<_>>();
            state.root = Some(root);
            state.original = size(region);
            state.geometry.clear();
            state.resize = None;
            state.applied = None;
            state.enabled = self
                .preferences
                .is_none_or(|prefs| prefs.enabled.get(index) == Some(&true));
            let mut pending = vec![root];
            while let Some(id) = pending.pop() {
                if let Some(node) = tree.node(id) {
                    pending.extend_from_slice(node.children());
                    state.geometry.insert(
                        id,
                        Geometry {
                            rect: relative(node.rect, region),
                            hit: node.hit.map(|rect| relative(rect, region)),
                            drag: node.drag.map(|rect| relative(rect, region)),
                            stretch: id == root || stretch.contains(&id),
                            handle: Some(id) == handle,
                        },
                    );
                }
            }
            if let Some(node) = handle.and_then(|id| tree.node_mut(id)) {
                node.click_on_press = true;
            }
            if let Some(node) = ENTRIES
                .get(index)
                .and_then(|output| lookup.find(tree, output))
                .and_then(|id| tree.node_mut(id))
            {
                node.right_click = role == WindowRole::Chat;
            }
            if role == WindowRole::Chat
                && let Some(node) = lookup.find(tree, "edit0").and_then(|id| tree.node_mut(id))
                && let (NodeKind::Entry(spec), ControlState::Entry(entry)) =
                    (&mut node.kind, &mut node.control)
            {
                spec.max_bytes = self.settings.chat_max_input;
                spec.multi_line = false;
                spec.replace_on_first_key = false;
                entry.newline = Some(hud::chat_newline(text.profile).to_owned());
            }
        }
        for (index, role) in ROLES.into_iter().enumerate() {
            let may_open = windows
                .id(role)
                .and_then(|id| ui.window(id))
                .is_none_or(|window| !window.hidden_by_hide_all());
            self.apply_view(ui, windows, text, index, may_open);
        }
        self.sync_buttons(ui, windows, text);
    }

    pub fn preferences(
        &mut self,
        ui: &mut WindowManager,
        windows: &Windows,
        text: Text<'_>,
        prefs: Preferences,
    ) {
        let old = self.preferences.replace(prefs);
        for (index, (view, enabled)) in prefs.views.into_iter().zip(prefs.enabled).enumerate() {
            let changed = old.is_none_or(|old| old.views.get(index) != Some(&view));
            let Some(window) = self.windows.get_mut(index) else {
                continue;
            };
            if changed {
                window.view = view.min(self.views.len().saturating_sub(1));
            }
            if changed || window.enabled != enabled {
                window.enabled = enabled;
                self.apply_view(ui, windows, text, index, true);
            }
        }
    }

    fn apply_view(
        &mut self,
        ui: &mut WindowManager,
        windows: &Windows,
        text: Text<'_>,
        index: usize,
        may_open: bool,
    ) {
        let typing = index == 0 && self.focused(ui, windows, text);
        let Some((&role, state)) = ROLES.get(index).zip(self.windows.get_mut(index)) else {
            return;
        };
        let Some(view) = self.views.get(state.view) else {
            return;
        };
        // Even a hidden view retains the option button. A disabled setting hides the whole window.
        if may_open || !state.enabled {
            windows.show(ui, role, state.enabled);
        }
        let Some(tree) = windows.tree_mut(ui, role) else {
            return;
        };
        for (id, hidden) in std::mem::take(&mut state.entry_hidden) {
            tree.set_hidden(id, hidden);
        }
        state.entry_typing = None;
        for (id, hidden) in std::mem::take(&mut state.hidden) {
            tree.set_hidden(id, hidden);
        }
        let lookup = Lookup::new(text.profile, role, tree, None);
        let option = lookup.find(tree, "btn_option").filter(|&id| {
            tree.node(id)
                .is_some_and(|node| matches!(node.control, ControlState::Button(_)))
        });
        let mut option_path = option;
        while let Some(id) = option_path {
            tree.set_hidden(id, false);
            option_path = tree.node(id).and_then(|node| node.parent());
        }
        let output = ENTRIES.get(index).and_then(|name| lookup.find(tree, name));
        let keep = if view.hidden {
            vec![option]
        } else {
            vec![option, output]
        };
        if view.hidden || view.output_only {
            let mut pending = tree.root().into_iter().collect::<Vec<_>>();
            while let Some(id) = pending.pop() {
                let Some(node) = tree.node(id) else { continue };
                for &child in node.children() {
                    if keep.contains(&Some(child)) {
                        continue;
                    }
                    if keep
                        .iter()
                        .flatten()
                        .any(|&node| descends_from(tree, node, child))
                    {
                        pending.push(child);
                    } else if let Some(node) = tree.node(child) {
                        state.hidden.insert(child, node.hidden);
                    }
                }
            }
        } else {
            for control in &view.hide {
                if let Some(id) = lookup.find(tree, control)
                    && option.is_none_or(|option| !descends_from(tree, option, id))
                    && let Some(node) = tree.node(id)
                {
                    state.hidden.insert(id, node.hidden);
                }
            }
        }
        for &id in state.hidden.keys() {
            tree.set_hidden(id, true);
        }
        if view.hidden && option.is_none() {
            windows.show(ui, role, false);
        }
        if (view.hidden || view.output_only)
            && let Some(output) = self.outputs.get_mut(index)
        {
            output.follow();
        }
        if index == 0 {
            self.entry_visibility(ui, windows, text, typing);
            if typing && let Some(tree) = windows.tree_mut(ui, role) {
                let entry = Lookup::new(text.profile, role, tree, None).find(tree, "edit0");
                tree.focus_entry(entry);
            }
        }
    }

    fn entry_visibility(&mut self, ui: &mut WindowManager, windows: &Windows, text: Text<'_>, typing: bool) {
        let Some(tree) = windows.tree_mut(ui, WindowRole::Chat) else {
            return;
        };
        let state = &mut self.windows[0];
        if state.entry_typing.replace(typing) == Some(typing) {
            return;
        }
        for (id, hidden) in std::mem::take(&mut state.entry_hidden) {
            tree.set_hidden(id, hidden);
        }
        let lookup = Lookup::new(text.profile, WindowRole::Chat, tree, None);
        for control in hud::chat_entry_controls(text.profile) {
            let mut node = lookup.find(tree, &control);
            while let Some(id) = node {
                let Some(control) = tree.node(id) else { break };
                state.entry_hidden.entry(id).or_insert(control.hidden);
                node = if typing && control.hidden {
                    control.parent()
                } else {
                    None
                };
                tree.set_hidden(id, !typing);
            }
        }
    }

    pub fn focused(&self, ui: &WindowManager, windows: &Windows, text: Text<'_>) -> bool {
        windows.id(WindowRole::Chat) == ui.keyboard_target()
            && windows.tree(ui, WindowRole::Chat).is_some_and(|tree| {
                let entry = Lookup::new(text.profile, WindowRole::Chat, tree, None).find(tree, "edit0");
                entry.is_some() && entry == tree.focused_entry()
            })
    }

    pub fn before_input(&mut self, ui: &mut WindowManager, windows: &Windows, text: Text<'_>) {
        if std::mem::take(&mut self.close_entry)
            && let Some(tree) = windows.tree_mut(ui, WindowRole::Chat)
        {
            tree.focus_entry(None);
        }
        self.entry_visibility(ui, windows, text, self.focused(ui, windows, text));
        self.sync_buttons(ui, windows, text);
        self.sync_pointer(ui, windows, text);
        for (role, state) in ROLES.into_iter().zip(&mut self.windows) {
            state.before_input = windows
                .id(role)
                .and_then(|id| ui.window(id))
                .map(|window| window.rect());
        }
    }

    fn sync_pointer(&self, ui: &mut WindowManager, windows: &Windows, text: Text<'_>) {
        for ((index, role), state) in ROLES.into_iter().enumerate().zip(&self.windows) {
            let Some(id) = windows.id(role) else { continue };
            let Some(tree) = windows.tree(ui, role) else {
                continue;
            };
            let view = state.view;
            let lookup = Lookup::new(text.profile, role, tree, None);
            let find = |name: &str| (!name.is_empty()).then(|| lookup.find(tree, name)).flatten();
            let (hit, pass_through, handles) = if index == 0 {
                (
                    hud::chat_hit(text.profile),
                    hud::chat_pass_through(text.profile),
                    hud::chat_drag_handles(text.profile),
                )
            } else {
                (
                    hud::info_hit(text.profile),
                    hud::info_pass_through(text.profile),
                    hud::info_drag_handles(text.profile),
                )
            };
            let pointer = WindowPointer {
                hit: hit.get(view).and_then(|name| find(name)),
                popup: (index == 0).then(|| find("base_filter")).flatten(),
                entry: (index == 0 && self.windows[0].entry_typing == Some(true))
                    .then(|| find("edit0"))
                    .flatten(),
                pass_through: pass_through.iter().filter_map(|name| find(name)).collect(),
                drag_handles: (!handles.is_empty()).then(|| {
                    handles
                        .iter()
                        .filter(|row| {
                            row.views.is_empty() || row.views.iter().any(|&v| usize::from(v) == view)
                        })
                        .filter_map(|row| find(&row.control))
                        .collect()
                }),
            };
            ui.set_window_pointer(id, pointer);
        }
    }

    pub fn open(
        &mut self,
        ui: &mut WindowManager,
        windows: &Windows,
        text: Text<'_>,
        replace: Option<String>,
    ) {
        let role = WindowRole::Chat;
        if self.windows.first().is_some_and(|window| {
            !window.enabled || self.views.get(window.view).is_some_and(|view| view.hidden)
        }) {
            self.route(
                None,
                super::ChatRoute::Info,
                None,
                Line {
                    text: text.hud(HudString::ChatHidden, &[]),
                    colour: 0xffff0000,
                },
            );
            return;
        }
        let Some(id) = windows.id(role).filter(|_| windows.has_layout(ui, role)) else {
            return;
        };
        self.entry_visibility(ui, windows, text, true);
        let Some(tree) = windows.tree_mut(ui, role) else {
            return;
        };
        let Some(entry) = Lookup::new(text.profile, role, tree, None).find(tree, "edit0") else {
            return;
        };
        if !tree.is_visible(entry) {
            return;
        }
        let value = replace.unwrap_or_else(|| {
            self.selected
                .and_then(|i| self.channels.get(i))
                .map_or("", |row| row.prefix.as_str())
                .to_owned()
        });
        set_entry(
            tree,
            entry,
            value,
            self.settings.chat_max_input,
            hud::chat_newline(text.profile),
        );
        tree.focus_entry(Some(entry));
        windows.show(ui, role, true);
        ui.focus(id);
        self.close_entry = false;
        self.recall = None;
    }

    pub fn select_channel(
        &mut self,
        ui: &mut WindowManager,
        windows: &Windows,
        text: Text<'_>,
        index: usize,
    ) {
        let Some(row) = self.channels.get(index).filter(|_| self.available(index)) else {
            return;
        };
        let role = WindowRole::Chat;
        let prefix = row.prefix.as_str();
        if let Some(tree) = windows.tree_mut(ui, role)
            && let Some(entry) = Lookup::new(text.profile, role, tree, None).find(tree, "edit0")
            && tree.focused_entry() == Some(entry)
            && !self.close_entry
            && let Some(node) = tree.node(entry)
        {
            let old = node.text.as_deref().unwrap_or_default();
            let len = self
                .channels
                .iter()
                .filter(|row| old.starts_with(&row.prefix))
                .map(|row| row.prefix.len())
                .max()
                .unwrap_or(0);
            let rest = old.get(len..).unwrap_or_default();
            let value = format!("{prefix}{rest}");
            set_entry(
                tree,
                entry,
                value,
                self.settings.chat_max_input,
                hud::chat_newline(text.profile),
            );
        }
        self.selected = Some(index);
        self.sync_buttons(ui, windows, text);
    }

    fn sync_buttons(&self, ui: &mut WindowManager, windows: &Windows, text: Text<'_>) {
        for ((index, role), window) in ROLES.into_iter().enumerate().zip(&self.windows) {
            let Some(tree) = windows.tree_mut(ui, role) else {
                continue;
            };
            let lookup = Lookup::new(text.profile, role, tree, None);
            if let Some(lock) = LOCKS.get(index).and_then(|name| lookup.find(tree, name)) {
                checked(tree, lock, window.locked);
            }
            if role != WindowRole::Chat {
                continue;
            }
            let clan = self.channel("clan");
            for (index, row) in self.channels.iter().enumerate() {
                if Some(index) == clan
                    && let Some(primary) = row.button.as_deref().and_then(|name| lookup.find(tree, name))
                    && let Some(alt) = lookup.find(tree, "btn_knights").filter(|&id| id != primary)
                {
                    tree.set_hidden(primary, self.clan_alt || window.hidden.contains_key(&primary));
                    tree.set_hidden(alt, !self.clan_alt || window.hidden.contains_key(&alt));
                }
                if let Some(id) = self.channel_button(index, &lookup, tree) {
                    checked(tree, id, self.selected == Some(index));
                    if row.send == Some(ChatProtocolChannel::Party)
                        && let Some(node) = tree.node_mut(id)
                    {
                        node.disabled = !self.in_party;
                        node.button_visual = if self.in_party {
                            cs_ui::tree::ButtonVisual::Normal
                        } else {
                            cs_ui::tree::ButtonVisual::Disabled
                        };
                    }
                    if row.send == Some(ChatProtocolChannel::Whisper)
                        && let Some(node) = tree.node_mut(id)
                    {
                        node.tooltip_colour = Some(0xff8080ff);
                        node.tooltip = HudString::WhisperTooltip.id().parse().ok().map(TextValue::Id);
                    }
                }
                if let Some(id) = row
                    .filter_toggle
                    .as_deref()
                    .and_then(|name| lookup.find(tree, name))
                {
                    checked(tree, id, self.shown(index));
                }
            }
            for (i, tab) in self.tabs.iter().enumerate() {
                if let Some(id) = lookup.find(tree, &tab.button) {
                    checked(tree, id, self.tab == i);
                }
            }
            if let Some(id) = lookup.find(tree, "base_filter") {
                tree.set_hidden(id, !self.filter_open || window.hidden.contains_key(&id));
            }
            let row = self.selected.and_then(|i| self.channels.get(i));
            let entry_id = lookup.find(tree, "edit0");
            if let Some(id) = text
                .profile
                .str("hud.chat.label_control")
                .and_then(|name| lookup.find(tree, name))
                && entry_id.is_none_or(|entry| !descends_from(tree, id, entry))
            {
                let label = row
                    .and_then(|row| row.label.as_deref())
                    .map(|id| text.format(id, &[]))
                    .unwrap_or_default();
                set_text(tree, Some(id), label);
            }
            if let (Some(id), Some(row)) = (entry_id, row) {
                tree.set_entry_colour(id, row.colour);
            }
        }
    }

    fn channel_button(&self, index: usize, lookup: &Lookup<'_>, tree: &UiTree) -> Option<NodeId> {
        let channel = self.channels.get(index)?;
        if channel.name == "clan"
            && self.clan_alt
            && let Some(button) = lookup.find(tree, "btn_knights")
        {
            return Some(button);
        }
        lookup.find(tree, channel.button.as_deref()?)
    }

    #[allow(clippy::too_many_arguments, reason = "one frame of routed chat input")]
    pub fn input(
        &mut self,
        ui: &mut WindowManager,
        windows: &Windows,
        text: Text<'_>,
        frame: &UiFrame,
        actions: &[String],
        player: Player,
        target: Option<&str>,
        can_change_block: bool,
    ) -> Vec<Intent> {
        let mut intents = Vec::new();
        let mut cycled = false;
        for (index, role) in ROLES.into_iter().enumerate() {
            let cycle = clicked(ui, windows, text, role, frame, "btn_option")
                || actions.iter().any(|action| {
                    action
                        == if index == 0 {
                            "hud.chat_view"
                        } else {
                            "hud.info_view"
                        }
                });
            if cycle
                && !cycled
                && let Some(window) = self.windows.get_mut(index).filter(|window| window.enabled)
                && !self.views.is_empty()
            {
                window.view = (window.view + 1) % self.views.len();
                let view = window.view;
                self.apply_view(ui, windows, text, index, true);
                if self.docked {
                    let other = 1 - index;
                    if let Some(window) = self.windows.get_mut(other) {
                        window.view = view;
                    }
                    self.apply_view(ui, windows, text, other, true);
                    cycled = true;
                }
            }
            if let Some(lock) = LOCKS.get(index)
                && clicked(ui, windows, text, role, frame, lock)
                && let (Some(id), Some(window)) = (windows.id(role), self.windows.get_mut(index))
            {
                window.locked = !window.locked;
                window.moved = true;
                ui.set_locked(id, window.locked);
            }
            self.resize_input(ui, windows, text, index, frame);
        }
        self.align_windows(ui, windows, text);
        let role = WindowRole::Chat;
        if clicked(ui, windows, text, role, frame, "btn_filter") {
            self.filter_open = !self.filter_open;
        }
        for i in 0..self.channels.len() {
            let Some(row) = self.channels.get(i).filter(|_| self.available(i)) else {
                continue;
            };
            if row
                .filter_toggle
                .as_deref()
                .is_some_and(|button| clicked(ui, windows, text, role, frame, button))
            {
                let hidden = self.shown(i);
                if Some(i) == self.whisper() {
                    if can_change_block && let Some(message) = self.sync_block(hidden) {
                        intents.push(Intent::Send(message));
                    }
                } else if let Some(shown) = self.shown.get_mut(i) {
                    *shown = !hidden;
                }
            }
            let Some(row) = self.channels.get(i) else { continue };
            let button = windows
                .tree(ui, role)
                .and_then(|tree| self.channel_button(i, &Lookup::new(text.profile, role, tree, None), tree));
            if button.is_some_and(|button| {
                frame
                    .events
                    .iter()
                    .any(|event| matches!(event, UiEvent::Click { node } if *node == button))
            }) {
                if !self.shown(i) {
                    if let Some(id) = &row.blocked_text {
                        self.information(
                            windows.has_layout(ui, WindowRole::InfoBox),
                            Line {
                                text: text.format(id, &[]),
                                colour: 0xffffff00,
                            },
                        );
                    }
                } else {
                    let whisper = Some(i) == self.whisper();
                    let prefix = row.prefix.clone();
                    self.select_channel(ui, windows, text, i);
                    if whisper {
                        if let Some(target) = target {
                            intents.push(Intent::WhisperPartner(target.to_owned()));
                        } else {
                            self.open(ui, windows, text, Some(prefix));
                        }
                    }
                }
            }
        }
        for (i, tab) in self.tabs.iter().enumerate() {
            if clicked(ui, windows, text, role, frame, &tab.button) {
                self.tab = i;
                if let Some(output) = self.outputs.first_mut() {
                    output.follow();
                }
            }
        }
        if let Some(tree) = windows.tree_mut(ui, role) {
            let lookup = Lookup::new(text.profile, role, tree, None);
            if let Some(entry) = lookup.find(tree, "edit0") {
                if frame.events.contains(&UiEvent::Submit { node: entry })
                    && let Some(node) = tree.node_mut(entry)
                {
                    let value = node.text.take().unwrap_or_default();
                    set_entry(
                        tree,
                        entry,
                        String::new(),
                        self.settings.chat_max_input,
                        hud::chat_newline(text.profile),
                    );
                    self.close_entry = true;
                    self.recall = None;
                    if let Some(intent) = self.submit(text, value, player) {
                        intents.push(intent);
                    }
                } else if tree.focused_entry() == Some(entry) {
                    self.history_key(tree, entry, text, frame);
                    if let Some(output) = lookup.find(tree, "text0")
                        && frame.events.contains(&UiEvent::RightClick { node: output })
                        && let Some(point) = frame.input.cursor
                        && let Some(node) = tree.node(output)
                        && let Some(sender) = self
                            .outputs
                            .first()
                            .and_then(|output| output.sender_at(node.rect[3], point.y))
                        && let Some(row) = self.whisper().and_then(|i| self.channels.get(i))
                    {
                        let value = format!("{}{} ", row.prefix, sender);
                        set_entry(
                            tree,
                            entry,
                            value,
                            self.settings.chat_max_input,
                            hud::chat_newline(text.profile),
                        );
                    }
                }
            }
        }
        if actions.iter().any(|action| action == "chat_insert_target")
            && let Some(target) = target
        {
            self.open(ui, windows, text, Some(target.to_owned()));
        } else if actions.iter().any(|action| action == "hud.chat_focus") && !self.focused(ui, windows, text)
        {
            self.open(ui, windows, text, None);
        }
        self.entry_visibility(
            ui,
            windows,
            text,
            !self.close_entry && self.focused(ui, windows, text),
        );
        self.sync_buttons(ui, windows, text);
        self.sync_pointer(ui, windows, text);
        intents
    }

    fn align_windows(&mut self, ui: &mut WindowManager, windows: &Windows, text: Text<'_>) {
        use super::super::hp_bar::{scaled, snap_axis};

        let ids = ROLES.map(|role| windows.id(role));
        let viewport = ui.viewport().map(|value| value.min(i32::MAX as u32) as i32);
        let distance = |ui: &WindowManager, key| text.profile.float(key).map(|px| scaled(ui, px as f32));
        let dock = distance(ui, "hud.info.dock");
        if dock.is_none() {
            self.docked = false;
        }
        let mut moved = [false; 2];
        let mut resized = [false; 2];
        for (((role, id), state), (moved, resized)) in ROLES
            .into_iter()
            .zip(ids)
            .zip(&mut self.windows)
            .zip(moved.iter_mut().zip(&mut resized))
        {
            let Some(id) = id else { continue };
            let Some(old) = state.before_input else {
                continue;
            };
            let Some(rect) = ui.window(id).map(|window| window.rect()) else {
                continue;
            };
            if old == rect {
                continue;
            }
            state.moved = true;
            *resized = size(old) != size(rect);
            *moved = !*resized;
            let key = if role == WindowRole::Chat {
                "hud.chat.snap"
            } else {
                "hud.info.snap"
            };
            if *moved && let Some(snap) = distance(ui, key) {
                let [left, top, mut right, bottom] = rect;
                if role == WindowRole::Chat
                    && self.docked
                    && let Some(info) = ids[1].and_then(|id| ui.window(id)).map(|window| window.rect())
                {
                    right = right.max(info[2].saturating_add(left.saturating_sub(old[0])));
                }
                ui.move_to(
                    id,
                    [
                        snap_axis(left, right, viewport[0], snap),
                        snap_axis(top, bottom, viewport[1], snap),
                    ],
                );
            }
        }
        let Some(dock) = dock else { return };
        let [Some(chat), Some(info)] = ids else { return };
        if !(moved.into_iter().any(|moved| moved) || resized.into_iter().any(|resized| resized)) {
            return;
        }
        let hit = |ui: &WindowManager, id, role, controls: Vec<String>| {
            let window = ui.window(id)?;
            let lookup = Lookup::new(text.profile, role, &window.tree, None);
            let rect = controls
                .first()
                .and_then(|name| lookup.find(&window.tree, name))
                .and_then(|node| window.tree.node(node))
                .map_or(window.rect(), |node| node.rect);
            Some(rect)
        };
        let Some(chat_hit) = hit(ui, chat, WindowRole::Chat, hud::chat_hit(text.profile)) else {
            return;
        };
        let Some(info_hit) = hit(ui, info, WindowRole::InfoBox, hud::info_hit(text.profile)) else {
            return;
        };
        let delta = [
            chat_hit[2].saturating_sub(info_hit[0]),
            chat_hit[3].saturating_sub(info_hit[3]),
        ];
        if moved[1] || resized[1] && !self.docked {
            self.docked = delta.into_iter().all(|delta| delta.abs_diff(0) < dock as u32);
        }
        if self.docked {
            let [chat_window, info_window] = &mut self.windows;
            let (id, peer, role, state, direction, peer_resized) = if resized[1] {
                (chat, info, WindowRole::Chat, chat_window, -1, true)
            } else {
                (info, chat, WindowRole::InfoBox, info_window, 1, resized[0])
            };
            let Some(window) = ui.window(id) else { return };
            let [x, y] = delta.map(|delta| delta.saturating_mul(direction));
            let mut rect = translate(window.rect(), x, y);
            if peer_resized {
                if let Some(window) = ui.window(peer) {
                    rect[1] = window.rect()[1];
                }
                state.place(ui, id, role, rect);
            } else if delta != [0, 0] {
                ui.move_to(id, [rect[0], rect[1]]);
            }
            state.moved = true;
        }
    }

    fn history_key(&mut self, tree: &mut UiTree, entry: NodeId, text: Text<'_>, frame: &UiFrame) {
        if self.history.is_empty() {
            return;
        }
        let length = self.history.len();
        for event in &frame.unhandled_keyboard {
            let KeyboardEvent::Key(key) = event else { continue };
            if key.state != ButtonState::Pressed || key.synthetic {
                continue;
            }
            match key.logical {
                LogicalKey::Named(NamedKey::ArrowUp) => {
                    if self.recall.is_none() {
                        self.draft = tree
                            .node(entry)
                            .and_then(|node| node.text.clone())
                            .unwrap_or_default();
                    }
                    self.recall = Some(self.recall.unwrap_or(length).saturating_sub(1));
                }
                LogicalKey::Named(NamedKey::ArrowDown) if self.recall.is_some() => {
                    self.recall = self.recall.map(|index| index + 1).filter(|&index| index < length);
                }
                _ => continue,
            }
            let value = self
                .recall
                .and_then(|i| self.history.get(i))
                .unwrap_or(&self.draft)
                .clone();
            set_entry(
                tree,
                entry,
                value,
                self.settings.chat_max_input,
                hud::chat_newline(text.profile),
            );
        }
    }

    pub fn render(
        &mut self,
        ui: &mut WindowManager,
        windows: &Windows,
        text: Text<'_>,
        frame: Option<&UiFrame>,
        metrics: &mut impl TextMetrics,
    ) {
        for ((index, role), output) in ROLES.into_iter().enumerate().zip(&mut self.outputs) {
            let focused = ui.focused_target() == windows.id(role);
            let Some(tree) = windows.tree_mut(ui, role) else {
                continue;
            };
            let lookup = Lookup::new(text.profile, role, tree, None);
            let Some(id) = ENTRIES.get(index).and_then(|name| lookup.find(tree, name)) else {
                continue;
            };
            let bar = lookup.find(tree, "scroll");
            let slider = bar.and_then(|bar| {
                let node = tree.node(bar)?;
                if matches!(node.control, ControlState::Slider(_)) {
                    Some(bar)
                } else {
                    node.children().iter().copied().find(|&id| {
                        tree.node(id)
                            .is_some_and(|node| matches!(node.control, ControlState::Slider(_)))
                    })
                }
            });
            let change = frame.and_then(|frame| {
                frame.events.iter().rev().find_map(|event| match event {
                    UiEvent::ValueChanged { node, value } if Some(*node) == bar || Some(*node) == slider => {
                        Some(*value)
                    }
                    _ => None,
                })
            });
            let wheel = frame
                .filter(|_| focused && tree.is_visible(id))
                .filter(|frame| {
                    change.is_none()
                        && frame
                            .input
                            .cursor
                            .is_some_and(|point| tree.node(id).is_some_and(|node| node.hit_test(point)))
                })
                .map_or(0.0, |frame| frame.input.wheel[1]);
            let fade = self
                .windows
                .get(index)
                .and_then(|window| self.views.get(window.view))
                .filter(|view| view.fade)
                .map(|_| {
                    (
                        f64::from(self.settings.chat_age),
                        f64::from(self.settings.chat_fade),
                    )
                });
            let tab = (index == 0).then(|| self.tabs.get(self.tab)).flatten();
            output.render(
                tree,
                id,
                slider,
                metrics,
                self.now,
                fade,
                |channel| {
                    if !self.settings.chat_filter_on_arrival
                        && channel.is_some_and(|i| self.shown.get(i) != Some(&true))
                    {
                        return false;
                    }
                    let name = channel
                        .and_then(|i| self.channels.get(i))
                        .map_or("system", |row| &row.name);
                    tab.is_none_or(|tab| tab.channels.iter().any(|entry| entry == name))
                },
                change,
                wheel,
            );
        }
    }

    fn resize_input(
        &mut self,
        ui: &mut WindowManager,
        windows: &Windows,
        text: Text<'_>,
        index: usize,
        frame: &UiFrame,
    ) {
        let Some((&role, state)) = ROLES.get(index).zip(self.windows.get_mut(index)) else {
            return;
        };
        let Some(id) = windows.id(role) else { return };
        if ui.dragged_window() == Some(id) {
            state.moved = true;
        }
        if state.view != 0 || state.locked || !windows.visible(ui, role) {
            state.resize = None;
            return;
        }
        let Some(point) = frame.input.cursor else {
            state.resize = None;
            return;
        };
        let Some(window) = ui.window(id) else { return };
        let tree = &window.tree;
        let handle = Lookup::new(text.profile, role, tree, None).find(tree, "img_sizechange");
        let rect = window.rect();
        if handle.is_some_and(|node| frame.events.contains(&UiEvent::Down { node })) {
            state.resize = Some((point, rect));
        }
        if let Some((start, rect)) = state.resize {
            if frame.input.left.held || frame.input.left.release {
                let dx = (point.x - start.x).round() as i32;
                let dy = (point.y - start.y).round() as i32;
                let [left, top, right, bottom] = rect;
                let requested = if role == WindowRole::Chat {
                    [left, top.saturating_add(dy), right.saturating_add(dx), bottom]
                } else {
                    [left.saturating_add(dx), top.saturating_add(dy), right, bottom]
                };
                let fixed = constrain(
                    ui.viewport(),
                    requested,
                    rect,
                    state.original,
                    limits(text, role),
                    role,
                );
                if fixed != ui.window(id).map_or(rect, |window| window.rect()) {
                    state.place(ui, id, role, fixed);
                    state.moved = true;
                }
            }
            if !frame.input.left.held {
                state.resize = None;
            }
        }
    }

    pub fn restore(
        &mut self,
        ui: &mut WindowManager,
        windows: &Windows,
        text: Text<'_>,
        saved: Option<&toml::Table>,
    ) {
        for (role, state) in ROLES.into_iter().zip(&mut self.windows) {
            let Some(id) = windows.id(role) else { continue };
            let Some(region) = ui
                .window(id)
                .filter(|window| window.tree.root().is_some())
                .map(|window| window.rect())
            else {
                continue;
            };
            let row = saved
                .and_then(|rows| rows.get(role.name()))
                .and_then(toml::Value::as_table);
            let saved = row.map(|row| {
                let [x, y, _, _] = region;
                let [w, h] = size(region);
                let value = |key, default| {
                    row.get(key)
                        .and_then(toml::Value::as_integer)
                        .and_then(|n| i32::try_from(n).ok())
                        .unwrap_or(default)
                };
                [
                    value("x", x),
                    value("y", y),
                    value("w", w),
                    value("h", h),
                    i32::from(row.get("locked").and_then(toml::Value::as_bool).unwrap_or(false)),
                ]
            });
            if state.applied.is_some() && (state.last_saved == saved || state.moved) {
                continue;
            }
            state.last_saved = saved;
            if let Some([x, y, w, h, locked]) = saved {
                let viewport = ui.viewport().map(|v| v.min(i32::MAX as u32) as i32);
                let max = limits(text, role);
                let [min_w, min_h] = state.original;
                let w = w.clamp(min_w, ((viewport[0] as f32 * max[0]).round() as i32).max(min_w));
                let h = h.clamp(min_h, ((viewport[1] as f32 * max[1]).round() as i32).max(min_h));
                let x = x.clamp(0, viewport[0].saturating_sub(w).max(0));
                let y = y.clamp(0, viewport[1].saturating_sub(h).max(0));
                state.locked = locked != 0;
                state.place(ui, id, role, [x, y, x.saturating_add(w), y.saturating_add(h)]);
            } else {
                state.applied = Some(region);
            }
            ui.set_locked(id, state.locked);
        }
    }

    pub fn save(
        &mut self,
        ui: &WindowManager,
        windows: &Windows,
        held: bool,
        saved: &mut toml::Table,
    ) -> bool {
        if held {
            return false;
        }
        let mut changed = false;
        for (role, state) in ROLES.into_iter().zip(&mut self.windows) {
            if !std::mem::take(&mut state.moved) {
                continue;
            }
            let Some(rect) = windows
                .id(role)
                .and_then(|id| ui.window(id))
                .map(|window| window.rect())
            else {
                continue;
            };
            let [x, y, _, _] = rect;
            let [w, h] = size(rect);
            let mut row = saved
                .get(role.name())
                .and_then(toml::Value::as_table)
                .cloned()
                .unwrap_or_default();
            for (key, value) in [("x", x), ("y", y), ("w", w), ("h", h)] {
                row.insert(key.into(), toml::Value::Integer(value.into()));
            }
            row.insert("locked".into(), toml::Value::Boolean(state.locked));
            let row = toml::Value::Table(row);
            if saved.get(role.name()) != Some(&row) {
                state.last_saved = Some([x, y, w, h, i32::from(state.locked)]);
                saved.insert(role.name().into(), row);
                changed = true;
            }
        }
        changed
    }
}

impl Window {
    fn place(&mut self, ui: &mut WindowManager, id: WindowId, role: WindowRole, region: Rect) {
        let [w, h] = size(region);
        let [min_w, min_h] = self.original;
        let dx = w.saturating_sub(min_w);
        let dy = h.saturating_sub(min_h);
        let [x, y, _, _] = region;
        ui.set_region(id, region);
        self.applied = Some(region);
        let Some(window) = ui.window_mut(id) else { return };
        for (&id, geometry) in &self.geometry {
            if let Some(node) = window.tree.node_mut(id) {
                let adjust = |[l, t, r, b]: Rect| {
                    let mut rect = [l, t, r, b];
                    if geometry.stretch {
                        rect[2] = r.saturating_add(dx);
                        rect[3] = b.saturating_add(dy);
                    } else {
                        if role == WindowRole::InfoBox {
                            rect[0] = l.saturating_add(dx);
                            rect[2] = r.saturating_add(dx);
                        }
                        rect[1] = t.saturating_add(dy);
                        rect[3] = b.saturating_add(dy);
                    }
                    if geometry.handle {
                        rect = if role == WindowRole::Chat {
                            [l.saturating_add(dx), t, r.saturating_add(dx), b]
                        } else {
                            [l, t, r, b]
                        };
                    }
                    translate(rect, x, y)
                };
                node.hit = geometry.hit.map(adjust);
                node.drag = geometry.drag.map(adjust);
                node.rect = adjust(geometry.rect);
            }
        }
        if let Some(root) = window.tree.root().and_then(|id| window.tree.node_mut(id)) {
            root.rect = region;
        }
    }
}

fn clicked(
    ui: &WindowManager,
    windows: &Windows,
    text: Text<'_>,
    role: WindowRole,
    frame: &UiFrame,
    name: &str,
) -> bool {
    windows.visible(ui, role)
        && windows.tree(ui, role).is_some_and(|tree| {
            super::super::task_bar::clicked(tree, &Lookup::new(text.profile, role, tree, None), frame, name)
        })
}

fn checked(tree: &mut UiTree, id: NodeId, value: bool) {
    if let Some(node) = tree.node_mut(id)
        && let ControlState::Button(state) = &mut node.control
    {
        state.set_checked(value);
        if !value && node.button_visual == cs_ui::tree::ButtonVisual::Pressed {
            node.button_visual = cs_ui::tree::ButtonVisual::Normal;
        }
    }
}

fn descends_from(tree: &UiTree, mut node: NodeId, ancestor: NodeId) -> bool {
    while node != ancestor {
        let Some(parent) = tree.node(node).and_then(|node| node.parent()) else {
            return false;
        };
        node = parent;
    }
    true
}

fn set_entry(tree: &mut UiTree, id: NodeId, mut value: String, limit: u16, newline: &str) {
    if let Some(node) = tree.node_mut(id)
        && let ControlState::Entry(state) = &mut node.control
    {
        value.truncate(value.floor_char_boundary(value.len().min(usize::from(limit))));
        node.text = Some(value);
        let placeholder = state.placeholder.take();
        *state = Default::default();
        state.placeholder = placeholder;
        state.newline = Some(newline.to_owned());
    }
}

fn size([l, t, r, b]: Rect) -> [i32; 2] {
    [r.saturating_sub(l).max(0), b.saturating_sub(t).max(0)]
}

fn relative(rect: Rect, [l, t, _, _]: Rect) -> Rect {
    translate(rect, l.saturating_neg(), t.saturating_neg())
}

fn translate([l, t, r, b]: Rect, x: i32, y: i32) -> Rect {
    [
        l.saturating_add(x),
        t.saturating_add(y),
        r.saturating_add(x),
        b.saturating_add(y),
    ]
}

fn limits(text: Text<'_>, role: WindowRole) -> [f32; 2] {
    let [width, height] = hud::chat_max_size(text.profile);
    [
        if role == WindowRole::Chat {
            width
        } else {
            text.profile.float("hud.info.max_width").unwrap_or(0.3) as f32
        },
        height,
    ]
}

fn constrain(
    viewport: [u32; 2],
    request: Rect,
    start: Rect,
    minimum: [i32; 2],
    limits: [f32; 2],
    role: WindowRole,
) -> Rect {
    let [l, _, r, b] = start;
    let [width, height] = viewport.map(|v| v.min(i32::MAX as u32) as i32);
    let extent = if role == WindowRole::Chat {
        width.saturating_sub(l)
    } else {
        r
    };
    let [min_w, min_h] = minimum;
    let [limit_w, limit_h] = limits;
    let [w, h] = size(request);
    let w = w.clamp(
        min_w,
        ((width as f32 * limit_w).round() as i32).min(extent).max(min_w),
    );
    let h = h.clamp(
        min_h,
        ((height as f32 * limit_h).round() as i32).min(b).max(min_h),
    );
    let t = b.saturating_sub(h);
    if role == WindowRole::Chat {
        [l, t, l.saturating_add(w), b]
    } else {
        [r.saturating_sub(w), t, r, b]
    }
}
