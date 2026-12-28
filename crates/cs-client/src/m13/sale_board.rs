//! BLC-001 sale board windows and BLC-011 row diagnostics.

use cs_profile::{Profile, engine::ui_bindings::companion::sale_cells};

use cs_formats::{layout::NodeKind, strings::format::Value};
use cs_ui::{
    BoxAnswer, UiFrame,
    draw::{UiDrawList, UiFilter, UiQuad, UiTexture},
    input::NamedKey,
    tree::UiTree,
};

use crate::items::core;
use crate::session::{
    m13::{ClientMessage as Request, SaleKind, SalePost},
    messages::{ClientMessage, EntityId, ItemCode, ItemDetail, NpcWindow, ServerMessage},
};

use super::{
    field,
    merchant_ui::{Effect, Ui, key, submitted},
    string,
};

const BOARD: &str = "sale_board";
const SELECT: &str = "sale_board_select";
const EDIT: &str = "sale_board_edit";
const MEMO: &str = "sale_board_memo";
pub(super) const REGISTER: &str = "board.sale.register";
pub(super) const TRADE: &str = "board.sale.trade";

#[derive(Debug)]
struct Page {
    kind: SaleKind,
    page: u16,
    pages: u16,
    posts: Vec<SalePost>,
    npc: Option<EntityId>,
}

#[derive(Debug)]
struct Target {
    kind: SaleKind,
    post: u32,
    name: String,
    fee: u64,
}

#[derive(Debug)]
enum Operation {
    Query { open: bool },
    Register,
    Remove,
    Trade(Target),
}

