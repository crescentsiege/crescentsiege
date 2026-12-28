//! Shared item-window plumbing for stalls and the mall (MCH-001, MCH-002).

use std::collections::{BTreeMap, HashMap};

use cs_formats::{layout::NodeKind, strings::format::Value};
use cs_profile::{
    Profile, ProfileValue,
    engine::{
        front::MessageStyle,
        items_ui::{CellRole, Options, layouts::Layouts},
        merchant_profile::PreviewStoreAction,
        ui_bindings::Kind as BindingKind,
    },
};
use cs_ui::{
    BoxAnswer, NodeId, UiEvent, UiFrame,
    controls::{ControlState, entry::Entry},
    draw::UiDrawList,
    input::{CursorPosition, LogicalKey, NamedKey},
    windows::{WindowId, WindowManager},
};

use crate::{
    front::{FrontRuntime, Screen, item_runtime::data},
    items::{
        self,
        core::{self, Cell, Core, Data, Place, Source},
        moves::AreaKind,
        tooltip::{Kind, WindowFields},
    },
    session::{
        m13::{ClientMessage as MerchantRequest, MallOffer},
        messages::{CharId, ClientMessage, EntityId, ItemCode, ItemDetail, ItemInst, ServerMessage},
    },
};

use super::{
    Windows, area, field,
    form_choice::{self, FormChoice},
    fortune::{self, Fortune},
    item_extras::{PREVIEW, Preview, TABS},
    mall::Mall,
    paths,
    sale_board::{self, Board},
    seal::{self, Seal},
    showcase::{self, Showcase},
    stalls::{self, Stalls},
    string, text,
};

pub(super) const QUIT: &str = "items.stall.quit_confirm";
pub(super) const STALL_CONFIRM: &str = "items.stall.confirm";
pub(super) const MALL_OPEN: &str = "items.mall.open";
pub(super) const MALL_CONFIRM: &str = "items.mall.confirm";
pub(super) const REFUSAL: &str = "items.merchant.refusal";

#[derive(Debug)]
pub(crate) struct Merchants {
    pub(super) stalls: Stalls,
    pub(super) mall: Mall,
    board: Board,
    form: FormChoice,
    fortune: Fortune,
    preview: Preview,
    seal: Seal,
    pub(super) showcase: Showcase,
    pub(super) pending: Option<(u16, Pending)>,
    pub(super) dialog: Option<Dialog>,
    pub(super) grids: HashMap<WindowId, Vec<GridCell>>,
    slots: HashMap<WindowId, (NodeId, Vec<SlotBinding>)>,
}

#[derive(Debug)]
pub(super) enum Pending {
    Open,
    Add(ItemInst),
    Remove,
    Start,
    Browse(EntityId),
    Buy(stalls::Purchase),
    MallOpen,
    MallBuy(MallOffer, u64),
}

#[derive(Debug)]
pub(super) enum Dialog {
    Count(stalls::Order, EntryDialog),
    Price(stalls::Order, EntryDialog),
    Confirm(stalls::Order, Option<WindowId>),
    MallBuy(MallOffer, u64),
}

#[derive(Debug)]
pub(super) struct EntryDialog {
    pub window: WindowId,
    pub entry: NodeId,
    pub ok: NodeId,
    pub cancel: NodeId,
}

#[derive(Debug)]
pub(super) struct GridCell {
    pub(super) cell: Cell,
    index: u16,
    bag: Option<Place>,
}

pub(crate) struct Hovered {
    pub item: ItemInst,
    pub kind: Kind,
    pub fields: WindowFields<'static>,
    pub lifetime: u32,
}

pub(super) struct Ui<'a, 'data> {
    pub windows: &'a mut WindowManager,
    pub bindings: &'a Windows,
    pub item_windows: &'a items::Windows,
    pub core: &'a mut Core,
    pub data: Data<'data>,
    pub own: Option<EntityId>,
    /// The own player's form (`EntityLooks.form`, ENT-090), when in one.
    pub own_form: Option<u32>,
    pub character: Option<CharId>,
    pub gm: u8,
    pub(super) retired: &'a mut std::collections::VecDeque<u16>,
    pub name: &'data str,
    pub now: f64,
    pub preview_catalog: Option<&'data items::preview::Catalog>,
    pub item_reply_name: Option<&'static str>,
    pub effects: Vec<Effect>,
}

