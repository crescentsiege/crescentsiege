//! Published shop quotes, sale confirmation, count entry and the shop basket (IWN-063A).

use std::collections::{BTreeMap, HashSet};

use cs_formats::strings::format::Value as Format;
use cs_profile::engine::{
    items_ui::{BasketMode, CellRole, ShopBasket},
    ui_bindings::Kind,
};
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
/// IWN-063A (Q-2413): the yes/no question before the buy basket is bought.
pub(crate) const COMMIT_BUY: &str = "items.shop.commit_buy";
/// IWN-063A (Q-2413): the yes/no question before the sell basket is sold.
pub(crate) const COMMIT_SELL: &str = "items.shop.commit_sell";

#[derive(Debug, Default)]
pub(crate) struct Shop {
    session: Option<Session>,
    pub(crate) page: u8,
    staged: Option<Stage>,
    order: Option<(u16, Order)>,
    /// IWN-063A (Q-2413): the basket, while a shop is open and the profile has `iwn.shop.basket`.
    basket: Option<Basket>,
}

/// IWN-063A (Q-2413): which of the shop's two groups is shown, and so what the basket holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Buy,
    Sell,
}

impl Mode {
    fn controls(self, layout: &ShopBasket) -> &BasketMode {
        match self {
            Self::Buy => &layout.buy,
            Self::Sell => &layout.sell,
        }
    }

    fn commit(self) -> &'static str {
        match self {
            Self::Buy => COMMIT_BUY,
            Self::Sell => COMMIT_SELL,
        }
    }

    fn texts(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::Buy => (
                "items.shop.mode_buy",
                "items.shop.total_buy",
                "items.shop.basket_buy",
            ),
            Self::Sell => (
                "items.shop.mode_sell",
                "items.shop.total_sell",
                "items.shop.basket_sell",
            ),
        }
    }
}

/// IWN-063A (Q-2413): what a basket cell holds: a shop entry to buy, or a bag item to sell, left in its place.
#[derive(Debug, Clone, Copy)]
enum Good {
    Buy(ShopEntry),
    Sell { at: Place, serial: u64 },
}

#[derive(Debug, Clone)]
struct Line {
    good: Good,
    /// The icon the cell draws.
    item: ItemInst,
    count: u32,
    /// The unit price: the entry's for a purchase, `sell_price` for a sale.
    price: u64,
    /// The unit weight a purchase adds; 0 for a sale.
    weight: u64,
}

#[derive(Debug)]
struct Basket {
    layout: ShopBasket,
    mode: Mode,
    cells: Vec<Option<Line>>,
    /// The cell whose `ShopBuy` or `ShopSell` waits for its reply while the basket is committed.
    sending: Option<usize>,
    /// The commit question while it is asked.
    asking: Option<&'static str>,
}

impl Basket {
    fn new(layout: ShopBasket) -> Self {
        let cells = vec![None; layout.cells.len()];
        Self {
            layout,
            mode: Mode::Buy,
            cells,
            sending: None,
            asking: None,
        }
    }

    fn lines(&self) -> impl Iterator<Item = &Line> {
        self.cells.iter().flatten()
    }

    fn is_empty(&self) -> bool {
        self.lines().next().is_none()
    }

    fn empty(&mut self) {
        self.cells.fill(None);
    }

    fn free(&self) -> Option<usize> {
        self.cells.iter().position(Option::is_none)
    }

    /// IWN-063A: the sum of price × count over the basket.
    fn total(&self) -> u64 {
        self.lines().fold(0, |sum: u64, line| {
            sum.saturating_add(line.price.saturating_mul(line.count.into()))
        })
    }

    fn weight(&self) -> u64 {
        self.lines().fold(0, |sum: u64, line| {
            sum.saturating_add(line.weight.saturating_mul(line.count.into()))
        })
    }

    /// The cell holding the shop entry at (`page`, `place`), whose stackable good a new count joins.
    fn entry_cell(&self, page: u8, place: u8) -> Option<usize> {
        self.cells.iter().position(|cell| {
            matches!(cell, Some(Line { good: Good::Buy(quote), .. }) if quote.page == page && quote.place == place)
        })
    }

    fn holds(&self, serial: u64) -> bool {
        self.lines()
            .any(|line| matches!(line.good, Good::Sell { serial: held, .. } if held == serial))
    }

