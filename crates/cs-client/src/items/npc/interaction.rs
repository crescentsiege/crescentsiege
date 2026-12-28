//! Route NPC item windows through the same hand and count dialog as inventory.

use cs_profile::engine::items_ui::CellRole;
use cs_ui::{
    UiFrame,
    input::{ButtonState, CursorPosition, KeyboardEvent, LogicalKey, NamedKey},
    placement::contains,
    windows::WindowManager,
};

use crate::session::messages::{EntityId, NpcWindow, ServerMessage};

use super::{SHOP, controls};
use crate::items::{
    Windows,
    core::{self, Cell, Core, Data, Gesture, Hand, Source},
    inventory::{self, Effect, Inventory, cell_at},
    loot,
    moves::AreaKind,
    storage,
};

#[derive(Debug, Default)]
pub(crate) struct NpcWindows {
    pub npc: super::Npc,
    pub storage: storage::Storage,
    pub loot: loot::Loot,
    page_wheel: Option<(cs_ui::windows::WindowId, f32)>,
}

pub(crate) struct Input<'a> {
    pub inventory: &'a Inventory,
    pub frame: &'a UiFrame,
    pub now: f64,
}

impl NpcWindows {
    pub(crate) fn observe_npc_items(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        message: &ServerMessage,
        (own, own_name, loot_colour): (Option<EntityId>, Option<&str>, Option<u32>),
    ) -> Vec<Effect> {
        let mut effects = Vec::new();
        match message {
            ServerMessage::ZoneChange { .. } => {
                self.loot.close(core, ui, windows);
                self.npc.close_menu(core, ui, windows, false);
                effects.extend(self.npc.shop.close(core, ui, windows, false));
                self.storage.close(core, ui, windows, false);
            }
            ServerMessage::Death { id, .. } if own == Some(*id) => {
                self.loot.close(core, ui, windows);
            }
            ServerMessage::NpcMenu {
                npc,
                menu,
                mall_shown,
            } => {
                self.npc
                    .open_menu(core, ui, windows, data, (*npc, *menu), mall_shown.unwrap_or(true));
            }
            ServerMessage::NpcWindowClose {
                window: NpcWindow::Menu,
                ..
            } => {
                effects.extend(self.npc.server_close_menu(core, ui, windows, data, message));
            }
            ServerMessage::NpcWindowClose {
                window: NpcWindow::Repair,
                code,
                detail,
                ..
            } => {
                controls::notice(
                    core,
                    controls::refusal_text(data, NpcWindow::Repair, *code, detail.as_ref()),
                    data.fail_colour(),
                );
            }
            _ => {}
        }
        effects.extend(self.npc.shop.observe(core, ui, windows, data, message));
        if matches!(message, ServerMessage::StorageOpen { .. }) {
            // IWN-070A (Q-2499): the search reads names as the tooltip shows them, `{selfname}` included.
            own_name
                .unwrap_or_default()
                .clone_into(&mut self.storage.own_name);
        }
        self.storage.observe(core, ui, windows, data, message);
        self.loot
            .observe(core, ui, windows, data, message, (own_name, loot_colour));
        effects
    }

    pub(crate) fn close_for_trade(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
    ) -> Vec<Effect> {
        let mut effects: Vec<_> = self.npc.close_menu(core, ui, windows, true).into_iter().collect();
        effects.extend(self.npc.shop.close(core, ui, windows, true));
        effects.extend(self.storage.close(core, ui, windows, true));
        effects
    }

    pub(crate) fn close_hidden(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
    ) -> Vec<Effect> {
        let mut effects = self.npc.shop.reconcile(core, ui, windows);
        if self
            .npc
            .menu_window(windows)
            .is_some_and(|id| !controls::showing(ui, id))
        {
            effects.extend(self.npc.close_menu(core, ui, windows, true));
        }
        effects.extend(self.storage.reconcile(core, ui, windows));
        effects
    }

    pub(crate) fn reconcile_npc_items(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        now: f64,
    ) -> Vec<Effect> {
        let mut effects = self.close_hidden(core, ui, windows);
        self.storage.tick(core, now);
        effects.extend(self.loot.reconcile(core, ui, windows, data, now));
        effects
    }

