//! M4 bindings, input, window views and saved chat geometry.

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::layout::{NodeKind, Rect, TextValue};
use cs_profile::engine::hud::{
    self, Action, ChatProtocolChannel, FollowEdge, HudString, TaskbarButton, WindowRole,
};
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
    /// The HUD-108 follow rules whose controls the layout has, in list order.
    follow: Vec<Follow>,
    /// Controls a follow rule named that the layout lacked, each warned about once.
    follow_warned: BTreeSet<String>,
}

/// A HUD-108 follow rule resolved to the window's controls (Q-1886); `offset` is in screen px.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Follow {
    control: NodeId,
    to: NodeId,
    edge: FollowEdge,
    offset: i32,
    keep_height: bool,
    left: bool,
    right: bool,
    /// HUD-108 (Q-2406): screen px added to `to`'s right edge with `right`.
    right_offset: i32,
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
            let scale = ui.scale().factor();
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
            // HUD-108 (Q-1886): the follow rules also run at the first layout, at the layout's size, as `place`
            // runs them after every resize.
            let rules = if role == WindowRole::Chat {
                hud::chat_follow(text.profile)
            } else {
                hud::info_follow(text.profile)
            };
            state.follow.clear();
            for rule in rules {
                let found = [&rule.control, &rule.to].map(|name| (name, lookup.find(tree, name)));
                if let [(_, Some(control)), (_, Some(to))] = found {
                    state.follow.push(Follow {
                        control,
                        to,
                        edge: rule.edge,
                        offset: (f64::from(rule.offset) * scale).round() as i32,
                        keep_height: rule.keep_height,
                        left: rule.left,
                        right: rule.right,
                        right_offset: (f64::from(rule.right_offset) * scale).round() as i32,
                    });
                    continue;
                }
                for (name, _) in found.into_iter().filter(|(_, id)| id.is_none()) {
                    if state.follow_warned.insert(name.clone()) {
                        tracing::warn!(
                            window = role.name(),
                            control = name.as_str(),
                            "a chat follow rule names a control the layout lacks; the rule is skipped"
                        );
                    }
                }
            }
            follow(tree, &state.follow);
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
                hits: Vec::new(),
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
                // HUD-108 (Q-2283): the layout's drag area starts a move beside the handles.
                drag_area: true,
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
        if self.available(index) {
            self.select(ui, windows, text, index);
        }
    }

    /// HUD-113: selects channel `index` whether or not it can send now. A channel button's click selects its channel
    /// as this does, outside a party too: it tests only the channel's filter (NQP-069, Q-1885).
    fn select(&mut self, ui: &mut WindowManager, windows: &Windows, text: Text<'_>, index: usize) {
        let Some(row) = self.channels.get(index) else {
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

    /// HUD-108A (Q-2405): the chat window's further buttons, as HUD-033's task-bar buttons. One with `show_when` is
    /// shown only while its terms hold (and its view shows it); a click on a shown one whose terms hold gives its row,
    /// at once, except `none`'s, which is drawn and does nothing.
    pub fn buttons_input(
        &self,
        ui: &mut WindowManager,
        windows: &Windows,
        text: Text<'_>,
        frame: &UiFrame,
        player: Player,
    ) -> Vec<TaskbarButton> {
        let role = WindowRole::Chat;
        let mut pressed = Vec::new();
        if self.buttons.is_empty() {
            return pressed;
        }
        let visible = windows.visible(ui, role);
        let Some(tree) = windows.tree_mut(ui, role) else {
            return pressed;
        };
        let lookup = Lookup::new(text.profile, role, tree, None);
        let view_hidden = self.windows.first().map(|window| &window.hidden);
        for row in &self.buttons {
            let Some(id) = lookup.find(tree, &row.control) else {
                continue;
            };
            if !row.show_when.is_empty() {
                let shown = row.show_when.iter().all(|term| player.matches(term));
                tree.set_hidden(
                    id,
                    !shown || view_hidden.is_some_and(|hidden| hidden.contains_key(&id)),
                );
            }
            if visible
                && row.action != Action::None
                && player.button_block(row).is_none()
                && tree.is_visible(id)
                && frame.events.contains(&UiEvent::Click { node: id })
            {
                pressed.push(row.clone());
            }
        }
        pressed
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
            if role == WindowRole::InfoBox {
                // HUD-109 (Q-2401): the chosen information tab's button is held down.
                for (i, tab) in self.info_tabs.iter().enumerate() {
                    if let Some(id) = lookup.find(tree, &tab.button) {
                        checked(tree, id, self.info_tab == i);
                    }
                }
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
                    // NQP-069 (Q-1885): the party channel's button is never disabled; outside a party it shows its
                    // up state, or down while selected, as every other channel button does.
                    checked(tree, id, self.selected == Some(index));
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
                    // HUD-114: the toggle shows the filter state, whether or not the channel can be used now.
                    checked(tree, id, self.filter_shown(index));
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
            // HUD-114: every channel's filter toggle flips its filter, also for a channel that cannot be used now
            // (the party channel outside a party); `requires` limits only sending (HUD-100, HUD-115).
            if let Some(row) = self.channels.get(i)
                && row
                    .filter_toggle
                    .as_deref()
                    .is_some_and(|button| clicked(ui, windows, text, role, frame, button))
            {
                let hidden = self.filter_shown(i);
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
                // HUD-114 and NQP-069 (Q-1885): the click tests only the channel's filter, not the party; a line typed
                // in the party channel outside a party is still not sent (`send`).
                if self.shown.get(i) != Some(&true) {
                    if let Some(id) = &row.blocked_text {
                        self.information(
                            windows.has_layout(ui, WindowRole::InfoBox),
                            Line {
                                text: text.format(id, &[]),
                                colour: 0xffffff00,
                            },
                            None,
                        );
                    }
                } else {
                    let whisper = Some(i) == self.whisper();
                    let prefix = row.prefix.clone();
                    self.select(ui, windows, text, i);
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
        // HUD-109 (Q-2401): choosing an information tab shows its groups from the newest line.
        for (i, tab) in self.info_tabs.iter().enumerate() {
            if clicked(ui, windows, text, WindowRole::InfoBox, frame, &tab.button) {
                self.info_tab = i;
                if let Some(output) = self.outputs.get_mut(1) {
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
        let info_groups = self.info_tab_groups();
        if let Some(output) = self.outputs.get_mut(1) {
            output.show_groups(info_groups);
        }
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
            // UIS-026: on the chat and message windows a saved position of exactly (0, 0) means "use the default
            // place", as if no position were saved (Q-1773).
            let default_place = row.is_some_and(|row| {
                ["x", "y"]
                    .into_iter()
                    .all(|key| row.get(key).and_then(toml::Value::as_integer) == Some(0))
            });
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
                let [x, y] = if default_place {
                    default_origin(role, region, [w, h])
                } else {
                    [x, y]
                };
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
        let root = self.root;
        let Some(window) = ui.window_mut(id) else { return };
        for (&id, geometry) in &self.geometry {
            // HUD-108 (Q-2000): a stretched control that a `keep_height` follow rule moves only widens; the rule
            // then moves it at its layout height.
            let kept = self
                .follow
                .iter()
                .any(|rule| rule.keep_height && rule.control == id);
            let grow = if kept { 0 } else { dy };
            if let Some(node) = window.tree.node_mut(id) {
                let adjust = |[l, t, r, b]: Rect| {
                    let mut rect = [l, t, r, b];
                    if geometry.stretch {
                        rect[2] = r.saturating_add(dx);
                        rect[3] = b.saturating_add(grow);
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
                node.drag = if Some(id) == root {
                    // HUD-108 (Q-2283): the window's own drag area keeps its size, and its place from the corner the
                    // resize keeps: the bottom-left in `chat`, the bottom-right in `info_box`.
                    geometry.drag.map(|[l, t, r, b]| {
                        let dx = if role == WindowRole::InfoBox { dx } else { 0 };
                        translate(
                            [
                                l.saturating_add(dx),
                                t.saturating_add(dy),
                                r.saturating_add(dx),
                                b.saturating_add(dy),
                            ],
                            x,
                            y,
                        )
                    })
                } else {
                    geometry.drag.map(adjust)
                };
                node.rect = adjust(geometry.rect);
            }
        }
        if let Some(root) = window.tree.root().and_then(|id| window.tree.node_mut(id)) {
            root.rect = region;
        }
        // HUD-108 (Q-1886): after the stretch, on the placed rects.
        follow(&mut window.tree, &self.follow);
    }
}

/// HUD-108 follow rules (Q-1886), in list order, so a rule sees the places earlier rules gave: the control's top
/// becomes `to`'s edge plus the offset. With `keep_height` the control moves, its bottom with it, and so does its
/// subtree, its hit and drag rects included, as any move of a control moves its children; a stretched control keeps
/// its layout height then, as `place` only widened it (Q-2000). Without it only the control's own top changes, and
/// the top of a hit or drag rect that shares that top edge with it; its children and any other hit or drag rect keep
/// the places the stretch gave them, since each control is placed on its own and a control that must move names its
/// own rule. Edge `none` leaves the top and bottom alone (Q-2282). With `left` the control's own left edge then
/// becomes `to`'s left edge, its right staying, and so does the left of a hit or drag rect sharing that left edge
/// (Q-2018); `right` does the same for the right edge, plus `right_offset` (Q-2282, Q-2406). Last, each direct child whose rectangle was the
/// control's own before the rule takes the control's new rectangle, with a hit or drag rect that was that rectangle
/// too (Q-2282: an entry's frame and text, a slider's track).
fn follow(tree: &mut UiTree, rules: &[Follow]) {
    for rule in rules {
        let Some(to) = tree.node(rule.to).map(|node| node.rect) else {
            continue;
        };
        let Some(before) = tree.node(rule.control).map(|node| node.rect) else {
            continue;
        };
        let shared: Vec<_> = tree
            .node(rule.control)
            .map(|node| node.children().to_vec())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|child| {
                let node = tree.node(child)?;
                (node.rect == before).then_some((child, node.hit == Some(before), node.drag == Some(before)))
            })
            .collect();
        if let Some(node) = tree.node_mut(rule.control) {
            let [to_left, _, to_right, _] = to;
            for (right, to) in [
                (false, to_left),
                (true, to_right.saturating_add(rule.right_offset)),
            ]
            .into_iter()
            .filter(|&(right, _)| if right { rule.right } else { rule.left })
            {
                let [left_edge, _, right_edge, _] = node.rect;
                let (side, edge) = (right, if right { right_edge } else { left_edge });
                node.rect = shift_side(node.rect, side, edge, to);
                node.hit = node.hit.map(|rect| shift_side(rect, side, edge, to));
                node.drag = node.drag.map(|rect| shift_side(rect, side, edge, to));
            }
        }
        let top = before[1];
        let dy = match rule.edge {
            FollowEdge::Top => to[1].saturating_add(rule.offset).saturating_sub(top),
            FollowEdge::Bottom => to[3].saturating_add(rule.offset).saturating_sub(top),
            FollowEdge::None => 0,
        };
        if dy != 0 {
            if rule.keep_height {
                let mut pending = vec![rule.control];
                while let Some(id) = pending.pop() {
                    let Some(node) = tree.node_mut(id) else { continue };
                    node.rect = translate(node.rect, 0, dy);
                    node.hit = node.hit.map(|rect| translate(rect, 0, dy));
                    node.drag = node.drag.map(|rect| translate(rect, 0, dy));
                    pending.extend_from_slice(node.children());
                }
            } else if let Some(node) = tree.node_mut(rule.control) {
                node.rect = shift_top(node.rect, top, dy);
                node.hit = node.hit.map(|rect| shift_top(rect, top, dy));
                node.drag = node.drag.map(|rect| shift_top(rect, top, dy));
            }
        }
        let Some(after) = tree.node(rule.control).map(|node| node.rect) else {
            continue;
        };
        for (child, hit, drag) in shared {
            if let Some(node) = tree.node_mut(child) {
                node.rect = after;
                if hit {
                    node.hit = Some(after);
                }
                if drag {
                    node.drag = Some(after);
                }
            }
        }
    }
}

/// `rect` with its left (`right` false) or right edge put at `to` when that edge is `edge`, the other kept.
fn shift_side([l, t, r, b]: Rect, right: bool, edge: i32, to: i32) -> Rect {
    if right && r == edge {
        [l, t, to, b]
    } else if !right && l == edge {
        [to, t, r, b]
    } else {
        [l, t, r, b]
    }
}

/// `rect` with its top moved by `dy` when that top is `top`, its bottom kept.
fn shift_top([l, t, r, b]: Rect, top: i32, dy: i32) -> Rect {
    let t = if t == top { t.saturating_add(dy) } else { t };
    [l, t, r, b]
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

/// Where a window of `size` sits at the default place `region` (Q-1773): the size changes as a resize does, so the
/// chat keeps the region's bottom-left corner and the message window its bottom-right corner.
fn default_origin(role: WindowRole, [l, _, r, b]: Rect, [w, h]: [i32; 2]) -> [i32; 2] {
    let x = if role == WindowRole::InfoBox {
        r.saturating_sub(w)
    } else {
        l
    };
    [x, b.saturating_sub(h)]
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use cs_formats::{
        layout::{self, registry},
        strings::Catalog,
    };
    use cs_profile::{
        MANIFEST_ID, MemorySource, Profile,
        engine::{engine_tables, profile_schema},
    };
    use cs_ui::{input::MouseButtonState, tree::ButtonVisual};

    use super::*;
    use crate::session::messages::{ChatChannel, ClientMessage};

    /// A 200 x 100 chat window. `anchor` stretches; `mover` and `grower` each have a drag rect and a child `part`
    /// (a child's layout rect is relative to its parent: `mover/part` sits at [62, 12, 70, 18], `grower/part` at
    /// [112, 80, 120, 88]).
    const LAYOUT: &str = "format=1\ndesign_size=[200,100]\n[root]\nkind='window'\nrect=[0,0,200,100]\n\
        [[root.children]]\nid='anchor'\nkind='window'\nrect=[0,40,50,60]\n\
        [[root.children]]\nid='mover'\nkind='window'\nrect=[60,10,100,20]\ndrag=[60,10,100,14]\n\
        [[root.children.children]]\nid='part'\nkind='window'\nrect=[2,2,10,8]\n\
        [[root.children]]\nid='grower'\nkind='window'\nrect=[110,5,150,90]\ndrag=[110,5,150,90]\n\
        [[root.children.children]]\nid='part'\nkind='window'\nrect=[2,75,10,83]\n\
        [[root.children]]\nid='chained'\nkind='window'\nrect=[160,0,190,10]\n\
        [[root.children]]\nid='img_sizechange'\nkind='image'\nrect=[186,0,200,14]\n\
        [[root.children]]\nid='btn_say'\nkind='button'\nrect=[0,90,20,100]\n\
        [[root.children]]\nid='btn_party'\nkind='button'\nrect=[24,90,44,100]\n";

    const FOLLOW: &str = "chat.stretch=['anchor']\nchat.follow=[\
        {control='mover',to='anchor',edge='bottom',offset=2,keep_height=true},\
        {control='grower',to='anchor',edge='top',offset=-10},\
        {control='chained',to='mover',edge='bottom',offset=1,keep_height=true}]";

    fn fixture(hud_values: &str) -> (Profile, Catalog, WindowManager, Windows) {
        fixture_with(LAYOUT, hud_values)
    }

    fn fixture_with(layout: &str, hud_values: &str) -> (Profile, Catalog, WindowManager, Windows) {
        fixture_in("[chat]\nlayout='ui/chat.cslayout'\n", layout, hud_values)
    }

    /// The windows `registry` names, all with `layout`.
    fn fixture_in(
        registry: &str,
        layout: &str,
        hud_values: &str,
    ) -> (Profile, Catalog, WindowManager, Windows) {
        let profile = Profile::load(
            &MemorySource::new()
                .with(
                    MANIFEST_ID,
                    "name='chat-window'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud']",
                )
                .with(registry::ASSET_ID, registry)
                .with(hud::FILE, hud_values),
            &profile_schema().unwrap(),
            &engine_tables().unwrap(),
        )
        .unwrap();
        let mut ui = WindowManager::new(
            registry::read(registry.as_bytes()).unwrap(),
            [800, 600],
            Default::default(),
        )
        .unwrap();
        ui.insert_layout(
            "ui/chat.cslayout".into(),
            layout::read(layout.as_bytes()).unwrap(),
        );
        let mut windows = Windows::default();
        windows.create(&mut ui, &profile, 1);
        (profile, Catalog::new("en").unwrap(), ui, windows)
    }

    /// The rect and drag rect of the chat window's control at `path`, relative to the window's top-left corner.
    fn placed(ui: &WindowManager, windows: &Windows, path: &[&str]) -> (Rect, Option<Rect>) {
        placed_in(ui, windows, WindowRole::Chat, path)
    }

    /// [placed] in the window of `role`.
    fn placed_in(
        ui: &WindowManager,
        windows: &Windows,
        role: WindowRole,
        path: &[&str],
    ) -> (Rect, Option<Rect>) {
        let window = ui.window(windows.id(role).unwrap()).unwrap();
        let node = window
            .tree
            .node(window.tree.find(path.iter().copied()).unwrap())
            .unwrap();
        (
            relative(node.rect, window.rect()),
            node.drag.map(|rect| relative(rect, window.rect())),
        )
    }

    fn player(in_party: bool) -> Player {
        Player {
            zone: 1,
            nation: 1,
            gm_level: 0,
            gm: false,
            sitting: false,
            still: true,
            helper_ready: false,
            party: in_party,
            in_party,
            party_leader: false,
            recruiting: false,
            running: None,
            party_invite_shown: false,
            marks: Default::default(),
        }
    }

    fn held(cursor: [f64; 2], events: Vec<UiEvent>) -> UiFrame {
        let mut frame = UiFrame {
            events,
            ..UiFrame::default()
        };
        frame.input.cursor = Some(CursorPosition {
            x: cursor[0],
            y: cursor[1],
        });
        frame.input.left = MouseButtonState {
            held: true,
            ..MouseButtonState::default()
        };
        frame
    }

    // HUD-108 (Q-1886): in list order each rule puts the control's top on the followed control's edge plus the
    // offset, at the first layout at the layout's size and again after every resize step, after the stretch.
    // `keep_height` moves the control with its subtree and drag rect; without it only the top moves (and a drag rect
    // sharing that top), the child staying where the stretch put it. `chained` follows `mover` after `mover` moved.
    #[test]
    fn hud_108_follow_rules_run_at_the_first_layout_and_after_each_resize_after_the_stretch() {
        let (profile, catalog, mut ui, windows) = fixture(FOLLOW);
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        let mut chat = Chat::new(&profile);
        chat.bind(&mut ui, &windows, text);
        chat.restore(&mut ui, &windows, text, None);
        let id = windows.id(WindowRole::Chat).unwrap();
        assert_eq!(super::size(ui.window(id).unwrap().rect()), [200, 100]);
        let layout_size = [
            (&["anchor"][..], ([0, 40, 50, 60], None)),
            (&["mover"], ([60, 62, 100, 72], Some([60, 62, 100, 66]))),
            (&["mover", "part"], ([62, 64, 70, 70], None)),
            (&["grower"], ([110, 30, 150, 90], Some([110, 30, 150, 90]))),
            (&["grower", "part"], ([112, 80, 120, 88], None)),
            (&["chained"], ([160, 73, 190, 83], None)),
        ];
        for (path, expected) in layout_size {
            assert_eq!(
                placed(&ui, &windows, path),
                expected,
                "{path:?} at the layout's size"
            );
        }

        // A drag of `img_sizechange` 30 px up grows the window by 30 px, keeping its bottom-left corner.
        ui.move_to(id, [100, 300]);
        let handle = windows
            .tree(&ui, WindowRole::Chat)
            .and_then(|tree| tree.find(["img_sizechange"]))
            .unwrap();
        let frames = [
            held([390.0, 305.0], vec![UiEvent::Down { node: handle }]),
            held([390.0, 275.0], Vec::new()),
        ];
        for frame in &frames {
            chat.resize_input(&mut ui, &windows, text, 0, frame);
        }
        assert_eq!(ui.window(id).unwrap().rect(), [100, 270, 300, 400]);
        let resized = [
            (&["anchor"][..], ([0, 40, 50, 90], None)),
            (&["mover"], ([60, 92, 100, 102], Some([60, 92, 100, 96]))),
            (&["mover", "part"], ([62, 94, 70, 100], None)),
            (&["grower"], ([110, 30, 150, 120], Some([110, 30, 150, 120]))),
            (&["grower", "part"], ([112, 110, 120, 118], None)),
            (&["chained"], ([160, 103, 190, 113], None)),
        ];
        for (path, expected) in resized {
            assert_eq!(placed(&ui, &windows, path), expected, "{path:?} after a resize");
        }

        // A saved size is a resize step too: once the resize is saved, another saved row is restored.
        let mut saved = toml::Table::new();
        assert!(chat.save(&ui, &windows, false, &mut saved));
        let saved: toml::Table = "chat = { x = 100, y = 200, w = 200, h = 150 }".parse().unwrap();
        chat.restore(&mut ui, &windows, text, Some(&saved));
        assert_eq!(ui.window(id).unwrap().rect(), [100, 200, 300, 350]);
        assert_eq!(placed(&ui, &windows, &["mover"]).0, [60, 112, 100, 122]);
        assert_eq!(placed(&ui, &windows, &["chained"]).0, [160, 123, 190, 133]);
        assert_eq!(placed(&ui, &windows, &["grower"]).0, [110, 30, 150, 140]);
    }

    // HUD-108 (Q-2000): in the chat window and the info box alike, a stretched control that a `keep_height` rule
    // moves widens with the window but keeps its layout height (its drag rect too), its top on the followed edge plus
    // the offset. Stretched controls without such a rule still grow in height: `wide` has no rule, and `tall`'s rule
    // moves only its top.
    #[test]
    fn hud_108_a_stretched_control_a_keep_height_rule_moves_keeps_its_layout_height() {
        const STRETCHED: &str = "format=1\ndesign_size=[200,100]\n[root]\nkind='window'\nrect=[0,0,200,100]\n\
            [[root.children]]\nid='anchor'\nkind='window'\nrect=[0,40,50,60]\n\
            [[root.children]]\nid='line'\nkind='image'\nrect=[0,20,120,27]\ndrag=[0,20,120,27]\n\
            [[root.children]]\nid='wide'\nkind='window'\nrect=[0,0,150,30]\n\
            [[root.children]]\nid='tall'\nkind='window'\nrect=[130,10,180,90]\n\
            [[root.children]]\nid='img_sizechange'\nkind='image'\nrect=[186,0,200,14]\n";
        const RULES: &str = "chat.stretch=['anchor','line','wide','tall']\n\
            chat.follow=[{control='line',to='anchor',edge='bottom',offset=2,keep_height=true},\
            {control='tall',to='anchor',edge='top',offset=-20}]\n\
            info.follow=[{control='line',to='anchor',edge='bottom',offset=2,keep_height=true},\
            {control='tall',to='anchor',edge='top',offset=-20}]";
        let registry = "[chat]\nlayout='ui/chat.cslayout'\n[info_box]\nlayout='ui/chat.cslayout'\n";
        let (profile, catalog, mut ui, windows) = fixture_in(registry, STRETCHED, RULES);
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        let mut chat = Chat::new(&profile);
        chat.bind(&mut ui, &windows, text);
        chat.restore(&mut ui, &windows, text, None);
        // A drag of `img_sizechange` 30 px up and 30 px outwards grows each window by 30 px each way: the chat
        // window's top and right edges move, the info box's top and left edges.
        let drags = [
            (WindowRole::Chat, [420.0, 275.0], [100, 270, 330, 400]),
            (WindowRole::InfoBox, [360.0, 275.0], [70, 270, 300, 400]),
        ];
        for (index, (role, to, region)) in drags.into_iter().enumerate() {
            let layout_size = [
                (&["anchor"][..], ([0, 40, 50, 60], None)),
                (&["line"], ([0, 62, 120, 69], Some([0, 62, 120, 69]))),
                (&["wide"], ([0, 0, 150, 30], None)),
                (&["tall"], ([130, 20, 180, 90], None)),
            ];
            for (path, expected) in layout_size {
                assert_eq!(
                    placed_in(&ui, &windows, role, path),
                    expected,
                    "{role:?} {path:?} at the layout's size"
                );
            }

            let id = windows.id(role).unwrap();
            ui.move_to(id, [100, 300]);
            let handle = windows
                .tree(&ui, role)
                .and_then(|tree| tree.find(["img_sizechange"]))
                .unwrap();
            let frames = [
                held([390.0, 305.0], vec![UiEvent::Down { node: handle }]),
                held(to, Vec::new()),
            ];
            for frame in &frames {
                chat.resize_input(&mut ui, &windows, text, index, frame);
            }
            assert_eq!(ui.window(id).unwrap().rect(), region, "{role:?}");
            let resized = [
                (&["anchor"][..], ([0, 40, 80, 90], None)),
                (&["line"], ([0, 92, 150, 99], Some([0, 92, 150, 99]))),
                (&["wide"], ([0, 0, 180, 60], None)),
                (&["tall"], ([130, 20, 210, 120], None)),
            ];
            for (path, expected) in resized {
                assert_eq!(
                    placed_in(&ui, &windows, role, path),
                    expected,
                    "{role:?} {path:?} after a resize"
                );
            }
        }
    }

    // HUD-108 (Q-2018): a rule with `left` also puts the control's left edge on the followed control's left edge,
    // its right kept: at the layout's size and after a resize, after the stretch. A drag rect sharing that left edge
    // moves with it; `other`'s drag rect, starting further right, and its child `part` stay. Without `left` (the chat
    // window's rules here) the left edge stays where the stretch put it.
    #[test]
    fn hud_108_a_follow_rule_with_left_puts_the_control_s_left_edge_on_the_followed_control_s() {
        const BOX: &str = "format=1\ndesign_size=[200,100]\n[root]\nkind='window'\nrect=[0,0,200,100]\n\
            [[root.children]]\nid='img_sizechange'\nkind='image'\nrect=[0,0,14,14]\n\
            [[root.children]]\nid='text_message'\nkind='text'\nfont={role='ui',size=12}\nrect=[1,14,190,100]\ndrag=[1,14,190,30]\n\
            [[root.children]]\nid='other'\nkind='window'\nrect=[3,16,50,30]\ndrag=[10,16,50,30]\n\
            [[root.children.children]]\nid='part'\nkind='window'\nrect=[0,2,8,8]\n";
        const RULES: &str = "chat.stretch=['text_message']\n\
            chat.follow=[{control='text_message',to='img_sizechange',edge='bottom'},\
            {control='other',to='img_sizechange',edge='bottom',offset=2,keep_height=true}]\n\
            info.follow=[{control='text_message',to='img_sizechange',edge='bottom',left=true},\
            {control='other',to='img_sizechange',edge='bottom',offset=2,keep_height=true,left=true}]";
        let registry = "[chat]\nlayout='ui/chat.cslayout'\n[info_box]\nlayout='ui/chat.cslayout'\n";
        let (profile, catalog, mut ui, windows) = fixture_in(registry, BOX, RULES);
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        let mut chat = Chat::new(&profile);
        chat.bind(&mut ui, &windows, text);
        chat.restore(&mut ui, &windows, text, None);
        let at_layout = |role| {
            [
                (&["text_message"][..], ([0, 14, 190, 100], Some([0, 14, 190, 30]))),
                (&["other"], ([0, 16, 50, 30], Some([10, 16, 50, 30]))),
                (&["other", "part"], ([3, 18, 11, 24], None)),
            ]
            .map(|(path, (mut rect, mut drag))| {
                if role == WindowRole::Chat {
                    let layout_left = if path == ["text_message"] { 1 } else { 3 };
                    rect[0] = layout_left;
                    drag = drag.map(|[l, t, r, b]| [if path == ["text_message"] { 1 } else { l }, t, r, b]);
                }
                (path, (rect, drag))
            })
        };
        for role in [WindowRole::Chat, WindowRole::InfoBox] {
            for (path, expected) in at_layout(role) {
                assert_eq!(
                    placed_in(&ui, &windows, role, path),
                    expected,
                    "{role:?} {path:?} at the layout's size"
                );
            }
        }

        // The info box grows 30 px up and 30 px to the left, its handle staying at its top-left: the stretch widens
        // `text_message` and moves `other` 30 px right and down; the rules put both lefts back on the handle's, and
        // `other` (with its child and drag rect) back under the handle.
        let id = windows.id(WindowRole::InfoBox).unwrap();
        ui.move_to(id, [100, 300]);
        let handle = windows
            .tree(&ui, WindowRole::InfoBox)
            .and_then(|tree| tree.find(["img_sizechange"]))
            .unwrap();
        let frames = [
            held([105.0, 305.0], vec![UiEvent::Down { node: handle }]),
            held([75.0, 275.0], Vec::new()),
        ];
        for frame in &frames {
            chat.resize_input(&mut ui, &windows, text, 1, frame);
        }
        assert_eq!(ui.window(id).unwrap().rect(), [70, 270, 300, 400]);
        let handle_left = placed_in(&ui, &windows, WindowRole::InfoBox, &["img_sizechange"]).0[0];
        let resized = [
            (
                &["text_message"][..],
                ([handle_left, 14, 220, 130], Some([handle_left, 14, 220, 60])),
            ),
            (&["other"], ([handle_left, 16, 80, 30], Some([40, 16, 80, 30]))),
            (&["other", "part"], ([33, 18, 41, 24], None)),
        ];
        for (path, expected) in resized {
            assert_eq!(
                placed_in(&ui, &windows, WindowRole::InfoBox, path),
                expected,
                "{path:?} after a resize"
            );
        }
    }

    // HUD-108 (Q-2282): `right` puts the control's right edge on the followed control's right edge, its left kept,
    // and edge "none" leaves its top and bottom (and ignores `offset` and `keep_height`): at the layout's size and
    // after a resize, after the stretch. The children whose rectangle was the control's (`frame`, `text`) take its
    // new rectangle; `label` stays. `bar` follows `line_box`'s bottom and right edge, with its drag rect sharing both.
    #[test]
    fn hud_108_q2282_right_and_edge_none_rules_and_the_children_sharing_the_rectangle() {
        const ENTRY: &str = "format=1\ndesign_size=[200,100]\n[root]\nkind='window'\nrect=[0,0,200,100]\n\
            [[root.children]]\nid='img_sizechange'\nkind='image'\nrect=[186,0,200,14]\n\
            [[root.children]]\nid='line_box'\nkind='window'\nrect=[10,60,150,75]\n\
            [[root.children.children]]\nid='frame'\nkind='window'\nrect=[0,0,140,15]\n\
            [[root.children.children]]\nid='text'\nkind='window'\nrect=[0,0,140,15]\n\
            [[root.children.children]]\nid='label'\nkind='window'\nrect=[2,2,20,12]\n\
            [[root.children]]\nid='bar'\nkind='window'\nrect=[10,80,150,90]\ndrag=[10,80,150,90]\n";
        const RULES: &str = "chat.follow=[\
            {control='line_box',to='img_sizechange',edge='none',offset=5,keep_height=true,right=true},\
            {control='bar',to='line_box',edge='bottom',offset=1,right=true}]";
        let (profile, catalog, mut ui, windows) = fixture_with(ENTRY, RULES);
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        let mut chat = Chat::new(&profile);
        chat.bind(&mut ui, &windows, text);
        chat.restore(&mut ui, &windows, text, None);
        let expect = |ui: &WindowManager, right: i32, dy: i32, when: &str| {
            let entry = [10, 60 + dy, right, 75 + dy];
            let bar = [10, 76 + dy, right, 90 + dy];
            for (path, expected) in [
                (&["line_box"][..], (entry, None)),
                (&["line_box", "frame"], (entry, None)),
                (&["line_box", "text"], (entry, None)),
                (&["line_box", "label"], ([12, 62 + dy, 30, 72 + dy], None)),
                (&["bar"], (bar, Some(bar))),
            ] {
                assert_eq!(placed(ui, &windows, path), expected, "{path:?} {when}");
            }
        };
        expect(&ui, 200, 0, "at the layout's size");

        // A drag of `img_sizechange` 30 px up and right grows the window by 30 px each way, its handle going right.
        let id = windows.id(WindowRole::Chat).unwrap();
        ui.move_to(id, [100, 300]);
        let handle = windows
            .tree(&ui, WindowRole::Chat)
            .and_then(|tree| tree.find(["img_sizechange"]))
            .unwrap();
        let frames = [
            held([390.0, 305.0], vec![UiEvent::Down { node: handle }]),
            held([420.0, 275.0], Vec::new()),
        ];
        for frame in &frames {
            chat.resize_input(&mut ui, &windows, text, 0, frame);
        }
        assert_eq!(ui.window(id).unwrap().rect(), [100, 270, 330, 400]);
        expect(&ui, 230, 30, "after a resize");
    }

    // HUD-108 (Q-2406): with `right`, `right_offset` is added to `to`'s right edge; the child sharing the control's
    // rectangle takes the new one, and a rule without it keeps `to`'s edge.
    #[test]
    fn hud_108_q2406_right_offset_moves_the_right_edge_from_the_followed_edge() {
        const ENTRY: &str = "format=1\ndesign_size=[200,100]\n[root]\nkind='window'\nrect=[0,0,200,100]\n\
            [[root.children]]\nid='img_sizechange'\nkind='image'\nrect=[186,0,200,14]\n\
            [[root.children]]\nid='line_out'\nkind='window'\nrect=[10,20,150,55]\n\
            [[root.children.children]]\nid='rows'\nkind='window'\nrect=[0,0,140,35]\n\
            [[root.children]]\nid='bar'\nkind='window'\nrect=[10,60,150,75]\n";
        const RULES: &str = "chat.follow=[\
            {control='line_out',to='img_sizechange',edge='none',right=true,right_offset=-25},\
            {control='bar',to='img_sizechange',edge='none',right=true}]";
        let (profile, catalog, mut ui, windows) = fixture_with(ENTRY, RULES);
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        let mut chat = Chat::new(&profile);
        chat.bind(&mut ui, &windows, text);
        chat.restore(&mut ui, &windows, text, None);
        assert_eq!(placed(&ui, &windows, &["line_out"]).0, [10, 20, 175, 55]);
        assert_eq!(placed(&ui, &windows, &["line_out", "rows"]).0, [10, 20, 175, 55]);
        assert_eq!(placed(&ui, &windows, &["bar"]).0, [10, 60, 200, 75]);
    }

    // HUD-108 (Q-2283): the window's own drag area keeps its size on a resize and its place from the corner the
    // resize keeps: the bottom-left in the chat window, the bottom-right in the info box.
    #[test]
    fn hud_108_q2283_the_drag_area_keeps_its_size_and_corner_on_a_resize() {
        const STRIP: &str = "format=1\ndesign_size=[200,100]\n[root]\nkind='window'\nrect=[0,0,200,100]\n\
            drag=[20,0,180,12]\n\
            [[root.children]]\nid='img_sizechange'\nkind='image'\nrect=[186,0,200,14]\n";
        let registry = "[chat]\nlayout='ui/chat.cslayout'\n[info_box]\nlayout='ui/chat.cslayout'\n";
        let (profile, catalog, mut ui, windows) = fixture_in(registry, STRIP, "");
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        let mut chat = Chat::new(&profile);
        chat.bind(&mut ui, &windows, text);
        chat.restore(&mut ui, &windows, text, None);
        for (index, role, to, region, strip) in [
            (
                0,
                WindowRole::Chat,
                [420.0, 275.0],
                [100, 270, 330, 400],
                [20, 30, 180, 42],
            ),
            (
                1,
                WindowRole::InfoBox,
                [360.0, 275.0],
                [70, 270, 300, 400],
                [50, 30, 210, 42],
            ),
        ] {
            let id = windows.id(role).unwrap();
            ui.move_to(id, [100, 300]);
            let handle = windows
                .tree(&ui, role)
                .and_then(|tree| tree.find(["img_sizechange"]))
                .unwrap();
            let frames = [
                held([390.0, 305.0], vec![UiEvent::Down { node: handle }]),
                held(to, Vec::new()),
            ];
            for frame in &frames {
                chat.resize_input(&mut ui, &windows, text, index, frame);
            }
            let window = ui.window(id).unwrap();
            assert_eq!(window.rect(), region, "{role:?}");
            let root = window.tree.node(window.tree.root().unwrap()).unwrap();
            assert_eq!(
                root.drag.map(|rect| relative(rect, region)),
                Some(strip),
                "{role:?}"
            );
        }
    }

    // HUD-108, HUD-002 (Q-1968): a rule names a nested control by its qualified path, as a chat window's scroll up
    // button sits in its scroll bar (`scroll/btn_scroll_Up`): the button follows the filter button's bottom with its
    // height, and the bar's top follows the same edge, its children kept.
    #[test]
    fn hud_108_a_follow_rule_names_a_nested_control_by_its_qualified_path() {
        const NESTED: &str = "format=1\ndesign_size=[200,100]\n[root]\nkind='window'\nrect=[0,0,200,100]\n\
            [[root.children]]\nid='base_chat'\nkind='window'\nrect=[0,0,200,100]\n\
            [[root.children.children]]\nid='img_sizechange'\nkind='image'\nrect=[186,0,200,11]\n\
            [[root.children.children]]\nid='btn_filter'\nkind='button'\nrect=[2,1,18,16]\n\
            [[root.children.children]]\nid='scroll'\nkind='scrollbar'\nrect=[0,17,21,90]\n\
            [[root.children.children.children]]\nid='btn_scroll_Up'\nkind='button'\nrect=[2,2,17,17]\n";
        const RULES: &str = "chat.follow=[\
            {control='btn_filter',to='img_sizechange',edge='top',offset=3,keep_height=true},\
            {control='scroll/btn_scroll_Up',to='btn_filter',edge='bottom',offset=3,keep_height=true},\
            {control='scroll',to='btn_filter',edge='bottom',offset=-3}]";
        let (profile, catalog, mut ui, windows) = fixture_with(NESTED, RULES);
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        let mut chat = Chat::new(&profile);
        chat.bind(&mut ui, &windows, text);
        chat.restore(&mut ui, &windows, text, None);
        assert_eq!(
            placed(&ui, &windows, &["base_chat", "btn_filter"]).0,
            [2, 3, 18, 18]
        );
        assert_eq!(
            placed(&ui, &windows, &["base_chat", "scroll", "btn_scroll_Up"]).0,
            [2, 21, 17, 36]
        );
        assert_eq!(placed(&ui, &windows, &["base_chat", "scroll"]).0, [0, 15, 21, 90]);
    }

    /// Collects the messages of the events logged while it is the default subscriber.
    struct Messages(std::sync::Mutex<Vec<String>>);

    struct Message(String);

    impl tracing::field::Visit for Message {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            if field.name() == "message" {
                self.0.push_str(&format!("{value:?}"));
            }
        }
    }

    impl tracing::Subscriber for Messages {
        fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            let mut message = Message(String::new());
            event.record(&mut message);
            if let Ok(mut messages) = self.0.lock() {
                messages.push(message.0);
            }
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    // HUD-108 (Q-1886): a rule naming a control the layout lacks is skipped and warned about once, however often the
    // window is laid out; the other rules still run.
    #[test]
    fn hud_108_a_follow_rule_naming_a_missing_control_is_skipped_with_one_warning() {
        if !crate::test_process::alone(concat!(
            module_path!(),
            "::hud_108_a_follow_rule_naming_a_missing_control_is_skipped_with_one_warning"
        )) {
            return;
        }
        let (profile, catalog, mut ui, windows) = fixture(
            "chat.follow=[{control='absent',to='anchor',edge='top'},\
             {control='mover',to='anchor',edge='top',keep_height=true}]",
        );
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        let mut chat = Chat::new(&profile);
        let messages = std::sync::Arc::new(Messages(std::sync::Mutex::new(Vec::new())));
        tracing::subscriber::with_default(messages.clone(), || {
            chat.bind(&mut ui, &windows, text);
            chat.bind(&mut ui, &windows, text);
        });
        let warnings = messages
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|message| message.contains("follow rule"))
            .count();
        assert_eq!(warnings, 1);
        assert_eq!(placed(&ui, &windows, &["mover"]).0, [60, 40, 100, 50]);
    }

    fn party_fixture(shown: bool) -> (Profile, Catalog, WindowManager, Windows) {
        fixture(&format!(
            "chat.channels=[{{name='say',receive=['say'],send='say',button='btn_say'}},\
             {{name='party',receive=['party'],send='party',prefix='%',requires='party',button='btn_party',\
             blocked_text='hud.fixture.party_hidden',shown={shown}}}]"
        ))
    }

    // NQP-069 (Q-1885): outside a party the party channel's button is not disabled and shows its up state; a click
    // selects the channel as in a party, but a line typed in it is still not sent until the player is in a party.
    #[test]
    fn nqp_069_party_button_outside_a_party_selects_its_channel_but_sends_nothing() {
        let (profile, catalog, mut ui, windows) = party_fixture(true);
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        let mut chat = Chat::new(&profile);
        chat.bind(&mut ui, &windows, text);
        let party = chat.channel("party").unwrap();
        let button = windows
            .tree(&ui, WindowRole::Chat)
            .and_then(|tree| tree.find(["btn_party"]))
            .unwrap();
        // Disabled, drawn state and held down.
        let state = |ui: &WindowManager| {
            let node = windows.tree(ui, WindowRole::Chat).unwrap().node(button).unwrap();
            let down = matches!(&node.control, ControlState::Button(state) if state.checked());
            (node.disabled, node.button_visual, down)
        };
        assert_eq!(state(&ui), (false, ButtonVisual::Normal, false));

        let click = UiFrame {
            events: vec![UiEvent::Click { node: button }],
            ..UiFrame::default()
        };
        chat.input(&mut ui, &windows, text, &click, &[], player(false), None, false);
        assert_eq!(chat.selected, Some(party));
        assert!(matches!(state(&ui), (false, _, true)));
        assert!(chat.submit(text, "hello".into(), player(false)).is_none());
        chat.set_party_available(false);
        assert_eq!(
            chat.selected,
            Some(party),
            "an update without a party keeps the selection"
        );

        chat.set_party_available(true);
        assert!(matches!(
            chat.submit(text, "hello".into(), player(true)),
            Some(Intent::Send(ClientMessage::ChatSend {
                channel: ChatChannel::Party,
                ..
            }))
        ));
    }

    // NQP-069 and HUD-114 (Q-1885): with the party channel's filter off, a click on its button outside a party prints
    // its blocked text and leaves the selection.
    #[test]
    fn nqp_069_party_button_with_its_filter_off_prints_the_blocked_text() {
        let (profile, catalog, mut ui, windows) = party_fixture(false);
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        let mut chat = Chat::new(&profile);
        chat.bind(&mut ui, &windows, text);
        let button = windows
            .tree(&ui, WindowRole::Chat)
            .and_then(|tree| tree.find(["btn_party"]))
            .unwrap();
        let selected = chat.selected;
        let blocked = |chat: &Chat| chat.lines(false).filter(|line| line.colour == 0xffffff00).count();
        assert_eq!(blocked(&chat), 0);
        let click = UiFrame {
            events: vec![UiEvent::Click { node: button }],
            ..UiFrame::default()
        };
        chat.input(&mut ui, &windows, text, &click, &[], player(false), None, false);
        assert_eq!(blocked(&chat), 1);
        assert_eq!(chat.selected, selected);
    }
}