    fn icons(&self) -> BTreeMap<u8, ItemInst> {
        self.cells
            .iter()
            .enumerate()
            .filter_map(|(index, cell)| Some((u8::try_from(index).ok()?, cell.as_ref()?.item.clone())))
            .collect()
    }

    /// IWN-063A (Q-2418): a refresh takes out the lines to buy whose entry changed, except the awaited one.
    fn refresh(&mut self, entries: &BTreeMap<(u8, u8), ShopEntry>) {
        for (index, cell) in self.cells.iter_mut().enumerate() {
            let Some(line) = cell.take() else { continue };
            let awaited = self.sending == Some(index);
            *cell = refreshed_line(line.clone(), entries).or_else(|| awaited.then_some(line));
        }
    }

    fn reserved(&self) -> HashSet<u64> {
        self.lines()
            .filter_map(|line| match line.good {
                Good::Sell { serial, .. } => Some(serial),
                Good::Buy(_) => None,
            })
            .collect()
    }
}

/// IWN-063A (Q-2413, Q-2583): the shop control the window's bindings found at the basket's `path` whose kind is `kind`:
/// a basket cell's area or a count's text, though another control shares the path's name.
fn bound(ui: &WindowManager, windows: &Windows, path: &str, kind: Kind) -> Option<cs_ui::NodeId> {
    let tree = &ui.window(windows.id(NAME)?)?.tree;
    windows
        .bindings(NAME)?
        .controls
        .get(path)?
        .iter()
        .filter_map(|found| windows.node(ui, NAME, found))
        .find(|&node| tree.node(node).is_some_and(|node| kind.matches(&node.kind)))
}