impl Operation {
    fn name(&self) -> &str {
        match self {
            Self::Query { .. } => "query",
            Self::Register => "register",
            Self::Remove => "remove",
            Self::Trade(_) => "trade",
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct Board {
    page: Option<Page>,
    selected: Option<usize>,
    pending: Option<(u16, f64, Operation)>,
    refresh_after: f64,
    registering: Option<SaleKind>,
    trade: Option<Target>,
    row_nodes: Vec<(usize, cs_ui::NodeId)>,
}

impl Board {
    pub(super) fn observe(&mut self, ui: &mut Ui<'_, '_>, message: &ServerMessage) -> bool {
        match message {
            ServerMessage::SaleBoardList {
                kind,
                page,
                pages,
                posts,
                open,
                npc,
                ..
            } => {
                if (*open || ui.visible(BOARD)) && ui.id(BOARD).is_some() {
                    if *open {
                        if !matches!(self.pending, Some((_, _, Operation::Query { open: true }))) {
                            self.clear_pending(ui);
                        }
                        self.clear_dialogs(ui);
                        self.refresh_after = 0.0;
                        ui.show(BOARD);
                    }
                    self.page = Some(Page {
                        kind: *kind,
                        page: *page,
                        pages: *pages,
                        posts: posts.clone(),
                        npc: *npc,
                    });
                    self.selected = (!posts.is_empty()).then_some(0);
                    self.render(ui);
                }
            }
            ServerMessage::NpcWindowClose {
                npc,
                window: NpcWindow::SaleBoard,
                code,
                detail,
            } if self.page.as_ref().and_then(|page| page.npc) == Some(*npc) => {
                self.close(ui, false);
                if let Some(code) = code {
                    ui.code(*code, detail.as_ref());
                }
            }
            ServerMessage::ZoneChange { .. } => self.close(ui, false),
            ServerMessage::ItemResult { seq, code, detail }
                if self.pending.as_ref().is_some_and(|pending| pending.0 == *seq) =>
            {
                let Some((_, _, operation)) = self.pending.take() else {
                    return false;
                };
                if *code == ItemCode::Ok {
                    if let Operation::Trade(target) = operation {
                        let value = ui
                            .data
                            .text("board.sale.trade_sent", &[("name", Value::Text(&target.name))]);
                        ui.notice(value, 0xffffffff, false);
                        self.close(ui, true);
                        ui.effects.push(Effect::CloseNpc);
                    }
                } else {
                    let (text, colour, boxed) =
                        refusal(&ui.data, &operation, ui.item_reply_name, *code, detail.as_ref());
                    ui.notice(text, colour, boxed);
                }
                return true;
            }
            _ => {}
        }
        false
    }

    fn render(&mut self, ui: &mut Ui<'_, '_>) {
        let Some(page) = &self.page else { return };
        let buy = page.kind == SaleKind::Buy;
        for path in ["img_title_buy", "img_head_buy"] {
            ui.set_shown(BOARD, path, buy);
        }
        for path in ["img_title_sell", "img_head_sell"] {
            ui.set_shown(BOARD, path, !buy);
        }
        let profile = ui.data.profile;
        let page_text = profile.str("blc.board.page").unwrap_or("board.sale.page");
        ui.set_text(
            BOARD,
            "string_page",
            ui.data
                .text(
                    page_text,
                    &[
                        ("page", Value::UInt(u64::from(page.page) + 1)),
                        ("pages", Value::UInt(page.pages.into())),
                    ],
                )
                .unwrap_or_default(),
        );
        let row_count = profile
            .int("blc.board.rows")
            .or_else(|| profile.int("sale_board.page_rows"))
            .unwrap_or(20);
        let separator = profile.str("blc.board.group").unwrap_or_default();
        let colour = profile.int("blc.board.row_colour").unwrap_or(0xffffffff) as u32;
        self.row_nodes.clear();
        for (row, content, path) in sale_cells(profile) {
            let Some(id) = ui.control(BOARD, &path) else {
                continue;
            };
            self.row_nodes.push((row, id));
            let value = page
                .posts
                .get(row)
                .map(|post| match content {
                    "name" => post.name.clone(),
                    "title" => post.title.clone(),
                    "number" => (i64::from(page.page) * row_count + row as i64 + 1).to_string(),
                    "price" => {
                        let digits = grouped(post.price, separator);
                        let price = Value::Shown {
                            text: &digits,
                            number: post.price,
                        };
                        ui.data
                            .text("board.sale.price", &[("price", price)])
                            .unwrap_or(digits)
                    }
                    _ => String::new(),
                })
                .unwrap_or_default();
            if let Some(node) = ui.node_mut(BOARD, &path) {
                node.text = Some(value);
                if let NodeKind::Text(style) = &mut node.kind {
                    style.colour = colour;
                }
            }
        }
        self.memo(ui);
    }

    fn selection(&self) -> Option<&SalePost> {
        self.page.as_ref()?.posts.get(self.selected?)
    }

    fn memo(&self, ui: &mut Ui<'_, '_>) {
        let selection = self.selection();
        ui.set_text(
            MEMO,
            "text_memo",
            selection.map_or_else(String::new, |post| post.memo.clone()),
        );
        if selection.is_none() {
            ui.hide(MEMO);
        }
    }

    pub(super) fn outline(&self, profile: &Profile, tree: &UiTree, list: &mut UiDrawList) {
        let Some(selected) = self.selected else { return };
        let rect = self
            .row_nodes
            .iter()
            .filter(|(row, _)| *row == selected)
            .filter(|(_, node)| tree.is_visible(*node))
            .filter_map(|(_, node)| tree.node(*node).map(|node| node.rect))
            .reduce(|[l, t, r, b], [x, y, w, h]| [l.min(x), t.min(y), r.max(w), b.max(h)]);
        if let Some([l, t, r, b]) = rect {
            let [l, t, r, b] = [l, t, r, b].map(|value| value as f32);
            let colour = profile.int("blc.board.select_colour").unwrap_or(0xff00ff00) as u32;
            for rect in [
                [l, t, r, t + 1.0],
                [l, b - 1.0, r, b],
                [l, t, l + 1.0, b],
                [r - 1.0, t, r, b],
            ] {
                list.quads.push(UiQuad {
                    texture: UiTexture::Solid,
                    rect,
                    uv: [0.0; 4],
                    colour,
                    filter: UiFilter::Point,
                });
            }
        }
    }

    pub(super) fn reconcile(&mut self, ui: &mut Ui<'_, '_>) {
        if self.page.is_some() && !ui.visible(BOARD) {
            self.close(ui, true);
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|(_, expires, _)| ui.now >= *expires)
        {
            self.clear_pending(ui);
            let id = ui
                .data
                .profile
                .str("blc.board.no_reply")
                .unwrap_or("board.sale.no_reply");
            ui.line(
                id,
                ui.data.profile.int("blc.board.fail_colour").unwrap_or(0xffff0000) as u32,
            );
        }
        if self.registering.is_some() && !ui.visible(EDIT) && !ui.visible(BOARD) {
            self.clear_dialogs(ui);
        }
    }

    fn clear_pending(&mut self, ui: &mut Ui<'_, '_>) {
        if let Some((seq, _, _)) = self.pending.take() {
            ui.retire(seq);
        }
    }

    fn close(&mut self, ui: &mut Ui<'_, '_>, send: bool) {
        if let Some(npc) = self.page.take().and_then(|page| page.npc).filter(|_| send) {
            ui.effects.push(Effect::World(ClientMessage::NpcWindowClose {
                npc,
                window: NpcWindow::SaleBoard,
                code: None,
                detail: None,
            }));
        }
        self.selected = None;
        self.refresh_after = 0.0;
        self.clear_pending(ui);
        self.clear_dialogs(ui);
        ui.hide(BOARD);
    }

    fn clear_dialogs(&mut self, ui: &mut Ui<'_, '_>) {
        self.trade = None;
        self.registering = None;
        self.clear_edit(ui);
        ui.hide(MEMO);
        ui.set_text(MEMO, "text_memo", String::new());
        ui.effects
            .extend([Effect::Dismiss(REGISTER), Effect::Dismiss(TRADE)]);
    }

    fn clear_edit(&self, ui: &mut Ui<'_, '_>) {
        ui.hide(EDIT);
        self.reset_entries(ui);
    }

    fn reset_entries(&self, ui: &mut Ui<'_, '_>) {
        let Some(id) = ui.id(EDIT) else { return };
        for (path, digits, limit, default) in [
            ("edit_memo", false, "sale_board.memo_max", 40),
            ("edit_price", true, "blc.board.price_digits", 8),
            ("edit_title", false, "sale_board.title_max", 20),
        ] {
            if let Some(entry) = ui.control(EDIT, path) {
                ui.edit(
                    id,
                    entry,
                    String::new(),
                    digits,
                    ui.data.profile.int(limit).unwrap_or(default) as u16,
                );
            }
        }
    }

    fn request(&mut self, ui: &mut Ui<'_, '_>, operation: Operation, message: impl FnOnce(u16) -> Request) {
        let seq = ui.core.sequence();
        self.pending = Some((
            seq,
            ui.now + ui.data.profile.float("blc.board.wait").unwrap_or(10.0),
            operation,
        ));
        ui.effects.push(Effect::Send(message(seq)));
    }

    pub(super) fn open(&mut self, ui: &mut Ui<'_, '_>, kind: SaleKind) {
        if self.pending.is_none() && ui.id(BOARD).is_some() {
            self.request(ui, Operation::Query { open: true }, |seq| {
                Request::SaleBoardQuery {
                    seq,
                    kind,
                    page: 0,
                    open: true,
                }
            });
        }
    }

    pub(super) fn answer(&mut self, ui: &mut Ui<'_, '_>, role: &str, answer: BoxAnswer) {
        if role == REGISTER {
            if answer == BoxAnswer::Yes && self.registering.is_some() && ui.visible(BOARD) {
                self.reset_entries(ui);
                // UIS-023 (Q-2473): the post dialog is a child dialog of the board.
                if !ui.show_over(BOARD, EDIT) {
                    self.registering = None;
                }
            } else {
                self.registering = None;
            }
        } else if let Some(target) = self.trade.take()
            && answer == BoxAnswer::Yes
            && ui.visible(BOARD)
            && self.pending.is_none()
        {
            let Target { kind, post, fee, .. } = target;
            self.request(ui, Operation::Trade(target), |seq| Request::SaleBoardTrade {
                seq,
                kind,
                post,
                fee,
            });
        }
    }

    pub(super) fn input(&mut self, ui: &mut Ui<'_, '_>, frame: &UiFrame, name: &str) {
        let click = |path| ui.clicked(frame, name, path);
        let focused = ui.id(name) == ui.windows.focused_target();
        let escape = focused && key(frame, NamedKey::Escape);
        match name {
            SELECT => {
                let kind = if click("btn_buy") {
                    Some(SaleKind::Buy)
                } else if click("btn_sell") {
                    Some(SaleKind::Sell)
                } else {
                    None
                };
                if let Some(kind) = kind {
                    ui.hide(SELECT);
                    self.open(ui, kind);
                } else if escape || click("btn_close") {
                    ui.hide(SELECT);
                }
            }
            EDIT => {
                let Some(id) = ui.id(EDIT) else { return };
                let entries = ["edit_title", "edit_price", "edit_memo"].map(|path| ui.control(EDIT, path));
                if escape || click("btn_cancel") {
                    self.registering = None;
                    self.clear_edit(ui);
                } else if click("btn_ok") || (focused && entries.iter().flatten().any(|entry| submitted(frame, *entry))) {
                    if let Some(kind) = self.registering.take().filter(|_| self.pending.is_none()) {
                        let [title, price, memo] = entries.map(|node| node.map(|node| ui.value(id, node)).unwrap_or_default().to_owned());
                        self.clear_edit(ui);
                        self.request(ui, Operation::Register, |seq| Request::SaleBoardRegister {
                            seq, kind, title, price: price.parse().unwrap_or_default(), memo,
                        });
                    }
                } else if focused && frame.input.keyboard.iter().any(|event| matches!(event,
                    cs_ui::input::KeyboardEvent::Key(event) if event.logical == cs_ui::input::LogicalKey::Named(NamedKey::Tab)
                    && event.state == cs_ui::input::ButtonState::Pressed))
                    && let Some(window) = ui.windows.window_mut(id)
                {
                    let entries: Vec<_> = entries.into_iter().flatten().collect();
                    let current = entries.iter().position(|entry| Some(*entry) == window.tree.focused_entry());
                    let next = current.map_or(0, |index| (index + 1) % entries.len());
                    window.tree.focus_entry(entries.get(next).copied());
                }
            }
            MEMO => {
                if escape || click("btn_close") {
                    ui.hide(MEMO);
                } else if let (Some(row), Some(page)) = (self.selected, self.page.as_ref()) {
                    let prev = click("btn_prev") || focused && key(frame, NamedKey::PageUp);
                    let next = click("btn_next") || focused && key(frame, NamedKey::PageDown);
                    self.selected = if prev {
                        row.checked_sub(1)
                    } else if next {
                        Some(row + 1).filter(|row| *row < page.posts.len())
                    } else {
                        None
                    }
                    .or(Some(row));
                    self.memo(ui);
                }
            }
            BOARD => self.board_input(ui, frame, escape),
            _ => {}
        }
    }

    fn board_input(&mut self, ui: &mut Ui<'_, '_>, frame: &UiFrame, escape: bool) {
        let click = |path| ui.clicked(frame, BOARD, path);
        if escape || self.pending.is_none() && click("btn_exit") {
            self.close(ui, true);
            return;
        }
        let Some(page) = &self.page else { return };
        if (frame.input.left.press || frame.input.left.double)
            && let Some(point) = frame.input.cursor
            && let Some(id) = ui.id(BOARD)
            && core::window_at(ui.windows, point, |_| true) == Some(id)
            && let Some(window) = ui.windows.window(id)
            && let Some((row, _)) = self.row_nodes.iter().find(|(row, node)| {
                *row < page.posts.len()
                    && window.tree.is_visible(*node)
                    && window
                        .tree
                        .node(*node)
                        .is_some_and(|node| core::hit(node.rect, point))
            })
        {
            self.selected = Some(*row);
            self.memo(ui);
            if frame.input.left.double {
                ui.show(MEMO);
            }
        }
        if self.pending.is_some() {
            return;
        }
        let kind = page.kind;
        let click = |path| ui.clicked(frame, BOARD, path);
        let next = if click("btn_page_up") {
            page.page.checked_sub(1)
        } else if click("btn_page_down") {
            Some(page.page + 1).filter(|next| *next < page.pages)
        } else if click("btn_refresh") && ui.now >= self.refresh_after {
            self.refresh_after = ui.now + ui.data.profile.float("blc.board.refresh_interval").unwrap_or(3.0);
            Some(page.page)
        } else {
            None
        };
        if let Some(page) = next {
            self.request(ui, Operation::Query { open: false }, |seq| {
                Request::SaleBoardQuery {
                    seq,
                    kind,
                    page,
                    open: false,
                }
            });
        } else if click("btn_register") {
            let kind_name = if kind == SaleKind::Buy { "buy" } else { "sell" };
            let fee = ui
                .data
                .profile
                .int(&format!("sale_board.fees.{kind_name}"))
                .unwrap_or_default() as u64;
            let value = ui.data.text(
                &format!("board.sale.confirm_register.{kind_name}"),
                &[("fee", Value::UInt(fee))],
            );
            if ui.question(REGISTER, value) {
                self.registering = Some(kind);
            }
        } else if let Some(post) = self.selection() {
            let own = Some(post.owner) == ui.character;
            let id = post.post;
            if click("btn_remove") && may_remove(own, ui.gm, ui.data.profile) {
                self.request(ui, Operation::Remove, |seq| Request::SaleBoardRemove {
                    seq,
                    kind,
                    post: id,
                });
            } else if click("btn_whisper") && !own {
                ui.effects.push(Effect::Whisper(post.name.clone()));
            } else if click("btn_trade") && !own {
                let fee = ui.data.profile.int("sale_board.trade_fee").unwrap_or_default() as u64;
                let value = ui.data.text(
                    "board.sale.confirm_trade",
                    &[("fee", Value::UInt(fee)), ("name", Value::Text(&post.name))],
                );
                let target = Target {
                    kind,
                    post: id,
                    name: post.name.clone(),
                    fee,
                };
                if ui.question(TRADE, value) {
                    self.trade = Some(target);
                }
            }
        }
    }
}

fn may_remove(own: bool, gm: u8, profile: &Profile) -> bool {
    own || i64::from(gm) >= profile.int("sale_board.gm_level").unwrap_or(2)
}

fn grouped(price: u64, separator: &str) -> String {
    let digits = price.to_string();
    let mut result = String::new();
    for (index, digit) in digits.char_indices() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            result.push_str(separator);
        }
        result.push(digit);
    }
    result
}

fn refusal(
    data: &core::Data<'_>,
    operation: &Operation,
    request_name: Option<&str>,
    code: ItemCode,
    detail: Option<&ItemDetail>,
) -> (Option<String>, u32, bool) {
    let profile = data.profile;
    let row = profile
        .get("blc.board.codes")
        .and_then(|rows| field(rows, operation.name()))
        .and_then(|rows| field(rows, code.name()?));
    let colour = row
        .and_then(|row| super::merchant_ui::field_int(row, "colour"))
        .or_else(|| profile.int("blc.board.fail_colour"))
        .unwrap_or(0xffff0000) as u32;
    let display = row.and_then(|row| field(row, "display")).and_then(string);
    if display == Some("none") || row.is_none() && matches!(operation, Operation::Query { .. }) {
        return (None, colour, false);
    }
    let value = if let Some(detail) = detail {
        Some(data.detail_text(detail))
    } else if let Some(id) = row.and_then(|row| field(row, "text")).and_then(string) {
        data.text(id, &[])
    } else {
        data.failure_text(request_name, code, None)
    };
    (value, colour, display == Some("box"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::m13::tests::{Fixture, REFUSALS, click, detail, escape, label, press};

    /// A key press that no control handled, as Page Up and Page Down reach the memo viewer.
    fn unhandled(code: cs_platform::input::KeyCode, name: NamedKey) -> UiFrame {
        use cs_platform::input::{KeyEvent, KeyLocation, PhysicalKey};
        use cs_ui::input::{ButtonState, KeyboardEvent, LogicalKey};
        let mut frame = UiFrame::default();
        frame.unhandled_keyboard.push(KeyboardEvent::Key(KeyEvent {
            physical: PhysicalKey::Code(code),
            logical: LogicalKey::Named(name),
            location: KeyLocation::Standard,
            state: ButtonState::Pressed,
            repeat: false,
            synthetic: false,
        }));
        frame
    }

    /// The selection outline's bounds and colour, from its four edge quads.
    fn outline(board: &Board, ui: &Ui<'_, '_>) -> Option<([f32; 4], u32)> {
        let tree = &ui.windows.window(ui.id(BOARD).unwrap()).unwrap().tree;
        let mut list = UiDrawList::default();
        board.outline(ui.data.profile, tree, &mut list);
        if list.quads.is_empty() {
            return None;
        }
        assert_eq!(list.quads.len(), 4);
        let colour = list.quads[0].colour;
        assert!(list.quads.iter().all(|quad| quad.colour == colour));
        let bounds = list
            .quads
            .iter()
            .map(|quad| quad.rect)
            .reduce(|[l, t, r, b], [x, y, w, h]| [l.min(x), t.min(y), r.max(w), b.max(h)])
            .unwrap();
        Some((bounds, colour))
    }

    /// The union of the named cells' rectangles.
    fn cells(ui: &Ui<'_, '_>, paths: &[&str]) -> [f32; 4] {
        let tree = &ui.windows.window(ui.id(BOARD).unwrap()).unwrap().tree;
        paths
            .iter()
            .map(|path| tree.node(ui.control(BOARD, path).unwrap()).unwrap().rect)
            .reduce(|[l, t, r, b], [x, y, w, h]| [l.min(x), t.min(y), r.max(w), b.max(h)])
            .unwrap()
            .map(|value| value as f32)
    }

    fn sent<'a>(ui: &'a Ui<'_, '_>) -> Vec<&'a Request> {
        ui.effects
            .iter()
            .filter_map(|effect| match effect {
                Effect::Send(request) => Some(request),
                _ => None,
            })
            .collect()
    }

    fn ok(seq: u16) -> ServerMessage {
        ServerMessage::ItemResult {
            seq,
            code: ItemCode::Ok,
            detail: None,
        }
    }

    // BLC-010: the selector asks for page 0 of the chosen kind and hides; Close and Escape only
    // hide it. The opened board is focused and shows only its kind's title images.
    #[test]
    fn blc_010_selector_opens_each_kind_and_the_titles_follow_the_kind() {
        let mut fixture = fixture();
        let mut board = Board::default();
        fixture.ui(0.0, |ui| {
            for frame in [click(ui, SELECT, "btn_close"), escape()] {
                assert!(ui.show(SELECT));
                board.input(ui, &frame, SELECT);
                assert!(!ui.visible(SELECT));
            }
            assert!(sent(ui).is_empty());
            for (seq, button, kind, shown, hidden) in [
                (0, "btn_sell", SaleKind::Sell, "img_title_sell", "img_title_buy"),
                (1, "btn_buy", SaleKind::Buy, "img_title_buy", "img_title_sell"),
            ] {
                ui.effects.clear();
                ui.show(SELECT);
                board.input(ui, &click(ui, SELECT, button), SELECT);
                assert!(!ui.visible(SELECT));
                assert!(matches!(
                    sent(ui).as_slice(),
                    [Request::SaleBoardQuery { seq: s, kind: k, page: 0, open: true }]
                        if (*s, *k) == (seq, kind)
                ));
                let mut reply = list(true, 0, vec![post(1, 8, "Seller")]);
                if let ServerMessage::SaleBoardList { kind: listed, .. } = &mut reply {
                    *listed = kind;
                }
                board.observe(ui, &reply);
                board.observe(ui, &ok(seq));
                assert!(ui.visible(BOARD));
                assert_eq!(ui.windows.focused_target(), ui.id(BOARD));
                let tree = &ui.windows.window(ui.id(BOARD).unwrap()).unwrap().tree;
                assert!(tree.is_visible(ui.control(BOARD, shown).unwrap()));
                assert!(!tree.is_visible(ui.control(BOARD, hidden).unwrap()));
                board.input(ui, &escape(), BOARD);
                assert!(!ui.visible(BOARD));
            }
        });
    }

    // BLC-012: a press selects its row; the outline spans the row's resolved, visible cells in
    // the select colour; a row without cells has no outline; a double press opens the memo.
    #[test]
    fn blc_012_press_selects_and_outlines_only_the_resolved_cells() {
        let mut fixture = fixture();
        let mut board = Board::default();
        fixture.ui(0.0, |ui| {
            board.observe(
                ui,
                &list(true, 0, (0..4).map(|id| post(id, 8, "Seller")).collect()),
            );
            assert_eq!(board.selected, Some(0));
            let row_zero = cells(ui, &["text_00", "text_23", "text_46"]);
            assert_eq!(outline(&board, ui), Some((row_zero, 0xff00ff00)));

            board.input(ui, &press(ui, BOARD, "text_01"), BOARD);
            assert_eq!(board.selected, Some(1));
            // Row 1's title and price cells (`text_24`, `text_47`) are absent from the layout.
            assert_eq!(outline(&board, ui), Some((cells(ui, &["text_01"]), 0xff00ff00)));
            assert!(!ui.visible(MEMO));

            let mut double = press(ui, BOARD, "text_02");
            double.input.left.double = true;
            board.input(ui, &double, BOARD);
            assert_eq!(board.selected, Some(2));
            assert!(ui.visible(MEMO));
            assert_eq!(label(ui, MEMO, "text_memo"), "Memo 2");

            // Row 3 has a post but no cell in the layout.
            board.selected = Some(3);
            assert_eq!(outline(&board, ui), None);

            ui.set_shown(BOARD, "text_00", false);
            board.selected = Some(0);
            assert_eq!(
                outline(&board, ui),
                Some((cells(ui, &["text_23", "text_46"]), 0xff00ff00))
            );

            board.observe(ui, &list(false, 0, vec![]));
            assert_eq!(outline(&board, ui), None);
            ui.effects.clear();
            for button in ["btn_remove", "btn_whisper", "btn_trade"] {
                board.input(ui, &click(ui, BOARD, button), BOARD);
            }
            assert!(ui.effects.is_empty());
        });
    }

    // BLC-013: while a request is unanswered the board's buttons do nothing; the board being
    // reopened ends the wait as its `ItemResult` would.
    #[test]
    fn blc_013_buttons_wait_and_a_reopened_board_ends_the_wait() {
        let mut fixture = fixture();
        let mut board = Board::default();
        fixture.ui(0.0, |ui| {
            board.observe(ui, &list(true, 0, vec![post(1, 8, "Seller")]));
            board.input(ui, &click(ui, BOARD, "btn_page_down"), BOARD);
            assert_eq!(sent(ui).len(), 1);
            for button in [
                "btn_page_down",
                "btn_refresh",
                "btn_register",
                "btn_remove",
                "btn_trade",
                "btn_exit",
            ] {
                ui.effects.clear();
                board.input(ui, &click(ui, BOARD, button), BOARD);
                assert!(ui.effects.is_empty(), "{button}");
            }
            assert!(ui.visible(BOARD));
            board.observe(ui, &list(true, 0, vec![post(1, 8, "Seller")]));
            ui.effects.clear();
            board.input(ui, &click(ui, BOARD, "btn_page_down"), BOARD);
            assert!(matches!(
                sent(ui).as_slice(),
                [Request::SaleBoardQuery {
                    seq: 1,
                    page: 1,
                    open: false,
                    ..
                }]
            ));
        });
    }

    // BLC-013 (Q-1630): only the board's buttons wait for an unanswered request. A row press still
    // moves the selection and sends nothing, and Escape still hides the board.
    #[test]
    fn blc_013_a_pending_request_leaves_row_selection_and_escape_working() {
        let mut fixture = fixture();
        let mut board = Board::default();
        fixture.ui(0.0, |ui| {
            board.observe(
                ui,
                &list(true, 0, (0..3).map(|id| post(id, 8, "Seller")).collect()),
            );
            board.input(ui, &click(ui, BOARD, "btn_refresh"), BOARD);
            assert_eq!(sent(ui).len(), 1);
            assert!(board.pending.is_some());
            ui.effects.clear();
            board.input(ui, &press(ui, BOARD, "text_02"), BOARD);
            assert_eq!(board.selected, Some(2));
            assert!(sent(ui).is_empty());
            board.input(ui, &escape(), BOARD);
            assert!(!ui.visible(BOARD));
        });
    }

    // BLC-019: the memo viewer follows the selection with its buttons and keys, stopping at the
    // first and last post; Close and Escape hide it; a refreshed list shows the new selection's
    // memo; Escape hides the board without an NPC close when no NPC opened it.
    #[test]
    fn t_blc_03_blc_019_memo_follows_the_selection_and_closing_without_an_npc_sends_nothing() {
        use cs_platform::input::KeyCode;
        let mut fixture = fixture();
        let mut board = Board::default();
        let mut posts: Vec<_> = (0..3).map(|id| post(id, 8, "Seller")).collect();
        posts[1].memo.clear();
        let without_npc = |open, posts| {
            let mut list = list(open, 0, posts);
            if let ServerMessage::SaleBoardList { npc, .. } = &mut list {
                *npc = None;
            }
            list
        };
        fixture.ui(0.0, |ui| {
            board.observe(ui, &without_npc(true, posts));
            let mut double = press(ui, BOARD, "text_00");
            double.input.left.double = true;
            board.input(ui, &double, BOARD);
            assert!(ui.visible(MEMO));
            let page_up = || unhandled(KeyCode::PageUp, NamedKey::PageUp);
            let page_down = || unhandled(KeyCode::PageDown, NamedKey::PageDown);
            for (frame, row, memo) in [
                (click(ui, MEMO, "btn_prev"), 0, "Memo 0"),
                (page_down(), 1, ""),
                (click(ui, MEMO, "btn_next"), 2, "Memo 2"),
                (page_down(), 2, "Memo 2"),
                (page_up(), 1, ""),
                (click(ui, MEMO, "btn_prev"), 0, "Memo 0"),
            ] {
                board.input(ui, &frame, MEMO);
                assert_eq!(board.selected, Some(row));
                assert_eq!(label(ui, MEMO, "text_memo"), memo);
            }
            board.input(ui, &click(ui, MEMO, "btn_close"), MEMO);
            assert!(!ui.visible(MEMO));
            ui.show(MEMO);
            board.input(ui, &escape(), MEMO);
            assert!(!ui.visible(MEMO));

            ui.show(MEMO);
            board.selected = Some(2);
            board.observe(ui, &without_npc(false, vec![post(7, 8, "Other")]));
            assert!(ui.visible(MEMO));
            assert_eq!(label(ui, MEMO, "text_memo"), "Memo 7");

            ui.effects.clear();
            ui.show(BOARD);
            board.input(ui, &escape(), BOARD);
            assert!(!ui.visible(BOARD));
            assert!(!ui.visible(MEMO));
            assert!(!ui.effects.iter().any(|effect| matches!(effect, Effect::World(_))));
        });
    }

    // BLC-050: every board, end screen, tip and story key loads its default, rejects values
    // outside its range, and the cross-key checks hold.
    #[test]
    fn blc_050_board_keys_default_validate_and_derive_the_columns() {
        use cs_profile::{MemorySource, engine};

        let load = |shared: &str, ui: &str| {
            let source = MemorySource::new()
                .with(
                    cs_profile::MANIFEST_ID,
                    "name='blc-050'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['boards','boards_ui']",
                )
                .with("profile/boards.toml", shared)
                .with("profile/ui/boards.toml", ui);
            Profile::load(
                &source,
                &engine::profile_schema().unwrap(),
                &engine::engine_tables().unwrap(),
            )
        };
        let defaults = load("", "").unwrap();
        for (key, value) in [
            ("blc.board.row_colour", 0xffff_ffff),
            ("blc.board.select_colour", 0xff00_ff00),
            ("blc.board.price_digits", 8),
            ("blc.board.fail_colour", 0xffff_0000),
            ("blc.tips.y", 200),
            ("blc.tips.first_gap", 45),
            ("blc.tips.line_gap", 25),
            ("blc.tips.colour", 0xffff_ff00),
            ("blc.story.colour", 0xffff_ffff),
        ] {
            assert_eq!(defaults.int(key), Some(value), "{key}");
        }
        for (key, value) in [
            ("blc.board.wait", 10.0),
            ("blc.board.refresh_interval", 3.0),
            ("blc.end_screen.hold", 1.0),
            ("blc.tips.title_size", 28.0),
            ("blc.tips.line_size", 18.0),
            ("blc.tips.fade_in", 0.5),
            ("blc.tips.hold", 3.5),
            ("blc.tips.fade_out", 1.0),
            ("blc.story.fade_out", 3.9),
            ("blc.story.hold", 0.1),
            ("blc.story.fade_in", 3.9),
            ("blc.story.caption_fade", 0.8),
            ("blc.story.close_fade", 0.8),
        ] {
            assert_eq!(defaults.float(key), Some(value), "{key}");
        }
        for (key, value) in [
            ("blc.board.page", "board.sale.page"),
            ("blc.board.no_reply", "board.sale.no_reply"),
            ("blc.tips.role", "banner"),
        ] {
            assert_eq!(defaults.str(key), Some(value), "{key}");
        }
        assert_eq!(defaults.bool("blc.tips.enabled"), Some(true));
        assert_eq!(defaults.bool("blc.story.fill"), Some(false));
        assert_eq!(defaults.int("blc.board.rows"), None);
        assert_eq!(defaults.str("blc.board.group"), None);
        assert_eq!(defaults.list("blc.end_screen.sets").map(<[_]>::len), Some(0));

        // The default columns: names from 0, titles from `rows`, prices from 2 × `rows`.
        let shared = load("[sale_board]\npage_rows=3", "").unwrap();
        let paths: Vec<_> = sale_cells(&shared)
            .into_iter()
            .map(|(row, content, path)| format!("{row}:{content}:{path}"))
            .collect();
        assert_eq!(
            paths,
            [
                "0:name:text_00",
                "1:name:text_01",
                "2:name:text_02",
                "0:title:text_03",
                "1:title:text_04",
                "2:title:text_05",
                "0:price:text_06",
                "1:price:text_07",
                "2:price:text_08",
            ]
        );
        load(
            "[sale_board]\npage_rows=3",
            r#"
[blc.board]
rows=3
group='_'
columns=[{content='number',first=0},{content='name',first=100}]
[blc.board.codes.remove.stale]
display='none'
[blc.end_screen]
hold=5.0
sets=[{picture='ui/a.ktx2'}]
"#,
        )
        .unwrap();
        for (shared, ui) in [
            ("", "blc.board.rows=0"),
            ("", "blc.board.rows=33"),
            ("[sale_board]\npage_rows=3", "blc.board.rows=4"),
            ("", "blc.board.price_digits=0"),
            ("", "blc.board.price_digits=20"),
            ("", "blc.board.group='ab'"),
            ("", "blc.board.wait=-1.0"),
            ("", "blc.end_screen.hold=5.1"),
            ("", "blc.tips.title_size=97.0"),
            ("", "[blc.board.codes.trade.stale]\ndisplay='box'"),
            ("", "[blc.board.codes.trade.stale]\ntext='x.y'\ndisplay='popup'"),
            ("", "[blc.board.codes.sell.stale]\ntext='x.y'"),
            (
                "[sale_board]\npage_rows=3",
                "blc.board.columns=[{content='name',first=0},{content='title',first=2}]",
            ),
            ("", "blc.end_screen.sets=[{},{},{},{},{},{},{},{},{}]"),
        ] {
            assert!(load(shared, ui).is_err(), "{shared} / {ui}");
        }
    }

    fn fixture_without_board_strings() -> Fixture {
        Fixture::new(
            &[
                (
                    BOARD,
                    &[
                        "string_page",
                        "text_00",
                        "text_01",
                        "text_02",
                        "text_23",
                        "text_46",
                        "btn_register",
                        "btn_remove",
                        "btn_whisper",
                        "btn_trade",
                        "btn_refresh",
                        "btn_page_up",
                        "btn_page_down",
                        "btn_exit",
                        "img_title_buy",
                        "img_title_sell",
                    ],
                ),
                (SELECT, &["btn_buy", "btn_sell", "btn_close"]),
                (
                    EDIT,
                    &["edit_title", "edit_price", "edit_memo", "btn_ok", "btn_cancel"],
                ),
                (MEMO, &["text_memo", "btn_prev", "btn_next", "btn_close"]),
            ],
            |source| {
                source.insert(
                    "profile/boards.toml",
                    "[sale_board]\npage_rows=23\nfees.buy=5\nfees.sell=9\ntrade_fee=7",
                );
                source.insert(
                    "profile/ui/boards.toml",
                    r#"
[blc.board]
group='_'
[blc.board.codes.query.stale]
text='test.refusal'
display='box'
[blc.board.codes.remove.stale]
display='none'
"#,
                );
            },
        )
    }

    fn fixture() -> Fixture {
        let mut fixture = fixture_without_board_strings();
        fixture.strings(
            "board",
            r#"
"board.sale.page" = "{page} / {pages}"
"board.sale.price" = "{price}"
"board.sale.confirm_register.sell" = "Post for {fee}?"
"board.sale.confirm_trade" = "Trade with {name} for {fee}?"
"board.sale.trade_sent" = "Asked {name}"
"board.sale.no_reply" = "No reply"
"#,
        );
        fixture
    }

    fn post(id: u32, owner: u64, name: &str) -> SalePost {
        SalePost {
            post: id,
            owner,
            name: name.into(),
            title: format!("Lot {id}"),
            memo: format!("Memo {id}"),
            price: 1234,
        }
    }

    fn list(open: bool, page: u16, posts: Vec<SalePost>) -> ServerMessage {
        ServerMessage::SaleBoardList {
            kind: SaleKind::Sell,
            page,
            pages: 2,
            total: 30,
            posts,
            open,
            npc: Some(30),
        }
    }

    #[test]
    fn blc_051_board_displays_builtins_without_a_string_table() {
        let mut fixture = fixture_without_board_strings();
        let mut board = Board::default();
        fixture.ui(0.0, |ui| {
            let mut buy = list(true, 0, vec![post(40, 8, "Buyer")]);
            if let ServerMessage::SaleBoardList { kind, .. } = &mut buy {
                *kind = SaleKind::Buy;
            }
            board.observe(ui, &buy);
            assert_eq!(label(ui, BOARD, "string_page"), "1 / 2");
            assert_eq!(label(ui, BOARD, "text_46"), "1_234");
            board.input(ui, &click(ui, BOARD, "btn_register"), BOARD);
            assert!(matches!(ui.effects.last(), Some(Effect::Box(REGISTER, text, _)) if text == "Posting costs 5."));
            board.answer(ui, REGISTER, BoxAnswer::No);

            board.observe(ui, &list(true, 0, vec![post(41, 8, "Seller")]));
            board.input(ui, &click(ui, BOARD, "btn_register"), BOARD);
            assert!(matches!(ui.effects.last(), Some(Effect::Box(REGISTER, text, _)) if text == "Posting costs 9."));
            board.answer(ui, REGISTER, BoxAnswer::No);
            board.input(ui, &click(ui, BOARD, "btn_trade"), BOARD);
            assert!(matches!(ui.effects.last(), Some(Effect::Box(TRADE, text, _)) if text == "Trading with Seller from here costs 7."));
            board.answer(ui, TRADE, BoxAnswer::Yes);
            board.observe(ui, &ServerMessage::ItemResult { seq: 0, code: ItemCode::Ok, detail: None });
            assert_eq!(ui.core.notices.last().unwrap().text, "Trade request sent to Seller.");

            board.observe(ui, &list(true, 0, vec![]));
            board.input(ui, &click(ui, BOARD, "btn_refresh"), BOARD);
        });
        fixture.ui(10.0, |ui| {
            board.reconcile(ui);
            assert_eq!(ui.core.notices.last().unwrap().text, "No reply");
        });
    }

    #[test]
    fn t_blc_03_board_pages_refresh_selection_memo_and_close() {
        let mut fixture = fixture();
        let mut board = Board::default();
        let first = list(true, 0, (0..23).map(|id| post(id, 8, "Seller")).collect());
        fixture.ui(0.0, |ui| {
            board.observe(ui, &list(false, 0, vec![post(0, 8, "Seller")]));
            assert!(!ui.visible(BOARD));
            board.observe(ui, &first);
            assert!(ui.visible(BOARD));
            assert_eq!(board.page.as_ref().unwrap().posts.len(), 23);
            assert_eq!(board.selected, Some(0));
            assert_eq!(label(ui, BOARD, "text_00"), "Seller");
            assert_eq!(label(ui, BOARD, "text_23"), "Lot 0");
            assert_eq!(label(ui, BOARD, "text_46"), "1_234");
            assert_eq!(label(ui, BOARD, "string_page"), "1 / 2");
            ui.effects.clear();
            board.input(ui, &click(ui, BOARD, "btn_page_up"), BOARD);
            assert!(ui.effects.is_empty());
            board.input(ui, &click(ui, BOARD, "btn_page_down"), BOARD);
            assert!(matches!(
                ui.effects.as_slice(),
                [Effect::Send(Request::SaleBoardQuery {
                    seq: 0,
                    page: 1,
                    open: false,
                    ..
                })]
            ));
            board.input(ui, &click(ui, BOARD, "btn_refresh"), BOARD);
            assert_eq!(ui.effects.len(), 1);
        });
        fixture.ui(0.1, |ui| {
            board.observe(
                ui,
                &list(false, 1, (23..30).map(|id| post(id, 8, "Seller")).collect()),
            );
            board.observe(
                ui,
                &ServerMessage::ItemResult {
                    seq: 0,
                    code: ItemCode::Ok,
                    detail: None,
                },
            );
            assert_eq!(label(ui, BOARD, "string_page"), "2 / 2");
            board.input(ui, &click(ui, BOARD, "btn_page_down"), BOARD);
            assert!(ui.effects.is_empty());
            ui.show(MEMO);
            board.input(ui, &click(ui, MEMO, "btn_next"), MEMO);
            assert_eq!(label(ui, MEMO, "text_memo"), "Memo 24");
            board.observe(ui, &list(false, 1, vec![]));
            assert!(!ui.visible(MEMO));
            assert_eq!(board.selected, None);
            assert!(label(ui, BOARD, "text_00").is_empty());
            board.input(ui, &click(ui, BOARD, "btn_refresh"), BOARD);
            board.observe(
                ui,
                &ServerMessage::ItemResult {
                    seq: 1,
                    code: ItemCode::Ok,
                    detail: None,
                },
            );
            board.input(ui, &click(ui, BOARD, "btn_refresh"), BOARD);
            assert_eq!(ui.effects.len(), 1);
        });
        fixture.ui(4.0, |ui| {
            board.input(ui, &click(ui, BOARD, "btn_refresh"), BOARD);
            assert!(matches!(
                ui.effects.as_slice(),
                [Effect::Send(Request::SaleBoardQuery { seq: 2, page: 1, .. })]
            ));
        });
        fixture.ui(15.0, |ui| {
            board.reconcile(ui);
            assert_eq!(ui.core.notices.last().unwrap().text, "No reply");
            board.input(ui, &click(ui, BOARD, "btn_exit"), BOARD);
            assert!(!ui.visible(BOARD));
            assert!(ui.effects.iter().any(|effect| matches!(
                effect,
                Effect::World(ClientMessage::NpcWindowClose {
                    npc: 30,
                    window: NpcWindow::SaleBoard,
                    ..
                })
            )));
            board.observe(ui, &first);
            ui.effects.clear();
            board.observe(
                ui,
                &ServerMessage::NpcWindowClose {
                    npc: 30,
                    window: NpcWindow::SaleBoard,
                    code: None,
                    detail: None,
                },
            );
            assert!(!ui.visible(BOARD));
            assert!(!ui.effects.iter().any(|effect| matches!(effect, Effect::World(_))));
        });
    }

    #[test]
    fn board_register_remove_whisper_and_trade_keep_the_original_post() {
        let mut fixture = fixture();
        let mut board = Board::default();
        fixture.ui(0.0, |ui| {
            board.observe(ui, &list(true, 0, vec![post(40, 1, "Viewer")]));
            ui.effects.clear();
            board.input(ui, &click(ui, BOARD, "btn_whisper"), BOARD);
            board.input(ui, &click(ui, BOARD, "btn_trade"), BOARD);
            assert!(ui.effects.is_empty());
            board.input(ui, &click(ui, BOARD, "btn_register"), BOARD);
            assert!(matches!(ui.effects.last(), Some(Effect::Box(REGISTER, text, _)) if text == "Post for 9?"));
            board.answer(ui, REGISTER, BoxAnswer::Yes);
            assert!(ui.visible(EDIT));
            let edit = ui.id(EDIT).unwrap();
            let title = ui.control(EDIT, "edit_title").unwrap();
            assert_eq!(ui.windows.window(edit).unwrap().tree.focused_entry(), Some(title));
            ui.set_text(EDIT, "edit_title", "New post".into());
            ui.set_text(EDIT, "edit_price", "invalid".into());
            board.input(ui, &click(ui, EDIT, "btn_ok"), EDIT);
            assert!(matches!(ui.effects.last(), Some(Effect::Send(Request::SaleBoardRegister { seq: 0, price: 0, title, .. })) if title == "New post"));
            assert!(label(ui, EDIT, "edit_title").is_empty());
            board.observe(ui, &ServerMessage::ItemResult { seq: 0, code: ItemCode::Ok, detail: None });
            board.input(ui, &click(ui, BOARD, "btn_remove"), BOARD);
            assert!(matches!(ui.effects.last(), Some(Effect::Send(Request::SaleBoardRemove { seq: 1, post: 40, .. }))));
            board.observe(ui, &ServerMessage::ItemResult { seq: 1, code: ItemCode::Ok, detail: None });
            board.observe(ui, &list(false, 0, vec![post(41, 2, "First")]));
            ui.effects.clear();
            board.input(ui, &click(ui, BOARD, "btn_remove"), BOARD);
            assert!(ui.effects.is_empty());
            ui.gm = 2;
            board.input(ui, &click(ui, BOARD, "btn_remove"), BOARD);
            assert!(matches!(ui.effects.last(), Some(Effect::Send(Request::SaleBoardRemove { seq: 2, post: 41, .. }))));
            board.observe(ui, &ServerMessage::ItemResult { seq: 2, code: ItemCode::Ok, detail: None });
            board.input(ui, &click(ui, BOARD, "btn_whisper"), BOARD);
            assert!(matches!(ui.effects.last(), Some(Effect::Whisper(name)) if name == "First"));
            board.input(ui, &click(ui, BOARD, "btn_trade"), BOARD);
            assert!(matches!(ui.effects.last(), Some(Effect::Box(TRADE, text, _)) if text == "Trade with First for 7?"));
            board.observe(ui, &list(false, 0, vec![post(42, 3, "Replacement")]));
            board.answer(ui, TRADE, BoxAnswer::Yes);
            assert!(matches!(ui.effects.last(), Some(Effect::Send(Request::SaleBoardTrade { seq: 3, post: 41, fee: 7, .. }))));
            board.observe(ui, &ServerMessage::ItemResult { seq: 3, code: ItemCode::Ok, detail: None });
            assert!(!ui.visible(BOARD));
            assert_eq!(ui.core.notices.last().unwrap().text, "Asked First");
            assert!(matches!(ui.effects.last(), Some(Effect::CloseNpc)));
        });
    }

    #[test]
    fn board_refusal_text_display_and_colour_for_every_code() {
        fixture().ui(0.0, |ui| {
            for code in REFUSALS {
                let (text, colour, boxed) = refusal(&ui.data, &Operation::Register, None, code, None);
                assert_eq!(text.as_deref(), code.name());
                assert_eq!(colour, 0xffff0000);
                assert!(!boxed);
                let (text, _, _) = refusal(&ui.data, &Operation::Register, None, code, Some(&detail()));
                assert_eq!(text.as_deref(), Some("Detail 17"));
                let (text, _, boxed) = refusal(
                    &ui.data,
                    &Operation::Query { open: false },
                    None,
                    code,
                    Some(&detail()),
                );
                assert_eq!(boxed, code == ItemCode::Stale);
                assert_eq!(text.as_deref(), boxed.then_some("Detail 17"));
            }
            let (text, _, _) = refusal(
                &ui.data,
                &Operation::Remove,
                None,
                ItemCode::Stale,
                Some(&detail()),
            );
            assert!(text.is_none());
        });
    }
}
