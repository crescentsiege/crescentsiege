//! IWN-080–085: player trade, with offers staged over the server's inventory copy.

use std::{cell::Cell as Flag, collections::VecDeque, ops::Range};

use cs_formats::{
    layout::{HorizontalAlign, NodeKind},
    strings::format::Value as Format,
};
use cs_profile::{
    Profile,
    engine::{
        hud::Relation,
        items_ui::{CellRole, Options, TradeLog},
    },
};
use cs_ui::{
    BoxAnswer, UiEvent, UiFrame,
    controls::{
        ControlState,
        list::{Row, RowSpan},
    },
    input::{ButtonState, KeyboardEvent, LogicalKey, NamedKey},
    text::TextMetrics,
    windows::{WindowId, WindowManager},
};
use cs_world::{
    entities::{Entity, EntityStore, Kind, Life},
    movement::Mover,
};

use super::{
    Windows,
    core::{self, Cell, Changes, Core, CountPrompt, Data, Gesture, Hand, Notice, Place, Source, pos},
    inventory::{self, Effect},
    moves::{self, AreaKind},
};
use crate::{
    hud::rules,
    session::messages::{
        ClientMessage, EntityId, EntityKind, ItemCode, ItemInst, MoneyPlace, NpcWindow, ServerMessage,
        TradeEntry, TradePartner, TradePhase, TradeReason, TradeSide,
    },
};

pub const NAME: &str = "trade";
const ASKING: &str = "items.trade.asking";
const WAITING: &str = "items.trade.waiting";
const ASKED: &str = "items.trade.asked";
pub(crate) const CONFIRM: &str = "items.trade.confirm";
/// IWN-084: the two decision buttons, `btn_trade_my` a toggle in some layouts.
const DECISIONS: [&str; 2] = ["btn_trade_my", "btn_trade_other"];
/// IWN-083 (Q-2495): `btn_gold` and the optional second coin button beside the offered money, the same button.
const GOLD: [&str; 2] = ["btn_gold", "btn_gold2"];

/// IWN-083A (Q-2597): the colour of an item's tooltip name line, none for the list's text colour.
pub(crate) type NameColour<'a> = &'a dyn Fn(&ItemInst) -> Option<u32>;

/// IWN-083A (Q-2597): the most lines the trade log keeps; the oldest go first.
const LOG_LINES: usize = 64;
/// Stands for `{item}` while a log line is formatted, so the name's place in the text is known.
const ITEM_MARK: &str = "\u{e000}";

#[derive(Debug, Default)]
pub struct Trade {
    partner: Option<TradePartner>,
    decided_self: bool,
    pub(crate) deciding: bool,
    decided_partner: bool,
    closing: bool,
    shop: Option<EntityId>,
    /// IWN-083A (Q-2597): what the partner put in.
    log: Log,
}

/// IWN-083A (Q-2597): the lines of `iwn.trade.log`, oldest first.
#[derive(Debug, Default)]
struct Log {
    lines: VecDeque<LogLine>,
    /// The list control the lines were last written into.
    list: Option<String>,
    /// Set when a line is added: the next refresh scrolls the list to its newest line.
    scroll: Flag<bool>,
}

/// IWN-083A (Q-2597): one line of the trade log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub text: String,
    /// Where the item's name is in `text`.
    pub item: Range<usize>,
    /// The colour of the item's tooltip name line; none is the list's text colour.
    pub colour: Option<u32>,
}

impl Trade {
    pub(crate) fn active_partner(&self, core: &Core) -> Option<EntityId> {
        active(core)
            .then(|| self.partner.as_ref().map(|partner| partner.id))
            .flatten()
    }

    pub(crate) fn ask(
        &mut self,
        core: &mut Core,
        ui: &WindowManager,
        data: &Data<'_>,
        target: Option<EntityId>,
        entity: Option<&Entity>,
        own: Option<(&Entity, &Mover)>,
    ) -> Option<ClientMessage> {
        if active(core) {
            return None;
        }
        if data.profile.bool("iwn.trade.local_checks").unwrap_or(true)
            && (data.player.dead
                || npc_open(ui)
                || shown(ui, "stall_setup")
                || !own.zip(entity).is_some_and(|((own, mover), other)| {
                    !mover.locks.merchant
                        && other.id != own.id
                        && other.kind == Kind::Player
                        && other.life == Life::Alive
                        && mover.position.distance(other.motion.goal) <= trade_range(data.profile)
                }))
        {
            core.line(data, "items.trade.cannot", data.fail_colour());
            return None;
        }
        let Some(target) = target else {
            core.line(data, "items.trade.cannot", data.fail_colour());
            return None;
        };
        self.partner = entity.map(|entity| TradePartner {
            id: entity.id,
            name: entity.name.clone(),
        });
        Some(ClientMessage::TradeAsk { target })
    }

