//! NPC menus and shop sessions.

pub(super) mod controls;
pub(crate) mod interaction;
mod shop;

pub(crate) use shop::show_shop_title;

use cs_formats::{
    layout::NodeKind,
    table::{RowRef, Value as Column},
};
use cs_profile::engine::companion_tables::NPC_MENUS;
use cs_ui::{
    UiFrame,
    windows::{WindowId, WindowManager},
};

use super::{
    Windows,
    core::{Core, Data},
    inventory::Effect,
};
use crate::session::messages::{ClientMessage, EntityId, NpcWindow, TradePhase};

use shop::Shop;
pub(crate) use shop::{COMMIT_BUY, COMMIT_SELL, NAME as SHOP, SELL_CONFIRM};

const MENU_REFUSED: &str = "items.menu.refused";

#[derive(Debug, Default)]
pub struct Npc {
    menu: Option<Menu>,
    pub(crate) shop: Shop,
}

#[derive(Debug)]
struct Menu {
    npc: EntityId,
    number: u16,
    window: String,
    choices: Vec<Choice>,
    waiting: bool,
}

#[derive(Debug)]
struct Choice {
    index: u8,
    control: String,
    label_control: Option<String>,
    action: String,
    shown: bool,
    enabled: bool,
}

impl Npc {
    pub(super) fn open_menu(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        (npc, number): (EntityId, u16),
        mall_shown: bool,
    ) {
        self.close_menu(core, ui, windows, false);
        let Some(row) = data
            .tables
            .get(NPC_MENUS)
            .and_then(|table| table.get(u32::from(number)))
        else {
            return;
        };
        let Some(name) = string(row.get("window")) else {
            return;
        };
        let Some(id) = windows.id(name) else { return };
        let title = string(row.get("title")).and_then(|text| data.text(text, &[]));
        if let Some(title_node) = control(ui, windows, name, "Text_Title")
            && let Some(node) = ui
                .window_mut(id)
                .and_then(|window| window.tree.node_mut(title_node))
        {
            node.text = title;
        }
        let mut choices = Vec::new();
        for (mut choice, label) in choices_from_row(row) {
            if choice.action == "mall" {
                choice.shown &= mall_shown;
            }
            let button = control(ui, windows, name, &choice.control);
            let label_node = choice
                .label_control
                .as_deref()
                .and_then(|id| control(ui, windows, name, id));
            if let Some(window) = ui.window_mut(id) {
                let button = button.filter(|&node| {
                    window
                        .tree
                        .node(node)
                        .is_some_and(|node| matches!(node.kind, NodeKind::Button { .. }))
                });
                let label_node = label_node.filter(|&node| {
                    window
                        .tree
                        .node(node)
                        .is_some_and(|node| matches!(node.kind, NodeKind::Text(_)))
                });
                for node in button.into_iter().chain(label_node) {
                    window.tree.set_hidden(node, !choice.shown || button.is_none());
                    if let Some(node) = window.tree.node_mut(node) {
                        node.disabled = !choice.enabled;
                    }
                }
                if let Some(node) = if choice.label_control.is_some() {
                    label_node
                } else {
                    button
                }
                .and_then(|node| window.tree.node_mut(node))
                {
                    node.text = label.as_deref().and_then(|text| data.text(text, &[]));
                }
            }
            choices.push(choice);
        }
        self.menu = Some(Menu {
            npc,
            number,
            window: name.into(),
            choices,
            waiting: false,
        });
        ui.show(id, false);
    }

    pub(crate) fn menu_for(&self, npc: EntityId, windows: &Windows) -> Option<WindowId> {
        self.menu_window(windows)
            .filter(|_| self.menu.as_ref().is_some_and(|menu| menu.npc == npc))
    }

    pub(super) fn menu_window(&self, windows: &Windows) -> Option<WindowId> {
        windows.id(&self.menu.as_ref()?.window)
    }

    pub(super) fn close_menu(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        send: bool,
    ) -> Option<Effect> {
        let menu = self.menu.take()?;
        if let Some(id) = windows.id(&menu.window) {
            // A replacement may share this layout but use a different set of choice controls.
            for choice in &menu.choices {
                for name in std::iter::once(choice.control.as_str()).chain(choice.label_control.as_deref()) {
                    if let Some(node) = control(ui, windows, &menu.window, name)
                        && let Some(window) = ui.window_mut(id)
                    {
                        window.tree.set_hidden(node, true);
                    }
                }
            }
            controls::close(core, ui, id, false);
        }
        send.then(|| controls::close_message(menu.npc, NpcWindow::Menu))
    }

