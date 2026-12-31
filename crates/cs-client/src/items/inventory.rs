//! Inventory controls, confirmations and item gestures.

use std::collections::BTreeSet;

use cs_formats::{
    layout::{ButtonMode, NodeKind, Rect},
    strings::format::Value as Format,
};
use cs_profile::engine::items_ui::{CellRole, ClickAction, layouts::Cell as BoundCell};
use cs_ui::{
    BoxAnswer, NodeId, UiEvent, UiFrame,
    input::{ButtonState, CursorPosition, KeyboardEvent, LogicalKey, NamedKey},
    windows::{WindowId, WindowManager, WindowPointer},
};

use super::{
    Windows,
    core::{self, Cell, Changes, Core, CountPrompt, Data, Gesture, Hand, Place, Source, pos},
    found::Found,
    moves::{self, AreaKind, Refusal},
    preview,
    tooltip::DrawnCell,
};
use crate::{
    m13::Merchants,
    session::messages::{ClientMessage, EntityId, ItemCode, ItemInst, NpcWindow, ServerMessage, TradePhase},
};

pub const NAME: &str = "inventory";
pub const DROP_CONFIRM: &str = "items.drop_confirm";
/// IWN-021A (Q-2538): the role of the `ok` box with an entry that `btn_search` posts.
pub const SEARCH_BOX: &str = "iwn.inventory.search";
/// IWN-021A: the optional search button and the string IDs of its box's text and title.
const SEARCH_BUTTON: &str = "btn_search";
const SEARCH_TEXT: &str = "iwn.inventory.search_text";
const SEARCH_TITLE: &str = "iwn.inventory.search_title";
const DESTROY_CONTROLS: &[&str] = &[
    "img_Destroy_top",
    "img_Destroy_middle",
    "img_Destroy_bottom",
    "string_Destroy",
    "btn_Destroy_ok",
    "btn_Destroy_cancel",
];
const BAG_CONTROLS: &[&str] = &["base_bag", "string_Bag", "btn_bag_ok", "btn_bag_cancel"];
/// The roles of the destroy and bag confirm prompts, shown only while that confirmation is pending (TST-042A).
#[cfg(feature = "dev")]
pub(crate) const PROMPT_CONTROLS: [&[&str]; 2] = [DESTROY_CONTROLS, BAG_CONTROLS];

#[derive(Debug, Default)]
pub struct Inventory {
    extra: bool,
    selected_area: Option<String>,
    /// IWN-021 (Q-2607): every way a cell row may name an area of the shared grid (the areas of `bag_buttons`): as
    /// the buttons write it, and by the key and decimal ID of the area it resolves to.
    grid_areas: BTreeSet<String>,
    opening: bool,
    /// How far the open extra panel grew the window's region, while it is grown (IWN-021, Q-1557).
    grown: Option<Growth>,
    companions: BTreeSet<String>,
    conflicting: BTreeSet<String>,
    pending: Option<Confirmation>,
    repair: Option<Repair>,
    repair_press: Option<(NodeId, u64)>,
    confirm_pressed: bool,
    /// IWN-026 (Q-2076): the icon dropped on `area_samma`, out of the hand, from the destroy panel's opening
    /// until it is cancelled or the destroy request is answered.
    parked: Option<Parked>,
    /// IWN-026 (Q-2085): what the shown destroy panel changed in the window's mouse routing, undone when it hides.
    panel_pointer: Option<PanelPointer>,
    /// IWN-021A (Q-2538): the bag's and extra areas' item instances the last search marked.
    found: Found,
}

/// The destroy panel's mouse routing (IWN-026, Q-2085): the controls outside the panel it set to ignore input, and
/// `img_Destroy_middle` with its own `click_on_press` and `right_click`.
#[derive(Debug, Default)]
struct PanelPointer {
    blocked: Vec<NodeId>,
    middle: Option<(NodeId, bool, bool)>,
}

/// An icon parked on `area_samma` (IWN-026): its source cell draws no icon while it is parked.
#[derive(Debug)]
struct Parked {
    hand: Hand,
    /// The destroy request awaiting its reply; none while the panel still asks.
    seq: Option<u16>,
}

/// Pixels added on the left of the window's region and of its root drag area. Only these edges change, so
/// the growth stays valid while drags translate the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Growth {
    region: i32,
    drag: i32,
}

#[derive(Debug)]
struct Repair {
    npc: EntityId,
    percent: u16,
}

#[derive(Debug)]
enum Confirmation {
    Destroy,
    Bag(Place),
    DropCount,
    Drop(u32),
}

#[derive(Debug)]
pub enum Effect {
    Request {
        message: ClientMessage,
        window: WindowId,
        seq: u16,
        preview: Changes,
        sound: Option<String>,
    },
    WindowRequest {
        message: ClientMessage,
        windows: Vec<WindowId>,
        seq: u16,
        sound: Option<String>,
    },
    Send(ClientMessage),
    OpenClanSymbol,
    /// ISV-060 `party_board` (Q-970): open the party board as HUD-118's `server` `board` command does.
    OpenPartyBoard,
    OpenMall,
    OpenCharSeal,
    OkBox {
        id: &'static str,
        text: String,
    },
    YesNo {
        id: &'static str,
        text: String,
    },
    /// IWN-088 (Q-2021): a Yes/No box of `window`'s own, centred on it and moving with it, drawn from the
    /// message-box layout of `nation` (absent: the player's), its entry as the layout authors it.
    WindowYesNo {
        id: &'static str,
        text: String,
        window: WindowId,
        nation: Option<u8>,
    },
    CancelBox {
        id: &'static str,
        text: String,
    },
    /// UIS-051: an `ok` box with an entry, cleared and focused, for a prompt that needs text (IWN-021A).
    EntryBox {
        id: &'static str,
        text: String,
        title: Option<String>,
    },
    DismissBox(&'static str),
    Hotkey {
        at: Place,
        serial: u64,
    },
}

#[derive(Debug)]
pub struct Input<'a> {
    pub frame: &'a UiFrame,
    pub target: Option<EntityId>,
    pub(crate) merchants: &'a Merchants,
}

impl Inventory {
    pub fn repair_cursor(
        &self,
        core: &Core,
        windows: &Windows,
        data: &Data<'_>,
    ) -> Option<cs_formats::cursor::CursorState> {
        self.repair.as_ref()?;
        Some(if windows.id(NAME).is_some_and(|window| core.locked(window)) {
            data.options.cursor_repairing
        } else {
            data.options.cursor_repair
        })
    }

    pub fn toggle(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        toggle: bool,
    ) -> Vec<Effect> {
        let Some(id) = windows.id(NAME) else {
            return Vec::new();
        };
        if self.repair.is_some()
            || core.locked(id)
            || data
                .options
                .inventory_blocked_by
                .iter()
                .any(|name| named_visible(ui, name))
        {
            return Vec::new();
        }
        if core::visible(ui, id) {
            if toggle {
                return self.close(core, ui, windows, id);
            }
        } else if !data
            .options
            .inventory_close_only_with
            .iter()
            .any(|name| named_visible(ui, name))
        {
            ui.show(id, false);
            // IWN-020 (Q-1583): opening hides the windows listed in `iwn.inventory.closes`.
            for name in &data.options.inventory_closes {
                if let Some(other) = ui.named_window(name).filter(|other| *other != id) {
                    ui.hide(other);
                }
            }
        }
        Vec::new()
    }