    pub(crate) fn refresh_npc_items(
        &self,
        core: &Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
    ) {
        self.npc.shop.refresh(core, ui, windows, data);
        self.storage.refresh(core, ui, windows, data);
        self.loot.refresh(core, ui, windows, data);
    }

    pub(crate) fn npc_cells(
        &self,
        core: &Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        name: &str,
    ) -> Vec<Cell> {
        match name {
            SHOP => self.npc.shop.cells(ui, windows, data, core),
            storage::NAME => self.storage.cells(ui, windows, data, core),
            loot::NAME => self.loot.cells(ui, windows),
            _ => Vec::new(),
        }
    }

    pub(crate) fn npc_item_input(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        Input {
            inventory,
            frame,
            now,
        }: Input<'_>,
    ) -> Option<Vec<Effect>> {
        let shop = windows.id(SHOP);
        let storage = windows.id(storage::NAME);
        if let Some(count) = &core.count {
            return if Some(count.owner) == shop {
                Some(self.npc.shop.count_answer(core, ui, windows, data, frame))
            } else if Some(count.owner) == storage {
                Some(
                    self.storage
                        .count_answer(core, ui, windows, data, frame)
                        .into_iter()
                        .collect(),
                )
            } else {
                None
            };
        }
        if !inventory.draws_hand() {
            return None;
        }
        let mut effects = self
            .npc
            .menu_input(core, ui, windows, frame)
            .into_iter()
            .collect::<Vec<_>>();
        effects.extend(self.npc.shop.buttons(core, ui, windows, data, frame));
        effects.extend(self.storage.buttons(core, ui, windows, data, frame));
        if !effects.is_empty() || core.count.is_some() {
            return Some(effects);
        }
        let top = frame
            .input
            .cursor
            .and_then(|point| core::window_at(ui, point, |_| true));
        let across = |id| Some(id) == shop || Some(id) == storage;
        let source = core.hand.as_ref().map(|hand| hand.cell.window);
        if source.is_none() {
            effects.extend(self.loot.input(core, ui, windows, data, frame, now));
        }
        let dropping = frame.input.left.release && source.is_some();
        let icon = frame.input.cursor.and_then(|point| {
            core::window_at(ui, point, |name| {
                windows
                    .bindings(name)
                    .is_some_and(|bindings| !bindings.cells.is_empty())
            })
        });
        let handles_drop = dropping && (source.is_some_and(across) || icon.is_some_and(across));
        if !handles_drop && !top.is_some_and(across) {
            let loot_pointer = top.is_some_and(|id| Some(id) == windows.id(loot::NAME));
            return (loot_pointer || !effects.is_empty()).then_some(effects);
        }
        let id = if dropping { icon } else { top };
        let cell = frame.input.cursor.and_then(|point| {
            let name = ui.window(id?)?.name();
            let cells = if name == inventory::NAME {
                inventory.cells(ui, windows, data, core)
            } else if dropping && name == SHOP {
                self.npc.shop.drop_cells(ui, windows, data, core)
            } else {
                self.npc_cells(core, ui, windows, data, name)
            };
            cell_at(ui, &cells, point).or_else(|| {
                (dropping && name == SHOP)
                    .then(|| grid_cell(ui, &cells, point))
                    .flatten()
            })
        });
        let gesture = core.gesture(ui, data, windows.hand_cells(ui), &frame.input, cell.clone(), true);
        match gesture {
            Gesture::Drop(hand) if let Some(cell) = cell.filter(|cell| !core.locked(cell.window)) => {
                effects.extend(self.npc_drop(core, ui, windows, data, hand, cell));
            }
            // IWN-063A (Q-2413): a basket item dragged out of the basket, onto no cell, leaves it.
            Gesture::Drop(Hand {
                cell:
                    Cell {
                        source: Source::Basket(index),
                        ..
                    },
                ..
            }) => self.npc.shop.take_out(core, index),
            Gesture::Right(cell, item) => {
                let hand = Hand {
                    cell,
                    item,
                    size: [0, 0],
                };
                let profile = data.profile;
                if Some(hand.cell.window) == shop {
                    match hand.cell.source {
                        // IWN-063A (Q-2413): a right press on a basket cell takes its item out.
                        Source::Basket(index) => self.npc.shop.take_out(core, index),
                        Source::Shop(..) if profile.bool("iwn.shop.right_click_buy").unwrap_or(true) => {
                            effects.extend(self.npc.shop.buy(core, ui, windows, data, hand, None));
                        }
                        Source::Place(_) if profile.bool("iwn.shop.right_click_sell").unwrap_or(false) => {
                            effects.extend(self.npc.shop.sell(core, ui, windows, data, hand, true));
                        }
                        _ => {}
                    }
                } else if Some(hand.cell.window) == storage
                    && profile.bool("iwn.storage.right_click_move").unwrap_or(false)
                {
                    effects.extend(self.storage.right_click(core, ui, windows, data, hand));
                }
            }
            _ => {}
        }
        Some(effects)
    }

