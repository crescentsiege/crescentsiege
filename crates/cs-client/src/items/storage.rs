//! NPC storage paging and transfers.

use cs_profile::engine::items_ui::CellRole;
use cs_ui::{
    UiFrame,
    windows::{WindowId, WindowManager},
};

use crate::session::messages::{ClientMessage, EntityId, ItemCode, MoneyPlace, NpcWindow, ServerMessage};

use super::{
    Windows,
    core::{Cell, Core, CountPrompt, Data, Hand, Place, Source, pos},
    inventory::Effect,
    moves::{self, AreaKind, Refusal},
    npc::controls,
};

pub(super) const NAME: &str = "storage";

#[derive(Debug, Default)]
pub struct Storage {
    session: Option<(EntityId, u8)>,
    page: u8,
    pending: Option<Transfer>,
}

#[derive(Debug, Clone, Copy)]
enum Transfer {
    Item { from: Place, to: Place, serial: u64 },
    Money { deposit: bool },
}

impl Storage {
    pub(super) fn observe(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        message: &ServerMessage,
    ) {
        match message {
            ServerMessage::StorageOpen { npc, area, pages, .. } => {
                let Some(id) = windows.id(NAME) else { return };
                let same = self.session == Some((*npc, *area)) && controls::showing(ui, id);
                self.session = Some((*npc, *area));
                if same {
                    self.page = self.page.min(pages.saturating_sub(1));
                } else {
                    self.page = 0;
                    self.pending = None;
                    core.cancel_window(ui, id);
                    if core.count.as_ref().is_some_and(|count| count.owner == id) {
                        core.close_count(ui, true);
                    }
                    ui.show(id, false);
                }
            }
            ServerMessage::NpcWindowClose {
                npc,
                window: NpcWindow::Storage,
                code,
                detail,
            } => {
                controls::notice(
                    core,
                    controls::refusal_text(data, NpcWindow::Storage, *code, detail.as_ref()),
                    data.fail_colour(),
                );
                if self.session.is_some_and(|(open, _)| open == *npc) {
                    self.close(core, ui, windows, false);
                }
            }
            _ => {}
        }
    }

    pub(super) fn close(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        send: bool,
    ) -> Option<Effect> {
        let (npc, _) = self.session.take()?;
        let related = self.pending.take().is_some();
        core.clear_storage();
        if let Some(id) = windows.id(NAME) {
            controls::close(core, ui, id, related);
        }
        send.then(|| controls::close_message(npc, NpcWindow::Storage))
    }

    pub(super) fn reconcile(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
    ) -> Option<Effect> {
        let id = windows.id(NAME);
        if self.session.is_some() && id.is_none_or(|id| !controls::showing(ui, id)) {
            return self.close(core, ui, windows, true);
        }
        if self.pending.is_some()
            && (core.count.is_none()
                || (matches!(self.pending, Some(Transfer::Item { .. })) && core.hand.is_none()))
        {
            self.pending = None;
            if core.count.as_ref().is_some_and(|count| Some(count.owner) == id) {
                core.close_count(ui, true);
            }
        }
        None
    }

    pub(super) fn cells(
        &self,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        core: &Core,
    ) -> Vec<Cell> {
        let Some(storage) = core.copy.storage.as_ref().filter(|_| self.session.is_some()) else {
            return Vec::new();
        };
        let per_page = storage.size / u16::from(storage.pages.max(1));
        controls::cells(ui, windows, data, core, NAME, |cell| {
            (cell.role == CellRole::Storage && cell.index < per_page)
                .then(|| Source::Place((storage.area, u16::from(self.page) * per_page + cell.index)))
        })
    }

    pub(super) fn refresh(&self, core: &Core, ui: &mut WindowManager, windows: &Windows, data: &Data<'_>) {
        let Some(storage) = core.copy.storage.as_ref().filter(|_| self.session.is_some()) else {
            return;
        };
        controls::page(windows, ui, data, NAME, self.page, storage.pages);
        let carried = data.carried_money(&core.copy);
        windows.set_text(ui, NAME, "string_item_name", carried);
        windows.set_text(ui, NAME, "string_wareitem_name", data.money(storage.money));
        windows.set_text(ui, NAME, "text_weight", data.carried_weight(&core.copy));
        for cell in self.cells(ui, windows, data, core) {
            core.refresh_cell(ui, data, &cell);
        }
    }

    pub(super) fn buttons(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        frame: &UiFrame,
    ) -> Option<Effect> {
        let id = windows.id(NAME).filter(|id| !core.locked(*id))?;
        let money = core.copy.storage.as_ref()?.money;
        let clicked = |name| controls::clicked(frame, windows.control(ui, NAME, name));
        if clicked("btn_close") {
            return self.close(core, ui, windows, true);
        }
        self.step_page(core, id, controls::page_button(windows, ui, frame, NAME));
        let (deposit, balance) = if clicked("btn_gold") {
            (true, core.copy.money)
        } else if clicked("btn_gold_warehouse") {
            (false, money)
        } else {
            return None;
        };
        if controls::ready(core, data)
            && core.open_count(
                ui,
                windows,
                data,
                CountPrompt {
                    owner: id,
                    money: true,
                    start: None,
                    available: balance,
                    above: None,
                    icon: None,
                },
            )
        {
            self.pending = Some(Transfer::Money { deposit });
        }
        None
    }

    pub(super) fn step_page(&mut self, core: &mut Core, id: WindowId, delta: i16) {
        if let Some(storage) = &core.copy.storage {
            controls::step(&mut self.page, storage.pages, delta, core, id);
        }
    }