    /// IWN-027: the price percent of the repair mode while it is on. The mode is held here alone; the item tooltips
    /// read it, so every end of the mode (`btn_close`, Escape, the window hidden, a server close, a zone change or a
    /// trade) gives the items their own tooltips again.
    pub(crate) fn repair_percent(&self) -> Option<u16> {
        self.repair.as_ref().map(|repair| repair.percent)
    }

    /// IWN-027, IWN-065: repair mode ended from outside the window (a server close, a zone change, a trade): the
    /// window closes and nothing is sent.
    pub(crate) fn end_repair(&mut self, core: &mut Core, ui: &mut WindowManager, windows: &Windows) {
        if self.repair.is_none() {
            return;
        }
        if let Some(id) = windows.id(NAME) {
            core.cancel_window(ui, id);
            ui.hide(id);
        }
        self.finish_repair(ui, windows, false);
    }

    /// IWN-027: the one end of repair mode, every other path goes through. The mode, its pressed item and
    /// `repair_tip` go; with `send` the close the player's own end sends, `NpcWindowClose { repair }`. Whether the
    /// window stays is the caller's.
    fn finish_repair(&mut self, ui: &mut WindowManager, windows: &Windows, send: bool) -> Vec<Effect> {
        self.repair_press = None;
        let Some(repair) = self.repair.take() else {
            return Vec::new();
        };
        if let Some(tip) = windows.id("repair_tip") {
            ui.hide(tip);
        }
        if send {
            vec![Effect::Send(close_repair(repair.npc))]
        } else {
            Vec::new()
        }
    }

    pub fn observe(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        _data: &Data<'_>,
        message: &ServerMessage,
    ) -> Vec<Effect> {
        let Some(id) = windows.id(NAME) else {
            return Vec::new();
        };
        let mut effects = Vec::new();
        match message {
            ServerMessage::RepairOpen { npc, price_percent } => {
                let effects = self.cancel(core, ui);
                core.return_hand();
                self.repair_press = None;
                self.repair = Some(Repair {
                    npc: *npc,
                    percent: *price_percent,
                });
                ui.show(id, false);
                return effects;
            }
            ServerMessage::NpcWindowClose {
                npc,
                window: NpcWindow::Repair,
                ..
            } if self.repair.as_ref().is_some_and(|repair| repair.npc == *npc) => {
                self.end_repair(core, ui, windows);
            }
            // IWN-027 (Q-2593): opening a shop, storage or a trade ends repair mode as `btn_close` does. The window
            // itself is left to the opening: hidden where the opened window takes its place (UIS-023, IWN-020), kept
            // beside it as the plain inventory where `iwn.inventory.with_windows` names it.
            ServerMessage::ShopOpen { .. }
            | ServerMessage::StorageOpen { .. }
            | ServerMessage::TradeState {
                state: TradePhase::Open,
                ..
            } if self.repair.is_some() => {
                core.cancel_window(ui, id);
                effects = self.finish_repair(ui, windows, true);
            }
            _ => {}
        }
        self.settle_parked(core);
        if self.pending.is_some() && !self.holds_icon(core) {
            effects.extend(self.cancel(core, ui));
        }
        effects
    }

    pub fn before_input(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
    ) -> Vec<Effect> {
        core.track_visibility(ui);
        self.grid_areas = grid_areas(core, data);
        let Some(id) = windows.id(NAME) else {
            return Vec::new();
        };
        self.sync_panel_pointer(ui, windows, id);
        let companions: BTreeSet<_> = data
            .options
            .inventory_with_windows
            .iter()
            .filter(|name| named_visible(ui, name))
            .cloned()
            .collect();
        let conflicting: BTreeSet<_> = ["shop", "storage", "trade"]
            .into_iter()
            .filter(|name| {
                !data
                    .options
                    .inventory_with_windows
                    .iter()
                    .any(|other| other == name)
                    && named_visible(ui, name)
                    && windows
                        .bindings(name)
                        .is_some_and(|bindings| bindings.cells.iter().any(|cell| cell.role == CellRole::Inv))
            })
            .map(str::to_owned)
            .collect();
        if self.repair.is_none() {
            if companions.difference(&self.companions).next().is_some() {
                ui.show(id, false);
            }
            if self.companions.difference(&companions).next().is_some()
                || conflicting.difference(&self.conflicting).next().is_some()
            {
                ui.hide(id);
            }
        }
        self.companions = companions;
        self.conflicting = conflicting;
        let visible = ui.window(id).is_some_and(|window| window.accepts_input());
        if visible && !self.opening {
            self.extra = false;
            self.selected_area = data.rows.bag_buttons.first().map(|row| row.area.clone());
        }
        if visible != self.opening {
            // IWN-021A (Q-2538): opening or closing the window takes all marks off.
            self.found.clear();
        }
        self.opening = visible;
        if !visible {
            self.extra = false;
            self.sync_region(ui, windows, id);
            let mut effects = self.cancel(core, ui);
            effects.extend(self.finish_repair(ui, windows, true));
            return effects;
        }
        self.settle_parked(core);
        if (self.pending.is_some() && !self.holds_icon(core))
            || (matches!(self.pending, Some(Confirmation::DropCount)) && core.count.is_none())
        {
            return self.cancel(core, ui);
        }
        Vec::new()
    }

    /// Whether the pending confirmation still has its icon: the parked icon for the destroy panel, the hand
    /// for the others.
    fn holds_icon(&self, core: &Core) -> bool {
        match self.pending {
            Some(Confirmation::Destroy) => self.parked.is_some(),
            _ => core.hand.is_some(),
        }
    }

    /// IWN-026 (Q-2076): the parked icon returns to its cell once its destroy request is answered (or expires,
    /// or was never sent), and, while the panel still asks, when its place changes, as a held icon does.
    fn settle_parked(&mut self, core: &Core) {
        let Some(parked) = &self.parked else { return };
        let keep = match parked.seq {
            Some(seq) => core.pending(seq),
            None => {
                matches!(self.pending, Some(Confirmation::Destroy))
                    && core.item(parked.hand.cell.source).as_ref() == Some(&parked.hand.item)
            }
        };
        if !keep {
            self.parked = None;
        }
    }

    /// The source cell of the parked icon (IWN-026), which draws no icon and shows no item until the reply.
    pub(crate) fn parked_cell(&self) -> Option<NodeId> {
        self.parked.as_ref().map(|parked| parked.hand.cell.node)
    }

    /// IWN-050 (Q-1909) for the inventory: the units each cell draws, none for the parked icon's source cell.
    pub(crate) fn drawn_counts(&self, core: &Core, cells: &[Cell]) -> Vec<DrawnCell> {
        let mut drawn = core.drawn_counts(cells);
        if let Some(node) = self.parked_cell() {
            for (cell, count) in &mut drawn {
                if *cell == node {
                    *count = None;
                }
            }
        }
        drawn
    }

