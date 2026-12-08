use std::collections::VecDeque;

use cs_formats::strings::{format::Value, player::fold_case};
use cs_profile::ProfileValue;

use crate::m10::{board_columns as columns, board_row_count as row_count};
use cs_ui::{
    NodeId, UiEvent, UiFrame,
    controls::{ControlState, list},
    tree::ButtonVisual,
    windows::WindowId,
};

use crate::{
    front::FrontRuntime,
    m10::{field, profile_str},
    session::{
        m10::ClientMessage as Request,
        messages::{CharId, ServerMessage},
        npc::{BoardAction, BoardEntry, BoardKind, BoardQueryKind, PartyCode},
    },
};

use super::{
    BoxAnswer, enter,
    party::{party_code, party_label},
};

const BOARD: &str = "party_board";
const PARTY_DIALOG: &str = "board_party_dialog";
const SEEKER_DIALOG: &str = "board_seeker_dialog";
const ASK_BAR: &str = "party_ask_bar";
const ASK: &str = "party_ask";
const REMOVE: &str = "party.board.confirm_remove";
const TOO_LONG: &str = "party.board.too_long";
const FILTERS: [&str; 3] = ["kind", "zone", "level"];
const KINDS: [BoardQueryKind; 3] = [
    BoardQueryKind::All,
    BoardQueryKind::Seekers,
    BoardQueryKind::Parties,
];
const KIND_LABELS: [&str; 3] = ["party.board.all", "party.board.seekers", "party.board.parties"];

#[derive(Debug, Default)]
pub(super) struct State {
    page: u16,
    pages: u16,
    filters: [usize; 3],
    drop_down: Option<usize>,
    entries: Vec<BoardEntry>,
    selected: Option<usize>,
    hovered: Option<usize>,
    auto: Option<f64>,
    dialog: Option<Registration>,
    remove: Option<[NodeId; 3]>,
    asks: VecDeque<Ask>,
    ask_open: bool,
    ask_started: f64,
}

#[derive(Debug)]
struct Ask {
    from: CharId,
    name: String,
    level: u16,
    class: u16,
}

#[derive(Debug)]
struct Registration {
    kind: BoardKind,
    wanted: u32,
    suspended: bool,
}

impl Registration {
    fn window(&self) -> &'static str {
        match self.kind {
            BoardKind::Party => PARTY_DIALOG,
            BoardKind::Seeker => SEEKER_DIALOG,
        }
    }
}

impl FrontRuntime {
    pub(super) fn observe_board(&mut self, message: &ServerMessage) {
        if self.party_zone_listed("nqp.board.off_zones") {
            return;
        }
        match message {
            ServerMessage::BoardList { page, pages, entries } if *page < *pages => {
                let state = &mut self.nqp.board;
                state.page = *page;
                state.pages = *pages;
                state.entries = entries
                    .iter()
                    .take(usize::from(row_count(&self.content.profile)))
                    .cloned()
                    .collect();
                state.selected = (!state.entries.is_empty()).then_some(0);
                state.drop_down = None;
                if state.remove.is_none()
                    && let Some(window) = self
                        .nqp_window(BOARD)
                        .and_then(|id| self.ui.windows.window_mut(id))
                    && let Some(group) = window.tree.find(["confirm_box"])
                {
                    window.tree.set_hidden(group, true);
                }
                if let Some(window) = self.nqp_window(BOARD) {
                    self.ui.windows.show(window, true);
                    let focus = self
                        .nqp
                        .board
                        .dialog
                        .as_ref()
                        .and_then(|dialog| self.nqp_window(dialog.window()))
                        .unwrap_or(window);
                    self.ui.windows.focus(focus);
                    self.render_board_filters();
                    self.render_board(None, true);
                }
            }
            ServerMessage::BoardResult { action, code, .. } => {
                let action_key = match action {
                    BoardAction::Register => "register",
                    BoardAction::Update => "update",
                    BoardAction::Remove => "remove",
                    BoardAction::Removed => "removed",
                };
                let code = if *code == PartyCode::Ok {
                    ""
                } else {
                    party_code(*code)
                };
                let key = format!("party.board.result.{action_key}");
                let mut line = self.party_text(&key, &[("code", Value::Text(code))]);
                if !code.is_empty() && !line.contains(code) {
                    line.push_str(&format!(" ({code})"));
                }
                self.party_line_resolved(line);
                if *action != BoardAction::Removed {
                    self.board_unfiltered();
                }
            }
            ServerMessage::BoardJoinAsked {
                from,
                name,
                level,
                class,
            } if self.party_is_leader() => {
                if self
                    .nqp
                    .board
                    .asks
                    .iter()
                    .any(|ask| ask.from == *from || fold_case(&ask.name) == fold_case(name))
                {
                    return;
                }
                if self.nqp.party.len() >= usize::from(self.party_max_size()) {
                    self.nqp_send(Request::BoardJoinAnswer {
                        seeker: *from,
                        accept: false,
                    });
                } else {
                    let first = self.nqp.board.asks.is_empty();
                    self.nqp.board.asks.push_back(Ask {
                        from: *from,
                        name: name.clone(),
                        level: *level,
                        class: *class,
                    });
                    if first {
                        self.show_board_ask_bar();
                    }
                }
            }
            ServerMessage::BoardJoinDeclined { leader, code } => {
                if matches!(code, PartyCode::Declined | PartyCode::Timeout) {
                    let text = self.party_text("party.board.declined", &[("name", Value::Text(leader))]);
                    self.nqp_box("party.board.declined", text, false);
                } else {
                    self.party_result_line("party.refused", *code, Some(leader), None);
                }
            }
            _ => {}
        }
    }