    pub(super) fn right_click(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        hand: Hand,
    ) -> Option<Effect> {
        let (_, storage) = self.session?;
        let Source::Place(from) = hand.cell.source else {
            return None;
        };
        let window = ui.window(hand.cell.window)?;
        let cell = self
            .cells(ui, windows, data, core)
            .into_iter()
            .filter(|cell| window.tree.is_visible(cell.node))
            .filter_map(|cell| {
                let Source::Place(at) = cell.source else {
                    return None;
                };
                ((at.0 == storage) != (from.0 == storage)).then_some((
                    core.copy.slots.contains_key(&at),
                    at,
                    cell,
                ))
            })
            .min_by_key(|(occupied, at, _)| (*occupied, *at))?
            .2;
        self.drop(core, ui, windows, data, hand, cell)
    }

    pub(super) fn drop(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        hand: Hand,
        cell: Cell,
    ) -> Option<Effect> {
        let id = windows.id(NAME).filter(|id| !core.locked(*id))?;
        let (_, storage) = self.session?;
        let (Source::Place(from), Source::Place(to)) = (hand.cell.source, cell.source) else {
            return None;
        };
        let areas = core.copy.areas(data);
        let is_bag = |id| {
            areas
                .iter()
                .any(|area| area.id == id && area.kind == AreaKind::Bag)
        };
        let to = match (from.0 == storage, to.0 == storage) {
            (true, true) => {
                if !data.profile.bool("iwn.storage.swap").unwrap_or(true) && core.copy.slots.contains_key(&to)
                {
                    return None;
                }
                to
            }
            (true, false) if is_bag(to.0) => {
                controls::target(core, data, to.0, Some(to.1), &hand.item, true)?
            }
            (false, true) if is_bag(from.0) => {
                controls::target(core, data, to.0, Some(to.1), &hand.item, true)?
            }
            _ => return None,
        };
        if from == to || !controls::ready(core, data) {
            return None;
        }
        if to.0 == storage && data.context(&hand.item, NAME).flagged("no_store") {
            core.fail(data, ItemCode::NotAllowed);
            return None;
        }
        let transfer = Transfer::Item {
            from,
            to,
            serial: hand.item.serial,
        };
        if hand.item.count > 1 && moves::stack_max(data, &hand.item) > 1 {
            let amount = u64::from(hand.item.count);
            if core.open_count(
                ui,
                windows,
                data,
                CountPrompt {
                    owner: id,
                    money: false,
                    start: Some(amount),
                    available: amount,
                    above: None,
                    icon: Some(hand.item.clone()),
                },
            ) {
                self.pending = Some(transfer);
                core.hand = Some(hand);
            }
            None
        } else {
            self.submit(core, ui, windows, data, transfer, hand.item.count.into())
        }
    }

    pub(super) fn count_answer(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        frame: &UiFrame,
    ) -> Option<Effect> {
        let value = u64::try_from(core.count_submission(ui, windows, &frame.events)?).ok()?;
        let transfer = self.pending?;
        if value > core.count.as_ref()?.available
            || matches!(transfer, Transfer::Item { .. }) && core.hand.is_none()
        {
            return None;
        }
        let effect = self.submit(core, ui, windows, data, transfer, value)?;
        self.pending = None;
        core.return_hand();
        core.close_count(ui, false);
        Some(effect)
    }

    fn submit(
        &self,
        core: &mut Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        transfer: Transfer,
        value: u64,
    ) -> Option<Effect> {
        let id = windows
            .id(NAME)
            .filter(|id| !core.locked(*id) && controls::showing(ui, *id))?;
        let inventory = windows.id("inventory");
        if inventory.is_some_and(|id| core.locked(id)) || !controls::ready(core, data) {
            return None;
        }
        match transfer {
            Transfer::Item { from, to, serial } => {
                let count = u32::try_from(value).ok()?;
                let item = core.copy.slots.get(&from).filter(|item| item.serial == serial)?;
                let sound = data.item_sound(ui, id, item);
                match moves::plan_move_count(data, &core.copy, from, to, Some(count)) {
                    Ok(Some(plan)) => Some(controls::request(core, id, inventory, sound, |seq| {
                        ClientMessage::ItemMove {
                            seq,
                            from: pos(from),
                            to: pos(plan.to),
                            serial,
                            count,
                        }
                    })),
                    Ok(None) => None,
                    Err(Refusal::Code(code)) => {
                        core.fail(data, code);
                        None
                    }
                    Err(Refusal::Equip { text, colour }) => {
                        core.line(data, &text, colour);
                        None
                    }
                    Err(Refusal::Silent) => None,
                }
            }
            Transfer::Money { deposit } => {
                let storage = core.copy.storage.as_ref()?.money;
                let (from, to, balance, destination) = if deposit {
                    (MoneyPlace::Carried, MoneyPlace::Storage, core.copy.money, storage)
                } else {
                    (MoneyPlace::Storage, MoneyPlace::Carried, storage, core.copy.money)
                };
                if value > balance {
                    core.fail(data, ItemCode::NotEnoughMoney);
                    return None;
                }
                if value > controls::money_max(data).saturating_sub(destination) {
                    core.fail(data, ItemCode::MoneyLimit);
                    return None;
                }
                Some(controls::request(
                    core,
                    id,
                    inventory,
                    data.money_sound(),
                    |seq| ClientMessage::MoneyMove {
                        seq,
                        from,
                        to,
                        amount: value,
                    },
                ))
            }
        }
    }
}
