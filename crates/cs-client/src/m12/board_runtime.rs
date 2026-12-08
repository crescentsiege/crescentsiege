use cs_formats::{
    layout::{NodeKind, WindowStyle},
    strings::format::Value,
};
use cs_ui::{UiEvent, UiFrame};

use super::FrontRuntime;
use crate::{
    m12::{Lookup, board::Board},
    session::messages::{NpcWindow, ServerMessage},
};

impl FrontRuntime {
    pub(super) fn observe_war_board(&mut self, message: &ServerMessage) {
        match message {
            ServerMessage::Board { npc, sections } => {
                for clan in sections
                    .iter()
                    .flat_map(|section| &section.rows)
                    .filter_map(|row| row.clan.as_ref())
                {
                    if clan.clan != 0 && clan.symbol != 0 {
                        self.advertise_symbol(clan.clan, clan.symbol, false);
                    }
                }
                if sections.is_empty() {
                    self.close_war_board(false);
                    let text = self.war_format("wkc.board.empty", &[]);
                    self.war_box(text);
                } else {
                    self.war.board = Board {
                        npc: Some(*npc),
                        sections: sections.clone(),
                        opening: true,
                    };
                }
            }
            ServerMessage::NpcWindowClose {
                npc,
                window: NpcWindow::War,
                code,
                detail,
            } if self.war.board.npc == Some(*npc) => {
                self.close_war_board(false);
                self.war_npc_close_result(*code, detail.as_ref());
            }
            ServerMessage::ZoneChange { .. } => self.close_war_board(false),
            _ => {}
        }
    }

    pub(super) fn advance_war_board(&mut self, frame: &UiFrame, escape: bool, modal: bool) {
        let Some(id) = self.war_window("vote_board") else {
            return;
        };
        let Some(window) = self.ui.windows.window(id) else {
            return;
        };
        if self.war.board.npc.is_none() {
            return;
        }
        let close = self
            .hud
            .as_ref()
            .and_then(|hud| hud.m12_control("vote_board", "btn_close"));
        if escape
            || (!modal
                && window.accepts_input()
                && close.is_some_and(|node| frame.events.contains(&UiEvent::Down { node })))
        {
            self.close_war_board(true);
            return;
        }
        if std::mem::take(&mut self.war.board.opening) {
            self.ui.windows.add_layout_style(id, WindowStyle::AlwaysOnTop);
            self.ui.windows.show(id, false);
            if let Some(window) = self.ui.windows.window(id) {
                let [l, t, r, b] = window.rect();
                let [width, height] = self.ui.windows.viewport().map(|v| v as i32);
                self.ui
                    .windows
                    .move_to(id, [(width - (r - l)) / 2, (height - (b - t)) / 2]);
            }
        } else if !window.visible() {
            self.close_war_board(true);
            return;
        }
        let Some(window) = self.ui.windows.window(id) else {
            return;
        };
        let binding_tree = crate::hud::windows::BindingTree(&window.tree);
        let Some(lookup) = Lookup::new(&binding_tree, &self.content.profile, "vote_board") else {
            return;
        };
        let edits: Vec<_> = self
            .war
            .board
            .cells(self.content.tables.get("board_sections"), lookup.padded())
            .into_iter()
            .filter_map(|cell| {
                let node = self.hud.as_ref()?.m12_control("vote_board", &cell.path)?;
                let symbol = cell
                    .symbol
                    .and_then(|clan| self.plate_symbol(clan.clan, clan.symbol));
                let text = cell.value.map_or(cell.text, |(id, value)| {
                    self.war_text(id, &[("value", Value::Int(value))])
                });
                Some((node, cell.mark, symbol, text))
            })
            .collect();
        if let Some(window) = self.ui.windows.window_mut(id) {
            for (id, mark, symbol, text) in edits {
                let hidden = if mark { symbol.is_none() } else { text.is_empty() };
                if let Some(node) = window.tree.node_mut(id) {
                    match &mut node.kind {
                        NodeKind::Image { texture, .. } if mark => *texture = symbol,
                        NodeKind::Text(_) if !mark => node.text = Some(text),
                        _ => {}
                    }
                }
                window.tree.set_hidden(id, hidden);
            }
        }
    }

    fn close_war_board(&mut self, notify: bool) {
        let npc = self.war.board.npc.take();
        self.war.board = Board::default();
        if let Some(id) = self.war_window("vote_board") {
            self.ui.windows.hide_immediately(id);
        }
        if notify && let Some(npc) = npc {
            self.war_close_npc(npc);
        }
    }
}