    pub(super) fn open_party_board(&mut self) {
        use crate::session::messages::state_bits;
        if self.party_zone_listed("nqp.board.off_zones") {
            self.note_window_refusal(BOARD, "nqp.board.off_zones excludes the current zone");
            return;
        }
        if !self.nqp.party.established()
            && self
                .world_entities()
                .and_then(|store| store.own_entity())
                .is_some_and(|own| own.state & (state_bits::IN_PARTY | state_bits::RECRUIT_MASK) == 0)
            && let Some(id) = self
                .content
                .profile
                .str("nqp.board.seek_message")
                .filter(|id| !id.is_empty())
        {
            self.nqp_send(Request::BoardRegister {
                kind: BoardKind::Seeker,
                wanted: 0,
                message: self.party_text(id, &[]),
            });
        } else if self.nqp_window(BOARD).is_some() {
            self.board_unfiltered();
        }
    }

    fn board_unfiltered(&mut self) {
        if self.party_zone_listed("nqp.board.off_zones") {
            return;
        }
        self.nqp.board.filters = [0; 3];
        self.board_query(0);
    }

    fn board_zones(&self) -> Vec<(Option<u16>, &str)> {
        let mut zones: Vec<_> = self
            .content
            .profile
            .list("nqp.board.zones")
            .unwrap_or_default()
            .iter()
            .filter_map(|row| {
                let text = field(row, "text").and_then(profile_str)?;
                let zone = match field(row, "zone") {
                    Some(ProfileValue::Int(zone)) => u16::try_from(*zone).ok(),
                    _ => None,
                };
                Some((zone, text))
            })
            .collect();
        if let Some(index) = zones.iter().position(|(zone, _)| zone.is_none()) {
            let all = zones.remove(index);
            zones.insert(0, all);
        } else {
            zones.insert(0, (None, "party.board.all"));
        }
        zones
    }

    fn board_query(&mut self, page: u16) {
        if self.party_zone_listed("nqp.board.off_zones") {
            return;
        }
        let [kind, zone, band] = self.nqp.board.filters;
        self.nqp_send(Request::BoardQuery {
            page,
            kind: KINDS.get(kind).copied().unwrap_or(BoardQueryKind::All),
            zone: self.board_zones().get(zone).and_then(|(zone, _)| *zone),
            level_band: band as u8,
        });
    }

    pub(super) fn board_maybe_recruit(&mut self) {
        if self.party_zone_listed("nqp.board.off_zones") {
            return;
        }
        let count = self.content.profile.int("nqp.party.recruit_at").unwrap_or(0) as usize;
        if count != 0 && self.nqp.party.len() == count && self.party_is_leader() {
            self.board_unfiltered();
            self.open_board_dialog(BoardKind::Party, None);
        }
    }

    pub(super) fn board_ask(&mut self, name: String) {
        if self.party_zone_listed("nqp.board.off_zones") {
            return;
        }
        if self.nqp.party.established() {
            self.party_line("party.board.ask_busy", &[]);
        } else if self.nqp_send(Request::BoardJoinAsk { leader: name.clone() }) {
            self.party_line("party.board.ask_sent", &[("name", Value::Text(&name))]);
        }
    }

    pub(super) fn board_clear_asks(&mut self) {
        self.nqp.board.asks.clear();
        self.nqp.board.ask_open = false;
        self.hide_board_window(ASK);
        self.hide_board_window(ASK_BAR);
    }

    pub(super) fn board_party_cleared(&mut self) {
        self.board_clear_asks();
        self.nqp.board.auto = None;
        if self
            .nqp
            .board
            .dialog
            .as_ref()
            .is_some_and(|dialog| dialog.kind == BoardKind::Party)
        {
            self.close_board_dialog();
        }
        self.board_close_remove();
    }

    pub(super) fn close_board_for_zone(&mut self) {
        self.close_board_dialog();
        self.board_close_remove();
        self.board_clear_asks();
        self.hide_board_window(BOARD);
        self.close_box("party.board.declined");
        self.nqp.board = State::default();
    }