/// IWN-063A (Q-2418): at a refresh (a `ShopOpen` for the NPC and shop already open, idle or during a commit), a line
/// to buy stays while its page and place still offer the same item at the same price, whatever the stock, and takes
/// the fresh entry; a line to sell stays. The caller keeps the line whose reply is awaited until that reply.
fn refreshed_line(line: Line, entries: &BTreeMap<(u8, u8), ShopEntry>) -> Option<Line> {
    match line.good {
        Good::Buy(quote) => {
            let entry = entries
                .get(&(quote.page, quote.place))
                .filter(|entry| entry.item == quote.item && entry.price == quote.price)?;
            Some(Line {
                good: Good::Buy(*entry),
                ..line
            })
        }
        Good::Sell { .. } => Some(line),
    }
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
    /// IWN-062: the page the shop window shows while a shop is open; none once it has closed, by the player or the
    /// server. The item tooltips quote shop prices only while this is some.
    pub fn open_page(&self) -> Option<u8> {
        self.session.as_ref().map(|_| self.page)
    }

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
                // IWN-063A: another NPC or shop opens in buy mode with an empty basket; the same one's is a refresh
                // (Q-2418).
                if !same {
                    self.basket = ShopBasket::from_profile(data.profile).map(Basket::new);
                } else if let Some(basket) = &mut self.basket {
                    basket.refresh(&session.entries);
                }
                self.sync_basket(core);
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
                {
                    // IWN-063A: the first refusal (printed by IWN-014) stops the commit; the rest stay.
                    let sent = self.basket.as_mut().and_then(|basket| basket.sending.take());
                    if *code != ItemCode::Ok {
                        return Vec::new();
                    }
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
                    // IWN-063A: an accepted item leaves the basket, and the next cell's request follows.
                    if let Some(index) = sent {
                        if let Some(cell) = self
                            .basket
                            .as_mut()
                            .and_then(|basket| basket.cells.get_mut(index))
                        {
                            *cell = None;
                        }
                        self.sync_basket(core);
                        return self.send_next(core, ui, windows, data);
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
        // IWN-063A: closing empties the basket.
        if let Some(asking) = self.basket.take().and_then(|basket| basket.asking) {
            effects.push(Effect::DismissBox(asking));
        }
        self.sync_basket(core);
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
            // IWN-063A: a request that timed out stops the commit; the rest stay.
            if let Some(basket) = &mut self.basket {
                basket.sending = None;
            }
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
        let mut cells = self.grid(ui, windows, data, core, false);
        cells.extend(self.basket_cells(ui, windows));
        cells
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
        let mut cells = self.grid(ui, windows, data, core, true);
        cells.extend(self.basket_cells(ui, windows));
        cells
    }

    /// IWN-063A (Q-2413): the basket's cells, `iwn.shop.basket.cells` in order, each with its `counts` text (Q-2583)
    /// when the profile gives them. A cell is the area its path names and its count the text, as the shop's bindings
    /// found them by kind: a text may share its cell's name (IWN-002), and the icon fills, and a drop counts in, the
    /// area's own rectangle, never the text's.
    fn basket_cells(&self, ui: &WindowManager, windows: &Windows) -> Vec<Cell> {
        let (Some(basket), Some(id)) = (&self.basket, windows.id(NAME)) else {
            return Vec::new();
        };
        let counts = basket.layout.counts.as_deref().unwrap_or_default();
        basket
            .layout
            .cells
            .iter()
            .enumerate()
            .filter_map(|(index, path)| {
                Some(Cell {
                    window: id,
                    node: bound(ui, windows, path, Kind::Area)?,
                    count: counts
                        .get(index)
                        .and_then(|path| bound(ui, windows, path, Kind::Text)),
                    role: CellRole::Copy,
                    source: Source::Basket(u8::try_from(index).ok()?),
                })
            })
            .collect()
    }

    /// IWN-063A (Q-2413): Core draws the basket's goods and locks the bag items it holds for sale.
    fn sync_basket(&self, core: &mut Core) {
        match &self.basket {
            Some(basket) => core.set_basket(basket.icons(), basket.reserved()),
            None => core.set_basket(BTreeMap::new(), HashSet::new()),
        }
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
        self.refresh_basket(core, ui, windows, data);
    }

    /// IWN-063A (Q-2413): only the mode's group shows; money and weight go into every group that has the control, and
    /// in every group `btn_gold` shows only while the shop's `currency` is 0 and `img_currency_<id>` only while it is
    /// `id`, as the window's own do (IWN-062); the mode's `total`, `label` and `info` texts; `commit` is disabled
    /// while the basket is empty.
    fn refresh_basket(&self, core: &Core, ui: &mut WindowManager, windows: &Windows, data: &Data<'_>) {
        let (Some(basket), Some(session)) = (&self.basket, &self.session) else {
            return;
        };
        let money = if session.currency == 0 {
            data.carried_money(&core.copy)
        } else {
            data.money(session.balance(core, data))
        };
        let weight = data.carried_weight(&core.copy);
        let total = data.money(basket.total());
        let (_, label, info) = basket.mode.texts();
        let label = data.text(label, &[]);
        let info = data.text(info, &[]);
        let empty = basket.is_empty();
        let Some(window) = windows.id(NAME).and_then(|id| ui.window_mut(id)) else {
            return;
        };
        let tree = &mut window.tree;
        fn find(tree: &cs_ui::tree::UiTree, path: &str) -> Option<cs_ui::NodeId> {
            tree.find(path.split('/'))
        }
        fn set(tree: &mut cs_ui::tree::UiTree, node: Option<cs_ui::NodeId>, text: &str) {
            if let Some(node) = node.and_then(|node| tree.node_mut(node)) {
                node.text = Some(text.to_owned());
            }
        }
        for mode in [Mode::Buy, Mode::Sell] {
            let controls = mode.controls(&basket.layout);
            if let Some(group) = find(tree, &controls.group) {
                tree.set_hidden(group, mode != basket.mode);
                for (control, text) in [("string_item_name", &money), ("text_weight", &weight)] {
                    for node in named_below(tree, group, control) {
                        set(tree, Some(node), text);
                    }
                }
                for node in named_below(tree, group, "btn_gold") {
                    tree.set_hidden(node, session.currency != 0);
                }
                let pictures: Vec<_> = below(tree, group, |id| currency_picture(id).is_some())
                    .into_iter()
                    .filter_map(|node| Some((node, currency_picture(&tree.node(node)?.control_id)?)))
                    .collect();
                for (node, currency) in pictures {
                    tree.set_hidden(node, currency != session.currency);
                }
            }
            if let Some(node) = find(tree, &controls.commit).and_then(|node| tree.node_mut(node)) {
                node.disabled = empty;
            }
        }
        let controls = basket.mode.controls(&basket.layout);
        let node = find(tree, &controls.total);
        set(tree, node, &total);
        for (path, text) in [(&controls.label, &label), (&controls.info, &info)] {
            if let (Some(path), Some(text)) = (path, text) {
                let node = find(tree, path);
                set(tree, node, text);
            }
        }
    }

    pub fn buttons(
        &mut self,
        core: &mut Core,
        ui: &mut WindowManager,
        windows: &Windows,
        data: &Data<'_>,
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
        if let Some(effects) = self.basket_buttons(core, ui, windows, data, frame) {
            return effects;
        }
        self.step_page(core, id, controls::page_button(windows, ui, frame, NAME));
        Vec::new()
    }

    /// IWN-063A (Q-2413): the basket's tabs, `clear` and `commit`; none when no basket button was pressed.
    fn basket_buttons(
        &mut self,
        core: &mut Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        frame: &UiFrame,
    ) -> Option<Vec<Effect>> {
        enum Press {
            Tab(Mode),
            Clear,
            Commit,
        }
        let id = windows.id(NAME)?;
        let tree = &ui.window(id)?.tree;
        let basket = self.basket.as_ref()?;
        let pressed = |path: Option<&String>| {
            path.and_then(|path| tree.find(path.split('/')))
                .is_some_and(|node| controls::clicked(frame, Some(node)))
        };
        let current = basket.mode.controls(&basket.layout);
        let press = [Mode::Buy, Mode::Sell]
            .into_iter()
            .find(|&mode| mode != basket.mode && pressed(Some(&mode.controls(&basket.layout).tab)))
            .map(Press::Tab)
            .or_else(|| pressed(current.clear.as_ref()).then_some(Press::Clear))
            .or_else(|| pressed(Some(&current.commit)).then_some(Press::Commit))?;
        let currency = self.session.as_ref().map_or(0, |session| session.currency);
        let basket = self.basket.as_mut()?;
        Some(match press {
            // A points shop stays in buy mode.
            Press::Tab(Mode::Sell) if currency != 0 => {
                core.line(data, "items.shop.no_sell_mode", data.fail_colour());
                Vec::new()
            }
            Press::Tab(mode) => {
                basket.mode = mode;
                basket.empty();
                if core.hand.as_ref().is_some_and(|hand| hand.cell.window == id) {
                    core.return_hand();
                }
                core.line(
                    data,
                    mode.texts().0,
                    data.integer("iwn.shop.notice_colour", u32::MAX),
                );
                self.sync_basket(core);
                Vec::new()
            }
            Press::Clear => {
                basket.empty();
                self.sync_basket(core);
                Vec::new()
            }
            Press::Commit => {
                let question = basket.mode.commit();
                match data.text(question, &[]) {
                    Some(text) if !basket.is_empty() => {
                        basket.asking = Some(question);
                        vec![Effect::YesNo { id: question, text }]
                    }
                    _ => Vec::new(),
                }
            }
        })
    }

    /// IWN-063A (Q-2413): the answer to the commit question; yes sends the first cell's request.
    pub fn commit_answer(
        &mut self,
        core: &mut Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        answer: BoxAnswer,
    ) -> Vec<Effect> {
        let asked = self.basket.as_mut().and_then(|basket| basket.asking.take());
        if asked.is_none() || answer != BoxAnswer::Yes {
            return Vec::new();
        }
        self.send_next(core, ui, windows, data)
    }

    /// IWN-063A (Q-2413): a right press on a basket cell, or dragging its item out of the basket, takes it out.
    pub fn take_out(&mut self, core: &mut Core, index: u8) {
        if let Some(basket) = self.basket.as_mut().filter(|basket| basket.sending.is_none())
            && let Some(cell) = basket.cells.get_mut(usize::from(index))
        {
            *cell = None;
            self.sync_basket(core);
        }
    }

    /// IWN-063A (Q-2413): `ShopBuy` or `ShopSell` for the basket's first cell in order, the window locked until its
    /// reply. A local refusal prints by IWN-014 and stops the rest, which stay.
    fn send_next(
        &mut self,
        core: &mut Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
    ) -> Vec<Effect> {
        let Some((index, line)) = self.basket.as_ref().and_then(|basket| {
            basket
                .cells
                .iter()
                .enumerate()
                .find_map(|(index, cell)| Some((index, cell.clone()?)))
        }) else {
            return Vec::new();
        };
        let Some(id) = windows
            .id(NAME)
            .filter(|id| !core.locked(*id) && controls::showing(ui, *id))
        else {
            return Vec::new();
        };
        let bag = windows.id("inventory").unwrap_or(id);
        if core.locked(bag) || !controls::ready(core, data) {
            return Vec::new();
        }
        let Some(session) = &self.session else {
            return Vec::new();
        };
        let seq = core.sequence();
        let outcome = match line.good {
            Good::Buy(quote) => basket_buy_message(session, core, data, seq, quote, line.count),
            Good::Sell { at, serial } => sell_message(session, core, data, seq, at, serial, line.count),
        };
        match outcome {
            Ok((message, order)) => {
                let sound = data.item_sound(ui, id, &line.item);
                self.order = Some((seq, order));
                if let Some(basket) = &mut self.basket {
                    basket.sending = Some(index);
                }
                vec![Effect::WindowRequest {
                    message,
                    seq,
                    windows: involved(windows, id, bag),
                    sound,
                }]
            }
            Err(code) => {
                core.fail(data, code);
                Vec::new()
            }
        }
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
        // IWN-063A: in sell mode a shop item is not taken; with no free cell (nor its stack's cell) nothing happens.
        if let Some(basket) = &self.basket {
            let joins = moves::stack_max(data, &hand.item) > 1 && basket.entry_cell(page, place).is_some();
            if basket.mode != Mode::Buy || (basket.free().is_none() && !joins) {
                return Vec::new();
            }
        }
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
            self.finish(core, ui, windows, data, stage, 1).unwrap_or_default()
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
        // IWN-063A: in buy mode a bag item is not taken; one already in the basket is not put in twice; with no free
        // cell nothing happens.
        if let Some(basket) = &self.basket
            && (basket.mode != Mode::Sell || basket.holds(hand.item.serial) || basket.free().is_none())
        {
            return Vec::new();
        }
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
            self.finish(core, ui, windows, data, stage, count)
                .unwrap_or_default()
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
        let Some(effects) = self.finish(core, ui, windows, data, stage, count) else {
            return Vec::new();
        };
        self.staged = None;
        core.return_hand();
        core.close_count(ui, false);
        effects
    }

    /// IWN-063, IWN-063A: a counted and confirmed purchase or sale goes into the basket when there is one, else out
    /// as `ShopBuy` or `ShopSell`. None when it was refused, so the count dialog stays open.
    fn finish(
        &mut self,
        core: &mut Core,
        ui: &WindowManager,
        windows: &Windows,
        data: &Data<'_>,
        stage: Stage,
        count: u32,
    ) -> Option<Vec<Effect>> {
        if self.basket.is_some() {
            let accepted = self.put(core, data, stage, count);
            self.sync_basket(core);
            return accepted.then(Vec::new);
        }
        let effects = self.submit(core, ui, windows, data, stage, count);
        (!effects.is_empty()).then_some(effects)
    }

    /// IWN-063A (Q-2413): puts the good into the first free basket cell, a stackable shop good into its own cell up to
    /// `stack_max`. The money and weight checks of IWN-011 count the whole basket. False when refused.
    fn put(&mut self, core: &mut Core, data: &Data<'_>, stage: Stage, count: u32) -> bool {
        let (Some(session), Some(basket)) = (&self.session, &mut self.basket) else {
            return false;
        };
        if count == 0 {
            core.fail(data, ItemCode::NotAllowed);
            return false;
        }
        match stage {
            Stage::Buy { quote, to, .. } => {
                let mut item = session.instance(data, &quote);
                let max = moves::stack_max(data, &item);
                let joined = (max > 1)
                    .then(|| basket.entry_cell(quote.page, quote.place))
                    .flatten();
                let before = joined
                    .and_then(|index| basket.cells.get(index)?.as_ref())
                    .map_or(0, |line| line.count);
                let total = before.saturating_add(count);
                if total > max {
                    core.line(data, "items.shop.too_many", data.fail_colour());
                    return false;
                }
                let Some(index) = joined.or_else(|| basket.free()) else {
                    return true;
                };
                let listed: u32 = basket
                    .lines()
                    .filter(|line| {
                        matches!(line.good, Good::Buy(other) if other.page == quote.page && other.place == quote.place)
                    })
                    .fold(0, |sum, line| sum.saturating_add(line.count));
                if quote
                    .stock
                    .is_some_and(|stock| listed.saturating_add(count) > stock)
                {
                    core.fail(data, ItemCode::Unavailable);
                    return false;
                }
                let unit_weight = data
                    .item(item.item)
                    .and_then(|view| view.get("weight"))
                    .and_then(|weight| weight.as_u32())
                    .map_or(0, u64::from);
                let weighed = core
                    .copy
                    .areas(data)
                    .iter()
                    .find(|area| area.id == to.0)
                    .is_none_or(|area| area.weight);
                if weighed
                    && u64::from(core.copy.weight)
                        .saturating_add(basket.weight())
                        .saturating_add(unit_weight.saturating_mul(count.into()))
                        > u64::from(core.copy.capacity)
                {
                    core.fail(data, ItemCode::TooHeavy);
                    return false;
                }
                if quote
                    .price
                    .checked_mul(count.into())
                    .and_then(|cost| cost.checked_add(basket.total()))
                    .is_none_or(|cost| cost > session.balance(core, data))
                {
                    core.fail(data, ItemCode::NotEnoughMoney);
                    return false;
                }
                item.count = total;
                if let Some(cell) = basket.cells.get_mut(index) {
                    *cell = Some(Line {
                        good: Good::Buy(quote),
                        item,
                        count: total,
                        price: quote.price,
                        weight: if weighed { unit_weight } else { 0 },
                    });
                }
                true
            }
            Stage::Sell { at, serial, .. } => {
                let Some(mut item) = core
                    .copy
                    .slots
                    .get(&at)
                    .filter(|item| item.serial == serial && count <= item.count)
                    .cloned()
                else {
                    core.fail(data, ItemCode::Stale);
                    return false;
                };
                let Some(index) = basket.free().filter(|_| !basket.holds(serial)) else {
                    return true;
                };
                // ISV-140's shared `sell_price`, as `ShopSell` sends it.
                let price = Prices {
                    data,
                    copy: &core.copy,
                }
                .sell(&item);
                if price
                    .checked_mul(count.into())
                    .and_then(|gain| gain.checked_add(basket.total()))
                    .is_none_or(|gain| gain > controls::money_max(data).saturating_sub(core.copy.money))
                {
                    core.fail(data, ItemCode::MoneyLimit);
                    return false;
                }
                item.count = count;
                if let Some(cell) = basket.cells.get_mut(index) {
                    *cell = Some(Line {
                        good: Good::Sell { at, serial },
                        item,
                        count,
                        price,
                        weight: 0,
                    });
                }
                true
            }
        }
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

/// IWN-063A (Q-2413): a basket purchase goes to the free-place rule's place found when it is sent. Its entry is the
/// one the last refresh left it (Q-2418).
fn basket_buy_message(
    session: &Session,
    core: &Core,
    data: &Data<'_>,
    seq: u16,
    quote: ShopEntry,
    count: u32,
) -> Result<(ClientMessage, Order), ItemCode> {
    let item = session.instance(data, &quote);
    let to =
        free_buy_place(core, data, &item, session.allows_merge(data, item.item)).ok_or(ItemCode::NoSpace)?;
    buy_message(session, core, data, seq, quote, to, count)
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

/// IWN-063A (Q-2413): the nodes below `root`, at any depth, whose control ID is `id`.
fn named_below(tree: &cs_ui::tree::UiTree, root: cs_ui::NodeId, id: &str) -> Vec<cs_ui::NodeId> {
    below(tree, root, |control| control.eq_ignore_ascii_case(id))
}

/// IWN-062: the currency ID an `img_currency_<id>` control shows, any case.
fn currency_picture(control: &str) -> Option<u8> {
    control
        .to_ascii_lowercase()
        .strip_prefix("img_currency_")?
        .parse()
        .ok()
}

/// The controls at any depth below `root` whose ID `matches`.
fn below(
    tree: &cs_ui::tree::UiTree,
    root: cs_ui::NodeId,
    matches: impl Fn(&str) -> bool,
) -> Vec<cs_ui::NodeId> {
    let mut found = Vec::new();
    let mut open = vec![root];
    while let Some(parent) = open.pop() {
        for &child in tree.node(parent).map(|node| node.children()).unwrap_or_default() {
            if tree.node(child).is_some_and(|node| matches(&node.control_id)) {
                found.push(child);
            }
            open.push(child);
        }
    }
    found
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
