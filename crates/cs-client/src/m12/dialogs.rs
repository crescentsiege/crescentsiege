//! Shared window and reply handling for the ruler and castle NPCs.

use std::collections::BTreeMap;

use cs_formats::{layout::WindowStyle, strings::format::Value};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    input::{KeyboardEvent, LogicalKey, NamedKey},
    tree::UiNode,
    windows::WindowId,
};

use super::{FrontRuntime, siege_runtime::FEE_PROMPT};
use crate::session::{
    messages::{ClientMessage, EntityId, ItemCode, NpcWindow, ServerMessage},
    war::ClientMessage as Request,
};

pub(super) const RULER_WINDOWS: &[&str] = &[
    "ruler_box",
    "ruler_choice",
    "election",
    "election_nominate",
    "election_list",
    "election_board",
    "election_plan",
    "treasury",
    "tax_rate",
    "introduction",
];

pub(super) const CASTLE_WINDOWS: &[&str] = &[
    "castle_guard",
    "siege_applicants",
    "siege_defenders",
    "siege_schedule",
    "castle_admin",
    "castle_tariff",
    "castle_collect",
    "castle_rate_message",
    "castle_rate",
    "confirm_box",
    "cloak_list",
    "cloak_shop",
    "cloak_palette",
    "catapult",
];

#[derive(Default)]
pub(super) struct Dialogs {
    owners: BTreeMap<&'static str, EntityId>,
    waiting: BTreeMap<&'static str, Wait>,
}

struct Wait {
    message: &'static str,
    op: &'static str,
    until: f64,
}

impl Wait {
    fn keeps_closed_dialog(&self, name: &str) -> bool {
        matches!(
            (name, self.op),
            ("introduction", "write_introduction")
                | ("castle_rate", "set_rate")
                | ("castle_tariff", "set_fee")
                | ("ruler_choice", _)
        )
    }
}

/// UIS-023 (Q-2473, Q-2484): the window each of this spec's child dialogs (WKC-002) asks for. `castle_rate` replaces
/// `castle_rate_message` and asks for the tariff. `arena_create` is the list's; `arena_message` belongs to the arena
/// window that opened it, which only the arena knows (`arena_message_owner`). The tax rate and the introduction are
/// windows of their own, not the treasury's children (WKC-098, WKC-099, Q-2584).
pub(super) fn war_dialog_owner(name: &str) -> Option<&'static str> {
    Some(match name {
        "confirm_box" => "siege_applicants",
        "castle_collect" => "castle_admin",
        "castle_rate_message" | "castle_rate" => "castle_tariff",
        "arena_password" | "arena_create" => "arena_list",
        "arena_count" => "arena_lobby",
        _ => return None,
    })
}

pub(super) fn key(frame: &UiFrame, named: NamedKey) -> bool {
    frame.input.keyboard.iter().any(|event| {
        matches!(event, KeyboardEvent::Key(key) if key.state == cs_ui::input::ButtonState::Pressed && key.logical == LogicalKey::Named(named))
    })
}