    fn hide_board_window(&mut self, name: &str) {
        if let Some(window) = self.nqp_window(name) {
            self.ui.windows.hide_immediately(window);
        }
    }

    fn board_visible(&self, name: &str) -> bool {
        self.nqp_window(name)
            .and_then(|id| self.ui.windows.window(id))
            .is_some_and(|window| window.accepts_input())
    }

    fn board_class_lines(&self) -> &[ProfileValue] {
        self.content.profile.list("board.class_lines").unwrap_or_default()
    }

    pub(super) fn board_groups(&self, class: u16) -> u32 {
        self.board_class_lines().iter().take(32).enumerate().fold(0, |bits, (i, group)| {
            if matches!(group, ProfileValue::List(classes) if classes.contains(&ProfileValue::Int(i64::from(class)))) {
                bits | (1 << i)
            } else { bits }
        })
    }

    fn board_auto_match(&self) -> Option<String> {
        let player = self.player.as_ref()?;
        let class = player.character.summary.class;
        let level = player.character.summary.level;
        let groups = self.board_groups(class);
        self.nqp
            .board
            .entries
            .iter()
            .find(|row| {
                row.kind == BoardKind::Party
                    && row.zone == player.zone
                    && row.members < self.party_max_size()
                    && row.wanted & groups != 0
                    && {
                        let (low, high) = self.party_level_band(row.level);
                        (low..=high).contains(&level)
                    }
            })
            .map(|row| row.name.clone())
    }

    fn board_start_auto(&mut self) {
        if self.nqp.board.auto.take().is_some() {
            return;
        }
        if !self.nqp.party.established()
            && let Some(name) = self.board_auto_match()
        {
            self.board_ask(name);
            self.nqp.board.auto = Some(self.time.now + self.board_auto_interval());
        } else {
            self.party_line("party.board.no_auto", &[]);
        }
    }

    fn board_auto_interval(&self) -> f64 {
        self.content
            .profile
            .float("nqp.board.auto_interval")
            .unwrap_or(5.0)
    }

    pub(super) fn advance_board(&mut self) {
        if self.nqp.party.established() || !self.board_visible(BOARD) {
            self.nqp.board.auto = None;
        }
        if self.nqp.board.auto.is_some_and(|next| self.time.now >= next) {
            if let Some(name) = self.board_auto_match() {
                self.board_ask(name);
                self.nqp.board.auto = Some(self.time.now + self.board_auto_interval());
            } else {
                self.nqp.board.auto = None;
            }
        }
        self.board_button_checked(BOARD, "btn_auto", self.nqp.board.auto.is_some());
        if self.board_visible(ASK_BAR) {
            let elapsed = (self.time.now - self.nqp.board.ask_started).max(0.0);
            let visual = if (elapsed as u64).is_multiple_of(2) {
                ButtonVisual::Normal
            } else {
                ButtonVisual::Pressed
            };
            if let (Some(window), Some(node)) =
                (self.nqp_window(ASK_BAR), self.nqp_control(ASK_BAR, "btn_bar"))
                && let Some(node) = self
                    .ui
                    .windows
                    .window_mut(window)
                    .and_then(|window| window.tree.node_mut(node))
            {
                node.button_visual = visual;
            }
        }
    }

    fn board_button_checked(&mut self, window: &str, role: &str, checked: bool) {
        if let (Some(window), Some(node)) = (self.nqp_window(window), self.nqp_control(window, role))
            && let Some(node) = self
                .ui
                .windows
                .window_mut(window)
                .and_then(|window| window.tree.node_mut(node))
            && let ControlState::Button(button) = &mut node.control
        {
            button.set_checked(checked);
        }
    }

    fn board_button_enabled(&mut self, role: &str, enabled: bool) {
        if let (Some(window), Some(node)) = (self.nqp_window(BOARD), self.nqp_control(BOARD, role))
            && let Some(node) = self
                .ui
                .windows
                .window_mut(window)
                .and_then(|window| window.tree.node_mut(node))
        {
            node.disabled = !enabled;
            node.button_visual = if enabled {
                ButtonVisual::Normal
            } else {
                ButtonVisual::Disabled
            };
        }
    }

    fn board_kind_label(&self, index: usize) -> String {
        let key = self
            .content
            .profile
            .list("nqp.board.kinds")
            .and_then(|kinds| kinds.get(index))
            .and_then(profile_str)
            .or_else(|| KIND_LABELS.get(index).copied())
            .unwrap_or(KIND_LABELS[0]);
        self.party_text(key, &[])
    }

    fn board_level_label(&self, low: u16, high: u16) -> String {
        self.party_text(
            "party.board.levels",
            &[
                ("low", Value::UInt(low.into())),
                ("high", Value::UInt(high.into())),
            ],
        )
    }