pub(super) enum Effect {
    Send(MerchantRequest),
    World(ClientMessage),
    Request(u16, Pending, Option<MerchantRequest>, WindowId),
    Box(&'static str, String, MessageStyle),
    Dismiss(&'static str),
    Whisper(String),
    CloseNpc,
    HudAction(PreviewStoreAction),
}

impl Ui<'_, '_> {
    pub fn id(&self, name: &str) -> Option<WindowId> {
        self.bindings.id(self.windows, name)
    }

    pub fn control(&self, name: &str, id: &str) -> Option<NodeId> {
        self.bindings.control(name, id)
    }

    /// The node `id` resolved to when bound with the required `kind` (HUD-002).
    pub fn control_as(&self, name: &str, id: &str, kind: BindingKind) -> Option<NodeId> {
        self.bindings.control_as(name, id, kind)
    }

    pub fn visible(&self, name: &str) -> bool {
        self.id(name)
            .and_then(|id| self.windows.window(id))
            .is_some_and(|window| window.accepts_input())
    }

    /// Writes `value` into `control`, taking its text binding when a text and an area share the ID (HUD-002).
    pub fn set_text(&mut self, name: &str, control: &str, value: String) {
        if let Some(node) = self
            .control_as(name, control, BindingKind::Text)
            .or_else(|| self.control(name, control))
            && let Some(window) = self.id(name).and_then(|id| self.windows.window_mut(id))
            && let Some(node) = window.tree.node_mut(node)
        {
            node.text = Some(value);
        }
    }

    pub fn show(&mut self, name: &str) -> bool {
        let Some(id) = self.id(name) else { return false };
        self.windows.show(id, false);
        self.windows.focus(id);
        self.visible(name)
    }

    /// UIS-023 (Q-2473): shows `name` as a child dialog of the shown window `owner` and focuses it; false when
    /// either is missing or `owner` is not shown.
    pub fn show_over(&mut self, owner: &str, name: &str) -> bool {
        let (Some(owner), Some(id)) = (self.id(owner), self.id(name)) else {
            return false;
        };
        self.windows.show_child(id, owner, false) && self.visible(name)
    }

    pub fn hide(&mut self, name: &str) {
        if let Some(id) = self.id(name) {
            self.windows.hide(id);
        }
    }

    pub fn set_shown(&mut self, name: &str, path: &str, shown: bool) {
        if let Some(node) = self.control(name, path)
            && let Some(window) = self.id(name).and_then(|id| self.windows.window_mut(id))
        {
            window.tree.set_hidden(node, !shown);
        }
    }

    pub fn node_mut(&mut self, name: &str, path: &str) -> Option<&mut cs_ui::tree::UiNode> {
        let node = self.control(name, path)?;
        let id = self.id(name)?;
        self.windows.window_mut(id)?.tree.node_mut(node)
    }

    pub fn clicked(&self, frame: &UiFrame, name: &str, path: &str) -> bool {
        clicked(frame, self.control(name, path))
    }

    pub fn set_caption(&mut self, name: &str, path: &str, value: String) {
        let Some(node) = self.control(name, path) else {
            return;
        };
        let Some(window) = self.id(name).and_then(|id| self.windows.window_mut(id)) else {
            return;
        };
        let tree = &mut window.tree;
        let caption = tree.node(node).and_then(|node| {
            node.children().iter().copied().find(|&id| {
                tree.node(id)
                    .is_some_and(|child| matches!(child.kind, NodeKind::Text(_)))
            })
        });
        if let Some(caption) = caption.and_then(|id| tree.node_mut(id)) {
            caption.text = Some(value);
        }
    }

    pub fn layout_rect(&self, name: &str, path: &str) -> Option<cs_formats::layout::Rect> {
        let node = self.control(name, path)?;
        let window = self.windows.window(self.id(name)?)?;
        let [x, y, _, _] = window.rect();
        let [l, t, r, b] = window.tree.layout_rect(node)?;
        Some([
            l.saturating_add(x),
            t.saturating_add(y),
            r.saturating_add(x),
            b.saturating_add(y),
        ])
    }

    pub fn place_control(&mut self, name: &str, path: &str, rect: cs_formats::layout::Rect) {
        let Some(node) = self.control(name, path) else {
            return;
        };
        let Some(tree) = self
            .id(name)
            .and_then(|id| self.windows.window_mut(id))
            .map(|window| &mut window.tree)
        else {
            return;
        };
        let Some(control) = tree.node_mut(node) else {
            return;
        };
        if matches!(control.kind, NodeKind::Image { .. }) {
            cs_ui::controls::image::set_rect(tree, node, rect);
        } else {
            let offset = rect[1].saturating_sub(control.rect[1]);
            control.rect = rect;
            let shift = |[l, t, r, b]: [i32; 4]| [l, t.saturating_add(offset), r, b.saturating_add(offset)];
            control.hit = control.hit.map(shift);
            let mut pending = control.children().to_vec();
            while let Some(child) = pending.pop() {
                if let Some(child) = tree.node_mut(child) {
                    child.rect = shift(child.rect);
                    pending.extend_from_slice(child.children());
                }
            }
        }
    }

    pub fn retire(&mut self, seq: u16) {
        if self.retired.len() == 128 {
            self.retired.pop_front();
        }
        self.retired.push_back(seq);
    }

    pub fn request(
        &mut self,
        window: WindowId,
        pending: Pending,
        message: impl FnOnce(u16) -> MerchantRequest,
    ) {
        let seq = self.core.sequence();
        self.effects
            .push(Effect::Request(seq, pending, Some(message(seq)), window));
    }

    pub fn line(&mut self, id: &str, colour: u32) {
        self.core.line(&self.data, id, colour);
    }

    pub fn code(&mut self, code: ItemCode, detail: Option<&ItemDetail>) {
        if code != ItemCode::Ok {
            self.core
                .item_failure(&self.data, self.item_reply_name, code, detail);
        }
    }

    pub fn notice(&mut self, value: Option<String>, colour: u32, boxed: bool) {
        if let Some(text) = value.filter(|text| !text.is_empty()) {
            if boxed {
                self.effects.push(Effect::Box(REFUSAL, text, MessageStyle::Ok));
            } else {
                self.core.notices.push(core::Notice { text, colour });
            }
        }
    }

    pub fn question(&mut self, role: &'static str, value: Option<String>) -> bool {
        let Some(value) = value.filter(|text| !text.is_empty()) else {
            return false;
        };
        self.effects.push(Effect::Box(role, value, MessageStyle::YesNo));
        true
    }

    pub fn edit(&mut self, window: WindowId, entry: NodeId, value: String, digits: bool, max: u16) {
        if let Some(window) = self.windows.window_mut(window)
            && let Some(node) = window.tree.node_mut(entry)
            && let NodeKind::Entry(style) = &mut node.kind
        {
            style.digits = digits;
            style.max_bytes = max;
            style.multi_line = false;
            style.replace_on_first_key = false;
            let mut state = Entry::default();
            state.select_all(&value);
            node.control = ControlState::Entry(state);
            node.text = Some(value);
            window.tree.focus_entry(Some(entry));
        }
    }

    pub fn value(&self, window: WindowId, entry: NodeId) -> &str {
        self.windows
            .window(window)
            .and_then(|w| w.tree.node(entry))
            .and_then(|node| node.text.as_deref())
            .unwrap_or_default()
    }

    pub fn entry(&mut self, owner: WindowId, price: bool, start: u64, max: u16) -> Option<EntryDialog> {
        let (name, entry, prompt) = if price {
            ("stall_price", "edit_price", "items.stall.price_prompt")
        } else {
            ("stall_count", "edit_count", "items.stall.count_prompt")
        };
        let message = self.data.text(prompt, &[]);
        let (window, entry, ok, cancel) = if let Some(window) = self.id(name) {
            let controls = (
                window,
                self.control(name, entry)?,
                self.control(name, "btn_ok")?,
                self.control(name, "btn_cancel")?,
            );
            if let Some(message) = message {
                self.set_text(name, "text_prompt", message);
            }
            controls
        } else {
            let name = "count_dialog";
            let control = |id| self.item_windows.control(self.windows, name, id);
            let controls = (
                self.item_windows.id(name)?,
                control("edit_trade")?,
                control("btn_ok")?,
                control("btn_cancel")?,
            );
            if self.core.count.is_some() {
                return None;
            }
            if let Some(message) = message.or_else(|| {
                self.data.text(
                    if price {
                        "items.count.amount"
                    } else {
                        "items.count.quantity"
                    },
                    &[],
                )
            }) {
                self.item_windows
                    .set_text(self.windows, name, "String_PersonTradeEdit_Msg", message);
            }
            controls
        };
        if !self.show_child(owner, window) {
            return None;
        }
        self.edit(window, entry, start.to_string(), true, max);
        Some(EntryDialog {
            window,
            entry,
            ok,
            cancel,
        })
    }

    /// UIS-023 (Q-2473): opens `child` as a child dialog of `owner` (MCH-022's three dialogs, the count dialog in
    /// their place): it hides no window, `owner` stays open under it, and it hides with `owner`. False when
    /// `owner` is not shown.
    pub fn show_child(&mut self, owner: WindowId, child: WindowId) -> bool {
        if !self.windows.show_child(child, owner, false) {
            return false;
        }
        self.windows.set_exclusive_mouse(child, true);
        if let Some([l, t, r, b]) = self.windows.window(owner).map(|window| window.rect())
            && let Some([dl, dt, dr, db]) = self.windows.window(child).map(|window| window.rect())
        {
            let above = self.data.profile.int("iwn.count_dialog.above").unwrap_or(80) as i32;
            let [_, _, _, above] = self.windows.scale().rect([0, 0, 0, above]);
            let left = (i64::from(l) + i64::from(r) + i64::from(dl) - i64::from(dr)) / 2;
            let top = (i64::from(t) + i64::from(b) + i64::from(dt) - i64::from(db)) / 2;
            self.windows
                .move_to(child, [left as i32, (top as i32).saturating_sub(above)]);
        }
        true
    }
}

pub(super) fn field_int(value: &ProfileValue, key: &str) -> Option<i64> {
    match field(value, key)? {
        ProfileValue::Int(value) => Some(*value),
        _ => None,
    }
}

pub(super) fn field_float(value: &ProfileValue, key: &str) -> Option<f64> {
    match field(value, key)? {
        ProfileValue::Float(value) => Some(*value),
        ProfileValue::Int(value) => Some(*value as f64),
        _ => None,
    }
}

pub(super) fn colour(profile: &Profile, key: &str) -> u32 {
    profile.int(key).unwrap_or(0xffffff00) as u32
}

pub(super) fn row_notice(ui: &mut Ui<'_, '_>, row: &ProfileValue) {
    let colour = field_int(row, "colour").map_or_else(
        || colour(ui.data.profile, "mch.notice_colour"),
        |value| value as u32,
    );
    let id = field(row, "text").and_then(string).filter(|id| !id.is_empty());
    let value = id.and_then(|id| ui.data.text(id, &[]));
    ui.notice(
        value,
        colour,
        field(row, "box") == Some(&ProfileValue::Bool(true)),
    );
}

pub(super) fn code_row(row: &ProfileValue, code: ItemCode) -> bool {
    field(row, "code")
        .and_then(string)
        .is_none_or(|name| code.name() == Some(name))
}

pub(super) fn clicked(frame: &UiFrame, node: Option<NodeId>) -> bool {
    frame
        .events
        .iter()
        .any(|event| matches!(event, UiEvent::Click { node: id } if Some(*id) == node))
}

pub(super) fn key(frame: &UiFrame, name: NamedKey) -> bool {
    let events = if name == NamedKey::Escape {
        &frame.input.keyboard
    } else {
        &frame.unhandled_keyboard
    };
    events.iter().any(|event| {
        matches!(event, cs_ui::input::KeyboardEvent::Key(key)
        if key.state == cs_ui::input::ButtonState::Pressed && key.logical == LogicalKey::Named(name))
    })
}

pub(super) fn submitted(frame: &UiFrame, entry: NodeId) -> bool {
    frame
        .events
        .iter()
        .any(|event| matches!(event, UiEvent::Submit { node } if *node == entry))
        || key(frame, NamedKey::Enter)
}

pub(super) fn item_name(ui: &Ui<'_, '_>, item: u32) -> String {
    items::tooltip::display_name(&ui.data, item, ui.name)
}

pub(super) fn listing(item: u32, count: u32, state: u8) -> ItemInst {
    ItemInst {
        item,
        count,
        state,
        serial: 0,
        durability: 0,
        expires: None,
        props: Vec::new(),
    }
}

pub(super) fn fits_weight(ui: &Ui<'_, '_>, item: u32, count: u32) -> bool {
    let unit = ui
        .data
        .item(item)
        .and_then(|view| view.get("weight"))
        .and_then(|weight| weight.as_u32())
        .unwrap_or(0);
    let total = u64::from(unit) * u64::from(count);
    total <= u64::from(ui.core.copy.capacity.saturating_sub(ui.core.copy.weight))
}

impl Merchants {
    pub fn new(profile: &Profile) -> Self {
        Self {
            stalls: Stalls::new(profile),
            mall: Mall::default(),
            board: Board::default(),
            form: FormChoice::default(),
            fortune: Fortune::default(),
            preview: Preview::default(),
            seal: Seal::default(),
            showcase: Showcase::default(),
            pending: None,
            dialog: None,
            grids: HashMap::new(),
            slots: HashMap::new(),
        }
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    pub fn key_windows(&self, ui: &WindowManager, bindings: &Windows) -> Vec<Option<WindowId>> {
        [
            "stall_setup",
            "stall_buy",
            "stall_advert",
            "mall",
            "sale_board",
            "sale_board_select",
            "sale_board_memo",
            "sale_board_edit",
            form_choice::NAME,
            fortune::NAME,
            PREVIEW,
            TABS,
            seal::NAME,
            seal::ITEMS,
            seal::INFO,
        ]
        .into_iter()
        .map(|name| bindings.id(ui, name))
        .chain(std::iter::once(self.dialog.as_ref().and_then(Dialog::window)))
        .collect()
    }

    pub(crate) fn seal_records(&self) -> &HashMap<u64, crate::session::m13::SealRecord> {
        &self.seal.records
    }

    pub(crate) fn inspectable(&self, profile: &Profile, item: &ItemInst) -> bool {
        seal::eligible(profile, crate::session::m13::SealMode::Unseal, item.item)
            && self.seal.records.contains_key(&item.serial)
    }

    pub(crate) fn stall_item_at(
        &self,
        windows: &WindowManager,
        id: WindowId,
        point: CursorPosition,
    ) -> Option<Cell> {
        (windows.window(id)?.name() == "stall_buy").then_some(())?;
        let cell = &self.hit(windows, id, point)?.cell;
        (cell.role == CellRole::Stall || cell.role == CellRole::Copy).then(|| cell.clone())
    }

    pub fn title(&self, entity: EntityId) -> Option<&str> {
        let title = &self.stalls.signs.get(&entity)?.title;
        (!title.is_empty()).then_some(title)
    }

    pub(super) fn cancel_dialog(&mut self, ui: &mut Ui<'_, '_>) {
        if let Some(dialog) = self.dialog.take() {
            if let Some(window) = dialog.window() {
                ui.windows.hide_immediately(window);
            }
            if let Some(role) = dialog.role() {
                ui.effects.push(Effect::Dismiss(role));
            }
            ui.core.return_hand();
        }
    }

    fn reconcile(&mut self, ui: &mut Ui<'_, '_>) {
        if let Some((seq, _)) = &self.pending
            && !ui.core.pending(*seq)
            && let Some((_, pending)) = self.pending.take()
        {
            self.stall_request_lost(ui, pending);
        }
        self.reconcile_stall(ui);
        self.reconcile_mall(ui);
        self.board.reconcile(ui);
        self.form.reconcile(ui);
        self.fortune.reconcile(ui);
        if ui.visible(PREVIEW) {
            Preview::place_tabs(ui);
        } else if !self.preview.cells.is_empty() || ui.visible(TABS) {
            self.preview.close(ui);
        }
        self.seal.reconcile(ui);
        self.showcase.reconcile(ui);
        if self
            .dialog
            .as_ref()
            .and_then(Dialog::window)
            .is_some_and(|id| !core::visible(ui.windows, id))
        {
            self.cancel_dialog(ui);
        }
        self.refresh_grids(ui);
    }

    pub(super) fn refresh_grids(&mut self, ui: &mut Ui<'_, '_>) {
        self.slots.retain(|&id, _| ui.windows.window(id).is_some());
        let mut old = std::mem::take(&mut self.grids);
        let areas = ui.core.copy.areas(&ui.data);
        let names = ["stall_setup", "stall_buy", "mall"]
            .into_iter()
            .chain(self.stalls.board.as_ref().map(|board| board.window.as_str()));
        for name in names {
            let Some(id) = ui.id(name) else { continue };
            old.remove(&id);
            if !core::visible(ui.windows, id) {
                ui.core.set_merchant_icons(id, BTreeMap::new());
                continue;
            }
            let Some(root) = ui.windows.window(id).and_then(|window| window.tree.root()) else {
                continue;
            };
            let binding = self
                .slots
                .entry(id)
                .or_insert_with(|| (root, grid_bindings(ui, name, id)));
            if binding.0 != root {
                *binding = (root, grid_bindings(ui, name, id));
            }
            let mut cells = Vec::new();
            let mut icons = BTreeMap::new();
            for (ordinal, slot) in binding.1.iter().enumerate() {
                let Ok(ordinal) = u16::try_from(ordinal) else {
                    break;
                };
                let bag = match slot.role {
                    CellRole::Copy | CellRole::Inv => areas
                        .iter()
                        .find(|area| {
                            area.kind == AreaKind::Bag
                                && (slot.area.is_empty() || area.matches_reference(&slot.area))
                        })
                        .filter(|area| area.has_place(&ui.data, slot.index))
                        .map(|area| (area.id, slot.index)),
                    _ => None,
                };
                let item = match slot.role {
                    CellRole::Copy | CellRole::Inv if name == "stall_setup" => {
                        bag.and_then(|at| self.stalls.staged(ui.core, at))
                    }
                    CellRole::Copy | CellRole::Inv => bag.and_then(|at| ui.core.item(Source::Place(at))),
                    CellRole::Stall if name == "stall_setup" => self.stalls.own_item(ui.core, slot.index),
                    CellRole::Stall => self.stalls.browse_item(slot.index).cloned(),
                    CellRole::Mall => self
                        .mall
                        .offer(slot.index)
                        .map(|offer| listing(offer.item, offer.count, offer.state)),
                    CellRole::Board => self.stalls.board_item(ui.core, slot.index),
                    _ => None,
                };
                if let Some(item) = item {
                    icons.insert(ordinal, item);
                }
                cells.push(GridCell {
                    index: slot.index,
                    bag,
                    cell: Cell {
                        window: id,
                        node: slot.node,
                        count: slot.count,
                        role: slot.role,
                        source: Source::Merchant(id, ordinal),
                    },
                });
            }
            ui.core.set_merchant_icons(id, icons);
            for slot in &cells {
                ui.core.refresh_cell(ui.windows, &ui.data, &slot.cell);
            }
            self.grids.insert(id, cells);
        }
        for (id, _) in old {
            ui.core.set_merchant_icons(id, BTreeMap::new());
        }
    }

    pub fn draw(
        &self,
        core: &Core,
        ui: &WindowManager,
        data: &Data<'_>,
        controls: &mut cs_ui::controls::Controls,
        tree: &cs_ui::tree::UiTree,
        list: &mut UiDrawList,
    ) -> Option<Result<(), cs_ui::text::TextError>> {
        let root = tree.root()?;
        let cells = self
            .grids
            .iter()
            .find_map(|(&id, cells)| (ui.window(id)?.tree.root() == Some(root)).then_some(cells))?;
        let counts: Vec<_> = cells.iter().filter_map(|slot| slot.cell.count).collect();
        Some((|| {
            controls.draw_control_tree(tree, root, &counts, list)?;
            for slot in cells {
                core.draw_cell(ui, data, &slot.cell, list);
            }
            for node in counts.into_iter().filter(|&id| tree.is_visible(id)) {
                controls.draw_control_tree(tree, node, &[], list)?;
            }
            Ok(())
        })())
    }

    pub(crate) fn draw_extras(
        &self,
        view: (&Core, &WindowManager, &Windows, &Data<'_>, f64),
        controls: &mut cs_ui::controls::Controls,
        tree: &cs_ui::tree::UiTree,
        list: &mut UiDrawList,
    ) -> Option<Result<(), cs_ui::text::TextError>> {
        let (core, windows, bindings, data, now) = view;
        let root = tree.root()?;
        let owns = |name| {
            bindings
                .id(windows, name)
                .and_then(|id| windows.window(id))
                .is_some_and(|window| window.tree.root() == Some(root))
        };
        if owns(fortune::NAME) {
            return self
                .fortune
                .draw(&fortune::Visuals { data, bindings, now }, controls, tree, list);
        }
        if owns(showcase::NAME) {
            return self
                .showcase
                .draw((core, windows, data, now), controls, tree, list);
        }
        if owns("sale_board") {
            return Some(
                controls
                    .draw_control_tree(tree, root, &[], list)
                    .map(|()| self.board.outline(data.profile, tree, list)),
            );
        }
        let cells = if owns(seal::ITEMS) {
            &self.seal.item_cells
        } else if owns(seal::INFO) {
            &self.seal.info_cells
        } else if owns(PREVIEW) {
            &self.preview.cells
        } else {
            return None;
        };
        let counts: Vec<_> = cells.iter().filter_map(|cell| cell.count).collect();
        Some((|| {
            // The preview's model shows in `area_model` at that area's place in the drawing order (LAY-002, Q-1646).
            let model = owns(PREVIEW)
                .then(|| bindings.control(PREVIEW, "area_model"))
                .flatten()
                .and_then(|node| Some((node, Preview::model_quad(tree, node)?)));
            items::preview::draw_with_model(controls, tree, (root, &counts), model, list)?;
            for cell in cells {
                core.draw_cell(windows, data, cell, list);
            }
            for id in counts.into_iter().filter(|&id| tree.is_visible(id)) {
                controls.draw_control_tree(tree, id, &[], list)?;
            }
            Ok(())
        })())
    }

    pub fn hover(
        &self,
        core: &Core,
        ui: &WindowManager,
        point: CursorPosition,
    ) -> Option<(WindowId, Hovered)> {
        let (owner, window) = ui.visible().find(|(id, window)| {
            // The showcase is display-only (passive), but its icon takes the hover (IXC-032).
            if self.showcase.window() == Some(*id) {
                return self.showcase.hover(core, ui, *id, point).is_some();
            }
            (window.allows_hover()
                || self
                    .stalls
                    .board
                    .as_ref()
                    .is_some_and(|board| board.window == window.name()))
                && window.tree.hit_root(point)
        })?;
        if let Some(entry) = self.seal.hover(core, ui, owner, point) {
            return Some((owner, entry));
        }
        if self.showcase.window() == Some(owner) {
            return self
                .showcase
                .hover(core, ui, owner, point)
                .map(|entry| (owner, entry));
        }
        let slot = self.hit(ui, owner, point)?;
        if core.icon_held(slot.cell.node) {
            return None;
        }
        let item = core.item(slot.cell.source)?;
        let mut fields = WindowFields::default();
        let mut lifetime = 0;
        let kind = match slot.cell.role {
            CellRole::Stall => {
                fields.stall_price = self.stalls.price(window.name(), slot.index);
                Kind::Stall
            }
            CellRole::Board => {
                if ["stall_setup", "stall_buy"]
                    .into_iter()
                    .any(|name| ui.named_window(name).is_some_and(|id| core::visible(ui, id)))
                {
                    return None;
                }
                fields.stall_price = self.stalls.board_price(core, item.item);
                Kind::StallBoard
            }
            CellRole::Mall => {
                let offer = self.mall.offer(slot.index)?;
                fields.mall_price = Some(offer.price);
                fields.mall_count = Some(offer.count);
                fields.mall_left = offer.left;
                lifetime = offer.lifetime;
                Kind::Mall
            }
            _ => Kind::Inventory,
        };
        Some((
            owner,
            Hovered {
                kind,
                fields,
                item,
                lifetime,
            },
        ))
    }

    fn hit(&self, ui: &WindowManager, id: WindowId, point: CursorPosition) -> Option<&GridCell> {
        let window = ui.window(id)?;
        self.grids.get(&id)?.iter().find(|slot| {
            window.tree.is_visible(slot.cell.node)
                && window
                    .tree
                    .node(slot.cell.node)
                    .is_some_and(|node| core::hit(node.rect, point))
        })
    }

    fn input(&mut self, ui: &mut Ui<'_, '_>, frame: &UiFrame) -> bool {
        let pointer = frame
            .input
            .cursor
            .and_then(|point| core::window_at(ui.windows, point, |_| true));
        let focus = ui.windows.focused_target();
        let staging = ui.id(seal::ITEMS);
        let stage_hand = ui
            .core
            .hand
            .as_ref()
            .is_some_and(|hand| Some(hand.cell.window) == staging);
        let candidate = if stage_hand {
            staging
        } else if !frame.input.keyboard.is_empty() {
            focus.or(pointer)
        } else {
            pointer.or(focus)
        };
        if let Some(id) = candidate
            && let Some(window) = ui.windows.window(id)
        {
            let name = window.name().to_owned();
            match name.as_str() {
                form_choice::NAME => self.form.input(ui, frame),
                fortune::NAME => self.fortune.input(ui, frame),
                PREVIEW | TABS => self.preview.input(ui, frame, &name),
                seal::NAME | seal::ITEMS | seal::INFO => self.seal.input(ui, frame, &name),
                "sale_board" | "sale_board_select" | "sale_board_memo" | "sale_board_edit" => {
                    self.board.input(ui, frame, &name)
                }
                _ => return self.merchant_input(ui, frame),
            }
            return pointer == Some(id)
                || key(frame, NamedKey::Escape)
                || stage_hand
                || ui.core.hand.is_some();
        }
        self.merchant_input(ui, frame)
    }

    fn merchant_input(&mut self, ui: &mut Ui<'_, '_>, frame: &UiFrame) -> bool {
        if self.dialog.is_some() {
            self.stall_dialog_input(ui, frame);
            return true;
        }
        if self.stall_window_input(ui, frame) || self.mall_window_input(ui, frame) {
            return true;
        }
        let Some((id, window)) = frame
            .input
            .cursor
            .and_then(|point| core::window_at(ui.windows, point, |_| true))
            .and_then(|id| Some((id, ui.windows.window(id)?)))
        else {
            if ui
                .core
                .hand
                .as_ref()
                .is_some_and(|hand| matches!(hand.cell.source, Source::Merchant(..)))
            {
                if frame.input.left.release {
                    ui.core.return_hand();
                }
                return true;
            }
            return false;
        };
        let name = window.name().to_owned();
        if !matches!(name.as_str(), "stall_setup" | "stall_buy" | "mall") {
            if ui
                .core
                .hand
                .as_ref()
                .is_some_and(|hand| matches!(hand.cell.source, Source::Merchant(..)))
            {
                if frame.input.left.release {
                    ui.core.return_hand();
                }
                return true;
            }
            return false;
        }
        if name == "stall_buy"
            && (frame.input.left.press || frame.input.right.press || frame.input.middle.press)
        {
            self.stalls.browse_activity = ui.now;
        }
        let slot = frame
            .input
            .cursor
            .and_then(|point| self.hit(ui.windows, id, point));
        let cell = slot.map(|slot| slot.cell.clone());
        let destination = slot.map(|slot| (slot.index, slot.cell.role, slot.bag));
        let pick = slot.is_some_and(|slot| match name.as_str() {
            "stall_setup" => slot.bag.is_some(),
            "stall_buy" => slot.cell.role == CellRole::Stall,
            _ => slot.cell.role == CellRole::Mall,
        });
        if !self.busy() {
            let hand_cell = |_: &str, role| {
                self.grids
                    .get(&id)?
                    .iter()
                    .find(|slot| slot.cell.role == role)
                    .map(|slot| slot.cell.node)
            };
            match ui
                .core
                .gesture(ui.windows, &ui.data, hand_cell, &frame.input, cell, pick)
            {
                core::Gesture::Right(..) => {
                    if let Some((index, role, _)) = destination {
                        self.right_click(ui, &name, id, index, role);
                    }
                }
                core::Gesture::Drop(hand) if hand.cell.window == id => {
                    let source = self
                        .grids
                        .get(&id)
                        .and_then(|cells| cells.iter().find(|slot| slot.cell.node == hand.cell.node))
                        .map(|slot| (slot.index, slot.bag));
                    if let Some((index, bag)) = source {
                        self.drop_item(
                            ui,
                            &name,
                            id,
                            (index, bag, hand.item),
                            destination,
                            frame.input.cursor,
                        );
                    }
                }
                _ => {}
            }
        }
        true
    }

    fn right_click(&mut self, ui: &mut Ui<'_, '_>, name: &str, window: WindowId, index: u16, role: CellRole) {
        match (name, role) {
            ("stall_setup", CellRole::Stall) => {
                if let Ok(place) = u8::try_from(index) {
                    ui.request(window, Pending::Remove, |seq| MerchantRequest::StallRemove {
                        seq,
                        place,
                    });
                }
            }
            ("mall", CellRole::Mall) => self.mall_purchase(ui, index),
            _ => {}
        }
    }

    fn observe(&mut self, ui: &mut Ui<'_, '_>, message: &ServerMessage) -> bool {
        use crate::session::m13::FeatureWindow;
        match message {
            ServerMessage::FeatureOpen {
                window: FeatureWindow::Preview,
                arg,
                ..
            } => {
                self.preview.open(ui, Some(*arg));
            }
            ServerMessage::ZoneChange { .. } => self.preview.close(ui),
            _ => {}
        }
        if let ServerMessage::ItemResult { seq, code, detail } = message
            && self.pending.as_ref().is_some_and(|(id, _)| id == seq)
            && let Some((_, pending)) = self.pending.take()
        {
            ui.core.finish_merchant_request(ui.windows, *seq);
            match pending {
                Pending::MallOpen | Pending::MallBuy(..) => {
                    self.mall_result(ui, pending, *code, detail.as_ref())
                }
                _ => self.stall_result(ui, pending, *code, detail.as_ref()),
            }
            return true;
        }
        if self.board.observe(ui, message)
            || self.form.observe(ui, message)
            || self.fortune.observe(ui, message)
            || self.seal.observe(ui, message)
            || self.showcase.observe(ui, message)
        {
            return true;
        }
        if let ServerMessage::ItemResult { seq, .. } = message
            && let Some(index) = ui.retired.iter().position(|retired| retired == seq)
        {
            ui.retired.remove(index);
            return true;
        }
        self.observe_stall(ui, message);
        self.observe_mall(ui, message);
        false
    }
}

impl Dialog {
    fn window(&self) -> Option<WindowId> {
        match self {
            Self::Count(_, entry) | Self::Price(_, entry) => Some(entry.window),
            Self::Confirm(_, window) => *window,
            Self::MallBuy(..) => None,
        }
    }

    fn role(&self) -> Option<&'static str> {
        match self {
            Self::Confirm(_, None) => Some(STALL_CONFIRM),
            Self::MallBuy(..) => Some(MALL_CONFIRM),
            _ => None,
        }
    }
}

#[derive(Debug)]
struct SlotBinding {
    role: CellRole,
    index: u16,
    area: String,
    node: NodeId,
    count: Option<NodeId>,
}

fn grid_bindings(ui: &Ui<'_, '_>, name: &str, id: WindowId) -> Vec<SlotBinding> {
    let Some(window) = ui.windows.window(id) else {
        return Vec::new();
    };
    let Some(root) = window.tree.root() else {
        return Vec::new();
    };
    let config = ui
        .data
        .profile
        .get("mch.cells")
        .and_then(|cells| field(cells, name));
    let bound = window
        .layout_asset()
        .and_then(|asset| ui.windows.layout(asset))
        .map(|layout| {
            Layouts::new(ui.data.profile, |table| ui.data.tables.get(table)).resolve(name, &layout.root)
        });
    let roles: &[CellRole] = match name {
        "stall_setup" | "stall_buy" => &[CellRole::Stall, CellRole::Copy],
        "mall" => &[CellRole::Mall, CellRole::Copy],
        _ => &[CellRole::Board],
    };
    let node = |path: &[usize]| {
        path.iter().try_fold(root, |node, &step| {
            window.tree.node(node)?.children().get(step).copied()
        })
    };
    let mut result = Vec::new();
    for &role in roles {
        let lookup = |key: &str| config.and_then(|row| field(row, key));
        let counts = lookup(&format!("{}_counts", role.name()));
        let count = |index: u16| {
            paths(counts, None)
                .nth(usize::from(index))
                .and_then(|path| stalls::resolve_control(name, ui.data.profile, &window.tree, path, text))
        };
        if let Some(explicit) = lookup(role.name()) {
            result.extend(
                paths(Some(explicit), None)
                    .enumerate()
                    .filter_map(|(index, path)| {
                        let index = u16::try_from(index).ok()?;
                        let cell = stalls::resolve_control(name, ui.data.profile, &window.tree, path, area)?;
                        Some(SlotBinding {
                            role,
                            index,
                            area: String::new(),
                            node: cell,
                            count: if role == CellRole::Board {
                                None
                            } else if counts.is_some() {
                                count(index)
                            } else {
                                bound.as_ref().and_then(|bindings| {
                                    bindings
                                        .cells
                                        .iter()
                                        .find(|binding| node(&binding.control) == Some(cell))
                                        .and_then(|binding| binding.count.as_deref())
                                        .and_then(node)
                                })
                            },
                        })
                    }),
            );
        } else if let Some(bound) = &bound {
            result.extend(bound.cells.iter().filter_map(|cell| {
                (cell.role == role || role == CellRole::Copy && name == "mall" && cell.role == CellRole::Inv)
                    .then_some(())?;
                Some(SlotBinding {
                    index: cell.index,
                    role,
                    area: cell.area.clone(),
                    node: node(&cell.control)?,
                    count: if role == CellRole::Board {
                        None
                    } else if counts.is_some() {
                        count(cell.index)
                    } else {
                        cell.count.as_deref().and_then(node)
                    },
                })
            }));
        }
    }
    result
}

impl FrontRuntime {
    pub(super) fn stop_for_merchant(&mut self) {
        let mut messages = Vec::new();
        if let Some(controls) = &mut self.world_controls {
            controls.stop_once(self.time.now, &mut messages);
        }
        for message in messages {
            if let Err(error) = self.send_world(message) {
                tracing::warn!(%error, "merchant movement stop send failed");
            }
        }
    }

    pub(super) fn hide_merchant_move_windows(&mut self) {
        use cs_formats::layout::WindowStyle;

        let ids: Vec<_> = self
            .ui
            .windows
            .visible()
            .filter_map(|(id, window)| window.has_style(WindowStyle::HideOnMove).then_some(id))
            .collect();
        for id in ids {
            self.ui.windows.hide(id);
        }
        self.close_hidden_npc_items();
        self.refresh_merchants();
    }

    pub(super) fn merchant_ui<R>(
        &mut self,
        run: impl FnOnce(&mut Merchants, &mut Ui<'_, '_>) -> R,
    ) -> Option<R> {
        let own = self.world_entities.as_ref().and_then(|world| world.store.own());
        let own_form = self
            .world_entities
            .as_ref()
            .and_then(|world| world.store.own_entity())
            .and_then(|entity| entity.outfit.form);
        let name = self
            .world_entities
            .as_ref()
            .and_then(|world| world.store.own_entity())
            .map_or("", |entity| entity.name.as_str());
        let character = self.world_character_id();
        let hud = self.hud.as_mut()?;
        let options = Options::from_profile(&self.content.profile);
        let mut ui = Ui {
            windows: &mut self.ui.windows,
            bindings: &hud.windows.m13,
            item_windows: &hud.item_windows,
            core: &mut hud.items.core,
            data: data(
                &self.content,
                &self.options.language,
                &hud.items.player,
                &hud.items.rows,
                &options,
            ),
            now: self.time.now,
            own,
            own_form,
            name,
            character,
            gm: self.input.world.gm_level,
            preview_catalog: self.content.item_preview_catalog(),
            item_reply_name: None,
            retired: &mut hud.items.retired_m13,
            effects: Vec::new(),
        };
        let result = run(&mut hud.items.merchants, &mut ui);
        let effects = ui.effects;
        self.apply_merchant_effects(effects);
        self.item_notices();
        Some(result)
    }

    fn apply_merchant_effects(&mut self, effects: Vec<Effect>) {
        let timeout = self.content.profile.float("iwn.reply_timeout").unwrap_or(10.0);
        for effect in effects {
            match effect {
                Effect::Send(message) => {
                    if let Err(error) = self.send_m13(message) {
                        tracing::warn!(%error, "merchant request send failed");
                    }
                }
                Effect::World(message) => {
                    if let Err(error) = self.send_world(message) {
                        tracing::warn!(%error, "merchant request send failed");
                    }
                }
                Effect::Request(seq, pending, message, window) => {
                    let sent = match message {
                        Some(message) => self.send_m13(message),
                        None => self.send_world(ClientMessage::MallRequest { seq }),
                    };
                    if let Err(error) = sent {
                        tracing::warn!(%error, "merchant request send failed");
                        self.merchant_ui(|merchants, ui| merchants.stall_request_lost(ui, pending));
                    } else if let Some(hud) = &mut self.hud {
                        hud.items.core.lock(
                            &mut self.ui.windows,
                            seq,
                            vec![window],
                            self.time.now + timeout,
                            BTreeMap::new(),
                            None,
                        );
                        hud.items.merchants.pending = Some((seq, pending));
                    }
                }
                Effect::Box(role, value, style) => {
                    self.close_merchant_box(role);
                    let yes_no = style == MessageStyle::YesNo;
                    self.post_item_box(role, value, style);
                    if yes_no && !self.has_yes_no_controls(role) {
                        self.close_merchant_box(role);
                        if matches!(role, STALL_CONFIRM | MALL_CONFIRM) {
                            self.merchant_ui(Merchants::cancel_dialog);
                        } else {
                            self.merchant_box_answer(role, BoxAnswer::No);
                        }
                    }
                }
                Effect::Dismiss(role) => self.close_merchant_box(role),
                Effect::Whisper(partner) => {
                    if let Some(hud) = &mut self.hud {
                        hud.chat.select_partner(partner);
                    }
                }
                Effect::CloseNpc => self.close_trade_npc_windows(),
                Effect::HudAction(action) => {
                    self.hud_action_with_confirm(action.action, action.arg, action.confirm);
                }
            }
        }
    }

    pub(crate) fn observe_merchants(
        &mut self,
        message: &ServerMessage,
        request_name: Option<&'static str>,
    ) -> bool {
        let handled = self
            .merchant_ui(|merchants, ui| {
                ui.item_reply_name = request_name;
                merchants.observe(ui, message)
            })
            .unwrap_or(false);
        match message {
            ServerMessage::StallSign {
                owner, open: true, ..
            } => self.place_stall_counters(*owner),
            ServerMessage::EntitySpawn { id, .. } => self.place_stall_counters(*id),
            _ => {}
        }
        handled
    }

    pub(crate) fn refresh_merchants(&mut self) {
        if self.screen() == Screen::World {
            self.merchant_ui(Merchants::reconcile);
        }
    }

    pub(crate) fn toggle_item_preview(&mut self, toggle: bool) {
        self.merchant_ui(|merchants, ui| {
            if !ui.visible(PREVIEW) {
                merchants.preview.open(ui, None);
            } else if toggle {
                merchants.preview.close(ui);
            }
        });
    }

    pub(crate) fn merchant_input(&mut self, frame: &UiFrame) -> bool {
        let dt = self.time.dt;
        self.merchant_ui(|merchants, ui| {
            merchants.preview.turn(ui, frame, dt);
            merchants.input(ui, frame)
        })
        .unwrap_or(false)
    }

    /// The live model inputs for the item preview's portrait render target.
    pub fn item_preview(&self) -> Option<items::preview::PreviewRequest> {
        let hud = self.hud.as_ref()?;
        let bindings = &hud.windows.m13;
        let id = bindings.id(&self.ui.windows, PREVIEW)?;
        let window = self.ui.windows.window(id).filter(|window| window.visible())?;
        let node = bindings.control(PREVIEW, "area_model")?;
        window.tree.is_visible(node).then_some(())?;
        hud.items.merchants.preview.model(
            &self.content.profile,
            self.player_preview_look()?,
            window.tree.node(node)?.rect,
        )
    }

    pub(crate) fn merchant_box_answer(&mut self, role: &str, answer: BoxAnswer) -> bool {
        if role == form_choice::CONFIRM {
            // IXC-013: Yes runs SKC-040's checks for the row's skill, then sends the choice.
            let asked = self
                .merchant_ui(|merchants, ui| merchants.form.answer(ui, answer))
                .flatten();
            if let Some((row, skill)) = asked
                && self.form_choice_checks(skill)
            {
                self.merchant_ui(|merchants, ui| merchants.form.send(ui, row));
            }
            return true;
        }
        if role == form_choice::NOTICE {
            return true;
        }
        if matches!(role, sale_board::REGISTER | sale_board::TRADE | seal::CONFIRM) {
            self.merchant_ui(|merchants, ui| {
                if role == seal::CONFIRM {
                    merchants.seal.answer(ui, answer);
                } else {
                    merchants.board.answer(ui, role, answer);
                }
            });
            return true;
        }
        if !matches!(role, QUIT | STALL_CONFIRM | MALL_OPEN | MALL_CONFIRM) {
            return false;
        }
        if role == MALL_OPEN {
            if answer == BoxAnswer::Yes {
                self.open_mall(None, false);
            }
        } else {
            self.merchant_ui(|merchants, ui| {
                if role == QUIT && answer == BoxAnswer::Yes {
                    merchants.close_own_stall(ui, true);
                } else if merchants.dialog.as_ref().and_then(Dialog::role) == Some(role) {
                    if answer == BoxAnswer::Yes {
                        match merchants.dialog.take() {
                            Some(Dialog::Confirm(order, None)) => merchants.send_order(ui, order),
                            Some(Dialog::MallBuy(offer, generation)) => {
                                merchants.send_mall_purchase(ui, offer, generation)
                            }
                            _ => {}
                        }
                    } else {
                        merchants.cancel_dialog(ui);
                    }
                }
            });
        }
        true
    }

    pub(crate) fn sale_board_action(&mut self, action: &str) -> bool {
        use crate::session::m13::SaleKind;
        let kind = match action {
            "sale_board_buy" => SaleKind::Buy,
            "sale_board_sell" => SaleKind::Sell,
            _ => return false,
        };
        self.merchant_ui(|merchants, ui| merchants.board.open(ui, kind));
        true
    }

    pub(crate) fn open_char_seal(&mut self) {
        self.merchant_ui(|merchants, ui| merchants.seal.open(ui));
    }

    pub(crate) fn inspect_char_seal(&mut self, window: WindowId, serial: u64) {
        self.merchant_ui(|merchants, ui| merchants.seal.inspect(ui, window, serial));
    }

    pub(super) fn merchant_blocked(&mut self, key: &str) -> bool {
        self.merchant_ui(|_, ui| {
            let rows = ui.data.profile.list(key).unwrap_or_default();
            if let Some(row) = rows.iter().find(|row| {
                field(row, "window").and_then(string).is_some_and(|window| {
                    ui.windows
                        .named_window(window)
                        .is_some_and(|id| core::visible(ui.windows, id))
                })
            }) {
                row_notice(ui, row);
                true
            } else {
                false
            }
        })
        .unwrap_or(false)
    }
}

pub(super) fn arguments<'a>(name: &'a str, count: u32, price: u64) -> [(&'static str, Value<'a>); 3] {
    [
        ("item", Value::Text(name)),
        ("count", Value::UInt(count.into())),
        ("price", Value::UInt(price)),
    ]
}
