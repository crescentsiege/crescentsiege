//! Published shop quotes, sale confirmation and count entry.

use std::collections::BTreeMap;

use cs_formats::strings::format::Value as Format;
use cs_profile::engine::items_ui::CellRole;
use cs_ui::{
    BoxAnswer, UiFrame,
    windows::{WindowId, WindowManager},
};

use crate::session::messages::{
    ClientMessage, EntityId, ItemCode, ItemInst, NpcWindow, ServerMessage, ShopEntry, ShopGrant,
};

use super::{
    super::{
        Windows,
        core::{Cell, Core, CountPrompt, Data, Hand, Place, Source, pos},
        inventory::Effect,
        moves::{self, AreaKind},
        prices::Prices,
    },
    controls,
};

pub(crate) const NAME: &str = "shop";
pub(crate) const SELL_CONFIRM: &str = "items.shop.sell_confirm";

#[derive(Debug, Default)]
pub(crate) struct Shop {
    session: Option<Session>,
    pub(crate) page: u8,
    staged: Option<Stage>,
    order: Option<(u16, Order)>,
}

#[derive(Debug)]
struct Session {
    npc: EntityId,
    shop: u32,
    currency: u8,
    tax_percent: i16,
    pages: u8,
    page_size: u8,
    grant: Option<ShopGrant>,
    entries: BTreeMap<(u8, u8), ShopEntry>,
}

#[derive(Debug, Clone, Copy)]
enum Stage {
    Buy {
        quote: ShopEntry,
        to: Place,
        bag: WindowId,
    },
    Sell {
        at: Place,
        serial: u64,
        from: WindowId,
        confirm: bool,
    },
}

#[derive(Debug)]
struct Order {
    bought: bool,
    item: u32,
    count: u32,
    total: u64,
}

impl Session {
    fn balance(&self, core: &Core, data: &Data<'_>) -> u64 {
        if self.currency == 0 {
            core.copy.money
        } else {
            controls::currency_stat(data, self.currency)
                .and_then(|stat| data.player.stats.get(&stat))
                .and_then(|&value| u64::try_from(value).ok())
                .unwrap_or(0)
        }
    }

    fn allows_merge(&self, data: &Data<'_>, item: u32) -> bool {
        !self.grant.is_some_and(|grant| grant.lifetime != 0)
            && !data
                .item(item)
                .and_then(|view| view.get("lifetime"))
                .and_then(|value| value.as_u32())
                .is_some_and(|minutes| minutes != 0)
    }

    fn instance(&self, data: &Data<'_>, entry: &ShopEntry) -> ItemInst {
        ItemInst {
            serial: 0,
            item: entry.item,
            count: 1,
            durability: data
                .item(entry.item)
                .and_then(|view| view.get("durability_max"))
                .and_then(|value| value.as_u32())
                .unwrap_or(0),
            state: self.grant.map_or(0, |grant| grant.state),
            expires: None,
            props: Vec::new(),
        }
    }
}

impl Shop {
    pub fn unit_quote(&self, page: u8, place: u8) -> Option<(u32, u8, i16, ShopEntry)> {
        let session = self.session.as_ref()?;
        let quote = *session.entries.get(&(page, place))?;
        Some((session.shop, session.currency, session.tax_percent, quote))
    }