    fn board_zone_label(&self, zone: u16) -> String {
        let profile = &self.content.profile;
        let key = profile
            .list("nqp.board.zone_names")
            .unwrap_or_default()
            .iter()
            .find_map(|row| {
                (field(row, "zone") == Some(&ProfileValue::Int(i64::from(zone))))
                    .then(|| field(row, "text").and_then(profile_str))
                    .flatten()
            })
            .or_else(|| profile.str("nqp.board.zone_other"))
            .unwrap_or("party.board.zone_other");
        self.party_text(key, &[])
    }

    fn render_board_filters(&mut self) {
        let profile = &self.content.profile;
        let keys = profile.list("nqp.board.level_texts").unwrap_or_default();
        let mut levels = vec![keys.first().and_then(profile_str).map_or_else(
            || self.party_text(KIND_LABELS[0], &[]),
            |key| self.party_text(key, &[]),
        )];
        levels.extend(
            profile
                .list("board.level_bands")
                .unwrap_or_default()
                .iter()
                .enumerate()
                .filter_map(|(i, band)| {
                    let ProfileValue::List(bounds) = band else {
                        return None;
                    };
                    let [ProfileValue::Int(low), ProfileValue::Int(high)] = bounds.as_slice() else {
                        return None;
                    };
                    Some(keys.get(i + 1).and_then(profile_str).map_or_else(
                        || self.board_level_label(*low as u16, *high as u16),
                        |key| self.party_text(key, &[]),
                    ))
                }),
        );
        let labels = [
            (0..KINDS.len())
                .map(|i| self.board_kind_label(i))
                .collect::<Vec<_>>(),
            self.board_zones()
                .iter()
                .map(|(_, key)| self.party_text(key, &[]))
                .collect(),
            levels,
        ];
        let Some(window) = self.nqp_window(BOARD) else {
            return;
        };
        for (index, ((name, labels), selected)) in FILTERS
            .into_iter()
            .zip(labels)
            .zip(self.nqp.board.filters)
            .enumerate()
        {
            let role = format!("list_{name}");
            let label = labels.get(selected).cloned().unwrap_or_default();
            self.nqp_set_text(BOARD, &format!("text_{name}"), label);
            self.nqp_hidden(BOARD, &role, self.nqp.board.drop_down != Some(index));
            if let Some(id) = self.nqp_control(BOARD, &role)
                && let Some(node) = self
                    .ui
                    .windows
                    .window_mut(window)
                    .and_then(|window| window.tree.node_mut(id))
                && let ControlState::List(list) = &mut node.control
            {
                list.set_rows(labels.into_iter().map(list::Row::new).collect());
                // Even choosing the current value should close the dropdown.
                list.set_selected(None);
            }
        }
    }

    fn render_board(&mut self, cursor: Option<cs_ui::input::CursorPosition>, changed: bool) {
        let profile = &self.content.profile;
        let colour = profile.int("nqp.board.row_colour").unwrap_or(0xff80ff00) as u32;
        let rows = row_count(profile);
        let columns: Vec<_> = columns(profile).collect();
        let Some(window) = self.nqp_window(BOARD) else {
            return;
        };
        let tree = self.ui.windows.window(window).map(|window| &window.tree);
        let hovered = cursor.and_then(|cursor| {
            (0..self.nqp.board.entries.len()).find(|row| {
                self.nqp_control(BOARD, &format!("btn_{row:02}"))
                    .and_then(|id| tree?.node(id))
                    .is_some_and(|node| node.hit_test(cursor))
            })
        });
        if !changed && hovered == self.nqp.board.hovered {
            return;
        }
        self.nqp.board.hovered = hovered;
        let mut cells = Vec::new();
        for row in 0..rows {
            let entry = self.nqp.board.entries.get(usize::from(row));
            let colour = if self.nqp.board.hovered == Some(row.into())
                || self.nqp.board.selected == Some(row.into())
            {
                0xffffffff
            } else {
                colour
            };
            for &(content, first) in &columns {
                if let Some(node) = self.nqp_control(BOARD, &format!("text_{:02}", first + row)) {
                    let label = entry.map_or_else(String::new, |entry| self.board_cell(content, row, entry));
                    cells.push((node, label, colour));
                }
            }
        }
        if let Some(window) = self.ui.windows.window_mut(window) {
            for (node, label, colour) in cells {
                party_label(&mut window.tree, node, Some((&label, colour)));
            }
        }
        self.nqp_set_text(
            BOARD,
            "string_page",
            (u32::from(self.nqp.board.page) + 1).to_string(),
        );
        let own = self.player.as_ref().map(|player| player.character.summary.id);
        let selected = self
            .nqp
            .board
            .selected
            .and_then(|i| self.nqp.board.entries.get(i));
        let invite = selected.is_some_and(|entry| Some(entry.owner) != own);
        let whisper = selected.is_some();
        let edit = self
            .nqp
            .board
            .entries
            .iter()
            .any(|entry| Some(entry.owner) == own);
        self.board_button_enabled("btn_invite", invite);
        self.board_button_enabled("btn_whisper", whisper);
        self.board_button_enabled("btn_edit", edit);
        for row in 0..rows {
            self.board_button_enabled(
                &format!("btn_{row:02}"),
                usize::from(row) < self.nqp.board.entries.len(),
            );
        }
    }