    /// IWN-081 (Q-1621): after `TradeAsk` is sent, `items.trade.asking` prints as an information line, when
    /// defined.
    pub(crate) fn asking(&self, core: &mut Core, data: &Data<'_>, player: &str) {
        let other = self.partner.as_ref().map_or("", |partner| partner.name.as_str());
        if let Some(text) = data.text(
            ASKING,
            &[("self", Format::Text(player)), ("other", Format::Text(other))],
        ) {
            let colour = data.integer("iwn.trade.asking_colour", 0xffff_ffff);
            core.notices.push(Notice { text, colour });
        }
    }

    pub(crate) fn observe(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        (player, refuse): (&str, bool),
        (message, name_colour): (&ServerMessage, NameColour<'_>),
    ) -> Vec<Effect> {
        if let Some(log) = TradeLog::from_profile(data.profile) {
            self.record(
                core,
                (&mut *ui, windows),
                data,
                (player, &log),
                message,
                name_colour,
            );
        }
        match message {
            ServerMessage::TradeState {
                state,
                partner,
                decided_self,
                decided_partner,
                reason,
                detail,
            } => {
                let previous = core.copy.trade_phase.unwrap_or(TradePhase::None);
                if let Some(partner) = partner {
                    self.partner = Some(partner.clone());
                }
                // IWN-084 (Q-2474): a decision the server clears while the trade stays open leaves both buttons
                // normal and unchecked.
                if *state == TradePhase::Open
                    && previous == TradePhase::Open
                    && ((self.decided_self && !*decided_self) || (self.decided_partner && !*decided_partner))
                {
                    reset_decisions(ui, windows);
                }
                self.decided_self = *decided_self;
                if *state != TradePhase::Open || *decided_self {
                    self.deciding = false;
                }
                self.decided_partner = *decided_partner;
                match state {
                    TradePhase::Waiting if previous != *state => vec![Effect::CancelBox {
                        id: WAITING,
                        text: self.prompt(data, WAITING, player),
                    }],
                    TradePhase::Open if previous != *state => {
                        if let Some(id) = windows.id(NAME) {
                            ui.show(id, false);
                        }
                        // IWN-084 (Q-2474): every trade opens with both buttons normal and unchecked; a hide keeps a
                        // toggle's checked state (UIS-030), so the last trade's would show.
                        reset_decisions(ui, windows);
                        vec![Effect::DismissBox(WAITING), Effect::DismissBox(ASKED)]
                    }
                    TradePhase::None => {
                        if let Some(id) = windows.id(NAME) {
                            discard_input(core, ui, id);
                            core.cancel_window(ui, id);
                            ui.hide(id);
                        }
                        let other = self
                            .partner
                            .take()
                            .map_or_else(String::new, |partner| partner.name);
                        self.closing = false;
                        if let Some(detail) = detail {
                            core.detail(data, detail, data.fail_colour());
                        } else if let Some(reason) = reason
                            && let Some(text) = data.text(
                                &format!("items.trade.{}", reason.name()),
                                &[("other", Format::Text(&other))],
                            )
                        {
                            let colour = if *reason == TradeReason::Done {
                                0xffffffff
                            } else {
                                data.fail_colour()
                            };
                            core.notices.push(Notice { text, colour });
                        }
                        vec![
                            Effect::DismissBox(WAITING),
                            Effect::DismissBox(ASKED),
                            Effect::DismissBox(CONFIRM),
                        ]
                    }
                    _ => Vec::new(),
                }
            }
            ServerMessage::TradeAsked { from, name }
                if core.copy.trade_phase == Some(TradePhase::Asked)
                    && self.partner.as_ref().is_none_or(|partner| partner.id == *from) =>
            {
                self.partner = Some(TradePartner {
                    id: *from,
                    name: name.clone(),
                });
                let mut effects = Vec::new();
                if refuse {
                    core.line(data, "items.trade.refused_auto", data.fail_colour());
                    effects.push(Effect::Send(ClientMessage::TradeAnswer { accept: false }));
                } else if npc_open(ui) {
                    for (name, npc, window) in [
                        ("shop", self.shop, NpcWindow::Shop),
                        (
                            "storage",
                            core.copy.storage.as_ref().map(|storage| storage.npc),
                            NpcWindow::Storage,
                        ),
                    ] {
                        if let Some(id) = ui.named_window(name)
                            && ui.window(id).is_some_and(|window| window.accepts_input())
                        {
                            ui.hide(id);
                            if let Some(npc) = npc {
                                effects.push(Effect::Send(ClientMessage::NpcWindowClose {
                                    npc,
                                    window,
                                    code: None,
                                    detail: None,
                                }));
                            }
                        }
                    }
                    effects.push(Effect::Send(ClientMessage::TradeAnswer { accept: false }));
                } else {
                    if let Some(id) = windows.id(inventory::NAME) {
                        ui.hide(id);
                    }
                    effects.push(Effect::YesNo {
                        id: ASKED,
                        text: self.prompt(data, ASKED, player),
                    });
                }
                effects
            }
            ServerMessage::TradeOffers { side, items, money }
                if core.copy.trade_phase == Some(TradePhase::Open)
                    && change_clears_decision(data.profile) =>
            {
                let old = match side {
                    TradeSide::Own => &core.copy.trade_own,
                    TradeSide::Partner => &core.copy.trade_partner,
                };
                if old.items == *items && old.money == *money {
                    return Vec::new();
                }
                if self.decided_self || self.decided_partner || self.deciding {
                    // IWN-084 (Q-2474): the cleared decisions leave both buttons normal and unchecked.
                    reset_decisions(ui, windows);
                }
                self.decided_self = false;
                self.decided_partner = false;
                self.deciding = false;
                vec![Effect::DismissBox(CONFIRM)]
            }
            ServerMessage::ShopOpen { npc, .. } => {
                self.shop = Some(*npc);
                Vec::new()
            }
            ServerMessage::NpcWindowClose {
                window: NpcWindow::Shop,
                npc,
                ..
            } if self.shop == Some(*npc) => {
                self.shop = None;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// IWN-083A (Q-2597): the log gets a line for each partner offer cell a `TradeOffers` fills or gives another item,
    /// in cell order; a stack that only grows, an emptied cell, money and the own offers add none. It keeps at most
    /// [LOG_LINES] lines, a line staying when its item leaves, and is emptied when the window opens and closes. It runs
    /// before the copy takes the message, so the copy still holds the offers it replaces.
    fn record(
        &mut self,
        core: &Core,
        (ui, windows): (&mut WindowManager, &Windows),
        data: &Data<'_>,
        (player, log): (&str, &TradeLog),
        message: &ServerMessage,
        name_colour: NameColour<'_>,
    ) {
        match message {
            ServerMessage::TradeState { state, .. } => {
                let previous = core.copy.trade_phase.unwrap_or(TradePhase::None);
                let opens = *state == TradePhase::Open && previous != TradePhase::Open;
                if !opens && *state != TradePhase::None {
                    return;
                }
                self.log.lines.clear();
            }
            ServerMessage::TradeOffers {
                side: TradeSide::Partner,
                items,
                ..
            } => {
                let old = &core.copy.trade_partner.items;
                let mut entries: Vec<&TradeEntry> = items.iter().collect();
                entries.sort_by_key(|entry| entry.index);
                let mut added = false;
                for entry in entries {
                    let before = old.iter().find(|old| old.index == entry.index);
                    if !another_item(before, entry) {
                        continue;
                    }
                    if let Some(line) = log_line(data, (player, log), &entry.inst, name_colour(&entry.inst)) {
                        self.log.lines.push_back(line);
                        added = true;
                    }
                }
                if !added {
                    return;
                }
                while self.log.lines.len() > LOG_LINES {
                    self.log.lines.pop_front();
                }
                self.log.scroll.set(true);
            }
            _ => return,
        }
        self.log.list = Some(log.list.clone());
        self.write_log(ui, windows, &log.list);
    }

    /// IWN-083A: the lines into the list control `list`, one row each, in the list's text colour; a line whose item has
    /// a colour draws as three spans, the item's name in that colour between the text before and after it.
    fn write_log(&self, ui: &mut WindowManager, windows: &Windows, list: &str) {
        let (Some(id), Some(node)) = (windows.id(NAME), windows.control(ui, NAME, list)) else {
            return;
        };
        if let Some(node) = ui.window_mut(id).and_then(|window| window.tree.node_mut(node))
            && let ControlState::List(state) = &mut node.control
        {
            // IWN-083A (spec 9bb05f3): the log's lines are centred.
            state.align = HorizontalAlign::Centre;
            state.set_rows(
                self.log
                    .lines
                    .iter()
                    .map(|line| Row::new(line.text.clone()))
                    .collect(),
            );
            state.set_row_spans(self.log.lines.iter().map(LogLine::spans).collect());
        }
    }

    /// IWN-083A: after a line is added, the list's first row is the one that shows its newest line last.
    fn scroll_log(&self, ui: &mut WindowManager, windows: &Windows, metrics: &mut impl TextMetrics) {
        let Some(list) = self.log.list.as_deref().filter(|_| self.log.scroll.take()) else {
            return;
        };
        let (Some(id), Some(node)) = (windows.id(NAME), windows.control(ui, NAME, list)) else {
            return;
        };
        let Some(window) = ui.window_mut(id) else { return };
        let scale = window.tree.scale();
        let Some(node) = window.tree.node_mut(node) else {
            return;
        };
        let NodeKind::List { font, .. } = &node.kind else {
            return;
        };
        // UIS-035's rows: each a line high, `spacing` apart, shown while its bottom is above the list's.
        let cell = metrics
            .measure(font, scale.factor() as f32, "")
            .line_height
            .round() as i32;
        let [_, top, _, bottom] = node.rect;
        let ControlState::List(state) = &mut node.control else {
            return;
        };
        let advance = cell.saturating_add(scale.pixels(state.spacing)).max(1);
        let room = bottom.saturating_sub(top).saturating_sub(cell);
        let shown = if cell > 0 && room > 0 {
            usize::try_from((room - 1) / advance + 1).unwrap_or(0)
        } else {
            0
        };
        let rows = state.rows().len();
        state.set_first_row(rows.saturating_sub(shown));
    }

    /// IWN-083A (Q-2597): the trade log's lines, oldest first.
    pub fn log(&self) -> impl Iterator<Item = &LogLine> {
        self.log.lines.iter()
    }

    fn prompt(&self, data: &Data<'_>, id: &str, player: &str) -> String {
        let other = self.partner.as_ref().map_or("", |partner| partner.name.as_str());
        data.text(
            id,
            &[("self", Format::Text(player)), ("other", Format::Text(other))],
        )
        .unwrap_or_default()
    }

    pub(crate) fn answer(&mut self, core: &Core, role: &str, answer: BoxAnswer) -> Option<Effect> {
        if self.closing {
            return None;
        }
        if role == CONFIRM && !std::mem::take(&mut self.deciding) {
            return None;
        }
        match (core.copy.trade_phase?, role, answer) {
            (TradePhase::Waiting, WAITING, BoxAnswer::Cancel)
            | (TradePhase::Open, CONFIRM, BoxAnswer::No | BoxAnswer::Cancel) => self.cancel(),
            (TradePhase::Asked, ASKED, answer) => Some(Effect::Send(ClientMessage::TradeAnswer {
                accept: answer == BoxAnswer::Yes,
            })),
            (TradePhase::Open, CONFIRM, BoxAnswer::Yes) if !self.decided_self => {
                Some(Effect::Send(ClientMessage::TradeDecide))
            }
            _ => None,
        }
    }

    pub(crate) fn is_box(role: &str) -> bool {
        matches!(role, WAITING | ASKED | CONFIRM)
    }

    fn cancel(&mut self) -> Option<Effect> {
        if self.closing {
            return None;
        }
        self.closing = true;
        Some(Effect::Send(ClientMessage::TradeCancel))
    }

    pub(crate) fn before_input(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
    ) -> Vec<Effect> {
        let Some(id) = windows.id(NAME) else {
            return Vec::new();
        };
        if core.copy.trade_phase != Some(TradePhase::Open) {
            if shown(ui, NAME) {
                ui.hide(id);
            }
            return Vec::new();
        }
        if self.closing || !shown(ui, NAME) {
            discard_input(core, ui, id);
            if let Some(cancel) = self.cancel() {
                return vec![Effect::DismissBox(CONFIRM), cancel];
            }
        }
        if core
            .count
            .as_ref()
            .is_some_and(|count| count.owner == id && count.icon.is_some())
            && core.hand.is_none()
        {
            core.close_count(ui, true);
        }
        Vec::new()
    }

    pub(crate) fn cells(ui: &WindowManager, windows: &Windows, data: &Data<'_>, core: &Core) -> Vec<Cell> {
        let Some(id) = windows.id(NAME) else {
            return Vec::new();
        };
        let Some(bindings) = windows.bindings(NAME) else {
            return Vec::new();
        };
        let areas = core.copy.areas(data);
        bindings
            .cells
            .iter()
            .filter_map(|cell| {
                let node = windows.node(ui, NAME, &cell.control)?;
                let source = match cell.role {
                    CellRole::Inv => {
                        let area = areas.iter().find(|area| {
                            area.matches_reference(&cell.area)
                                && matches!(area.kind, AreaKind::Bag | AreaKind::Extra)
                                && area.has_place(data, cell.index)
                        })?;
                        Source::TradeBag((area.id, cell.index))
                    }
                    CellRole::TradeOwn => Source::TradeOwn(u8::try_from(cell.index).ok()?),
                    CellRole::TradePartner => Source::TradePartner(u8::try_from(cell.index).ok()?),
                    _ => return None,
                };
                Some(Cell {
                    window: id,
                    node,
                    role: cell.role,
                    source,
                    count: cell.count.as_ref().and_then(|path| windows.node(ui, NAME, path)),
                })
            })
            .collect()
    }

    pub(crate) fn refresh(
        &self,
        core: &Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        player_name: &str,
        (partner_colour, metrics): (impl Fn(EntityId) -> Option<u32>, &mut impl TextMetrics),
    ) {
        let Some(id) = windows.id(NAME).filter(|_| shown(ui, NAME)) else {
            return;
        };
        self.scroll_log(ui, windows, metrics);
        let partner = self.partner.as_ref();
        let other = partner.map_or("", |partner| partner.name.as_str());
        windows.set_text(ui, NAME, "text_id_my", player_name.into());
        windows.set_text(ui, NAME, "text_id_other", other.into());
        if !data.rows.trade_name_colours.is_empty() {
            let colour = partner
                .and_then(|partner| partner_colour(partner.id))
                .unwrap_or(0xffffffff);
            set_colour(ui, windows, "text_id_other", colour);
        }
        windows.set_text(ui, NAME, "string_money_my", data.money(core.copy.trade_own.money));
        let amount = core.copy.trade_partner.money;
        windows.set_text(ui, NAME, "string_money_other", data.money(amount));
        let rows = &data.rows.trade_money_colours;
        let colour = if rows.is_empty() {
            data.money_colour(amount)
        } else {
            rows.iter()
                .find(|row| row.at_least.0.is_some_and(|n| n <= amount))
                .map_or(0xffffffff, |row| row.colour)
        };
        set_colour(ui, windows, "string_money_other", colour);
        windows.set_text(
            ui,
            NAME,
            "string_money_inv",
            data.money(available_money(&core.copy)),
        );
        // IWN-084: a decision disables its button, which then draws its disabled image (UIS-030). A pending request
        // or the sent cancel only blocks presses: the buttons keep their look (Q-2474), and `input` ignores the window
        // meanwhile.
        let locked = core.locked(id) || self.closing;
        for (control, disabled, blocked) in [
            ("btn_trade_my", self.decided_self, locked),
            ("btn_trade_other", self.decided_partner, false),
            (GOLD[0], self.decided_self, locked),
            (GOLD[1], self.decided_self, locked),
            ("btn_close", false, locked),
        ] {
            if let Some(node) = windows.control(ui, NAME, control)
                && let Some(node) = ui.window_mut(id).and_then(|window| window.tree.node_mut(node))
            {
                node.disabled = disabled;
                node.ignores_input = blocked;
            }
        }
        for cell in Self::cells(ui, windows, data, core) {
            core.refresh_cell(ui, data, &cell);
        }
    }

    pub(crate) fn input(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        frame: &UiFrame,
    ) -> Vec<Effect> {
        let Some(id) = windows.id(NAME).filter(|_| shown(ui, NAME)) else {
            return Vec::new();
        };
        if core.copy.trade_phase != Some(TradePhase::Open) || self.closing || core.locked(id) {
            return Vec::new();
        }
        let clicked = |role| {
            let control = windows.control(ui, NAME, role);
            frame
                .events
                .iter()
                .any(|event| matches!(event, UiEvent::Click { node } if Some(*node) == control))
        };
        if let Some(dialog) = &mut core.count {
            if dialog.owner != id {
                return Vec::new();
            }
            if self.decided_self {
                core.close_count(ui, true);
                return Vec::new();
            }
            let money = dialog.icon.is_none();
            if money {
                dialog.available = available_money(&core.copy);
            }
            let Some(count) = core.count_answer(ui, windows, &frame.events) else {
                return Vec::new();
            };
            if money {
                let seq = core.sequence();
                return vec![request(
                    id,
                    seq,
                    ClientMessage::MoneyMove {
                        seq,
                        from: MoneyPlace::Carried,
                        to: MoneyPlace::Trade,
                        amount: count,
                    },
                    data.money_sound(),
                )];
            }
            if let (Some(hand), Ok(count)) = (core.hand.take(), u32::try_from(count)) {
                return offer(core, ui, data, id, hand, count);
            }
            return Vec::new();
        }
        if clicked("btn_close") {
            discard_input(core, ui, id);
            return self.cancel().into_iter().collect();
        }
        if self.decided_self {
            return Vec::new();
        }
        if core.hand.is_none() && clicked("btn_trade_my") {
            let Some(text) = data.text(CONFIRM, &[]) else {
                return Vec::new();
            };
            self.deciding = true;
            return vec![Effect::YesNo { id: CONFIRM, text }];
        }
        if core.hand.is_none() && GOLD.into_iter().any(clicked) {
            let available = available_money(&core.copy);
            if available > 0 {
                core.open_count(
                    ui,
                    windows,
                    data,
                    CountPrompt {
                        owner: id,
                        money: true,
                        start: data.options.trade_money_start,
                        available,
                        above: data.options.trade_money_above,
                        icon: None,
                    },
                );
            } else {
                core.fail(data, ItemCode::NotEnoughMoney);
            }
            return Vec::new();
        }

        let cells = Self::cells(ui, windows, data, core);
        let cell = frame.input.cursor.and_then(|point| {
            let top = core::window_at(ui, point, |name| icon_window(windows, name));
            (top == Some(id))
                .then(|| inventory::cell_at(ui, &cells, point))
                .flatten()
        });
        if frame.input.left.press
            && let Some(Source::TradeBag(at)) = cell.as_ref().map(|cell| cell.source)
            && let Some(item) = core.item(Source::TradeBag(at))
            && let Err(code) = check_offer(core, data, at, item.serial)
        {
            core.fail(data, code);
            return Vec::new();
        }
        let pick = cell
            .as_ref()
            .is_some_and(|cell| matches!(cell.source, Source::TradeBag(_)));
        let own = cell
            .as_ref()
            .is_some_and(|cell| matches!(cell.source, Source::TradeOwn(_)));
        if core.hand.as_ref().is_some_and(|hand| hand.cell.window != id) {
            return Vec::new();
        }
        if let Gesture::Drop(hand) = core.gesture(ui, data, windows.hand_cells(ui), &frame.input, cell, pick)
            && own
        {
            let count = hand.item.count;
            if count > 1 {
                let stack = hand.item.clone();
                core.hand = Some(hand);
                if !core.open_count(
                    ui,
                    windows,
                    data,
                    CountPrompt {
                        owner: id,
                        money: false,
                        start: Some(u64::from(count)),
                        available: u64::from(count),
                        above: None,
                        icon: Some(stack),
                    },
                ) {
                    core.return_hand();
                }
            } else {
                return offer(core, ui, data, id, hand, count);
            }
        }
        Vec::new()
    }

    pub(crate) fn key(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        key: &KeyboardEvent,
        effects: &mut Vec<Effect>,
    ) -> bool {
        if !matches!(key, KeyboardEvent::Key(key) if key.logical == LogicalKey::Named(NamedKey::Escape)
            && key.state == ButtonState::Pressed)
        {
            return false;
        }
        let Some(id) = windows.id(NAME) else { return false };
        if core.count.as_ref().is_some_and(|count| count.owner == id)
            || core.hand.as_ref().is_some_and(|hand| hand.cell.window == id)
        {
            discard_input(core, ui, id);
            return true;
        }
        if core.copy.trade_phase == Some(TradePhase::Open) && ui.focused_target() == Some(id) {
            if !core.locked(id) {
                effects.extend(self.cancel());
            }
            return true;
        }
        false
    }
}

pub(crate) fn active(core: &Core) -> bool {
    matches!(
        core.copy.trade_phase,
        Some(TradePhase::Waiting | TradePhase::Asked | TradePhase::Open)
    )
}

pub(crate) fn blocks_window(core: &Core, profile: &Profile, name: &str) -> bool {
    active(core)
        && Options::from_profile(profile)
            .trade_blocks
            .iter()
            .any(|window| window == name)
}

pub(crate) fn icon_window(windows: &Windows, name: &str) -> bool {
    matches!(name, NAME | "count_dialog")
        || windows
            .bindings(name)
            .is_some_and(|bindings| !bindings.cells.is_empty())
}

pub(crate) fn routes_input(core: &Core, ui: &WindowManager, windows: &Windows, frame: &UiFrame) -> bool {
    let Some(id) = windows.id(NAME) else { return false };
    core.copy.trade_phase == Some(TradePhase::Open)
        && (core.hand.as_ref().is_some_and(|hand| hand.cell.window == id)
            || core.count.as_ref().is_some_and(|count| count.owner == id)
            || frame.input.cursor.is_some_and(|point| {
                core::window_at(ui, point, |name| icon_window(windows, name)) == Some(id)
            }))
}

fn shown(ui: &WindowManager, name: &str) -> bool {
    ui.named_window(name)
        .and_then(|id| ui.window(id))
        .is_some_and(|window| window.accepts_input())
}

fn npc_open(ui: &WindowManager) -> bool {
    shown(ui, "shop") || shown(ui, "storage")
}

fn available_money(copy: &core::Copy) -> u64 {
    copy.money.saturating_sub(copy.trade_own.money)
}

fn discard_input(core: &mut Core, ui: &mut WindowManager, id: WindowId) {
    if core.count.as_ref().is_some_and(|count| count.owner == id) {
        core.close_count(ui, true);
    }
    if core.hand.as_ref().is_some_and(|hand| hand.cell.window == id) {
        core.return_hand();
    }
}

fn check_offer(core: &Core, data: &Data<'_>, at: Place, serial: u64) -> Result<u32, ItemCode> {
    let item = core
        .item(Source::TradeBag(at))
        .filter(|item| item.serial == serial)
        .ok_or(ItemCode::Stale)?;
    let areas = core.copy.areas(data);
    if !areas
        .iter()
        .any(|area| area.id == at.0 && area.trade && !area.locked_out && area.has_place(data, at.1))
        || data.context(&item, NAME).flagged("no_trade")
        || moves::area_in_use(&areas, &core.copy.slots, at)
    {
        return Err(ItemCode::NotAllowed);
    }
    let offers = &core.copy.trade_own.items;
    if offers.len() >= trade_max_items(data.profile)
        && !offers.iter().any(|entry| entry.inst.serial == serial)
    {
        return Err(ItemCode::NoSpace);
    }
    Ok(item.count)
}

fn offer(
    core: &mut Core,
    ui: &WindowManager,
    data: &Data<'_>,
    id: WindowId,
    hand: Hand,
    count: u32,
) -> Vec<Effect> {
    let Source::TradeBag(at) = hand.cell.source else {
        return Vec::new();
    };
    let serial = hand.item.serial;
    match check_offer(core, data, at, serial) {
        Ok(available) if count <= available => {
            let seq = core.sequence();
            vec![request(
                id,
                seq,
                ClientMessage::TradeOffer {
                    seq,
                    at: pos(at),
                    serial,
                    count,
                },
                data.item_sound(ui, id, &hand.item),
            )]
        }
        result => {
            core.fail(data, result.err().unwrap_or(ItemCode::NotAllowed));
            Vec::new()
        }
    }
}

impl LogLine {
    /// IWN-083A (Q-2597): the text before the item's name, the name in the item's colour and the text after it; none
    /// (the whole line in the list's text colour) without an item colour.
    pub fn spans(&self) -> Vec<RowSpan> {
        let Some(colour) = self.colour else {
            return Vec::new();
        };
        let span = |range: Range<usize>, colour| {
            let text = self.text.get(range).unwrap_or_default().to_owned();
            (!text.is_empty()).then_some(RowSpan { text, colour })
        };
        [
            span(0..self.item.start, None),
            span(self.item.clone(), Some(colour)),
            span(self.item.end..self.text.len(), None),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

/// IWN-083A (Q-2597): whether an offer cell that held `before` now holds another item: it was empty, holds another
/// item number, or another instance of the same item whose count did not grow (a stack that only grows is the same).
fn another_item(before: Option<&TradeEntry>, after: &TradeEntry) -> bool {
    before.is_none_or(|before| {
        before.inst.item != after.inst.item
            || (before.inst.serial != after.inst.serial && after.inst.count <= before.inst.count)
    })
}

/// IWN-083A (Q-2597): the log's `text` with `{item}` the item's shown name (ITM-028), and where the name is; none
/// when the string has no text.
fn log_line(
    data: &Data<'_>,
    (player, log): (&str, &TradeLog),
    item: &ItemInst,
    colour: Option<u32>,
) -> Option<LogLine> {
    let name = crate::items::tooltip::display_name(data, item.item, player);
    let marked = data.text(&log.text, &[("item", Format::Text(ITEM_MARK))])?;
    let start = marked.find(ITEM_MARK);
    let text = marked.replace(ITEM_MARK, &name);
    Some(LogLine {
        text,
        item: start.map_or(0..0, |start| start..start + name.len()),
        colour,
    })
}

fn request(id: WindowId, seq: u16, message: ClientMessage, sound: Option<String>) -> Effect {
    Effect::Request {
        message,
        window: id,
        seq,
        preview: Changes::new(),
        sound,
    }
}

/// IWN-084 (Q-2474): both decision buttons normal and unchecked, as each trade opens and when a decision is cleared.
fn reset_decisions(ui: &mut WindowManager, windows: &Windows) {
    let Some(id) = windows.id(NAME) else { return };
    for control in DECISIONS {
        if let Some(node) = windows.control(ui, NAME, control)
            && let Some(tree) = ui.window_mut(id).map(|window| &mut window.tree)
        {
            if let Some(node) = tree.node_mut(node) {
                node.set_checked(false);
            }
            tree.reset_button(node);
        }
    }
}

fn set_colour(ui: &mut WindowManager, windows: &Windows, control: &str, colour: u32) {
    if let Some(node) = windows.control(ui, NAME, control)
        && let Some(window) = windows.id(NAME).and_then(|id| ui.window_mut(id))
        && let Some(node) = window.tree.node_mut(node)
        && let NodeKind::Text(style) = &mut node.kind
    {
        style.colour = colour;
    }
}

pub(crate) fn partner_colour(
    data: &Data<'_>,
    store: &EntityStore,
    id: EntityId,
    mark: impl Fn(&Entity, &Entity, &str) -> bool,
) -> Option<u32> {
    let own = store.own_entity()?;
    let other = store.get(id)?;
    let relation = if other.nation == own.nation {
        Relation::PlayerAlly
    } else {
        Relation::PlayerEnemy
    };
    data.rows
        .trade_name_colours
        .iter()
        .rev()
        .find(|row| {
            rules::matches(&row.when, relation, EntityKind::Player, own.nation, &|name| {
                mark(other, own, name)
            })
        })
        .map(|row| row.colour)
}

// TODO(engine #9, ISV-150): use the typed trade options when available.
fn trade_range(profile: &Profile) -> f32 {
    profile.float("trade.range").unwrap_or(6.0) as f32
}

fn trade_max_items(profile: &Profile) -> usize {
    profile
        .int("trade.max_items")
        .and_then(|n| usize::try_from(n).ok())
        .unwrap_or(12)
}

fn change_clears_decision(profile: &Profile) -> bool {
    profile.bool("trade.change_clears_decision").unwrap_or(true)
}