    pub fn cells(&self, ui: &WindowManager, windows: &Windows, data: &Data<'_>, core: &Core) -> Vec<Cell> {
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
                if cell.role != CellRole::Inv {
                    return None;
                }
                let node = windows.node(ui, NAME, &cell.control)?;
                let area_name = self.cell_area(ui, windows, cell)?;
                let area = areas.iter().find(|area| area.matches_reference(area_name))?;
                area.has_place(data, cell.index).then(|| Cell {
                    window: id,
                    node,
                    role: cell.role,
                    source: Source::Place((area.id, cell.index)),
                    count: cell.count.as_ref().and_then(|path| windows.node(ui, NAME, path)),
                })
            })
            .collect()
    }

    /// The inventory area a bound cell shows (IWN-002, MAP-403): a cell in the extra panel shows nothing while the
    /// panel is closed. While it is open, a cell of the shared grid (its row names an area of `bag_buttons`) shows
    /// the area the bag buttons selected, and every other cell of the panel (costume slots, the slots that hold the
    /// bags) its own row's area (IWN-021, Q-2607). The tooltip's source asks the same.
    pub(crate) fn cell_area<'a>(
        &'a self,
        ui: &WindowManager,
        windows: &Windows,
        cell: &'a BoundCell,
    ) -> Option<&'a str> {
        let tree = &ui.window(windows.id(NAME)?)?.tree;
        let node = windows.node(ui, NAME, &cell.control)?;
        let in_extra = windows
            .control(ui, NAME, "base_cos")
            .is_some_and(|parent| descendant(tree, node, parent));
        if !in_extra {
            return Some(&cell.area);
        }
        if !self.grid_areas.contains(&cell.area) {
            return self.extra.then_some(cell.area.as_str());
        }
        self.extra
            .then(|| self.selected_area.as_deref().unwrap_or(&cell.area))
    }

    /// Whether a destroy, bag or drop confirmation is pending (TST-042A reads it).
    #[cfg(feature = "dev")]
    pub(crate) fn confirm_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn refresh(&mut self, core: &Core, ui: &mut WindowManager, windows: &Windows, data: &Data<'_>) {
        let Some(id) = windows.id(NAME) else { return };
        self.sync_panel_pointer(ui, windows, id);
        if !core::visible(ui, id) {
            if let Some(tip) = windows.id("repair_tip") {
                ui.hide(tip);
            }
            return;
        }
        self.sync_region(ui, windows, id);
        set_hidden(ui, windows, "base_cos", !self.extra);
        set_hidden(ui, windows, "btn_open_cos", self.extra);
        set_hidden(ui, windows, "btn_close_cos", !self.extra);
        self.sync_bag_tabs(ui, windows, data);
        let covered = self.selected_area.as_ref().is_some_and(|name| {
            core.copy
                .areas(data)
                .iter()
                .find(|area| area.matches_reference(name))
                .is_none_or(|area| area.size == 0)
        });
        set_hidden(ui, windows, "img_hide", !covered);

        let destroy = matches!(self.pending, Some(Confirmation::Destroy));
        let bag = matches!(self.pending, Some(Confirmation::Bag(_)));
        for role in DESTROY_CONTROLS {
            set_hidden(ui, windows, role, !destroy);
        }
        for role in BAG_CONTROLS {
            set_hidden(ui, windows, role, !bag);
        }
        windows.set_text(
            ui,
            NAME,
            "string_Destroy",
            data.text("items.destroy_confirm", &[]).unwrap_or_default(),
        );
        windows.set_text(
            ui,
            NAME,
            "string_Bag",
            data.text("items.bag_confirm", &[]).unwrap_or_default(),
        );
        let money = data.carried_money(&core.copy);
        windows.set_text(ui, NAME, "text_gold", money);
        windows.set_text(ui, NAME, "text_weight", data.carried_weight(&core.copy));
        if let Some(bindings) = windows.bindings(NAME) {
            for count in bindings.cells.iter().filter_map(|cell| cell.count.as_deref()) {
                if let Some(node) = windows
                    .node(ui, NAME, count)
                    .and_then(|node| ui.window_mut(id)?.tree.node_mut(node))
                {
                    node.text = Some(String::new());
                }
            }
        }
        for cell in self.cells(ui, windows, data, core) {
            core.refresh_cell(ui, data, &cell);
        }
        self.repair_tooltip(core, ui, windows, data);
    }

    /// IWN-021: the bag buttons are one radio group owned by `selected_area`. The button whose area is
    /// selected shows down and the others up, so the bag chosen on opening shows down at once and a click on
    /// the selected bag keeps it down.
    fn sync_bag_tabs(&self, ui: &mut WindowManager, windows: &Windows, data: &Data<'_>) {
        let Some(id) = windows.id(NAME) else { return };
        for button in &data.rows.bag_buttons {
            let selected = self.selected_area.as_ref() == Some(&button.area);
            if let Some(node) = windows.control(ui, NAME, &button.control)
                && let Some(window) = ui.window_mut(id)
            {
                radio(&mut window.tree, node, selected);
            }
        }
    }

    /// IWN-021 (Q-1557): nothing moves when the extra panel opens or closes. While it is open, the window's
    /// region (hit area) and its root drag area grow left just enough to take in the panel's rectangle;
    /// closing takes exactly that growth off again. Waits while the window slides, whose resting rectangle
    /// would otherwise move the controls when the slide places the region again.
    fn sync_region(&mut self, ui: &mut WindowManager, windows: &Windows, id: WindowId) {
        if self.extra == self.grown.is_some() || ui.window(id).is_none_or(|window| window.sliding()) {
            return;
        }
        let growth = match self.grown {
            Some(growth) => Growth {
                region: -growth.region,
                drag: -growth.drag,
            },
            None => {
                let Some(panel) = windows
                    .control(ui, NAME, "base_cos")
                    .and_then(|node| ui.window(id)?.tree.node(node))
                    .map(|node| node.rect)
                else {
                    return;
                };
                let Some(window) = ui.window(id) else { return };
                let reach = |left: i32| left.saturating_sub(panel[0]).max(0);
                Growth {
                    region: reach(window.rect()[0]),
                    drag: root_drag(ui, id).map_or(0, |drag| reach(drag[0])),
                }
            }
        };
        if let Some(window) = ui.window(id) {
            let mut region = window.rect();
            region[0] = region[0].saturating_sub(growth.region);
            ui.set_region(id, region);
        }
        if let Some(drag) = ui
            .window_mut(id)
            .and_then(|window| {
                let root = window.tree.root()?;
                window.tree.node_mut(root)
            })
            .and_then(|root| root.drag.as_mut())
        {
            drag[0] = drag[0].saturating_sub(growth.drag);
        }
        self.grown = self.grown.is_none().then_some(growth);
    }

    /// The pixels the open extra panel added on the left of the window's region, which a saved position
    /// leaves out (UIS-026: the window itself did not move).
    pub(crate) fn region_growth(&self) -> i32 {
        self.grown.map_or(0, |growth| growth.region)
    }

    /// Takes the panel's growth off before UIS-025 places the window again, so a saved position does not
    /// carry it into the new placement. The next refresh grows the new region again.
    pub(crate) fn before_resize(&mut self, ui: &mut WindowManager, windows: &Windows) {
        let Some(id) = windows.id(NAME) else { return };
        let extra = std::mem::replace(&mut self.extra, false);
        self.sync_region(ui, windows, id);
        self.extra = extra;
    }

    pub(crate) fn resized(&mut self) {
        // UIS-025 placed the window's region again from its layout.
        self.grown = None;
    }

    pub fn key(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        key: &KeyboardEvent,
        effects: &mut Vec<Effect>,
    ) -> bool {
        let KeyboardEvent::Key(key) = key else {
            return false;
        };
        if key.state != ButtonState::Pressed {
            return false;
        }
        let Some(id) = windows.id(NAME) else { return false };
        if key.logical == LogicalKey::Named(NamedKey::Enter)
            && matches!(self.pending, Some(Confirmation::Destroy | Confirmation::Bag(_)))
        {
            self.confirm_pressed = true;
            return true;
        }
        if key.logical == LogicalKey::Named(NamedKey::Escape) {
            if core.count.is_some() || core.hand.is_some() || self.pending.is_some() {
                effects.extend(self.cancel(core, ui));
                core.close_count(ui, true);
                core.return_hand();
                return true;
            }
            if ui.focused_target() == Some(id) && core::visible(ui, id) {
                effects.extend(self.close(core, ui, windows, id));
                return true;
            }
        }
        false
    }

    fn cancel(&mut self, core: &mut Core, ui: &mut WindowManager) -> Vec<Effect> {
        match self.pending.take() {
            None => Vec::new(),
            Some(pending) => {
                // IWN-026: cancelling the destroy panel returns the parked icon to its cell.
                self.parked = None;
                core.return_hand();
                core.close_count(ui, true);
                if matches!(pending, Confirmation::Drop(_)) {
                    vec![Effect::DismissBox(DROP_CONFIRM)]
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn close(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        id: WindowId,
    ) -> Vec<Effect> {
        if core.locked(id) {
            return Vec::new();
        }
        if self.pending.is_some() {
            return self.cancel(core, ui);
        }
        if core.hand.as_ref().is_some_and(|hand| hand.cell.window == id) {
            core.return_hand();
        }
        self.extra = false;
        self.sync_region(ui, windows, id);
        ui.hide(id);
        self.finish_repair(ui, windows, true)
    }

    pub fn input(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        input: Input<'_>,
    ) -> Vec<Effect> {
        let Input { frame, .. } = input;
        let Some(id) = windows.id(NAME) else {
            return Vec::new();
        };
        if !core::visible(ui, id) {
            return Vec::new();
        }
        let control = |name| windows.control(ui, NAME, name);
        let clicked = |role| {
            frame
                .events
                .iter()
                .any(|event| matches!(event, UiEvent::Click { node } if Some(*node) == control(role)))
        };
        if let Some(pending) = &self.pending {
            let enter = std::mem::take(&mut self.confirm_pressed);
            match pending {
                Confirmation::DropCount => {
                    if let Some(count) = core.count_answer(ui, windows, &frame.events)
                        && let Ok(count) = u32::try_from(count)
                    {
                        return self.confirm_drop(core, data, count);
                    }
                    if core.count.is_none() {
                        return self.cancel(core, ui);
                    }
                }
                Confirmation::Destroy if clicked("btn_Destroy_ok") || enter => {
                    return self.confirm(core, ui, data, id, Confirmed::Destroy);
                }
                Confirmation::Bag(to) if clicked("btn_bag_ok") || enter => {
                    let to = *to;
                    return self.confirm(core, ui, data, id, Confirmed::Equip(to));
                }
                Confirmation::Destroy if clicked("btn_Destroy_cancel") => return self.cancel(core, ui),
                Confirmation::Bag(_) if clicked("btn_bag_cancel") => return self.cancel(core, ui),
                _ => {}
            }
            return Vec::new();
        }
        if core.count.is_some() || core.locked(id) {
            return Vec::new();
        }
        if clicked("btn_close") {
            return self.close(core, ui, windows, id);
        }
        if clicked(SEARCH_BUTTON) {
            return vec![Self::search_box(data)];
        }
        let point = frame.input.cursor;
        core.cursor = point;
        let top = point.and_then(|point| core::window_at(ui, point, |_| true));
        let cells = self.cells(ui, windows, data, core);
        let cell = point.and_then(|point| (top == Some(id)).then(|| cell_at(ui, &cells, point)).flatten());
        if self.repair.is_some() {
            return self.repair_click(core, data, id, frame, cell);
        }
        if clicked("btn_open_cos") && windows.control(ui, NAME, "base_cos").is_some() {
            self.extra = true;
            // IWN-021: opening the panel selects the first bag. A change of bag returns a hand taken from this
            // window, as a bag button's does.
            let first = data.rows.bag_buttons.first().map(|row| row.area.clone());
            if first.is_some() && first != self.selected_area {
                self.selected_area = first;
                if core.hand.as_ref().is_some_and(|hand| hand.cell.window == id) {
                    core.return_hand();
                }
            }
        }
        if clicked("btn_close_cos") {
            self.extra = false;
        }
        if let Some(button) = data
            .rows
            .bag_buttons
            .iter()
            .find(|button| clicked(&button.control))
        {
            self.selected_area = Some(button.area.clone());
            if core.hand.as_ref().is_some_and(|hand| hand.cell.window == id) {
                core.return_hand();
            }
        }
        let gesture = core.gesture(ui, data, windows.hand_cells(ui), &frame.input, cell, true);
        match gesture {
            Gesture::Drop(hand) => {
                let Some(point) = point else { return Vec::new() };
                let icon = core::window_at(ui, point, |name| {
                    windows
                        .bindings(name)
                        .is_some_and(|bindings| !bindings.cells.is_empty())
                });
                if icon == Some(id) {
                    self.drop_inside(core, ui, windows, data, point, hand)
                } else if top.is_none() {
                    self.drop_world(core, ui, windows, data, id, hand)
                } else {
                    Vec::new()
                }
            }
            Gesture::Right(cell, item) => self.right_click(core, ui, windows, data, (cell, item), input),
            _ => Vec::new(),
        }
    }

    /// IWN-021A (Q-2538): the `ok` box with an entry that `btn_search` posts, its text `iwn.inventory.search_text` and
    /// title `iwn.inventory.search_title` (both empty when unset).
    fn search_box(data: &Data<'_>) -> Effect {
        let text = |key| data.profile.str(key).and_then(|id| data.text(id, &[]));
        Effect::EntryBox {
            id: SEARCH_BOX,
            text: text(SEARCH_TEXT).unwrap_or_default(),
            title: text(SEARCH_TITLE),
        }
    }

    /// IWN-021A (Q-2538): the search box's OK, while the window shows. It first takes all marks off, then marks every
    /// item of the bag and of the extra areas whose name as its tooltip shows it contains `text`, letters compared
    /// without regard to case, as IWN-070A does; worn items are never marked and an empty entry marks nothing. Nothing
    /// is sent. A hidden window has no marks (opening and closing take them off), and an OK while it is hidden does
    /// nothing.
    pub(crate) fn search(
        &mut self,
        core: &Core,
        (ui, windows): (&WindowManager, &Windows),
        data: &Data<'_>,
        own_name: &str,
        text: &str,
    ) {
        if windows.id(NAME).is_some_and(|id| core::visible(ui, id)) {
            self.found
                .search(core, data, own_name, text, &search_areas(core, data));
        }
    }

    /// IWN-021A (Q-2538): keeps the frame's time for the marks' frames, and takes the mark off every item instance that
    /// has left the bag and the extra areas.
    pub(crate) fn tick(&mut self, core: &Core, data: &Data<'_>, now: f64) {
        self.found.tick(core, now, &search_areas(core, data));
    }

    fn drop_inside(
        &mut self,
        core: &mut Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        point: CursorPosition,
        hand: Hand,
    ) -> Vec<Effect> {
        let Some(id) = windows.id(NAME) else {
            return Vec::new();
        };
        let Source::Place(from) = hand.cell.source else {
            return Vec::new();
        };
        let hit = |role| {
            windows.control(ui, NAME, role).is_some_and(|node| {
                ui.window(id).is_some_and(|window| {
                    window.tree.is_visible(node)
                        && window
                            .tree
                            .node(node)
                            .is_some_and(|node| node.icon_hit_test(point))
                })
            })
        };
        if hit("area_samma") {
            let allowed = core.copy.areas(data).into_iter().any(|area| {
                area.id == from.0 && matches!(area.kind, AreaKind::Bag | AreaKind::Worn) && area.destroy
            });
            if !allowed
                || data.context(&hand.item, NAME).flagged("no_destroy")
                || moves::area_in_use(&core.copy.areas(data), &core.copy.slots, from)
            {
                core.line(data, "items.cannot_destroy", data.fail_colour());
            } else if windows.control(ui, NAME, "btn_Destroy_ok").is_some() {
                // IWN-026 (Q-2076): the icon leaves the hand and is parked on `area_samma`.
                self.parked = Some(Parked { hand, seq: None });
                self.pending = Some(Confirmation::Destroy);
            }
            return Vec::new();
        }
        let to = if hit("area_char") && !data.is_worn(from.0) {
            self.auto_place(core, data, &hand.item)
        } else {
            cell_at(ui, &self.cells(ui, windows, data, core), point).and_then(|cell| match cell.source {
                Source::Place(at) => Some(at),
                _ => None,
            })
        };
        let Some(to) = to else { return Vec::new() };
        self.move_or_confirm(core, ui, windows, data, to, hand)
    }

    fn auto_place(&self, core: &Core, data: &Data<'_>, item: &ItemInst) -> Option<Place> {
        let worn = core
            .copy
            .areas(data)
            .into_iter()
            .find(|area| area.kind == AreaKind::Worn)?;
        Some((
            worn.id,
            moves::auto_equip_slot(data, &core.copy.slots, worn.id, item)?,
        ))
    }

    fn move_or_confirm(
        &mut self,
        core: &mut Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        to: Place,
        hand: Hand,
    ) -> Vec<Effect> {
        let Source::Place(from) = hand.cell.source else {
            return Vec::new();
        };
        if data.profile.bool("iwn.inventory.bag_confirm").unwrap_or(false)
            && core
                .copy
                .areas(data)
                .iter()
                .any(|area| area.enabled_by == Some(to))
            && data
                .item(hand.item.item)
                .and_then(|view| view.get("capacity"))
                .and_then(|v| v.as_u32())
                .is_some_and(|n| n > 0)
            && from != to
        {
            if ["base_bag", "string_Bag", "btn_bag_ok", "btn_bag_cancel"]
                .into_iter()
                .any(|id| windows.control(ui, NAME, id).is_none())
                || data
                    .text("items.bag_confirm", &[])
                    .is_none_or(|label| label.is_empty())
            {
                return Vec::new();
            }
            core.hand = Some(hand);
            self.pending = Some(Confirmation::Bag(to));
            Vec::new()
        } else {
            Self::send_move(core, ui, data, hand.cell.window, from, to)
        }
    }

    pub(super) fn send_move(
        core: &mut Core,
        ui: &WindowManager,
        data: &Data<'_>,
        id: WindowId,
        from: Place,
        to: Place,
    ) -> Vec<Effect> {
        // IWN-063A (Q-2413): a bag item in the shop's sell basket stays in its place.
        if core.reserved_place(from) || core.reserved_place(to) {
            return Vec::new();
        }
        match moves::plan_move(data, &core.copy, from, to) {
            Ok(Some(plan)) => {
                let Some(item) = core.copy.slots.get(&from) else {
                    return Vec::new();
                };
                let serial = item.serial;
                let sound = data.item_sound(ui, id, item);
                let seq = core.sequence();
                vec![Effect::Request {
                    message: ClientMessage::ItemMove {
                        seq,
                        from: pos(from),
                        to: pos(plan.to),
                        serial,
                        count: 0,
                    },
                    seq,
                    window: id,
                    preview: plan.changes,
                    sound,
                }]
            }
            Ok(None) => Vec::new(),
            Err(refusal) => {
                match refusal {
                    Refusal::Code(code) => core.fail(data, code),
                    Refusal::Equip { text, colour } => core.line(data, &text, colour),
                    Refusal::Silent => {}
                }
                Vec::new()
            }
        }
    }

    fn right_click(
        &mut self,
        core: &mut Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        (cell, item): (Cell, ItemInst),
        Input {
            target, merchants, ..
        }: Input<'_>,
    ) -> Vec<Effect> {
        let id = cell.window;
        let Source::Place(at) = cell.source else {
            return Vec::new();
        };
        let areas = core.copy.areas(data);
        let Some(area) = areas.iter().find(|area| area.id == at.0) else {
            return Vec::new();
        };
        let mut context = data.context(&item, NAME);
        context.worn = area.kind == AreaKind::Worn;
        context.area = Some(at.0);
        context.holds_character = merchants.inspectable(data.profile, &item);
        match data
            .rows
            .right_click
            .iter()
            .find(|row| data.matches(&row.when, &context))
            .map(|row| row.action)
        {
            Some(ClickAction::Equip) => {
                if let Some(to) = self.auto_place(core, data, &item) {
                    return self.move_or_confirm(
                        core,
                        ui,
                        windows,
                        data,
                        to,
                        Hand {
                            cell,
                            item,
                            size: [0, 0],
                        },
                    );
                }
            }
            Some(ClickAction::Unequip) => {
                if let Some(to) = moves::first_free(data, &areas, &core.copy.slots, &item) {
                    return Self::send_move(core, ui, data, id, at, to);
                }
                core.fail(data, ItemCode::NoSpace);
            }
            Some(ClickAction::Use) => {
                let view = context.view;
                let use_dead = view
                    .is_some_and(|view| view.get("use_dead") == Some(cs_world::items::ItemValue::Bool(true)));
                let refusal = if core.copy.trade_phase == Some(TradePhase::Open) {
                    Some(ItemCode::Trading)
                } else if !area.use_items || context.flagged("no_use") {
                    Some(ItemCode::NotAllowed)
                } else if data.player.dead && !use_dead {
                    Some(ItemCode::Dead)
                } else if !moves::meets_character_requirements(data, &item) {
                    Some(ItemCode::Requirements)
                } else {
                    None
                };
                if let Some(code) = refusal {
                    core.fail(data, code);
                } else {
                    let serial = item.serial;
                    return request(core, id, |seq| ClientMessage::ItemUse {
                        seq,
                        at: pos(at),
                        serial,
                        target,
                        point: None,
                        status: None,
                    });
                }
            }
            Some(ClickAction::Hotkey) => {
                return vec![Effect::Hotkey {
                    at,
                    serial: item.serial,
                }];
            }
            _ => {}
        }
        Vec::new()
    }

    fn drop_world(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        id: WindowId,
        hand: Hand,
    ) -> Vec<Effect> {
        let Source::Place(at) = hand.cell.source else {
            return Vec::new();
        };
        if !player_drop(data)
            || !core
                .copy
                .areas(data)
                .iter()
                .any(|area| area.id == at.0 && matches!(area.kind, AreaKind::Bag | AreaKind::Extra))
        {
            return Vec::new();
        }
        let context = data.context(&hand.item, NAME);
        if context.flagged("no_drop")
            || context.flagged("no_trade")
            || moves::area_in_use(&core.copy.areas(data), &core.copy.slots, at)
        {
            core.line(data, "items.cannot_drop", data.fail_colour());
            return Vec::new();
        }
        if data.player.dead {
            core.fail(data, ItemCode::Dead);
            return Vec::new();
        }
        let count = hand.item.count;
        let stack = hand.item.clone();
        core.hand = Some(hand);
        if count > 1 {
            if core.open_count(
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
                self.pending = Some(Confirmation::DropCount);
            } else {
                core.return_hand();
            }
            Vec::new()
        } else {
            self.confirm_drop(core, data, count)
        }
    }

    fn confirm_drop(&mut self, core: &mut Core, data: &Data<'_>, count: u32) -> Vec<Effect> {
        let Some(hand) = &core.hand else {
            return Vec::new();
        };
        let name = data
            .item(hand.item.item)
            .and_then(|item| item.get("name"))
            .and_then(|name| match name {
                cs_world::items::ItemValue::Text(id) => {
                    Some(data.catalog.resolve(data.language, id).text.into_owned())
                }
                _ => None,
            })
            .unwrap_or_else(|| hand.item.item.to_string());
        self.pending = Some(Confirmation::Drop(count));
        vec![Effect::YesNo {
            id: DROP_CONFIRM,
            text: data
                .text(
                    DROP_CONFIRM,
                    &[
                        ("item", Format::Text(&name)),
                        ("count", Format::UInt(u64::from(count))),
                    ],
                )
                .unwrap_or(name),
        }]
    }

    fn confirm(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        data: &Data<'_>,
        id: WindowId,
        action: Confirmed,
    ) -> Vec<Effect> {
        self.pending = None;
        let hand = match action {
            Confirmed::Destroy => self.parked.take().map(|parked| parked.hand),
            _ => core.hand.take(),
        };
        let Some(hand) = hand else {
            return Vec::new();
        };
        let Source::Place(at) = hand.cell.source else {
            return Vec::new();
        };
        let serial = hand.item.serial;
        if core.copy.trade_phase == Some(TradePhase::Open) {
            core.fail(data, ItemCode::Trading);
            return Vec::new();
        }
        match action {
            Confirmed::Destroy if data.player.dead => {
                core.fail(data, ItemCode::Dead);
                Vec::new()
            }
            Confirmed::Destroy => {
                // IWN-026 (Q-2076): the panel closes at once; the icon stays parked until the reply.
                let effects = request(core, id, |seq| ClientMessage::ItemDestroy {
                    seq,
                    at: pos(at),
                    serial,
                    count: 0,
                });
                let seq = effects.iter().find_map(|effect| match effect {
                    Effect::Request { seq, .. } => Some(*seq),
                    _ => None,
                });
                self.parked = Some(Parked { hand, seq });
                effects
            }
            Confirmed::Equip(to) => Self::send_move(core, ui, data, id, at, to),
            Confirmed::Drop(count) => {
                let seq = core.sequence();
                vec![Effect::Request {
                    message: ClientMessage::ItemDrop {
                        seq,
                        at: pos(at),
                        serial,
                        count,
                    },
                    seq,
                    window: id,
                    preview: Changes::new(),
                    sound: data.item_sound(ui, id, &hand.item),
                }]
            }
        }
    }

    pub fn answer_drop(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        answer: BoxAnswer,
    ) -> Vec<Effect> {
        if let (Some(id), Some(Confirmation::Drop(count))) = (windows.id(NAME), &self.pending)
            && answer == BoxAnswer::Yes
        {
            return self.confirm(core, ui, data, id, Confirmed::Drop(*count));
        }
        self.cancel(core, ui)
    }

    pub fn draws_hand(&self) -> bool {
        self.pending.is_none()
    }

    /// Draws the inventory: its controls in the layout's order with the preview model in place (IWN-023), the
    /// cell icons, the parked icon and the count strings; then, above all of them, the destroy panel and last
    /// `base_bag` (IWN-022, IWN-026, Q-2076). Only the hand icon and the tooltip, drawn later, go over these.
    pub(crate) fn draw(
        &self,
        core: &Core,
        (ui, windows): (&WindowManager, &Windows),
        data: &Data<'_>,
        controls: &mut cs_ui::controls::Controls,
        tree: &cs_ui::tree::UiTree,
        list: &mut cs_ui::draw::UiDrawList,
    ) -> Result<(), cs_ui::text::TextError> {
        let Some(root) = tree.root() else { return Ok(()) };
        let cells = self.cells(ui, windows, data, core);
        let counts: Vec<_> = cells.iter().filter_map(|cell| cell.count).collect();
        let top = Self::top_controls(ui, windows, tree);
        let skip: Vec<_> = counts.iter().chain(&top).copied().collect();
        // IWN-023: the model shows exactly in `area_char`, drawn at that control's place in the layout's
        // drawing order (LAY-002), so layout controls after it (slot frames) draw over it.
        let model = self.preview_control(ui, windows).map(|(node, rect)| {
            let quad = cs_ui::draw::UiQuad {
                texture: cs_ui::draw::UiTexture::MappedAsset {
                    id: preview::TEXTURE.into(),
                    angle: 0.0,
                },
                rect: rect.map(|n| n as f32),
                uv: [0.0, 0.0, 1.0, 1.0],
                colour: 0xffffffff,
                filter: cs_ui::draw::UiFilter::Linear,
            };
            (node, quad)
        });
        preview::draw_with_model(controls, tree, (root, &skip), model, list)?;
        let parked = self.parked_cell();
        for cell in cells.iter().filter(|cell| Some(cell.node) != parked) {
            core.draw_cell(ui, data, cell, list);
        }
        self.draw_parked(ui, windows, data, tree, list);
        // IWN-021A (Q-2538): the search's marks over the bag's and extra areas' cells, after the icons and their tints.
        let areas = search_areas(core, data);
        let marked = cells.iter().filter(|cell| {
            Some(cell.node) != parked
                && matches!(cell.source, Source::Place((area, _)) if areas.contains(&area))
        });
        self.found.draw(core, ui, data, marked, list);
        for count in counts.into_iter().filter(|count| tree.is_visible(*count)) {
            controls.draw_control_tree(tree, count, &[], list)?;
        }
        // IWN-026 (Q-2085): `img_Destroy_middle` draws stretched over the panel's span, its texture rectangle
        // unchanged, in its own place in the panel's order (bottom, middle, top).
        let span = destroy_span(ui, windows, tree).and_then(|(middle, rect)| {
            let texture = tree.image_quad(middle, 0)?.texture;
            Some((middle, rect, texture))
        });
        for node in top.into_iter().filter(|node| tree.is_visible(*node)) {
            let from = list.quads.len();
            controls.draw_control_tree(tree, node, &[], list)?;
            if let Some((middle, rect, texture)) = &span
                && node == *middle
            {
                for quad in list
                    .quads
                    .iter_mut()
                    .skip(from)
                    .filter(|quad| quad.texture == *texture)
                {
                    quad.rect = rect.map(|n| n as f32);
                }
            }
        }
        Ok(())
    }

    /// IWN-026 (Q-2085): while the destroy panel shows, the span of [`destroy_span`] is its hit area. There only
    /// the panel's children take the mouse, `img_Destroy_middle` taking the presses that none of the others take,
    /// even where the span reaches outside the window's region. Elsewhere in the window the mouse is swallowed:
    /// every control outside `area_samma` ignores input and the window has no drag area. All of it is undone when
    /// the panel hides. The panel only takes the window's presses for a while, so those controls are not disabled
    /// and keep their look (UIS-030, Q-2474).
    fn sync_panel_pointer(&mut self, ui: &mut WindowManager, windows: &Windows, id: WindowId) {
        let shown = matches!(self.pending, Some(Confirmation::Destroy)) && core::visible(ui, id);
        if !shown {
            if let Some(saved) = self.panel_pointer.take() {
                if let Some(window) = ui.window_mut(id) {
                    for node in saved.blocked {
                        if let Some(node) = window.tree.node_mut(node) {
                            node.ignores_input = false;
                        }
                    }
                    if let Some((middle, click, right)) = saved.middle
                        && let Some(node) = window.tree.node_mut(middle)
                    {
                        // An image has no authored hit rectangle (LAY-002): only buttons do.
                        node.hit = None;
                        node.click_on_press = click;
                        node.right_click = right;
                    }
                }
                ui.set_window_pointer(id, WindowPointer::default());
            }
            return;
        }
        let Some(tree) = ui.window(id).map(|window| &window.tree) else {
            return;
        };
        let span = destroy_span(ui, windows, tree);
        let panel = windows.control(ui, NAME, "area_samma");
        let mut outside = Vec::new();
        let mut pending: Vec<_> = tree
            .root()
            .and_then(|root| tree.node(root))
            .map(|root| root.children().to_vec())
            .unwrap_or_default();
        while let Some(node) = pending.pop() {
            if Some(node) == panel {
                continue;
            }
            if let Some(control) = tree.node(node) {
                if !control.ignores_input {
                    outside.push(node);
                }
                pending.extend_from_slice(control.children());
            }
        }
        let first = self.panel_pointer.is_none();
        let saved = self.panel_pointer.get_or_insert_with(PanelPointer::default);
        let Some(window) = ui.window_mut(id) else { return };
        for node in outside {
            if let Some(control) = window.tree.node_mut(node) {
                control.ignores_input = true;
                saved.blocked.push(node);
            }
        }
        if let Some((middle, rect)) = span
            && let Some(node) = window.tree.node_mut(middle)
        {
            if saved.middle.is_none() {
                saved.middle = Some((middle, node.click_on_press, node.right_click));
            }
            node.hit = Some(rect);
            node.click_on_press = true;
            node.right_click = true;
        }
        if first {
            ui.set_window_pointer(
                id,
                WindowPointer {
                    drag_handles: Some(Vec::new()),
                    ..WindowPointer::default()
                },
            );
        }
    }

    /// The controls drawn above the window's others and its icons, in order (Q-2076): the destroy panel
    /// (`area_samma`'s children, IWN-026), then `base_bag` (IWN-022).
    fn top_controls(ui: &WindowManager, windows: &Windows, tree: &cs_ui::tree::UiTree) -> Vec<NodeId> {
        let panel = windows
            .control(ui, NAME, "area_samma")
            .and_then(|area| tree.node(area))
            .map(|area| area.children().to_vec())
            .unwrap_or_default();
        panel
            .into_iter()
            .chain(windows.control(ui, NAME, "base_bag"))
            .collect()
    }

    /// IWN-026 (Q-2076): the parked icon draws in `area_samma`'s rectangle as a worn cell's icon does.
    fn draw_parked(
        &self,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        tree: &cs_ui::tree::UiTree,
        list: &mut cs_ui::draw::UiDrawList,
    ) {
        if let Some(parked) = &self.parked
            && let Some(area) = windows
                .control(ui, NAME, "area_samma")
                .filter(|&area| tree.is_visible(area))
                .and_then(|area| tree.node(area))
        {
            data.draw_cell_icon(
                list,
                &parked.hand.item,
                NAME,
                Some(parked.hand.cell.role),
                area.rect.map(|n| n as f32),
                false,
            );
        }
    }

    pub fn preview_rect(&self, ui: &WindowManager, windows: &Windows) -> Option<Rect> {
        self.preview_control(ui, windows).map(|(_, rect)| rect)
    }

    /// The visible preview area `area_char` (IWN-023) and its rectangle: the model is drawn into it.
    pub fn preview_control(&self, ui: &WindowManager, windows: &Windows) -> Option<(NodeId, Rect)> {
        let id = windows.id(NAME)?;
        let window = ui.window(id).filter(|window| window.visible())?;
        let node = windows.control(ui, NAME, "area_char")?;
        window
            .tree
            .is_visible(node)
            .then(|| window.tree.node(node).map(|area| (node, area.rect)))
            .flatten()
    }

    fn repair_click(
        &mut self,
        core: &mut Core,
        data: &Data<'_>,
        id: WindowId,
        frame: &UiFrame,
        cell: Option<Cell>,
    ) -> Vec<Effect> {
        let Some(repair) = &self.repair else {
            return Vec::new();
        };
        let picked = cell.and_then(|cell| {
            let Source::Place(at) = cell.source else {
                return None;
            };
            Some((cell.node, at, core.copy.slots.get(&at)?))
        });
        if frame.input.left.press {
            self.repair_press = picked.as_ref().map(|(node, _, item)| (*node, item.serial));
        }
        if !frame.input.left.release {
            return Vec::new();
        }
        let previous = self.repair_press.take();
        let Some((node, at, item)) = picked else {
            return Vec::new();
        };
        if previous != Some((node, item.serial)) || frame.input.left.double {
            return Vec::new();
        }
        let Some(price) = repair_price(data, &core.copy, at, item, repair.percent) else {
            core.line(data, "items.repair.refused", data.fail_colour());
            return Vec::new();
        };
        let serial = item.serial;
        let price = match repair_press(price, core.copy.money) {
            RepairPress::Nothing => return Vec::new(),
            RepairPress::NoMoney => {
                core.line(data, "items.repair.no_money", data.options.repair_no_money_colour);
                return Vec::new();
            }
            RepairPress::Send(price) => price,
        };
        let npc = repair.npc;
        let seq = core.sequence();
        vec![Effect::Request {
            message: ClientMessage::Repair {
                seq,
                npc,
                at: pos(at),
                serial,
                price,
            },
            seq,
            window: id,
            preview: Changes::new(),
            sound: data.repair_sound(),
        }]
    }

    fn repair_tooltip(&self, core: &Core, ui: &mut WindowManager, windows: &Windows, data: &Data<'_>) {
        let Some(tip) = windows.id("repair_tip") else {
            return;
        };
        let hovered = self.repair.as_ref().and_then(|repair| {
            let point = core.cursor?;
            if core::window_at(ui, point, |_| true) != windows.id(NAME) {
                return None;
            }
            let cell = cell_at(ui, &self.cells(ui, windows, data, core), point)?;
            let Source::Place(at) = cell.source else {
                return None;
            };
            let area = core
                .copy
                .areas(data)
                .into_iter()
                .find(|area| area.id == at.0 && area.repair)?;
            if !matches!(area.kind, AreaKind::Worn | AreaKind::Bag) {
                return None;
            }
            let item = core.copy.slots.get(&at)?;
            let view = data.item(item.item)?;
            let max = view.get("durability_max")?.as_u32()?;
            Some((
                point,
                item.durability,
                max,
                repair_price(data, &core.copy, at, item, repair.percent),
            ))
        });
        let Some((point, durability, max, price)) = hovered else {
            ui.hide(tip);
            return;
        };
        for (role, text, args) in [
            ("string_title", "items.repair.title", None),
            (
                "string_dur_max",
                "items.repair.max",
                Some(("durability_max", Format::UInt(max.into()))),
            ),
            (
                "string_dur_current",
                "items.repair.current",
                Some(("durability", Format::UInt(durability.into()))),
            ),
            (
                "string_repairgold",
                if price.is_some() {
                    "items.repair.price"
                } else {
                    "items.repair.cannot"
                },
                price.map(|price| ("repair_price", Format::Int(price))),
            ),
        ] {
            windows.set_text(
                ui,
                "repair_tip",
                role,
                data.text(text, args.as_slice()).unwrap_or_default(),
            );
        }
        ui.set_passive(tip);
        ui.show(tip, true);
        if let Some(window) = ui.window(tip) {
            let [l, t, r, b] = window.rect();
            let [w, h] = ui.viewport();
            let x = (point.x as i32)
                .saturating_add(16)
                .min((w as i32).saturating_sub(r - l))
                .max(0);
            let y = (point.y as i32)
                .saturating_add(16)
                .min((h as i32).saturating_sub(b - t))
                .max(0);
            ui.move_to(tip, [x, y]);
        }
    }
}

enum Confirmed {
    Equip(Place),
    Destroy,
    Drop(u32),
}

/// IWN-021A (Q-2538): the areas whose items a search marks, the bag and the extra areas; never the worn area.
fn search_areas(core: &Core, data: &Data<'_>) -> Vec<u8> {
    core.copy
        .areas(data)
        .into_iter()
        .filter(|area| matches!(area.kind, AreaKind::Bag | AreaKind::Extra))
        .map(|area| area.id)
        .collect()
}

fn close_repair(npc: EntityId) -> ClientMessage {
    ClientMessage::NpcWindowClose {
        npc,
        window: NpcWindow::Repair,
        code: None,
        detail: None,
    }
}

fn request(core: &mut Core, window: WindowId, make: impl FnOnce(u16) -> ClientMessage) -> Vec<Effect> {
    let seq = core.sequence();
    vec![Effect::Request {
        message: make(seq),
        window,
        seq,
        preview: Changes::new(),
        sound: None,
    }]
}

/// IWN-026 (Q-2085): `img_Destroy_middle` and the destroy panel's span: the middle image's left and right, from
/// `img_Destroy_top`'s top to `img_Destroy_bottom`'s bottom, as placed.
fn destroy_span(ui: &WindowManager, windows: &Windows, tree: &cs_ui::tree::UiTree) -> Option<(NodeId, Rect)> {
    let placed = |role| {
        let node = windows.control(ui, NAME, role)?;
        Some((node, tree.node(node)?.rect))
    };
    let (middle, [left, _, right, _]) = placed("img_Destroy_middle")?;
    let (_, [_, top, _, _]) = placed("img_Destroy_top")?;
    let (_, [_, _, _, bottom]) = placed("img_Destroy_bottom")?;
    (top < bottom).then_some((middle, [left, top, right, bottom]))
}

fn set_hidden(ui: &mut WindowManager, windows: &Windows, role: &str, hidden: bool) {
    if let Some(node) = windows.control(ui, NAME, role)
        && let Some(window) = windows.id(NAME).and_then(|id| ui.window_mut(id))
    {
        window.tree.set_hidden(node, hidden);
    }
}

/// Sets one button of a radio group: the program owns its state even when the layout authors a toggle. A
/// button let go keeps no pressed look from a mouse pass made while it was still selected; a held press
/// still draws it down (UIS-030, #219: the look follows the state).
fn radio(tree: &mut cs_ui::tree::UiTree, node: NodeId, selected: bool) {
    if let Some(node) = tree.node_mut(node)
        && let NodeKind::Button { mode, .. } = &mut node.kind
    {
        *mode = ButtonMode::Push;
        node.set_checked(selected);
    }
}

fn root_drag(ui: &WindowManager, id: WindowId) -> Option<Rect> {
    let tree = &ui.window(id)?.tree;
    tree.node(tree.root()?)?.drag
}

pub(crate) fn cell_at(ui: &WindowManager, cells: &[Cell], point: CursorPosition) -> Option<Cell> {
    cells
        .iter()
        .rev()
        .find(|cell| {
            ui.window(cell.window).is_some_and(|window| {
                window.tree.is_visible(cell.node)
                    && window
                        .tree
                        .node(cell.node)
                        .is_some_and(|node| node.icon_hit_test(point))
            })
        })
        .cloned()
}

fn descendant(tree: &cs_ui::tree::UiTree, mut node: NodeId, parent: NodeId) -> bool {
    while let Some(next) = tree.node(node).and_then(|node| node.parent()) {
        if next == parent {
            return true;
        }
        node = next;
    }
    false
}

fn named_visible(ui: &WindowManager, name: &str) -> bool {
    ui.named_window(name)
        .and_then(|id| ui.window(id))
        .is_some_and(|window| window.visible())
}

pub fn player_drop(data: &Data<'_>) -> bool {
    // TODO(engine #9, ISV-150): replace with the typed item-server option.
    data.profile.bool("ground.player_drop").unwrap_or(false)
}

/// What a press on a repairable item does with its quoted price (IWN-064).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RepairPress {
    /// A price of 0 or below (Q-2025: a durability at or above the maximum): nothing is printed or sent.
    Nothing,
    /// More than the carried money: `items.repair.no_money`.
    NoMoney,
    /// `Repair` with this price.
    Send(u64),
}

fn repair_press(price: i64, money: u64) -> RepairPress {
    match u64::try_from(price) {
        Ok(0) | Err(_) => RepairPress::Nothing,
        Ok(price) if price > money => RepairPress::NoMoney,
        Ok(price) => RepairPress::Send(price),
    }
}

fn repair_price(data: &Data<'_>, copy: &core::Copy, at: Place, item: &ItemInst, percent: u16) -> Option<i64> {
    let area = copy.areas(data).into_iter().find(|area| area.id == at.0)?;
    let context = data.context(item, NAME);
    // ISV-150 defaults until the item-server profile keys ship.
    let cannot = data.profile.str("repair.cannot_when").unwrap_or("false");
    if !area.repair || context.flagged("no_repair") || data.matches(cannot, &context) {
        return None;
    }
    // ISV-140's shared `repair_price`, as the server reckons the repair (IWN-057, IWN-064).
    super::prices::Prices { data, copy }.repair(item, percent)
}

/// IWN-021 (Q-2607): the names of the areas the bag buttons choose between: each as its button writes it, and the
/// key and decimal ID of the area it resolves to, so a cell row naming the area either way is of the shared grid.
fn grid_areas(core: &Core, data: &Data<'_>) -> BTreeSet<String> {
    let areas = core.copy.areas(data);
    data.rows
        .bag_buttons
        .iter()
        .flat_map(|button| {
            let resolved = areas.iter().find(|area| area.matches_reference(&button.area));
            std::iter::once(button.area.clone()).chain(
                resolved
                    .into_iter()
                    .flat_map(|area| [area.key.to_owned(), area.id.to_string()]),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests;