    fn board_cell(&self, content: &str, row: u8, entry: &BoardEntry) -> String {
        match content {
            "number" => (u32::from(self.nqp.board.page) * u32::from(row_count(&self.content.profile))
                + u32::from(row)
                + 1)
            .to_string(),
            "kind" => self.board_kind_label(if entry.kind == BoardKind::Party { 2 } else { 1 }),
            "message" => entry.message.clone(),
            "name" => entry.name.clone(),
            "zone" => self.board_zone_label(entry.zone),
            "levels" => {
                let (low, high) = self.party_level_band(entry.level);
                self.board_level_label(low, high)
            }
            "members" if entry.kind == BoardKind::Party => self.party_text(
                "party.board.members",
                &[
                    ("members", Value::UInt(entry.members.into())),
                    ("max", Value::UInt(self.party_max_size().into())),
                ],
            ),
            "members" => "-".into(),
            _ => String::new(),
        }
    }

    pub(crate) fn board_uses_enter(&self, frame: &UiFrame) -> bool {
        enter(frame)
            && self.ui.windows.focused().is_some_and(|focused| {
                [ASK, PARTY_DIALOG, SEEKER_DIALOG]
                    .into_iter()
                    .any(|name| self.nqp_window(name) == Some(focused) && self.board_visible(name))
            })
    }

    pub(super) fn board_input(&mut self, frame: &UiFrame, escape: Option<WindowId>) {
        self.board_ask_input(frame, escape);
        if self.nqp.board.dialog.is_some() {
            self.board_dialog_input(frame, escape);
            return;
        }
        if !self.board_visible(BOARD) {
            return;
        }
        if let Some([group, ok, cancel]) = self.nqp.board.remove {
            let clicked = |node| frame.events.contains(&UiEvent::Click { node });
            if escape == self.nqp_window(BOARD) || clicked(ok) || clicked(cancel) {
                if clicked(ok) {
                    self.nqp_send(Request::BoardRemove {});
                }
                self.board_close_remove();
            } else if let Some(window) = self
                .nqp_window(BOARD)
                .and_then(|id| self.ui.windows.window_mut(id))
            {
                window.tree.set_hidden(group, false);
            }
            return;
        }
        if escape == self.nqp_window(BOARD)
            || ["btn_close", "btn_exit"]
                .iter()
                .any(|role| self.nqp_clicked(frame, BOARD, role))
        {
            self.hide_board_window(BOARD);
            self.nqp.board.auto = None;
            self.nqp.board.drop_down = None;
            return;
        }
        for (index, name) in FILTERS.iter().enumerate() {
            if self.nqp_clicked(frame, BOARD, &format!("btn_{name}")) {
                self.nqp.board.drop_down = (self.nqp.board.drop_down != Some(index)).then_some(index);
                self.render_board_filters();
                return;
            }
            if self.nqp.board.drop_down == Some(index)
                && let Some(node) = self.nqp_control(BOARD, &format!("list_{name}"))
                && let Some(selected) = frame.events.iter().find_map(|event| match event {
                    UiEvent::SelectionChanged { node: id, selected } if *id == node => *selected,
                    _ => None,
                })
            {
                if let Some(filter) = self.nqp.board.filters.get_mut(index) {
                    *filter = selected;
                }
                self.nqp.board.drop_down = None;
                self.render_board_filters();
                return;
            }
        }
        let previous_selection = self.nqp.board.selected;
        for (index, _) in self.nqp.board.entries.iter().enumerate() {
            if self.nqp_clicked(frame, BOARD, &format!("btn_{index:02}")) {
                self.nqp.board.selected = Some(index);
                break;
            }
        }
        if self.nqp_clicked(frame, BOARD, "btn_search") {
            self.board_query(self.nqp.board.page);
        } else if self.nqp_clicked(frame, BOARD, "btn_refresh") {
            self.board_query(0);
        } else if self.nqp_clicked(frame, BOARD, "btn_page_down") {
            if let Some(page) = self.nqp.board.page.checked_sub(1) {
                self.board_turn(page);
            }
        } else if self.nqp_clicked(frame, BOARD, "btn_page_up") {
            let page = self.nqp.board.page.saturating_add(1);
            if page < self.nqp.board.pages {
                self.board_turn(page);
            }
        } else if self.nqp_clicked(frame, BOARD, "btn_register") {
            if !self.nqp.party.established() {
                self.open_board_dialog(BoardKind::Seeker, None);
            } else if self.party_is_leader() {
                self.open_board_dialog(BoardKind::Party, None);
            }
        } else if self.nqp_clicked(frame, BOARD, "btn_edit") {
            if let Some(own) = self.player.as_ref().map(|player| player.character.summary.id)
                && let Some(entry) = self
                    .nqp
                    .board
                    .entries
                    .iter()
                    .find(|entry| entry.owner == own)
                    .cloned()
            {
                self.open_board_dialog(entry.kind, Some(&entry));
            }
        } else if self.nqp_clicked(frame, BOARD, "btn_cancel") {
            self.board_confirm_remove();
        } else if self.nqp_clicked(frame, BOARD, "btn_auto") {
            self.board_start_auto();
        } else if let Some(entry) = self
            .nqp
            .board
            .selected
            .and_then(|i| self.nqp.board.entries.get(i))
            .cloned()
        {
            if self.nqp_clicked(frame, BOARD, "btn_invite")
                && self
                    .player
                    .as_ref()
                    .is_some_and(|player| player.character.summary.id != entry.owner)
            {
                if entry.zone != self.party_zone() {
                    self.party_line_resolved(
                        self.party_text("party.refused.zone", &[("name", Value::Text(&entry.name))]),
                    );
                } else if entry.kind == BoardKind::Seeker {
                    self.party_invite_from_board(entry.name);
                } else {
                    self.board_ask(entry.name);
                }
            } else if self.nqp_clicked(frame, BOARD, "btn_whisper")
                && let Some(hud) = &mut self.hud
            {
                hud.chat.select_partner(entry.name);
            }
        }
        self.render_board(frame.input.cursor, self.nqp.board.selected != previous_selection);
    }

