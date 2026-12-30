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
    /// NQP-066 (Q-1976): the recruit opening of `nqp.party.join_recruit` has been made since the player joined; the
    /// party's end or the player's leaving resets it.
    join_recruited: bool,
    /// REF-020A (Q-1805): a replay is forming its start's party, which NQP-066's recruit opening does not follow.
    #[cfg(feature = "dev")]
    replay_hold: bool,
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
    /// NQP-066 (Q-1976): opened by a member's join under `nqp.party.join_recruit`, as if the player led; it stays
    /// open though the player does not lead.
    joined: bool,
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
                    // NQP-072: the list that shows the board centres it in the viewport by its placed (scaled)
                    // rectangle, as shown windows are centred (LAY-041 `centre_on_show`). A board already shown
                    // keeps its place on a page turn or search.
                    if self.ui.windows.show(window, true)
                        && let Some([left, top, right, bottom]) =
                            self.ui.windows.window(window).map(|board| board.rect())
                    {
                        let [width, height] = self.ui.windows.viewport().map(|side| side as i32);
                        self.ui.windows.move_to(
                            window,
                            [(width - (right - left)) / 2, (height - (bottom - top)) / 2],
                        );
                    }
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
                // NQP-075 (Q-2588): a result whose text is empty prints nothing, also not the code. The package's
                // empty text wins over the built-in English one, which only a key the package lacks uses.
                if !line.is_empty() {
                    if !code.is_empty() && !line.contains(code) {
                        line.push_str(&format!(" ({code})"));
                    }
                    self.party_line_resolved(line);
                }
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
        #[cfg(feature = "dev")]
        if self.nqp.board.replay_hold {
            return;
        }
        if self.party_zone_listed("nqp.board.off_zones") {
            return;
        }
        let count = self.content.profile.int("nqp.party.recruit_at").unwrap_or(0) as usize;
        if count == 0 || self.nqp.party.len() != count {
            return;
        }
        if self.party_is_leader() {
            self.board_unfiltered();
            self.open_board_dialog(BoardKind::Party, None);
        } else if self
            .content
            .profile
            .bool("nqp.party.join_recruit")
            .unwrap_or(false)
            && !self.nqp.board.join_recruited
        {
            // NQP-066 (Q-1976): a player who joined as a member makes the leader's opening once, as if it led.
            self.nqp.board.join_recruited = true;
            self.board_unfiltered();
            self.show_board_dialog(BoardKind::Party, None, true);
        }
    }

    /// REF-020A (Q-1805): while `hold` is set, members joining the party do not open the board's party dialog
    /// (NQP-066's `recruit_at`). A replay holds it while it forms its start's party before the first step, and
    /// releases it once the client has the whole party, so members who join during the steps open it as usual.
    #[cfg(feature = "dev")]
    pub(crate) fn hold_replay_recruit(&mut self, hold: bool) {
        self.nqp.board.replay_hold = hold;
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
        self.hide_board_ask_bar();
    }

    pub(super) fn board_party_cleared(&mut self) {
        self.board_clear_asks();
        self.nqp.board.join_recruited = false;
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

    /// NQP-075 (Q-2589): the party request's bar hides and leaves the folded whisper stack (CSC-126).
    fn hide_board_ask_bar(&mut self) {
        self.hide_board_window(ASK_BAR);
        self.unstack_party_ask_bar();
    }

    fn board_visible(&self, name: &str) -> bool {
        self.nqp_window(name)
            .and_then(|id| self.ui.windows.window(id))
            .is_some_and(|window| window.accepts_input())
    }

    fn board_class_lines(&self) -> &[ProfileValue] {
        self.content.profile.list("board.class_lines").unwrap_or_default()
    }

    /// NQS-080 (#233): the groups of `board.class_lines` a character of `class` fits, bit i for group i: those that
    /// list its class or its class's `line` (the `classes` table).
    pub(super) fn board_groups(&self, class: u16) -> u32 {
        let line = self
            .nqp_class_line(class)
            .and_then(|line| i64::try_from(line).ok());
        let listed = |id: &ProfileValue| match id {
            ProfileValue::Int(value) => *value == i64::from(class) || Some(*value) == line,
            _ => false,
        };
        self.board_class_lines()
            .iter()
            .take(32)
            .enumerate()
            .filter(|(_, group)| matches!(group, ProfileValue::List(ids) if ids.iter().any(listed)))
            .fold(0, |bits, (i, _)| bits | (1 << i))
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
        {
            node.set_checked(checked);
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
            let hidden = self.nqp.board.drop_down != Some(index);
            self.nqp_hidden(BOARD, &role, hidden);
            // NQP-070 (Q-1834): a list in a group of its own (with its backing image) shows and hides with that
            // group; a list directly under the window root shows and hides alone.
            if let Some(id) = self.nqp_control(BOARD, &role)
                && let Some(tree) = self.ui.windows.window_mut(window).map(|window| &mut window.tree)
                && let Some(group) = tree.node(id).and_then(|list| list.parent())
                && tree.root() != Some(group)
            {
                tree.set_hidden(group, hidden);
            }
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
        if let Some(dialog) = &self.nqp.board.dialog
            && !dialog.suspended
            && !self.board_visible(dialog.window())
        {
            // UIS-023 (Q-2473, Q-2484): the dialog hid with the board, or by another window's opening, and answers
            // nothing; the board takes its own input again.
            self.close_board_dialog();
        }
        if self.nqp.board.dialog.is_some() {
            self.board_dialog_input(frame, escape);
        }
        // NQP-074 (Q-2484): a shown dialog is the board's attached popup (UIS-023), so the board gets none of its own
        // clicks or keys while it shows and its close and Escape work again once it closes; its rows follow no cursor
        // under it. While the too-long box holds the dialog, the board waits for the box.
        let dialog_shown = self
            .nqp
            .board
            .dialog
            .as_ref()
            .is_some_and(|dialog| self.board_visible(dialog.window()));
        if !self.board_visible(BOARD)
            || self
                .nqp
                .board
                .dialog
                .as_ref()
                .is_some_and(|dialog| dialog.suspended)
        {
            return;
        }
        // NQP-073, NQP-074 (Q-2484): the removal question is a child dialog of the board. Asked in a box (a layout
        // without `confirm_box`), the box has the keys (UIS-050) and the board takes none of its own clicks.
        if self.boxes.iter().any(|posted| posted.role == REMOVE) {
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
        let cursor = frame.input.cursor.filter(|_| !dialog_shown);
        self.render_board(cursor, self.nqp.board.selected != previous_selection);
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
        self.show_board_dialog(kind, entry, false);
    }

    /// Opens the registration dialog of `kind`; `joined` marks NQP-066's opening for a member's join (Q-1976).
    fn show_board_dialog(&mut self, kind: BoardKind, entry: Option<&BoardEntry>, joined: bool) {
        self.close_board_dialog();
        let dialog = Registration {
            kind,
            wanted: entry.map_or(0, |entry| entry.wanted),
            suspended: false,
            joined,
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
        self.show_board_dialog_window(window);
        self.render_board_toggles();
    }

    /// NQP-074 (Q-2484): a registration dialog is a child dialog of the board (UIS-023): in front of it, with its mouse
    /// and keys and `edit_message` focused. NQP-066 opens it before the list has shown the board; it is attached as
    /// soon as the board shows.
    fn show_board_dialog_window(&mut self, window: WindowId) {
        let shown = self
            .nqp_window(BOARD)
            .is_some_and(|board| self.ui.windows.show_child_awaiting_owner(window, board, true));
        if !shown {
            self.ui.windows.show(window, true);
            self.ui.windows.focus(window);
        }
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
        let joined = dialog.joined;
        let Some(window) = self.nqp_window(name) else {
            return;
        };
        if dialog.suspended || !self.board_visible(name) {
            return;
        }
        if !joined && !self.can_register_on_board(kind) {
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
                        self.show_board_dialog_window(id);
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
            // NQP-075 (Q-2589): the bar stands in the folded whisper stack as its newest bar (CSC-126).
            self.stack_party_ask_bar(window);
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
                self.hide_board_ask_bar();
                self.show_board_ask_bar();
            }
        } else if self.board_visible(ASK_BAR)
            && self.nqp_clicked(frame, ASK_BAR, "btn_open")
            && ["text_msg", "btn_ok", "btn_cancel"]
                .iter()
                .all(|role| self.nqp_control(ASK, role).is_some())
        {
            let text = self.party_question("party.board.asked", &ask.name, ask.level, ask.class);
            self.hide_board_ask_bar();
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
        let trim = profile.int("nqp.board.class_icon_trim").unwrap_or(6).clamp(0, 32) as f32;
        for (row, entry) in self.nqp.board.entries.iter().enumerate() {
            let Some(cell) = self
                .nqp_control(BOARD, &format!("text_{:02}", usize::from(first) + row))
                .filter(|&id| window.tree.is_visible(id))
                .and_then(|id| window.tree.node(id))
            else {
                continue;
            };
            let [left, top, _, bottom] = cell.rect.map(|edge| edge as f32);
            // NQP-071 (Q-2496): the row's height less `nqp.board.class_icon_trim`, never below 1 px.
            let size = (bottom - top - trim * scale).max(scale);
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

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use crate::session::npc::{Member, PartyLootMode, PartyRemovedReason};

    use super::super::helper_tests::{front, front_with};
    use super::*;

    /// The fixture's own character.
    const OWN: CharId = 1;

    /// A registration dialog the board's party dialog opens in.
    const DIALOG: &str = "[[root.children]]\nid='edit_message'\nkind='entry'\nrect=[0,30,200,60]\n\
                          font={role='ui',size=12}\n[[root.children]]\nid='btn_ok'\nkind='button'\n\
                          rect=[0,70,65,94]\n[[root.children]]\nid='btn_cancel'\nkind='button'\nrect=[80,70,145,94]\n";

    fn member(id: CharId, name: &str, leader: bool) -> ServerMessage {
        ServerMessage::PartyMember {
            member: Member {
                id,
                entity: None,
                name: name.into(),
                leader,
                level: 9,
                class: 1,
                race: 1,
                nation: 1,
                hp: 80,
                hp_max: 100,
                mp: 20,
                mp_max: 40,
                zone: 14,
                online: true,
            },
        }
    }

    fn info(party: u32, leader: CharId) -> ServerMessage {
        ServerMessage::PartyInfo {
            party,
            leader,
            loot: PartyLootMode::Taker,
            max_size: 8,
        }
    }

    fn removed(member: CharId) -> ServerMessage {
        ServerMessage::PartyRemoved {
            member,
            reason: PartyRemovedReason::Left,
        }
    }

    fn queries(sent: &Rc<RefCell<Vec<Request>>>) -> usize {
        sent.borrow()
            .iter()
            .filter(|request| matches!(request, Request::BoardQuery { page: 0, .. }))
            .count()
    }

    fn dialog_shown(front: &FrontRuntime) -> bool {
        front
            .nqp_window(PARTY_DIALOG)
            .and_then(|window| front.ui.windows.window(window))
            .is_some_and(|window| window.visible())
    }

    /// The lines one board result prints, with `strings` as the package's English `party` strings (none when empty).
    fn board_result_lines(strings: &str, action: BoardAction, code: PartyCode) -> Vec<String> {
        let mut f = crate::front::social_test::Fixture::new("", &[], |source| {
            if !strings.is_empty() {
                source.insert("strings/en/party.toml", strings.to_owned());
            }
        });
        let before = f.front.hud().unwrap().lines().len();
        f.front.observe_nqp(&ServerMessage::BoardResult {
            action,
            kind: BoardKind::Seeker,
            code,
        });
        f.front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .skip(before)
            .map(|line| line.text.clone())
            .collect()
    }

    /// NQP-075 (Q-2588): a result whose package text is empty prints nothing, also not the code, even though the
    /// built-in English has a text for the key.
    #[test]
    fn t_nqp_075_q2588_an_empty_board_result_text_prints_nothing() {
        let strings = "'party.board.result.register' = ''\n'party.board.result.removed' = ''";
        for (action, code) in [
            (BoardAction::Register, PartyCode::Ok),
            (BoardAction::Register, PartyCode::Full),
            (BoardAction::Removed, PartyCode::Other),
        ] {
            assert_eq!(
                board_result_lines(strings, action, code),
                Vec::<String>::new(),
                "{action:?} {code:?}"
            );
        }
    }

    /// NQP-075 (Q-2588): a non-empty package text prints, with the code after it when not `ok` and not in the text.
    #[test]
    fn t_nqp_075_q2588_a_board_result_text_prints_with_its_code() {
        let strings = "'party.board.result.register' = 'Fixture listing done.'\n\
                       'party.board.result.update' = 'Fixture update {code}.'";
        assert_eq!(
            board_result_lines(strings, BoardAction::Register, PartyCode::Ok),
            ["Fixture listing done."]
        );
        assert_eq!(
            board_result_lines(strings, BoardAction::Register, PartyCode::Full),
            ["Fixture listing done. (full)"]
        );
        assert_eq!(
            board_result_lines(strings, BoardAction::Update, PartyCode::Level),
            ["Fixture update level."]
        );
    }

    /// NQP-075 (Q-2588): a key the package lacks still prints the built-in English text, and the code when not `ok`.
    #[test]
    fn t_nqp_075_q2588_an_absent_board_result_key_prints_the_english_text() {
        for strings in ["", "'party.board.result.update' = ''"] {
            assert_eq!(
                board_result_lines(strings, BoardAction::Register, PartyCode::Ok),
                ["Party board registration result."],
                "{strings:?}"
            );
            assert_eq!(
                board_result_lines(strings, BoardAction::Register, PartyCode::Busy),
                ["Party board registration result. (busy)"],
                "{strings:?}"
            );
        }
    }

    /// NQP-066 (Q-1974, Q-1976): with `nqp.party.join_recruit` false (the default), a player who joins a party as a
    /// member opens nothing when the party reaches `nqp.party.recruit_at` members: no board, no party dialog and no
    /// board query. The same party reached with the player leading asks for the board's page 0.
    #[test]
    fn q1974_joining_as_a_member_at_recruit_at_opens_nothing() {
        for (recruit_at, others) in [(2, &[70][..]), (3, &[70, 71][..])] {
            for leading in [false, true] {
                let (mut front, sent) = front("", &format!("[nqp.party]\nrecruit_at = {recruit_at}\n"), &[]);
                let leader = if leading { OWN } else { others[0] };
                // NQS-062: the joiner gets the party, then every member in join order with the leader first.
                front.observe_party(&info(8, leader));
                if leading {
                    front.observe_party(&member(OWN, "Player", true));
                }
                for (index, &id) in others.iter().enumerate() {
                    front.observe_party(&member(id, &format!("Member {id}"), !leading && index == 0));
                }
                if !leading {
                    front.observe_party(&member(OWN, "Player", false));
                }
                assert_eq!(front.hud_party().0, recruit_at, "recruit_at {recruit_at}");
                let what = format!("recruit_at {recruit_at}, leading {leading}");
                assert_eq!(queries(&sent), usize::from(leading), "{what}: board queries");
                if !leading {
                    assert!(front.nqp.board.dialog.is_none(), "{what}: no party dialog");
                    assert!(
                        front
                            .nqp_window(BOARD)
                            .and_then(|window| front.ui.windows.window(window))
                            .is_none_or(|window| !window.visible()),
                        "{what}: no board"
                    );
                }
            }
        }
    }

    /// NQP-066 (Q-1976): with `nqp.party.join_recruit`, a player who joins as a member makes the leader's recruit
    /// opening (the party dialog and a page-0 query) once, when its copy first reaches `recruit_at`; later joins do
    /// not open it again, and leaving the party resets it for the next join. Without the key nothing opens.
    #[test]
    fn q1976_join_recruit_opens_the_party_dialog_once_per_join() {
        for join_recruit in [true, false] {
            let (mut front, sent) = front_with(
                "",
                &format!("[nqp.party]\nrecruit_at = 3\njoin_recruit = {join_recruit}\n"),
                &[],
                &[(PARTY_DIALOG, DIALOG)],
                "",
            );
            front.ui.windows.create(PARTY_DIALOG, 1).unwrap();
            let what = format!("join_recruit {join_recruit}");
            let opened = usize::from(join_recruit);
            front.observe_party(&info(8, 70));
            front.observe_party(&member(70, "Leader", true));
            front.observe_party(&member(71, "Second", false));
            assert_eq!(queries(&sent), 0, "{what}: two of three");
            front.observe_party(&member(OWN, "Player", false));
            assert!(!front.party_is_leader());
            assert_eq!(queries(&sent), opened, "{what}: the copy reaches recruit_at");
            assert_eq!(dialog_shown(&front), join_recruit, "{what}: the party dialog");
            assert_eq!(
                front
                    .nqp
                    .board
                    .dialog
                    .as_ref()
                    .map(|dialog| (dialog.kind, dialog.joined)),
                join_recruit.then_some((BoardKind::Party, true)),
                "{what}"
            );
            front.close_board_dialog();
            // A member leaves and another joins: the copy reaches recruit_at again, but the opening was made.
            front.observe_party(&removed(71));
            front.observe_party(&member(72, "Third", false));
            assert_eq!(front.hud_party().0, 3);
            assert_eq!(queries(&sent), opened, "{what}: no second opening");
            assert!(!dialog_shown(&front), "{what}: not reopened");
            // The player leaves; joining another party opens it again.
            front.observe_party(&removed(OWN));
            assert_eq!(front.hud_party().0, 0);
            front.observe_party(&info(9, 80));
            front.observe_party(&member(80, "Other", true));
            front.observe_party(&member(81, "Fourth", false));
            front.observe_party(&member(OWN, "Player", false));
            assert_eq!(queries(&sent), 2 * opened, "{what}: the next join");
            assert_eq!(
                dialog_shown(&front),
                join_recruit,
                "{what}: the next join's dialog"
            );
        }
    }

    /// NQS-062's join as the joiner receives it: `PartyInfo`, the leader's `PartyMember` (marked leader), then every
    /// other member's in join order, the player's own among them.
    fn join(front: &mut FrontRuntime, party: u32, leader: CharId, others: &[CharId]) {
        front.observe_party(&info(party, leader));
        front.observe_party(&member(leader, "Leader", true));
        for &id in others {
            front.observe_party(&member(id, &format!("Member {id}"), false));
        }
    }

    fn self_first(on: bool) -> String {
        format!("[nqp.party]\njoin_self_first = {on}\n")
    }

    /// NQP-066 (Q-1982, Q-1983): with `nqp.party.join_self_first`, a player who joins as a member gets its own row
    /// right after the leader's, wherever its `PartyMember` comes in join order; the others keep their order.
    #[test]
    fn q1982_join_self_first_lists_the_leader_the_player_then_the_rest() {
        for (others, order) in [
            (&[OWN][..], &[70, OWN][..]),
            (&[71, OWN][..], &[70, OWN, 71][..]),
            (&[71, 72, OWN][..], &[70, OWN, 71, 72][..]),
        ] {
            let (mut front, _) = front("", &self_first(true), &[]);
            join(&mut front, 8, 70, others);
            assert_eq!(front.nqp.party.order(), order, "joining after {others:?}");
            assert!(!front.party_is_leader(), "joining after {others:?}");
        }
    }

    /// NQP-066: with `nqp.party.join_self_first` false or absent, the joiner's own row is placed like any other
    /// member's: the leader first and the rest, the player included, in join order.
    #[test]
    fn q1982_without_join_self_first_the_joiner_takes_the_last_row() {
        for journal in [self_first(false), String::new()] {
            for (others, order) in [
                (&[OWN][..], &[70, OWN][..]),
                (&[71, 72, OWN][..], &[70, 71, 72, OWN][..]),
                (&[71, OWN, 72][..], &[70, 71, OWN, 72][..]),
            ] {
                let (mut front, _) = front("", &journal, &[]);
                join(&mut front, 8, 70, others);
                assert_eq!(
                    front.nqp.party.order(),
                    order,
                    "{journal:?}, joining after {others:?}"
                );
            }
        }
    }

    /// NQP-066 (Q-1983): a reconnect within the grace gets the party again as on a join (NQS-064), with the player's
    /// `PartyMember` in its join-order place; with `nqp.party.join_self_first` the player is still listed after the
    /// leader, and a copy sent again over a kept copy keeps its display order.
    #[test]
    fn q1983_a_reconnect_lists_the_player_after_the_leader() {
        use crate::session::messages::CharState;
        for on in [true, false] {
            let (mut front, _) = front("", &self_first(on), &[]);
            let order: &[CharId] = if on {
                &[70, OWN, 71, 72]
            } else {
                &[70, 71, OWN, 72]
            };
            join(&mut front, 8, 70, &[71, OWN]);
            front.observe_party(&member(72, "Member 72", false));
            assert_eq!(front.nqp.party.order(), order, "self first {on}: before");
            // The same copy sent again over the kept one replaces rows in place.
            join(&mut front, 8, 70, &[71, OWN, 72]);
            assert_eq!(front.nqp.party.order(), order, "self first {on}: sent again");
            // Entering the world again starts from an empty copy.
            let character = front.player.as_ref().unwrap().character.as_ref().clone();
            front.observe_nqp(&ServerMessage::EnterWorld {
                zone: 14,
                position: [0.0; 3],
                heading: 0.0,
                character: Box::new(CharState::from(character)),
                tick: 0,
                tick_rate: 20,
                time_of_day: 12.0,
                entity: 1,
            });
            assert!(front.nqp.party.order().is_empty(), "self first {on}: entered");
            join(&mut front, 8, 70, &[71, OWN, 72]);
            assert_eq!(front.nqp.party.order(), order, "self first {on}: reconnected");
            assert!(!front.party_is_leader(), "self first {on}");
        }
    }

    /// NQP-066 (Q-1983): with `nqp.party.join_self_first`, a member who joins later takes the last row on the joiner's
    /// client and on the leader's, and the leader's own client keeps itself first.
    #[test]
    fn q1983_later_members_and_the_leaders_copy_keep_the_last_row_rule() {
        let (mut joiner, _) = front("", &self_first(true), &[]);
        join(&mut joiner, 8, 70, &[71, OWN]);
        joiner.observe_party(&member(72, "Member 72", false));
        joiner.observe_party(&member(73, "Member 73", false));
        assert_eq!(
            joiner.nqp.party.order(),
            [70, OWN, 71, 72, 73],
            "the joiner's copy"
        );
        // The player forms a party as its leader (NQS-062: `PartyInfo`, the leader, the joiner), then two more join.
        let (mut leader, _) = front("", &self_first(true), &[]);
        leader.observe_party(&info(9, OWN));
        leader.observe_party(&member(OWN, "Player", true));
        for id in [70, 71, 72] {
            leader.observe_party(&member(id, &format!("Member {id}"), false));
        }
        assert_eq!(leader.nqp.party.order(), [OWN, 70, 71, 72], "the leader's copy");
        assert!(leader.party_is_leader());
    }

    /// NQP-064, NQP-066 (Q-1983): `nqp.party.provisional_row` is as before with `nqp.party.join_self_first`: the
    /// inviter's own provisional row gives way to the party it forms, to a party it joins instead, where the joiner's
    /// rule places it, and to a refusal.
    #[test]
    fn q1983_the_provisional_row_is_unchanged_by_join_self_first() {
        let invited = |name: &str| {
            let (mut front, _) = front(
                "",
                "[nqp.party]\njoin_self_first = true\nprovisional_row = true\n",
                &[],
            );
            front.party_invite_name(name.into());
            assert_eq!(front.nqp.party.order(), [OWN], "provisional");
            assert!(!front.nqp.party.established(), "provisional");
            front
        };
        let mut formed = invited("Member 70");
        formed.observe_party(&info(8, OWN));
        formed.observe_party(&member(OWN, "Player", true));
        formed.observe_party(&member(70, "Member 70", false));
        assert_eq!(formed.nqp.party.order(), [OWN, 70], "formed");
        assert!(formed.party_is_leader());
        let mut joined = invited("Member 71");
        join(&mut joined, 9, 80, &[81, OWN]);
        assert_eq!(joined.nqp.party.order(), [80, OWN, 81], "joined");
        assert!(!joined.party_is_leader());
        let mut refused = invited("Member 72");
        refused.observe_party(&ServerMessage::PartyRefused {
            name: "Member 72".into(),
            code: PartyCode::Declined,
            detail: None,
        });
        assert!(refused.nqp.party.order().is_empty(), "refused");
    }

    /// NQP-066 (Q-1983): leadership reads the leader id, never the display order. With `nqp.party.join_self_first`,
    /// a joiner listed first (its row arrived before the leader's) is not leader, and `recruit_at` reached then opens
    /// the party dialog only through `nqp.party.join_recruit`, as a joined member's.
    #[test]
    fn q1983_display_order_does_not_make_the_joiner_leader() {
        for join_recruit in [false, true] {
            let what = format!("join_recruit {join_recruit}");
            let (mut front, sent) = front_with(
                "",
                &format!(
                    "[nqp.party]\nrecruit_at = 2\njoin_self_first = true\njoin_recruit = {join_recruit}\n"
                ),
                &[],
                &[(PARTY_DIALOG, DIALOG)],
                "",
            );
            front.ui.windows.create(PARTY_DIALOG, 1).unwrap();
            front.observe_party(&info(8, 70));
            front.observe_party(&member(OWN, "Player", false));
            front.observe_party(&member(71, "Member 71", false));
            assert_eq!(
                front.nqp.party.order(),
                [OWN, 71],
                "{what}: the leader's row not yet arrived"
            );
            assert!(!front.party_is_leader(), "{what}: listed first");
            assert_eq!(
                queries(&sent),
                usize::from(join_recruit),
                "{what}: recruit_at reached"
            );
            assert_eq!(
                front.nqp.board.dialog.as_ref().map(|dialog| dialog.joined),
                join_recruit.then_some(true),
                "{what}: opened as a joined member"
            );
            front.observe_party(&member(70, "Leader", true));
            assert_eq!(
                front.nqp.party.order(),
                [70, OWN, 71],
                "{what}: the leader's row first"
            );
            assert!(!front.party_is_leader(), "{what}");
        }
    }
}