impl FrontRuntime {
    pub(super) fn war_dialog_ids(&self) -> impl Iterator<Item = WindowId> + '_ {
        RULER_WINDOWS
            .iter()
            .chain(CASTLE_WINDOWS)
            .filter(|&&name| name != "confirm_box" || self.war.dialogs.owners.contains_key(name))
            .filter_map(|name| self.war_window(name))
    }

    pub(in crate::front) fn war_takes_key(
        windows: &cs_ui::windows::WindowManager,
        event: &KeyboardEvent,
    ) -> bool {
        let KeyboardEvent::Key(event) = event else {
            return false;
        };
        let LogicalKey::Named(key) = event.logical else {
            return false;
        };
        let focused = windows
            .focused_target()
            .and_then(|id| windows.window(id))
            .map(|window| window.name());
        match focused {
            Some(
                "ruler_choice"
                | "ruler_box"
                | "introduction"
                | "election_plan"
                | "castle_collect"
                | "castle_rate_message",
            ) => key == NamedKey::Enter,
            Some("election_board") => matches!(
                key,
                NamedKey::Enter
                    | NamedKey::ArrowUp
                    | NamedKey::ArrowDown
                    | NamedKey::ArrowLeft
                    | NamedKey::ArrowRight
            ),
            Some("castle_rate") => matches!(
                key,
                NamedKey::Enter
                    | NamedKey::ArrowUp
                    | NamedKey::ArrowDown
                    | NamedKey::ArrowLeft
                    | NamedKey::ArrowRight
                    | NamedKey::PageUp
                    | NamedKey::PageDown
            ),
            Some("cloak_shop") => matches!(key, NamedKey::ArrowLeft | NamedKey::ArrowRight),
            _ => false,
        }
    }

    pub(in crate::front) fn block_ruler_pointer(&mut self) -> Vec<(WindowId, bool)> {
        if !self.war_visible("ruler_choice") && !self.war_visible("ruler_box") {
            return Vec::new();
        }
        let ids: Vec<_> = RULER_WINDOWS
            .iter()
            .skip(2)
            .filter_map(|name| self.war_window(name))
            .collect();
        ids.into_iter()
            .map(|id| (id, self.ui.windows.suspend_pointer(id, true)))
            .collect()
    }

    pub(super) fn war_show(&mut self, name: &'static str, npc: Option<EntityId>) -> bool {
        let Some(id) = self.war_window(name) else {
            return false;
        };
        if let Some(npc) = npc {
            self.war.dialogs.owners.insert(name, npc);
        } else {
            self.war.dialogs.owners.remove(name);
        }
        self.war.dialogs.waiting.remove(name);
        // WKC-098, WKC-099 (Q-2584): the tax rate opens as an ordinary window that hides the treasury and every
        // other window; the introduction hides the treasury by its `hides_others`. The NPC stays the owner of
        // either, so the conversation goes on and closing the last of them sends WKC-002's `NpcWindowClose`.
        let styles: &[WindowStyle] = match name {
            "treasury" | "tax_rate" | "castle_guard" => &[WindowStyle::HidesOthers, WindowStyle::HideOnMove],
            "election" | "introduction" => &[WindowStyle::HideOnMove],
            "ruler_box" | "ruler_choice" | "confirm_box" => &[WindowStyle::AlwaysOnTop],
            // WKC-108A (Q-2422): with its entries the palette takes the keyboard.
            "cloak_palette" if self.cloak_palette_entries() => &[WindowStyle::AlwaysOnTop],
            "cloak_palette" => &[WindowStyle::AlwaysOnTop, WindowStyle::NeverFocus],
            _ => &[],
        };
        for &style in styles {
            self.ui.windows.add_layout_style(id, style);
        }
        // UIS-023 (Q-2473): a child dialog of a shown owner hides no window and hides with its owner.
        let owner = war_dialog_owner(name).and_then(|owner| self.war_window(owner));
        if !owner.is_some_and(|owner| self.ui.windows.show_child(id, owner, false)) {
            self.ui.windows.show(id, false);
        }
        if matches!(name, "election" | "treasury" | "castle_guard" | "cloak_list") {
            self.war_centre(id, None);
        }
        true
    }

    pub(super) fn war_centre(&mut self, id: WindowId, y: Option<i32>) {
        if let Some(window) = self.ui.windows.window(id) {
            let [l, t, r, b] = window.rect();
            let [width, height] = self.ui.windows.viewport().map(|value| value as i32);
            self.ui
                .windows
                .move_to(id, [(width - (r - l)) / 2, y.unwrap_or((height - (b - t)) / 2)]);
        }
    }

    pub(super) fn war_hide(&mut self, name: &str) {
        if let Some(id) = self.war_window(name) {
            self.ui.windows.hide_immediately(id);
        }
    }

    pub(super) fn war_dismiss(&mut self, name: &str) {
        self.war.dialogs.waiting.remove(name);
        self.war_hide(name);
    }

    pub(super) fn war_visible(&self, name: &str) -> bool {
        self.war_window(name)
            .and_then(|id| self.ui.windows.window(id))
            .is_some_and(|window| window.visible())
    }

    pub(super) fn war_active(&self, name: &str) -> bool {
        self.war_accepts_input(name) && !self.war.dialogs.waiting.contains_key(name)
    }

    fn war_accepts_input(&self, name: &str) -> bool {
        self.war_window(name)
            .and_then(|id| self.ui.windows.window(id))
            .is_some_and(|window| window.accepts_input())
    }

    pub(super) fn war_focused(&self, name: &str) -> bool {
        self.war_active(name) && self.war_window(name) == self.ui.windows.focused_target()
    }

    pub(super) fn war_npc(&self, name: &str) -> Option<EntityId> {
        self.war.dialogs.owners.get(name).copied()
    }

    pub(super) fn war_control(&self, name: &str, path: &str) -> Option<NodeId> {
        self.hud.as_ref()?.m12_control(name, path)
    }

    pub(super) fn war_node(&self, name: &str, path: &str) -> Option<&UiNode> {
        self.ui
            .windows
            .window(self.war_window(name)?)?
            .tree
            .node(self.war_control(name, path)?)
    }

    pub(super) fn war_node_mut(&mut self, name: &str, path: &str) -> Option<&mut UiNode> {
        let (id, node) = (self.war_window(name)?, self.war_control(name, path)?);
        self.ui.windows.window_mut(id)?.tree.node_mut(node)
    }

    pub(super) fn war_text_set(&mut self, name: &str, path: &str, text: String) {
        if let Some(node) = self.war_node_mut(name, path) {
            node.text = Some(text);
        }
    }

    pub(super) fn war_entry(&mut self, name: &str, path: &str, text: String) {
        self.war_text_set(name, path, text);
        if let (Some(id), Some(node)) = (self.war_window(name), self.war_control(name, path))
            && let Some(window) = self.ui.windows.window_mut(id)
        {
            window.tree.focus_entry(Some(node));
        }
    }

    pub(super) fn war_hidden(&mut self, name: &str, path: &str, hidden: bool) {
        if let (Some(id), Some(node)) = (self.war_window(name), self.war_control(name, path))
            && let Some(window) = self.ui.windows.window_mut(id)
        {
            window.tree.set_hidden(node, hidden);
        }
    }

    pub(super) fn war_pressed(&self, frame: &UiFrame, name: &str, path: &str) -> bool {
        let Some(id) = self.war_window(name) else {
            return false;
        };
        let Some(node) = self.war_control(name, path) else {
            return false;
        };
        self.ui.windows.window(id).is_some_and(|window| {
            window.tree.is_visible(node) && window.tree.node(node).is_some_and(|node| !node.disabled)
        }) && frame.events.iter().any(|event| {
            matches!(event,
                UiEvent::Click { node: clicked } | UiEvent::Toggled { node: clicked, .. } if *clicked == node)
        })
    }

    pub(super) fn war_grouped(&self, amount: u64) -> String {
        let digits = amount.to_string();
        let separator = self.content.profile.str("wkc.number.group").unwrap_or(",");
        let mut formatted = String::new();
        for (i, digit) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                formatted.push_str(separator);
            }
            formatted.push(digit);
        }
        formatted
    }

    pub(super) fn send_war(&mut self, request: Request) -> bool {
        if self.screen != super::Screen::World || !self.world_connected || self.pending_screen.is_some() {
            return false;
        }
        match self.queue_message(crate::front::session::OutboxMessage::M12(request)) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(%error, "war request failed");
                false
            }
        }
    }

    pub(super) fn war_request(
        &mut self,
        name: &'static str,
        message: &'static str,
        op: &'static str,
        request: Request,
    ) -> bool {
        if self.war.dialogs.waiting.contains_key(name) || !self.send_war(request) {
            return false;
        }
        let until = self.time.now + self.content.profile.float("wkc.wait_timeout").unwrap_or(10.0);
        self.war.dialogs.waiting.insert(name, Wait { message, op, until });
        true
    }

    pub(super) fn war_reply(&mut self, message: &str, op: &str) -> Option<&'static str> {
        let name = self
            .war
            .dialogs
            .waiting
            .iter()
            .filter(|(name, wait)| {
                wait.message == message
                    && wait.op == op
                    && (self.war_accepts_input(name) || wait.keeps_closed_dialog(name))
            })
            .min_by(|(_, left), (_, right)| left.until.total_cmp(&right.until))
            .map(|(&name, _)| name)?;
        self.war.dialogs.waiting.remove(name);
        Some(name)
    }

    pub(super) fn war_expire_waits(&mut self) {
        let now = self.time.now;
        let timed_out = self
            .war
            .dialogs
            .waiting
            .values()
            .filter(|wait| now >= wait.until)
            .count();
        self.war.dialogs.waiting.retain(|_, wait| now < wait.until);
        for _ in 0..timed_out {
            let text = self.war_format("wkc.no_reply", &[]);
            self.war_line(text, u32::MAX, false);
        }
    }

    pub(super) fn war_prune_dialogs(&mut self) {
        // Keep the NPC context while a closed editor is waiting for its reply.
        let closed: Vec<_> = self
            .war
            .dialogs
            .owners
            .iter()
            .filter(|(name, _)| {
                !self.war_accepts_input(name)
                    && !self
                        .war
                        .dialogs
                        .waiting
                        .get(*name)
                        .is_some_and(|wait| wait.keeps_closed_dialog(name))
            })
            .map(|(&name, &npc)| (name, npc))
            .collect();
        for (name, _) in &closed {
            self.war.dialogs.owners.remove(name);
            self.war.dialogs.waiting.remove(name);
        }
        let npcs: std::collections::BTreeSet<_> = closed.into_iter().map(|(_, npc)| npc).collect();
        for npc in npcs {
            if self.war.dialogs.owners.values().any(|owner| *owner == npc) || self.war.board.npc == Some(npc)
            {
                continue;
            }
            let menu = self
                .hud
                .as_ref()
                .and_then(|hud| hud.items.npc_windows.npc.menu_for(npc, &hud.item_windows));
            if !menu
                .and_then(|id| self.ui.windows.window(id))
                .is_some_and(|window| window.visible())
            {
                let _ = self.send_world(ClientMessage::NpcWindowClose {
                    npc,
                    window: NpcWindow::War,
                    code: None,
                    detail: None,
                });
            }
        }
    }

    pub(super) fn observe_war_dialogs(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::ZoneChange { .. } => {
                for name in RULER_WINDOWS.iter().chain(CASTLE_WINDOWS) {
                    if *name != "confirm_box" || self.war_npc(name).is_some() {
                        self.war_hide(name);
                    }
                }
                self.war.dialogs = Dialogs::default();
            }
            ServerMessage::NpcWindowClose {
                npc,
                window: NpcWindow::War,
                code,
                detail,
            } => {
                let names: Vec<_> = self
                    .war
                    .dialogs
                    .owners
                    .iter()
                    .filter(|(_, owner)| *owner == npc)
                    .map(|(&name, _)| name)
                    .collect();
                if names.is_empty() {
                    return;
                }
                for name in names {
                    if name == "castle_tariff" {
                        self.close_box(FEE_PROMPT);
                    }
                    self.war_hide(name);
                    self.war.dialogs.owners.remove(name);
                    self.war.dialogs.waiting.remove(name);
                }
                if let Some(code) = code.filter(|code| *code != ItemCode::Ok)
                    && let Some(hud) = &mut self.hud
                {
                    let options = cs_profile::engine::items_ui::Options::from_profile(&self.content.profile);
                    let data = crate::front::item_runtime::data(
                        &self.content,
                        &self.options.language,
                        &hud.items.player,
                        &hud.items.rows,
                        &options,
                    );
                    if let Some(detail) = detail {
                        hud.items.core.detail(&data, detail, data.fail_colour());
                    } else {
                        hud.items.core.fail(&data, code);
                    }
                }
            }
            _ => {}
        }
    }

    /// `key` with `{arg}` = the shown text, or a typed slot's number (STR-010); the bare text without `key`.
    pub(super) fn war_value(&self, key: &str, arg: &str, value: Option<(&str, u64)>) -> String {
        value.map_or_else(String::new, |(text, number)| {
            if self.content.profile.str(key).is_some() {
                self.war_format(key, &[(arg, Value::Shown { text, number })])
            } else {
                text.to_owned()
            }
        })
    }
}