    fn npc_drop(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        hand: Hand,
        cell: Cell,
    ) -> Vec<Effect> {
        if core.locked(hand.cell.window) {
            return Vec::new();
        }
        let areas = core.copy.areas(data);
        let bag = |id| {
            areas
                .iter()
                .any(|area| area.id == id && area.kind == AreaKind::Bag)
        };
        match (hand.cell.source, cell.source) {
            // IWN-063A (Q-2413): dropped back on the basket it stays; dropped anywhere else it leaves the basket.
            (Source::Basket(_), Source::Basket(_)) => Vec::new(),
            (Source::Basket(index), _) => {
                self.npc.shop.take_out(core, index);
                Vec::new()
            }
            (Source::Shop(..), Source::Basket(_)) => self.npc.shop.buy(core, ui, windows, data, hand, None),
            (Source::Place(_), Source::Basket(_)) => self.npc.shop.sell(core, ui, windows, data, hand, false),
            (Source::Place(from), Source::Place(to)) if bag(from.0) && bag(to.0) => {
                Inventory::send_move(core, ui, data, hand.cell.window, from, to)
            }
            (Source::Shop(..), Source::Place(to)) if cell.role == CellRole::Inv => {
                self.npc
                    .shop
                    .buy(core, ui, windows, data, hand, Some((to, cell.window)))
            }
            (Source::Place(_), Source::Shop(..)) => self.npc.shop.sell(core, ui, windows, data, hand, false),
            (Source::Place(_), Source::Place(_))
                if [cell.window, hand.cell.window]
                    .iter()
                    .any(|&id| Some(id) == windows.id(storage::NAME)) =>
            {
                self.storage
                    .drop(core, ui, windows, data, hand, cell)
                    .into_iter()
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    fn page_window(ui: &WindowManager, windows: &Windows) -> Option<(cs_ui::windows::WindowId, bool)> {
        let id = ui.focused_target()?;
        if windows.id(SHOP) == Some(id) {
            Some((id, true))
        } else {
            (windows.id(storage::NAME) == Some(id)).then_some((id, false))
        }
    }

    fn page_by(&mut self, core: &mut Core, id: cs_ui::windows::WindowId, shop: bool, delta: i16) {
        if core.locked(id) || core.count.is_some() {
            return;
        }
        if shop {
            self.npc.shop.step_page(core, id, delta);
        } else {
            self.storage.step_page(core, id, delta);
        }
    }

    pub(crate) fn page_wheel(
        &mut self,
        core: &mut Core,
        ui: &WindowManager,
        windows: &Windows,
        frame: &mut UiFrame,
        enabled: bool,
    ) {
        let Some((id, shop)) = Self::page_window(ui, windows).filter(|_| enabled) else {
            self.page_wheel = None;
            return;
        };
        let wheel = frame.input.wheel[1];
        if wheel.is_finite() && wheel != 0.0 {
            let prior = self
                .page_wheel
                .filter(|&(owner, _)| owner == id)
                .map_or(0.0, |(_, rest)| rest);
            let notches = prior + wheel;
            self.page_wheel = Some((id, notches.fract()));
            self.page_by(core, id, shop, (-notches.trunc()) as i16);
            frame.camera_wheel[1] = 0.0;
            frame.input.wheel[1] = 0.0;
        }
    }

    pub(crate) fn npc_item_key(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        key: &KeyboardEvent,
        effects: &mut Vec<Effect>,
        profile: &cs_profile::Profile,
    ) -> bool {
        if let KeyboardEvent::Key(key) = key
            && key.state == ButtonState::Pressed
            && let cs_platform::input::PhysicalKey::Code(code) = key.physical
            && let Some((id, shop)) = Self::page_window(ui, windows)
        {
            let delta = [("iwn.page_keys.prev", -1), ("iwn.page_keys.next", 1)]
                .into_iter()
                .find_map(|(binding, delta)| {
                    let cs_profile::ProfileValue::List(names) = profile.get(binding)? else {
                        return None;
                    };
                    names
                        .iter()
                        .any(|name| {
                            let cs_profile::ProfileValue::Str(name) = name else {
                                return false;
                            };
                            cs_platform::input::KeyCode::from_name(name) == Some(code)
                        })
                        .then_some(delta)
                });
            if let Some(delta) = delta {
                self.page_by(core, id, shop, delta);
                return true;
            }
        }
        if !matches!(key, KeyboardEvent::Key(key) if key.state == ButtonState::Pressed
            && key.logical == LogicalKey::Named(NamedKey::Escape))
        {
            return false;
        }
        let is_npc_item_window = |id| Some(id) == windows.id(SHOP) || Some(id) == windows.id(storage::NAME);
        if core
            .count
            .as_ref()
            .is_some_and(|count| is_npc_item_window(count.owner))
        {
            core.close_count(ui, true);
            return true;
        }
        if core
            .hand
            .as_ref()
            .is_some_and(|hand| is_npc_item_window(hand.cell.window))
        {
            core.return_hand();
            return true;
        }
        if core.count.is_some() || core.hand.is_some() {
            return false;
        }
        let Some(id) = ui.focused_target() else {
            return false;
        };
        if Some(id) == self.npc.menu_window(windows) {
            effects.extend(self.npc.close_menu(core, ui, windows, true));
        } else if Some(id) == windows.id(SHOP) {
            if !core.locked(id) {
                effects.extend(self.npc.shop.close(core, ui, windows, true));
            }
        } else if Some(id) == windows.id(storage::NAME) {
            if !core.locked(id) {
                effects.extend(self.storage.close(core, ui, windows, true));
            }
        } else if Some(id) == windows.id(loot::NAME) {
            if !core.locked(id) {
                self.loot.close(core, ui, windows);
            }
        } else {
            return false;
        }
        true
    }
}

/// IWN-063 (Q-1844): a drop on the shop window that misses every cell still lands on one of its grids when it falls
/// in the rectangle from that grid's first visible cell's top-left corner to its last one's bottom-right (by slot
/// index), edges and the gaps between cells included. The merchant grid (role `shop`) is tried first, then the bag panel (role
/// `inv`); the drop goes to the grid's cell whose centre is nearest.
fn grid_cell(ui: &WindowManager, cells: &[Cell], point: CursorPosition) -> Option<Cell> {
    let window = ui.window(cells.first()?.window)?;
    let rect = |cell: &Cell| {
        window
            .tree
            .is_visible(cell.node)
            .then(|| window.tree.node(cell.node))
            .flatten()
            .map(|node| node.hit.unwrap_or(node.rect))
    };
    [CellRole::Shop, CellRole::Inv].into_iter().find_map(|role| {
        let grid: Vec<_> = cells
            .iter()
            .filter(|cell| cell.role == role)
            .filter_map(|cell| Some((cell, rect(cell)?)))
            .collect();
        // The first and last cells are those with the lowest and highest slot index, whatever order the layout
        // lists them in; cells without one keep the layout's order.
        let index = |cell: &Cell| match cell.source {
            Source::Shop(_, index) => Some((0, u16::from(index))),
            Source::Place((area, index)) => Some((area, index)),
            _ => None,
        };
        let (first, last) = if grid.iter().all(|(cell, _)| index(cell).is_some()) {
            (
                grid.iter().min_by_key(|(cell, _)| index(cell))?,
                grid.iter().max_by_key(|(cell, _)| index(cell))?,
            )
        } else {
            (grid.first()?, grid.last()?)
        };
        let &(_, [left, top, ..]) = first;
        let &(_, [.., right, bottom]) = last;
        if !contains([left, top, right, bottom], point) {
            return None;
        }
        let distance = |[l, t, r, b]: [i32; 4]| {
            let dx = f64::from(l + r) / 2.0 - point.x;
            let dy = f64::from(t + b) / 2.0 - point.y;
            dx * dx + dy * dy
        };
        grid.iter()
            .min_by(|(_, a), (_, b)| distance(*a).total_cmp(&distance(*b)))
            .map(|(cell, _)| (*cell).clone())
    })
}