    fn board_turn(&mut self, page: u16) {
        if self
            .content
            .profile
            .bool("nqp.board.page_resets")
            .unwrap_or(false)
        {
            self.nqp.board.filters = [0; 3];
            self.render_board_filters();
        }
        self.board_query(page);
    }

    fn open_board_dialog(&mut self, kind: BoardKind, entry: Option<&BoardEntry>) {
        if !self.can_register_on_board(kind) {
            return;
        }
        self.close_board_dialog();
        let dialog = Registration {
            kind,
            wanted: entry.map_or(0, |entry| entry.wanted),
            suspended: false,
        };
        let name = dialog.window();
        let (Some(window), Some(edit), Some(_), Some(_)) = (
            self.nqp_window(name),
            self.nqp_control(name, "edit_message"),
            self.nqp_control(name, "btn_ok"),
            self.nqp_control(name, "btn_cancel"),
        ) else {
            return;
        };
        let Some(node) = self
            .ui
            .windows
            .window_mut(window)
            .and_then(|window| window.tree.node_mut(edit))
        else {
            return;
        };
        let (cs_formats::layout::NodeKind::Entry(spec), ControlState::Entry(state)) =
            (&mut node.kind, &mut node.control)
        else {
            return;
        };
        // Allow editing past the server bound so the authored error dialog can explain it.
        spec.max_bytes = spec.max_bytes.max(65);
        let value = entry.map_or("", |entry| entry.message.as_str());
        node.text = Some(value.to_owned());
        state.select_all(value);
        self.nqp.board.dialog = Some(dialog);
        self.ui.windows.show(window, true);
        self.ui.windows.focus(window);
        self.render_board_toggles();
    }

    fn can_register_on_board(&self, kind: BoardKind) -> bool {
        match kind {
            BoardKind::Party => self.party_is_leader(),
            BoardKind::Seeker => !self.nqp.party.established(),
        }
    }

    fn render_board_toggles(&mut self) {
        let Some(dialog) = &self.nqp.board.dialog else {
            return;
        };
        if dialog.kind != BoardKind::Party {
            return;
        }
        let wanted = dialog.wanted;
        for group in 0..32 {
            let role = format!("btn_class_{group}");
            self.nqp_hidden(PARTY_DIALOG, &role, group >= self.board_class_lines().len());
            self.board_button_checked(PARTY_DIALOG, &role, wanted & (1 << group) != 0);
        }
    }

    fn close_board_dialog(&mut self) {
        if let Some(dialog) = self.nqp.board.dialog.take() {
            self.hide_board_window(dialog.window());
        }
        self.close_box(TOO_LONG);
    }