    pub fn observe(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        message: &ServerMessage,
    ) -> Vec<Effect> {
        match message {
            ServerMessage::ShopOpen {
                npc,
                shop,
                currency,
                tax_percent,
                entries,
                grant,
                pages,
                page_size,
                ..
            } => {
                let Some(id) = windows.id(NAME) else {
                    return Vec::new();
                };
                let same = self
                    .session
                    .as_ref()
                    .is_some_and(|old| old.npc == *npc && old.shop == *shop)
                    && controls::showing(ui, id);
                let mut effects = Vec::new();
                if !same {
                    if self.session.is_some() {
                        effects.extend(self.close(core, ui, windows, false));
                    }
                    self.page = 0;
                }
                let session = Session {
                    npc: *npc,
                    shop: *shop,
                    currency: *currency,
                    tax_percent: *tax_percent,
                    pages: *pages,
                    page_size: *page_size,
                    grant: *grant,
                    entries: entries
                        .iter()
                        .filter(|entry| entry.page < *pages && entry.place < *page_size)
                        .map(|entry| ((entry.page, entry.place), *entry))
                        .collect(),
                };
                self.page = self.page.min(pages.saturating_sub(1));
                let icons = session
                    .entries
                    .iter()
                    .map(|(&at, entry)| (at, session.instance(data, entry)))
                    .collect();
                let changed = |page, place| {
                    self.session.as_ref().is_some_and(|old| {
                        old.currency != session.currency
                            || old.grant != session.grant
                            || old.entries.get(&(page, place)) != session.entries.get(&(page, place))
                    })
                };
                if core.hand.as_ref().is_some_and(
                    |hand| matches!(hand.cell.source, Source::Shop(page, place) if changed(page, place)),
                ) {
                    core.return_hand();
                }
                if let Some(Stage::Buy { quote, .. }) = self.staged
                    && changed(quote.page, quote.place)
                {
                    effects.extend(self.cancel(core, ui));
                }
                core.set_shop_icons(icons);
                if let Some(window) = ui.window_mut(id) {
                    show_shop_title(data.profile, &mut window.tree, Some(*shop));
                }
                self.session = Some(session);
                if !same {
                    if let Some(skills) = ui.named_window("skills") {
                        ui.hide(skills);
                    }
                    ui.show(id, false);
                }
                effects
            }
            ServerMessage::NpcWindowClose {
                npc,
                window: NpcWindow::Shop,
                code,
                detail,
            } => {
                controls::notice(
                    core,
                    controls::refusal_text(data, NpcWindow::Shop, *code, detail.as_ref()),
                    data.fail_colour(),
                );
                if self.session.as_ref().is_some_and(|session| session.npc == *npc) {
                    self.close(core, ui, windows, false)
                } else {
                    Vec::new()
                }
            }
            ServerMessage::ItemResult { seq, code, .. } => {
                if self.order.as_ref().is_some_and(|(pending, _)| pending == seq)
                    && let Some((_, order)) = self.order.take()
                    && *code == ItemCode::Ok
                {
                    let name = controls::item_name(data, order.item);
                    let id = if order.bought {
                        "items.shop.bought"
                    } else {
                        "items.shop.sold"
                    };
                    let text = data.text(
                        id,
                        &[
                            ("item", Format::Text(&name)),
                            ("count", Format::UInt(order.count.into())),
                            ("price", Format::UInt(order.total)),
                        ],
                    );
                    if let Some(text) = text {
                        core.notice_from(id, text, data.integer("iwn.shop.notice_colour", u32::MAX));
                    }
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    pub fn close(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        send: bool,
    ) -> Vec<Effect> {
        let Some(session) = self.session.take() else {
            return Vec::new();
        };
        let related = self.staged.is_some();
        let mut effects = self.cancel(core, ui);
        self.order = None;
        core.set_shop_icons(BTreeMap::new());
        if let Some(id) = windows.id(NAME) {
            controls::close(core, ui, id, related);
        }
        if send {
            effects.push(controls::close_message(session.npc, NpcWindow::Shop));
        }
        effects
    }

    fn cancel(&mut self, core: &mut Core, ui: &mut WindowManager) -> Vec<Effect> {
        let Some(stage) = self.staged.take() else {
            return Vec::new();
        };
        core.return_hand();
        if matches!(stage, Stage::Sell { confirm: true, .. }) {
            vec![Effect::DismissBox(SELL_CONFIRM)]
        } else {
            core.close_count(ui, true);
            Vec::new()
        }
    }

    pub fn reconcile(&mut self, core: &mut Core, ui: &mut WindowManager, windows: &Windows) -> Vec<Effect> {
        if self.session.is_some() && windows.id(NAME).is_none_or(|id| !controls::showing(ui, id)) {
            return self.close(core, ui, windows, true);
        }
        if self.order.as_ref().is_some_and(|(seq, _)| !core.pending(*seq)) {
            self.order = None;
        }
        if let Some(stage) = self.staged
            && (core.hand.is_none()
                || (!matches!(stage, Stage::Sell { confirm: true, .. }) && core.count.is_none()))
        {
            return self.cancel(core, ui);
        }
        Vec::new()
    }

    /// The merchant cells that show and quote entries and that buying picks from: those below `page_size`.
    pub fn cells(&self, ui: &WindowManager, windows: &Windows, data: &Data<'_>, core: &Core) -> Vec<Cell> {
        self.grid(ui, windows, data, core, false)
    }

    /// The cells a held icon is dropped on. IWN-063: a bag icon dropped anywhere on the shop grid sells, so every
    /// merchant cell counts, those at or past `page_size` included; they hold no entry and buy nothing.
    pub fn drop_cells(
        &self,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        core: &Core,
    ) -> Vec<Cell> {
        self.grid(ui, windows, data, core, true)
    }

    fn grid(
        &self,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        core: &Core,
        all: bool,
    ) -> Vec<Cell> {
        let Some(session) = &self.session else {
            return Vec::new();
        };
        controls::cells(ui, windows, data, core, NAME, |cell| {
            let place = u8::try_from(cell.index).ok()?;
            (cell.role == CellRole::Shop && (all || place < session.page_size))
                .then_some(Source::Shop(self.page, place))
        })
    }

    pub fn refresh(&self, core: &Core, ui: &mut WindowManager, windows: &Windows, data: &Data<'_>) {
        let Some(session) = &self.session else { return };
        controls::page(windows, ui, data, NAME, self.page, session.pages);
        windows.set_text(
            ui,
            NAME,
            "string_item_name",
            if session.currency == 0 {
                data.carried_money(&core.copy)
            } else {
                data.money(session.balance(core, data))
            },
        );
        windows.set_text(ui, NAME, "text_weight", data.carried_weight(&core.copy));
        if let Some(window) = windows.id(NAME).and_then(|id| ui.window_mut(id)) {
            let icons: Vec<_> = window
                .tree
                .root()
                .and_then(|root| window.tree.node(root))
                .into_iter()
                .flat_map(|root| root.children())
                .filter_map(|&id| {
                    let control = &window.tree.node(id)?.control_id;
                    let currency = control
                        .to_ascii_lowercase()
                        .strip_prefix("img_currency_")?
                        .parse::<u8>()
                        .ok()?;
                    Some((id, currency != session.currency))
                })
                .collect();
            for (id, hidden) in icons {
                window.tree.set_hidden(id, hidden);
            }
        }
        for currency in 0..=15 {
            let role = if currency == 0 {
                "btn_gold".into()
            } else {
                format!("img_currency_{currency}")
            };
            if let Some(node) = windows.control(ui, NAME, &role)
                && let Some(window) = windows.id(NAME).and_then(|id| ui.window_mut(id))
            {
                window.tree.set_hidden(node, currency != session.currency);
            }
        }
        for cell in self.cells(ui, windows, data, core) {
            core.refresh_cell(ui, data, &cell);
            // The item tooltip (IWN-050, kinds ShopBuy and ShopSell) shows the shop's quote, so shop cells carry no
            // plain label: one would draw a second tooltip over it.
            if let Some(node) = ui
                .window_mut(cell.window)
                .and_then(|window| window.tree.node_mut(cell.node))
            {
                node.tooltip = None;
                node.tooltip_colour = None;
            }
        }
    }

    pub fn buttons(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        frame: &UiFrame,
    ) -> Vec<Effect> {
        let Some(id) = windows.id(NAME).filter(|id| !core.locked(*id)) else {
            return Vec::new();
        };
        if self.session.is_none() {
            return Vec::new();
        }
        if controls::clicked(frame, windows.control(ui, NAME, "btn_close")) {
            return self.close(core, ui, windows, true);
        }
        self.step_page(core, id, controls::page_button(windows, ui, frame, NAME));
        Vec::new()
    }

    pub fn step_page(&mut self, core: &mut Core, id: WindowId, delta: i16) {
        if let Some(session) = &self.session {
            controls::step(&mut self.page, session.pages, delta, core, id);
        }
    }

    pub fn buy(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        hand: Hand,
        target: Option<(Place, WindowId)>,
    ) -> Vec<Effect> {
        let Some(session) = &self.session else {
            return Vec::new();
        };
        let Source::Shop(page, place) = hand.cell.source else {
            return Vec::new();
        };
        let Some(&quote) = session.entries.get(&(page, place)) else {
            return Vec::new();
        };
        if !controls::ready(core, data) {
            return Vec::new();
        }
        let allow_merge = session.allows_merge(data, hand.item.item);
        let (to, bag) = match target {
            Some(((area, index), bag)) => (
                controls::target(core, data, area, Some(index), &hand.item, allow_merge),
                bag,
            ),
            None => (
                free_buy_place(core, data, &hand.item, allow_merge),
                windows.id("inventory").unwrap_or(hand.cell.window),
            ),
        };
        let Some(to) = to else { return Vec::new() };
        let stage = Stage::Buy { quote, to, bag };
        let max = moves::stack_max(data, &hand.item);
        if max > 1 {
            self.count(core, ui, windows, data, stage, hand);
            Vec::new()
        } else {
            self.submit(core, ui, windows, data, stage, 1)
        }
    }

    pub fn sell(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        hand: Hand,
        right_click: bool,
    ) -> Vec<Effect> {
        let Source::Place(at) = hand.cell.source else {
            return Vec::new();
        };
        let context = data.context(&hand.item, "shop_sell");
        let areas = core.copy.areas(data);
        let Some(area) = areas
            .iter()
            .find(|area| area.id == at.0 && area.kind == AreaKind::Bag)
        else {
            return Vec::new();
        };
        if context.flagged("no_sell") || !area.sell || moves::area_in_use(&areas, &core.copy.slots, at) {
            core.line(data, "items.cannot_sell", data.fail_colour());
            return Vec::new();
        }
        if !controls::ready(core, data) {
            return Vec::new();
        }
        let stackable = moves::stack_max(data, &hand.item) > 1;
        let confirm = if right_click {
            !stackable
        } else {
            data.matches(data.options.shop_sell_confirm, &context)
        };
        let stage = Stage::Sell {
            at,
            serial: hand.item.serial,
            from: hand.cell.window,
            confirm,
        };
        if right_click && stackable {
            self.count(core, ui, windows, data, stage, hand);
            Vec::new()
        } else if confirm {
            let name = controls::item_name(data, hand.item.item);
            let Some(text) = data.text(SELL_CONFIRM, &[("item", Format::Text(&name))]) else {
                return Vec::new();
            };
            self.staged = Some(stage);
            core.hand = Some(hand);
            vec![Effect::YesNo {
                id: SELL_CONFIRM,
                text,
            }]
        } else {
            self.sell_count(core, ui, windows, data, stage, hand)
        }
    }

    pub fn answer(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        answer: BoxAnswer,
    ) -> Vec<Effect> {
        let Some(Stage::Sell {
            at,
            serial,
            from,
            confirm: true,
        }) = self.staged.take()
        else {
            return Vec::new();
        };
        let Some(hand) = core.hand.take().filter(|_| answer == BoxAnswer::Yes) else {
            return Vec::new();
        };
        self.sell_count(
            core,
            ui,
            windows,
            data,
            Stage::Sell {
                at,
                serial,
                from,
                confirm: false,
            },
            hand,
        )
    }

    fn sell_count(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        stage: Stage,
        hand: Hand,
    ) -> Vec<Effect> {
        let count = hand.item.count;
        if count > 1 {
            self.count(core, ui, windows, data, stage, hand);
            Vec::new()
        } else {
            self.submit(core, ui, windows, data, stage, count)
        }
    }

    fn count(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        stage: Stage,
        hand: Hand,
    ) {
        let Some(owner) = windows.id(NAME) else { return };
        let (available, start) = match stage {
            Stage::Buy { .. } => (
                moves::stack_max(data, &hand.item),
                data.integer("iwn.shop.buy_count_start", 1),
            ),
            Stage::Sell { .. } => (hand.item.count, hand.item.count),
        };
        if core.open_count(
            ui,
            windows,
            data,
            CountPrompt {
                owner,
                money: false,
                start: (start != 0).then_some(start.into()),
                available: available.into(),
                above: None,
                icon: Some(hand.item.clone()),
            },
        ) {
            self.staged = Some(stage);
            core.hand = Some(hand);
        }
    }

    pub fn count_answer(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        frame: &UiFrame,
    ) -> Vec<Effect> {
        let Some(value) = core.count_submission(ui, windows, &frame.events) else {
            if core.count.is_none() {
                self.staged = None;
            }
            return Vec::new();
        };
        let Some(stage) = self.staged.filter(|_| core.hand.is_some()) else {
            return Vec::new();
        };
        let Some(dialog) = &core.count else {
            return Vec::new();
        };
        if value > u128::from(dialog.available) {
            if matches!(stage, Stage::Buy { .. }) {
                core.line(data, "items.shop.too_many", data.fail_colour());
            }
            return Vec::new();
        }
        let Ok(count) = u32::try_from(value) else {
            return Vec::new();
        };
        let effects = self.submit(core, ui, windows, data, stage, count);
        if !effects.is_empty() {
            self.staged = None;
            core.return_hand();
            core.close_count(ui, false);
        }
        effects
    }

    fn submit(
        &mut self,
        core: &mut Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        stage: Stage,
        count: u32,
    ) -> Vec<Effect> {
        let Some(id) = windows
            .id(NAME)
            .filter(|id| !core.locked(*id) && controls::showing(ui, *id))
        else {
            return Vec::new();
        };
        let Some(session) = &self.session else {
            return Vec::new();
        };
        let other = match stage {
            Stage::Buy { bag, .. } => bag,
            Stage::Sell { from, .. } => from,
        };
        if core.locked(other) || !controls::ready(core, data) {
            return Vec::new();
        }
        let seq = core.sequence();
        let outcome = match stage {
            Stage::Buy { quote, to, .. } => buy_message(session, core, data, seq, quote, to, count),
            Stage::Sell { at, serial, .. } => sell_message(session, core, data, seq, at, serial, count),
        };
        match outcome {
            Ok((message, order)) => {
                let item = match stage {
                    Stage::Buy { quote, .. } => Some(session.instance(data, &quote)),
                    Stage::Sell { at, .. } => core.copy.slots.get(&at).cloned(),
                };
                let sound = item.as_ref().and_then(|item| data.item_sound(ui, id, item));
                self.order = Some((seq, order));
                vec![Effect::WindowRequest {
                    message,
                    seq,
                    windows: involved(windows, id, other),
                    sound,
                }]
            }
            Err(code) => {
                core.fail(data, code);
                Vec::new()
            }
        }
    }
}

fn involved(windows: &Windows, owner: WindowId, other: WindowId) -> Vec<WindowId> {
    let mut ids = vec![owner];
    ids.extend((other != owner).then_some(other));
    ids.extend(windows.id("inventory").filter(|id| *id != owner && *id != other));
    ids
}

fn free_buy_place(core: &Core, data: &Data<'_>, item: &ItemInst, allow_merge: bool) -> Option<Place> {
    let mut areas = core.copy.areas(data);
    areas.retain(|area| matches!(area.kind, AreaKind::Bag | AreaKind::Extra));
    areas.sort_by_key(|area| (area.kind != AreaKind::Bag, area.id));
    let max = moves::stack_max(data, item);
    if allow_merge && max > 1 {
        for area in &areas {
            if let Some((&at, _)) =
                core.copy
                    .slots
                    .range((area.id, 0)..(area.id, area.size))
                    .find(|&(at, old)| {
                        old.count < max
                            && moves::same_item(item, old)
                            && moves::accepts(data, area, *at, item, &core.copy.slots)
                    })
            {
                return Some(at);
            }
        }
    }
    moves::first_free(data, &areas, &core.copy.slots, item)
}

fn buy_message(
    session: &Session,
    core: &Core,
    data: &Data<'_>,
    seq: u16,
    quote: ShopEntry,
    to: Place,
    count: u32,
) -> Result<(ClientMessage, Order), ItemCode> {
    if session.entries.get(&(quote.page, quote.place)) != Some(&quote) {
        return Err(ItemCode::PriceChanged);
    }
    if quote.stock.is_some_and(|stock| count > stock) {
        return Err(ItemCode::Unavailable);
    }
    let item = session.instance(data, &quote);
    let max = moves::stack_max(data, &item);
    if count == 0 || count > max {
        return Err(ItemCode::NotAllowed);
    }
    let areas = core.copy.areas(data);
    let area = areas
        .iter()
        .find(|area| area.id == to.0 && matches!(area.kind, AreaKind::Bag | AreaKind::Extra))
        .ok_or(ItemCode::NoSpace)?;
    if !moves::accepts(data, area, to, &item, &core.copy.slots) {
        return Err(ItemCode::NotAllowed);
    }
    if let Some(old) = core.copy.slots.get(&to) {
        if !moves::same_item(&item, old) || !session.allows_merge(data, item.item) {
            return Err(ItemCode::NoSpace);
        }
        if count > max.saturating_sub(old.count) {
            return Err(ItemCode::StackLimit);
        }
    }
    let weight = data
        .item(item.item)
        .and_then(|view| view.get("weight"))
        .and_then(|weight| weight.as_u32())
        .unwrap_or(0);
    if area.weight
        && u64::from(core.copy.weight) + u64::from(weight) * u64::from(count) > u64::from(core.copy.capacity)
    {
        return Err(ItemCode::TooHeavy);
    }
    let total = quote
        .price
        .checked_mul(count.into())
        .filter(|total| *total <= session.balance(core, data))
        .ok_or(ItemCode::NotEnoughMoney)?;
    Ok((
        ClientMessage::ShopBuy {
            seq,
            npc: session.npc,
            shop: session.shop,
            item: quote.item,
            count,
            to: Some(pos(to)),
            price: quote.price,
            page: quote.page,
            place: quote.place,
        },
        Order {
            bought: true,
            item: quote.item,
            count,
            total,
        },
    ))
}

fn sell_message(
    session: &Session,
    core: &Core,
    data: &Data<'_>,
    seq: u16,
    at: Place,
    serial: u64,
    count: u32,
) -> Result<(ClientMessage, Order), ItemCode> {
    let item = core
        .copy
        .slots
        .get(&at)
        .filter(|item| item.serial == serial && count <= item.count)
        .ok_or(ItemCode::Stale)?;
    // ISV-140's shared `sell_price`, as the server reckons the sale (IWN-063).
    let price = Prices {
        data,
        copy: &core.copy,
    }
    .sell(item);
    let total = price
        .checked_mul(count.into())
        .filter(|&total| total <= controls::money_max(data).saturating_sub(core.copy.money))
        .ok_or(ItemCode::MoneyLimit)?;
    Ok((
        ClientMessage::ShopSell {
            seq,
            npc: session.npc,
            at: pos(at),
            serial,
            count,
            price,
        },
        Order {
            bought: false,
            item: item.item,
            count,
            total,
        },
    ))
}

/// IWN-062 (Q-2284): `iwn.shop.titles` shows one title picture: the control of the first row whose `shops` holds
/// `shop`, every other row's control hidden. An empty `shops` never matches; a row without `shops` matches every shop
/// and is the only kind a window without a shop ID (`None`, the mall) matches.
pub(crate) fn show_shop_title(
    profile: &cs_profile::Profile,
    tree: &mut cs_ui::tree::UiTree,
    shop: Option<u32>,
) {
    use cs_profile::ProfileValue;
    let Some(ProfileValue::List(rows)) = profile.get(cs_profile::engine::items_ui::SHOP_TITLES) else {
        return;
    };
    let rows: Vec<_> = rows
        .iter()
        .filter_map(|row| match row {
            ProfileValue::Record(row) => match row.get("control") {
                Some(ProfileValue::Str(control)) => Some((control.as_str(), row.get("shops"))),
                _ => None,
            },
            _ => None,
        })
        .collect();
    let holds = |shops: Option<&ProfileValue>| match shops {
        None | Some(ProfileValue::Unset) => true,
        Some(ProfileValue::List(ranges)) => shop.is_some_and(|shop| {
            ranges.iter().any(|range| match range {
                ProfileValue::List(ends) => match ends.as_slice() {
                    [ProfileValue::Int(first), ProfileValue::Int(last)] => {
                        (*first..=*last).contains(&i64::from(shop))
                    }
                    _ => false,
                },
                _ => false,
            })
        }),
        _ => false,
    };
    let shown = rows
        .iter()
        .find(|(_, shops)| holds(*shops))
        .map(|(control, _)| *control);
    for (control, _) in &rows {
        if let Some(node) = tree.find(control.split('/')) {
            tree.set_hidden(node, true);
        }
    }
    if let Some(node) = shown.and_then(|control| tree.find(control.split('/'))) {
        tree.set_hidden(node, false);
    }
}

#[cfg(test)]
mod tests {
    use cs_profile::engine::items_ui::Options;

    use super::*;
    use crate::items::prices::tests::{BAG, Fixture, ITEM, RULES};

    // IWN-063, ISV-140 (Q-1965): `ShopSell` sends the shared `sell_price` rule's unit price, and the confirmed order
    // totals it; without a scripted rule both keep the default `price ÷ shop.sell_divisor`.
    #[test]
    fn iwn_063_isv_140_shop_sale_sends_and_totals_the_shared_sell_price() {
        for (script, unit) in [(Some(RULES), 100), (None, 150)] {
            let mut fixture = Fixture::new(script);
            let mut core = Core::default();
            core.copy = std::mem::take(&mut fixture.copy);
            let options = Options::from_profile(fixture.profile.profile());
            let data = fixture.data(&options);
            let session = Session {
                npc: 40,
                shop: 3,
                currency: 0,
                tax_percent: 0,
                pages: 1,
                page_size: 4,
                grant: None,
                entries: BTreeMap::new(),
            };
            let (message, order) = sell_message(&session, &core, &data, 5, (BAG, 0), 19, 2).unwrap();
            let ClientMessage::ShopSell { price, count, .. } = message else {
                panic!("expected a sale, got {message:?}")
            };
            assert_eq!((price, count), (unit, 2), "scripted {}", script.is_some());
            assert_eq!((order.item, order.count, order.total), (ITEM, 2, unit * 2));
            assert!(!order.bought);
        }
    }
}