    pub(super) fn server_close_menu(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        message: &crate::session::messages::ServerMessage,
    ) -> Option<Effect> {
        let crate::session::messages::ServerMessage::NpcWindowClose {
            npc,
            window: NpcWindow::Menu,
            code,
            detail,
        } = message
        else {
            return None;
        };
        if self.menu.as_ref().is_some_and(|menu| menu.npc == *npc) {
            self.close_menu(core, ui, windows, false);
        }
        let text = controls::refusal_text(data, NpcWindow::Menu, *code, detail.as_ref());
        if data.profile.bool("iwn.menu.detail_box").unwrap_or(false) {
            return text.map(|text| Effect::OkBox {
                id: MENU_REFUSED,
                text,
            });
        }
        controls::notice(core, text, data.fail_colour());
        None
    }

    pub(super) fn menu_input(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        frame: &UiFrame,
    ) -> Option<Effect> {
        let menu = self.menu.as_mut()?;
        if controls::clicked(frame, control(ui, windows, &menu.window, "btn_close")) {
            return self.close_menu(core, ui, windows, true);
        }
        if menu.waiting || core.copy.trade_phase == Some(TradePhase::Open) {
            return None;
        }
        let choice = menu.choices.iter().find(|choice| {
            choice.shown
                && choice.enabled
                && controls::clicked(frame, control(ui, windows, &menu.window, &choice.control))
        })?;
        let message = match choice.action.as_str() {
            "none" => return None,
            "clan_symbol" => {
                self.close_menu(core, ui, windows, false);
                return Some(Effect::OpenClanSymbol);
            }
            "party_board" => {
                self.close_menu(core, ui, windows, false);
                return Some(Effect::OpenPartyBoard);
            }
            "char_seal" => {
                self.close_menu(core, ui, windows, false);
                return Some(Effect::OpenCharSeal);
            }
            "mall" => {
                self.close_menu(core, ui, windows, false);
                return Some(Effect::OpenMall);
            }
            "skill_reset" => ClientMessage::SkillReset {
                npc: menu.npc,
                query: true,
                price: 0,
            },
            "class_change" => ClientMessage::ClassChangeQuery { npc: menu.npc },
            "stat_reset" => ClientMessage::StatReset {
                npc: menu.npc,
                query: true,
                price: 0,
            },
            _ => ClientMessage::NpcMenuChoice {
                npc: menu.npc,
                menu: menu.number,
                choice: choice.index,
            },
        };
        if choice.action == "menu" {
            menu.waiting = true;
        } else if !matches!(choice.action.as_str(), "stat_reset" | "skill_reset") {
            self.close_menu(core, ui, windows, false);
        }
        Some(Effect::Send(message))
    }
}

fn control(ui: &WindowManager, windows: &Windows, name: &str, role: &str) -> Option<cs_ui::NodeId> {
    windows.control(ui, name, role).or_else(|| {
        // Authored choice controls are direct children under the menu's layout.
        let tree = &ui.window(windows.id(name)?)?.tree;
        tree.find([role])
    })
}

fn string(value: Option<Column<'_>>) -> Option<&str> {
    match value? {
        Column::Str(value) | Column::Text(value) | Column::Enum { name: value, .. } => Some(value),
        _ => None,
    }
}

fn choices_from_row(row: RowRef<'_>) -> Vec<(Choice, Option<String>)> {
    let Some(Column::List(choices)) = row.get("choices") else {
        return Vec::new();
    };
    choices
        .iter()
        .enumerate()
        .filter_map(|(index, choice)| {
            let field = |key| {
                choice
                    .record_fields()?
                    .find_map(|(name, value)| (name == key).then(|| value.clone()))
            };
            Some((
                Choice {
                    index: u8::try_from(index).ok()?,
                    control: string(field("control"))?.into(),
                    label_control: string(field("label_control")).map(str::to_owned),
                    action: string(field("action"))?.into(),
                    shown: field("shown") == Some(Column::Bool(true)),
                    enabled: field("enabled") == Some(Column::Bool(true)),
                },
                string(field("label")).map(str::to_owned),
            ))
        })
        .collect()
}