    fn board_dialog_input(&mut self, frame: &UiFrame, escape: Option<WindowId>) {
        let Some(dialog) = self.nqp.board.dialog.as_ref() else {
            return;
        };
        let name = dialog.window();
        let kind = dialog.kind;
        let Some(window) = self.nqp_window(name) else {
            return;
        };
        if dialog.suspended || !self.board_visible(name) {
            return;
        }
        if !self.can_register_on_board(kind) {
            self.close_board_dialog();
            return;
        }
        if escape == Some(window) || self.nqp_clicked(frame, name, "btn_cancel") {
            self.close_board_dialog();
            return;
        }
        if kind == BoardKind::Party {
            let changed = (0..self.board_class_lines().len().min(32))
                .find(|i| self.nqp_clicked(frame, name, &format!("btn_class_{i}")));
            if let Some(index) = changed
                && let Some(dialog) = &mut self.nqp.board.dialog
            {
                dialog.wanted ^= 1 << index;
                self.render_board_toggles();
            }
        }
        if !self.nqp_clicked(frame, name, "btn_ok")
            && !(self.ui.windows.focused() == Some(window) && enter(frame))
        {
            return;
        }
        let Some(message) = self
            .nqp_control(name, "edit_message")
            .and_then(|id| self.ui.windows.window(window)?.tree.node(id)?.text.clone())
        else {
            return;
        };
        if message.len() > self.content.profile.int("board.message_max").unwrap_or(64) as usize {
            self.hide_board_window(name);
            if let Some(dialog) = &mut self.nqp.board.dialog {
                dialog.suspended = true;
            }
            self.nqp_box(TOO_LONG, self.party_text(TOO_LONG, &[]), false);
        } else if !message.trim().is_empty() {
            let wanted = self.nqp.board.dialog.as_ref().map_or(0, |dialog| dialog.wanted);
            let wanted = match (kind, wanted) {
                (BoardKind::Seeker, _) => 0,
                (_, 0) => self.content.profile.int("nqp.board.default_wanted").unwrap_or(1) as u32,
                (_, wanted) => wanted,
            };
            if self.nqp_send(Request::BoardRegister {
                kind,
                wanted,
                message,
            }) {
                self.close_board_dialog();
            }
        }
    }

    fn board_confirm_remove(&mut self) {
        let text = self.party_text(REMOVE, &[]);
        if let Some(window) = self
            .nqp_window(BOARD)
            .and_then(|id| self.ui.windows.window_mut(id))
            && let Some(group) = window.tree.find(["confirm_box"])
        {
            if let (Some(message), Some(ok), Some(cancel)) = (
                crate::hud::find_control(&window.tree, [group], ["text_msg"]),
                crate::hud::find_control(&window.tree, [group], ["btn_ok"]),
                crate::hud::find_control(&window.tree, [group], ["btn_cancel"]),
            ) {
                party_label(&mut window.tree, message, Some((&text, 0xffffffff)));
                window.tree.set_hidden(group, false);
                self.nqp.board.remove = Some([group, ok, cancel]);
                return;
            }
            return;
        }
        self.nqp_box(REMOVE, text, true);
        if !self.has_yes_no_controls(REMOVE) {
            self.close_box(REMOVE);
        }
    }

    fn board_close_remove(&mut self) {
        if let Some([group, _, _]) = self.nqp.board.remove.take()
            && let Some(window) = self
                .nqp_window(BOARD)
                .and_then(|id| self.ui.windows.window_mut(id))
        {
            window.tree.set_hidden(group, true);
        }
        self.close_box(REMOVE);
    }

    pub(super) fn board_box_answer(&mut self, role: &str, answer: BoxAnswer) -> bool {
        match role {
            REMOVE => {
                if answer == BoxAnswer::Yes && self.board_visible(BOARD) {
                    self.nqp_send(Request::BoardRemove {});
                }
            }
            TOO_LONG => {
                if let Some(dialog) = &mut self.nqp.board.dialog {
                    dialog.suspended = false;
                    let name = dialog.window();
                    if let Some(id) = self.nqp_window(name) {
                        self.ui.windows.show(id, true);
                        self.ui.windows.focus(id);
                    }
                }
            }
            _ => return false,
        }
        true
    }

    fn show_board_ask_bar(&mut self) {
        let Some(ask) = self.nqp.board.asks.front() else {
            return;
        };
        let name = ask.name.clone();
        if let (Some(window), Some(node), Some(_), Some(_)) = (
            self.nqp_window(ASK_BAR),
            self.nqp_control(ASK_BAR, "txt_name"),
            self.nqp_control(ASK_BAR, "btn_bar"),
            self.nqp_control(ASK_BAR, "btn_open"),
        ) {
            let colour = self
                .content
                .profile
                .int("nqp.board.ask_colour")
                .unwrap_or(0xff80ffff) as u32;
            let focused = self.ui.windows.focused();
            self.ui.windows.show(window, true);
            if let Some(focused) = focused {
                self.ui.windows.focus(focused);
            }
            if let Some(window) = self.ui.windows.window_mut(window) {
                party_label(&mut window.tree, node, Some((&name, colour)));
            }
            self.nqp.board.ask_started = self.time.now;
        }
    }

    fn board_ask_input(&mut self, frame: &UiFrame, escape: Option<WindowId>) {
        let Some(ask) = self.nqp.board.asks.front() else {
            return;
        };
        let Some(window) = self.nqp_window(ASK) else {
            return;
        };
        if self.nqp.board.ask_open {
            let accept = self.nqp_clicked(frame, ASK, "btn_ok")
                || self.ui.windows.focused() == Some(window) && enter(frame);
            let decline = escape == Some(window) || self.nqp_clicked(frame, ASK, "btn_cancel");
            if accept || decline {
                if accept && !self.board_visible(ASK) {
                    return;
                }
                self.nqp_send(Request::BoardJoinAnswer {
                    seeker: ask.from,
                    accept,
                });
                self.nqp.board.asks.pop_front();
                self.nqp.board.ask_open = false;
                self.hide_board_window(ASK);
                self.hide_board_window(ASK_BAR);
                self.show_board_ask_bar();
            }
        } else if self.board_visible(ASK_BAR)
            && self.nqp_clicked(frame, ASK_BAR, "btn_open")
            && ["text_msg", "btn_ok", "btn_cancel"]
                .iter()
                .all(|role| self.nqp_control(ASK, role).is_some())
        {
            let text = self.party_question("party.board.asked", &ask.name, ask.level, ask.class);
            self.hide_board_window(ASK_BAR);
            self.ui.windows.show(window, true);
            self.ui.windows.focus(window);
            self.nqp_set_text(ASK, "text_msg", text);
            self.nqp.board.ask_open = true;
        }
    }
}

pub(super) fn english(key: &str) -> Option<&'static str> {
    Some(match key {
        "party.board.all" => "All",
        "party.board.seekers" => "Seekers",
        "party.board.parties" => "Parties",
        "party.board.zone_other" => "Other zone",
        "party.board.levels" => "{low}–{high}",
        "party.board.members" => "{members}/{max}",
        "party.board.ask_sent" => "Join request sent to {name}.",
        "party.board.ask_busy" => "You already belong to a party.",
        "party.board.no_auto" => "No matching party for Auto Entry.",
        REMOVE => "Withdraw your party board listing?",
        TOO_LONG => "Your listing message is too long.",
        "party.board.asked" => "{name} (level {level}, {class}) asks to join the party.",
        "party.board.declined" => "The join request to {name} was declined or expired.",
        "party.board.result.register" => "Party board registration result.",
        "party.board.result.update" => "Party board update result.",
        "party.board.result.remove" => "Party board withdrawal result.",
        "party.board.result.removed" => "Your party board entry was removed.",
        _ => return None,
    })
}

impl FrontRuntime {
    pub(super) fn party_board_overlay(&self, quads: &mut Vec<(NodeId, cs_ui::draw::UiQuad)>) {
        use super::party::{icon_quad, matches_id};
        let Some(window) = self.nqp_window(BOARD).and_then(|id| self.ui.windows.window(id)) else {
            return;
        };
        let Some(root) = window.tree.root() else {
            return;
        };
        if !window.visible() {
            return;
        }
        let profile = &self.content.profile;
        let Some((_, first)) = columns(profile).find(|(column, _)| *column == "classes") else {
            return;
        };
        let icons = profile.list("nqp.board.class_icons").unwrap_or_default();
        let scale = window.tree.scale().factor() as f32;
        for (row, entry) in self.nqp.board.entries.iter().enumerate() {
            let Some(cell) = self
                .nqp_control(BOARD, &format!("text_{:02}", usize::from(first) + row))
                .filter(|&id| window.tree.is_visible(id))
                .and_then(|id| window.tree.node(id))
            else {
                continue;
            };
            let [left, top, _, bottom] = cell.rect.map(|edge| edge as f32);
            let size = bottom - top - 6.0 * scale;
            if size <= 0.0 {
                continue;
            }
            let groups = if entry.kind == BoardKind::Seeker {
                self.board_groups(entry.class)
            } else {
                entry.wanted
            };
            for group in 0..self.board_class_lines().len().min(32) {
                if groups & (1 << group) == 0 {
                    continue;
                }
                if let Some(image) = icons.iter().find_map(|icon| {
                    (field(icon, "group") == Some(&ProfileValue::Int(group as i64))
                        && matches_id(icon, "nations", entry.nation.into()))
                    .then(|| field(icon, "image").and_then(profile_str))
                    .flatten()
                }) {
                    let x = left + 2.0 * scale + group as f32 * size;
                    let y = top + scale;
                    quads.push((
                        root,
                        icon_quad(image, [x, y, x + size, y + size], window.tree.scale().filter()),
                    ));
                }
            }
        }
    }
}
