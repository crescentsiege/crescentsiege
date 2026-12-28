//! Shop quotes, world stock and inventory transactions (ISV-061–064).

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use cs_profile::Profile;
use cs_proto::{
    EntityId, InventoryReason, ItemCode, NpcWindow, Repair, ServerMessage, ShopBuy, ShopEntry, ShopGrant,
    ShopOpen, ShopSell,
};
use cs_script::{Value, View};
use cs_storage::{ItemInstance, ItemLogKind, ItemParty, ItemPlace, WorldId};
use cs_world::items::{ItemValue, ItemView};
use tokio::time::Instant;

use super::windows::Window;
use super::{Resident, Zone};
use crate::data::{Listing, MAX_ENTRIES, Shop};
use crate::inventory::prices::{Prices, read_price, read_signed_price};
use crate::inventory::{ItemError, Places, balance, check_weight, column, initial_item, log, take};
use crate::login::now;
use crate::war::treasury::TaxAuthority;

#[derive(Debug)]
pub(in crate::zone) struct ShopSettings {
    pub(super) talk_action: u16,
    prices: Prices,
    entries_rule: bool,
    tax_rule: bool,
    buy_rule: bool,
    sell_rule: bool,
    repair_rule: bool,
}

impl ShopSettings {
    pub(in crate::zone) fn load(profile: &Profile) -> Self {
        let bound = |name| profile.rule_bindings().contains_key(name);
        Self {
            talk_action: cs_profile::engine::entities::npc_talk_action(profile),
            prices: Prices::load(profile),
            entries_rule: bound("shop_entries"),
            tax_rule: bound("shop_tax"),
            buy_rule: bound("buy_price"),
            sell_rule: bound("sell_price"),
            repair_rule: bound("repair_price"),
        }
    }
}

pub(in crate::zone) type WorldStock = BTreeMap<(WorldId, u32), Mutex<ShopStock>>;

#[derive(Debug, Default)]
pub(in crate::zone) struct ShopStock {
    revision: u64,
    due: Option<Instant>,
    cells: BTreeMap<(u8, u8), LimitedStock>,
}

#[derive(Debug)]
struct LimitedStock {
    max: u32,
    left: u32,
    reserved: u32,
    interval: Duration,
    due: Option<Instant>,
}

impl ShopStock {
    fn restock(&mut self, now: Instant) {
        if self.due.is_none_or(|due| due > now) {
            return;
        }
        self.due = None;
        for stock in self.cells.values_mut() {
            if let Some(due) = stock.due {
                if due <= now {
                    stock.left = stock.max;
                    stock.due = None;
                    self.revision = self.revision.wrapping_add(1);
                } else {
                    self.due = Some(self.due.map_or(due, |next| next.min(due)));
                }
            }
        }
    }

    fn cell(&mut self, entry: Listing) -> Result<Option<&mut LimitedStock>, ItemCode> {
        let Some(max) = entry.stock else {
            return if self.cells.contains_key(&entry.cell) {
                Err(ItemCode::Unavailable)
            } else {
                Ok(None)
            };
        };
        let interval = Duration::from_secs(entry.restock.into());
        let stock = self.cells.entry(entry.cell).or_insert(LimitedStock {
            max,
            left: max,
            reserved: 0,
            interval,
            due: None,
        });
        if stock.max != max || stock.interval != interval {
            return Err(ItemCode::Unavailable);
        }
        Ok(Some(stock))
    }

    fn buy(&mut self, entry: Listing, count: u32, now: Instant) {
        // This listing and its remaining count were checked under the same lock.
        if let Some(stock) = self.cells.get_mut(&entry.cell) {
            stock.left -= count;
            if stock.due.is_none() && !stock.interval.is_zero() {
                let due = now + stock.interval;
                stock.due = Some(due);
                self.due = Some(self.due.map_or(due, |next| next.min(due)));
            }
            self.revision = self.revision.wrapping_add(1);
        }
    }
}

fn entry_value(shop: &Shop, entry: Listing, for_price: bool) -> Value {
    // ISV-061 (Q-1743): the load drops a table row whose price is above 2^53 − 1, and the rule
    // host holds a `shop_entries` row to its typed `price` (at most 2^53 − 1), so every listing
    // price fits a rule's number exactly. The host's own input check refuses anything else.
    let price = entry.price.map_or(Value::Nil, |price| {
        Value::Int(i64::try_from(price).unwrap_or(i64::MAX))
    });
    let mut fields = vec![
        ("shop", Value::Int(shop.id.into())),
        ("item", Value::Int(entry.item.into())),
        ("page", Value::Int(entry.cell.0.into())),
        ("place", Value::Int(entry.cell.1.into())),
        ("price", price),
        ("stock", entry.stock.map_or(Value::Nil, |n| Value::Int(n.into()))),
        ("restock", Value::Int(entry.restock.into())),
    ];
    if for_price {
        fields.push(("currency", Value::Int(shop.currency.into())));
    }
    Value::record(fields)
}

fn listing(shop: &Shop, value: Value) -> Option<Listing> {
    fn field<T: TryFrom<i64>>(value: &Value, key: &str) -> Option<T> {
        value.field(key)?.as_int()?.try_into().ok()
    }
    (field::<u32>(&value, "shop")? == shop.id).then_some(())?;
    Some(Listing {
        item: field(&value, "item")?,
        cell: (field(&value, "page")?, field(&value, "place")?),
        price: field(&value, "price"),
        stock: field(&value, "stock"),
        restock: field(&value, "restock")?,
    })
}

fn shop_view(shop: &Shop, entries: Option<Vec<Value>>) -> Value {
    let mut fields = vec![
        ("id", Value::Int(shop.id.into())),
        ("currency", Value::Int(shop.currency.into())),
        ("buys", Value::Bool(shop.buys)),
        ("pages", Value::Int(shop.pages.into())),
        ("page_size", Value::Int(shop.page_size.into())),
        ("grant_state", Value::Int(shop.grant_state.into())),
        ("grant_lifetime", Value::Int(shop.grant_lifetime.into())),
    ];
    if let Some(entries) = entries {
        fields.push(("entries", Value::List(entries)));
    }
    Value::View(View::new(fields))
}

fn combined_price(view: ItemView<'_>) -> u64 {
    match view.get("price") {
        Some(ItemValue::UInt(price)) => price,
        _ => 0,
    }
}

impl Zone {
    fn shop_rule(&self, name: &str, args: &[Value]) -> Result<Value, ItemCode> {
        self.rules
            .call_registered(name, args)
            .map_err(|error| {
                tracing::warn!(%error, rule = name, "shop rule failed");
                ItemCode::Unavailable
            })?
            .ok_or(ItemCode::Unavailable)
    }

    fn rule_price(&self, name: &str, args: &[Value]) -> Result<u64, ItemCode> {
        read_price(&self.shop_rule(name, args)?).ok_or(ItemCode::Unavailable)
    }

    fn offered_rows(&self, shop: &Shop, player: &Resident) -> Result<Vec<Listing>, ItemCode> {
        if !self.simulation.shops.entries_rule {
            return Ok(shop.entries.clone());
        }
        let entries = shop
            .entries
            .iter()
            .map(|&entry| entry_value(shop, entry, false))
            .collect();
        let Value::List(entries) = self.shop_rule(
            "shop_entries",
            &[shop_view(shop, Some(entries)), player.inventory_rule_view()],
        )?
        else {
            return Err(ItemCode::Unavailable);
        };
        let mut rows: Vec<_> = entries
            .into_iter()
            .map(|entry| listing(shop, entry).ok_or(ItemCode::Unavailable))
            .collect::<Result<_, _>>()?;
        rows.sort_unstable_by_key(|entry| entry.cell);
        if rows.iter().any(|entry| !shop.contains(entry.cell))
            || rows
                .windows(2)
                .any(|pair| matches!(pair, [a, b] if a.cell == b.cell))
        {
            return Err(ItemCode::Unavailable);
        }
        rows.truncate(MAX_ENTRIES);
        Ok(rows)
    }

    fn tax_source(&self) -> Option<(TaxAuthority, u8)> {
        self.simulation.wars.tax(self.world, self.map.server.id)
    }

    fn shop_tax(
        &self,
        player: &Resident,
        shop: &Shop,
        tax: Option<(TaxAuthority, u8)>,
    ) -> Result<i16, ItemCode> {
        let (kind, rate) = tax.map_or(("none", 0), |(authority, rate)| (authority.kind(), rate));
        if !self.simulation.shops.tax_rule {
            return Ok(rate.into());
        }
        let tax = Value::record([
            ("kind", Value::enum_name(kind)),
            ("rate", Value::Int(rate.into())),
        ]);
        self.shop_rule(
            "shop_tax",
            &[player.inventory_rule_view(), shop_view(shop, None), tax],
        )?
        .as_int()
        .and_then(|v| i16::try_from(v).ok())
        .ok_or(ItemCode::Unavailable)
    }

    fn buy_price(
        &self,
        player: &Resident,
        shop: &Shop,
        entry: Listing,
        tax: i16,
        item: ItemView<'_>,
    ) -> Result<u64, ItemCode> {
        if self.simulation.shops.buy_rule {
            let profile = &self.simulation.inventory;
            return self.rule_price(
                "buy_price",
                &[
                    player.inventory_rule_view(),
                    profile.item_view(item, &initial_item(item, 0)),
                    entry_value(shop, entry, true),
                    Value::Int(tax.into()),
                ],
            );
        }
        let base = entry.price.unwrap_or_else(|| combined_price(item));
        Prices::buy(base, tax).ok_or(ItemCode::Unavailable)
    }

    fn stock(
        world_stock: &WorldStock,
        world: WorldId,
        shop: u32,
    ) -> Result<MutexGuard<'_, ShopStock>, ItemCode> {
        world_stock
            .get(&(world, shop))
            .map(|stock| {
                let mut stock = stock.lock().unwrap_or_else(PoisonError::into_inner);
                stock.restock(Instant::now());
                stock
            })
            .ok_or(ItemCode::Unavailable)
    }

    fn shop_quote(&self, player: &Resident, npc: EntityId, shop: &Shop) -> Result<(u64, ShopOpen), ItemCode> {
        // ISV-023: a shop prices in money (0) or in a currency the profile's table names.
        if shop.currency != 0 && !self.simulation.inventory.currencies.contains_key(&shop.currency) {
            return Err(ItemCode::Unavailable);
        }
        let rows = self.offered_rows(shop, player)?;
        let tax = self.shop_tax(player, shop, self.tax_source())?;
        let mut entries = rows
            .iter()
            .map(|&entry| {
                let item = self
                    .simulation
                    .inventory
                    .catalog
                    .resolve(entry.item)
                    .ok_or(ItemCode::Unavailable)?;
                let price = self.buy_price(player, shop, entry, tax, item)?;
                Ok(ShopEntry {
                    item: entry.item,
                    page: entry.cell.0,
                    place: entry.cell.1,
                    price,
                    stock: None,
                })
            })
            .collect::<Result<Vec<_>, ItemCode>>()?;
        let mut stock = Self::stock(&self.simulation.shop_stock, self.world, shop.id)?;
        for (&row, entry) in rows.iter().zip(&mut entries) {
            entry.stock = stock.cell(row)?.map(|cell| cell.left);
        }
        let grant = (shop.grant_state != 0 || shop.grant_lifetime != 0).then_some(ShopGrant {
            state: shop.grant_state,
            lifetime: shop.grant_lifetime,
        });
        Ok((
            stock.revision,
            ShopOpen {
                npc,
                shop: shop.id,
                currency: shop.currency,
                tax_percent: tax,
                entries,
                grant,
                pages: shop.pages,
                page_size: shop.page_size,
            },
        ))
    }

    pub(super) fn open_shop_window(&mut self, entity: EntityId, npc: EntityId, id: u32) {
        let result = self
            .residents
            .get(&entity)
            .zip(self.simulation.data.shops.get(&id))
            .and_then(|(player, shop)| self.shop_quote(player, npc, shop).ok());
        if let Some((revision, message)) = result {
            self.set_npc_window(
                entity,
                npc,
                Window::Shop(id),
                revision,
                ServerMessage::ShopOpen(message),
            );
        } else {
            if let Some(player) = self.residents.get_mut(&entity)
                && player
                    .inventory
                    .window
                    .as_ref()
                    .is_some_and(|session| session.npc == npc && matches!(session.window, Window::Shop(_)))
            {
                player.clear_npc_window();
            }
            self.refuse_open(entity, npc, NpcWindow::Shop);
        }
    }

    pub(super) fn refresh_shop_window(&mut self, entity: EntityId, force: bool) {
        let Some(player) = self.residents.get(&entity).filter(|player| !player.frozen) else {
            return;
        };
        let Some(session) = &player.inventory.window else {
            return;
        };
        let Window::Shop(id) = session.window else { return };
        if force
            || Self::stock(&self.simulation.shop_stock, self.world, id)
                .is_ok_and(|stock| stock.revision != session.stock_revision)
        {
            self.open_shop_window(entity, session.npc, id);
        }
    }

    pub(super) async fn buy_from_shop(
        &mut self,
        entity: EntityId,
        req: &ShopBuy,
        before: &Places,
    ) -> Result<(), ItemCode> {
        let player = self.residents.get(&entity).ok_or(ItemCode::Stale)?;
        self.checked_window(player, req.npc, |window| window == Window::Shop(req.shop))?;
        let template = self.npcs.entities.get(&req.npc).ok_or(ItemCode::TooFar)?.template;
        let simulation = self.simulation.clone();
        let shop = simulation.data.shops.get(&req.shop).ok_or(ItemCode::WrongState)?;
        let entry = self
            .offered_rows(shop, player)?
            .into_iter()
            .find(|entry| entry.cell == (req.page, req.place) && entry.item == req.item)
            .ok_or(ItemCode::NotAllowed)?;
        let profile = &simulation.inventory;
        let view = profile.catalog.resolve(entry.item).ok_or(ItemCode::NotAllowed)?;
        if req.count == 0 || req.count > column(view, "stack_max").max(1) {
            return Err(ItemCode::NotAllowed);
        }
        if Self::stock(&simulation.shop_stock, self.world, shop.id)?
            .cell(entry)?
            .is_some_and(|stock| stock.left.saturating_sub(stock.reserved) < req.count)
        {
            return Err(ItemCode::Unavailable);
        }
        let tax_source = self.tax_source();
        let price = self.buy_price(
            player,
            shop,
            entry,
            self.shop_tax(player, shop, tax_source)?,
            view,
        )?;
        if req.price != price {
            return Err(ItemCode::PriceChanged);
        }
        let time = now();
        let timestamp = u64::try_from(time).unwrap_or_default();
        let mut item = initial_item(view, timestamp);
        item.state = shop.grant_state;
        if shop.grant_lifetime != 0 {
            item.expires = Some(timestamp.saturating_add(shop.grant_lifetime.into()));
        }
        let to = req.to.as_ref().map(super::requests::place);
        let plan = profile.plan_put(before, &item, req.count, &player.item_player(&self.rules), to)?;
        if player
            .inventory
            .locked_places
            .iter()
            .any(|pos| plan.places.get(pos) != before.get(pos))
        {
            return Err(ItemCode::Busy);
        }
        check_weight(
            profile.weight(&plan.places, false),
            player.inventory.summary.weight.capacity,
        )?;
        let total = price
            .checked_mul(req.count.into())
            .ok_or(ItemCode::NotEnoughMoney)?;
        // ISV-023, ISV-062: the price is taken from the money, or from the stat that holds the
        // shop's currency.
        let state = &player.character.state;
        let (money, stats) = if shop.currency == 0 {
            (balance(state.money, -i128::from(total), profile.money_max)?, None)
        } else {
            let (_, _, stats) = profile.pay_currency(shop.currency, &state.stats, total)?;
            (state.money, Some(stats))
        };
        let planned = plan.finish(|count| {
            let serials = simulation.serials.get(&self.world).ok_or(ItemError::Other)?;
            serials.refill(&simulation.storage, self.world);
            serials.allocate(self.world, count)
        })?;
        let audit: Vec<_> = planned
            .iter()
            .filter_map(|(at, item)| {
                let count = item.count - before.get(at).map_or(0, |old| old.count);
                (count > 0).then(|| {
                    let mut item = item.clone();
                    item.count = count;
                    let mut row = log(
                        &player.character,
                        ItemLogKind::Buy,
                        Some(item),
                        // spec#220: a currency purchase records money 0.
                        if stats.is_some() {
                            0
                        } else {
                            price * u64::from(count)
                        },
                        true,
                        time,
                    );
                    row.from = Some(ItemParty::Npc(template));
                    row
                })
            })
            .collect();
        // spec#220: a currency purchase pays no treasury share.
        let tax = tax_source
            .filter(|_| stats.is_none())
            .map(|(authority, rate)| {
                self.buy_price(player, shop, entry, 0, view)
                    .map(|base| (authority, rate, price.saturating_sub(base) * u64::from(req.count)))
            })
            .transpose()?;
        {
            let mut stock = Self::stock(&simulation.shop_stock, self.world, shop.id)?;
            if let Some(cell) = stock.cell(entry)? {
                if cell.left.saturating_sub(cell.reserved) < req.count {
                    return Err(ItemCode::Unavailable);
                }
                cell.reserved += req.count;
            }
        }
        let stored = || {
            planned
                .iter()
                .filter(|(place, _)| Some(place.area) != profile.companion_area())
                .map(|(&place, item)| cs_storage::InventorySlot {
                    place,
                    item: item.clone(),
                })
                .collect()
        };
        let revision = player.character.state.item_revision;
        #[cfg(feature = "test-hooks")]
        let logged = audit.clone();
        let result = if let Some(stats) = stats.clone() {
            // ISV-121: the stat is written with the items and their log rows, or none of them is.
            let transfer = cs_storage::ItemTransfer {
                quests: Default::default(),
                characters: vec![(
                    player.character.id,
                    cs_storage::ItemHoldings {
                        slots: stored(),
                        money,
                        revision,
                    },
                )],
                storage: None,
                log: audit,
            };
            let effects = cs_storage::ItemServiceEffects {
                stats: Some(stats),
                ..Default::default()
            };
            match simulation.storage.commit_item_service(transfer, effects) {
                Ok(write) => write.await.map_err(|_| ItemCode::Other),
                Err(_) => Err(ItemCode::Other),
            }
        } else if let Some(tax) = tax {
            let inventory = stored();
            let payout = crate::war::rulers::payout(
                &player.character,
                money,
                Some(inventory),
                profile.companion_area(),
            );
            simulation
                .wars
                .commit_taxed_purchase(&simulation, self.world, tax, payout, audit)
                .await
        } else {
            simulation
                .storage
                .append_item_log(audit)
                .map(|_| ())
                .map_err(|_| ItemCode::Other)
        };
        {
            let mut stock = Self::stock(&simulation.shop_stock, self.world, shop.id)?;
            if let Some(cell) = stock.cell(entry)? {
                cell.reserved -= req.count;
            }
            if result.is_ok() {
                stock.buy(entry, req.count, Instant::now());
            }
        }
        result?;
        #[cfg(feature = "test-hooks")]
        self.shop_log.extend(logged);
        let player = self.residents.get_mut(&entity).ok_or(ItemCode::Stale)?;
        player.character.state.money = money;
        if tax.is_some() || stats.is_some() {
            player.character.state.item_revision += 1;
        }
        if let Some(stats) = stats {
            // ISV-023: the payment goes through the stat system and is shown by `SelfStats`.
            player.character.state.stats = stats;
            player.rederive(&simulation.stats, &self.rules);
            player.send_stats();
        }
        let previous = player.character.state.inventory.clone();
        player.commit_inventory(
            profile,
            &self.rules,
            &simulation.stats,
            &previous,
            planned,
            InventoryReason::Buy,
        );
        self.refresh_shop_window(entity, entry.stock.is_some());
        Ok(())
    }

    pub(in crate::zone) fn item_sale_price(
        &self,
        player: &Resident,
        item: &ItemInstance,
        view: ItemView<'_>,
    ) -> Result<u64, ItemCode> {
        if self.simulation.shops.sell_rule {
            let profile = &self.simulation.inventory;
            self.rule_price(
                "sell_price",
                &[
                    player.inventory_rule_view(),
                    profile.item_view(view, item),
                    profile.instance_view(item),
                ],
            )
        } else {
            Ok(self.simulation.shops.prices.sell(combined_price(view)))
        }
    }

    pub(super) async fn sell_to_shop(
        &mut self,
        entity: EntityId,
        req: &ShopSell,
        before: &Places,
        at: ItemPlace,
        item: &ItemInstance,
    ) -> Result<(), ItemCode> {
        if req.count > item.count {
            return Err(ItemCode::Stale);
        }
        if req.count == 0 {
            return Err(ItemCode::NotAllowed);
        }
        let player = self.residents.get(&entity).ok_or(ItemCode::Stale)?;
        self.checked_window(player, req.npc, |window| {
            matches!(window, Window::Shop(id) if self.simulation.data.shops.get(&id).is_some_and(|shop| shop.buys))
        })?;
        let inventory = self.simulation.inventory.clone();
        let profile = &inventory;
        if !profile.areas.get(&at.area).is_some_and(|area| area.sell)
            || profile.has_flag(item, "no_sell")
            || (req.count == item.count && !profile.can_remove(at, before))
        {
            return Err(ItemCode::NotAllowed);
        }
        let view = profile.catalog.resolve(item.item).ok_or(ItemCode::NotAllowed)?;
        let price = self.item_sale_price(player, item, view)?;
        if price != req.price {
            return Err(ItemCode::PriceChanged);
        }
        let total = price.checked_mul(req.count.into()).ok_or(ItemCode::MoneyLimit)?;
        let money = balance(player.character.state.money, i128::from(total), profile.money_max)?;
        let mut planned = before.clone();
        let sold = take(&mut planned, at, item.serial, req.count)?;
        let template = self.npcs.entities.get(&req.npc).ok_or(ItemCode::TooFar)?.template;
        let mut audit = log(
            &player.character,
            ItemLogKind::Sell,
            Some(sold),
            total,
            false,
            now(),
        );
        audit.to = Some(ItemParty::Npc(template));
        if player.familiar.records.contains_key(&item.serial)
            && !planned
                .values()
                .any(|replacement| replacement.serial == item.serial)
        {
            self.persist_familiar_item_removal(entity, item.serial, &planned, money, vec![audit])
                .await?;
        } else {
            self.simulation
                .storage
                .append_item_log(vec![audit])
                .map_err(|_| ItemCode::Other)?;
        }
        let player = self.residents.get_mut(&entity).ok_or(ItemCode::Stale)?;
        let previous = player.character.state.inventory.clone();
        player.character.state.money = money;
        player.commit_inventory(
            profile,
            &self.rules,
            &self.simulation.stats,
            &previous,
            planned,
            InventoryReason::Sell,
        );
        Ok(())
    }

    pub(super) fn repair_at_npc(
        &mut self,
        entity: EntityId,
        req: &Repair,
        before: &Places,
        at: ItemPlace,
        item: &ItemInstance,
    ) -> Result<(), ItemCode> {
        let player = self.residents.get(&entity).ok_or(ItemCode::Stale)?;
        let Window::Repair(percent) =
            self.checked_window(player, req.npc, |window| matches!(window, Window::Repair(_)))?
        else {
            return Err(ItemCode::WrongState);
        };
        let profile = &self.simulation.inventory;
        let view = profile.catalog.resolve(item.item).ok_or(ItemCode::NotAllowed)?;
        let max = column(view, "durability_max");
        if !profile.areas.get(&at.area).is_some_and(|area| area.repair)
            || max == 0
            || profile.has_flag(item, "no_repair")
            || profile.repair_forbidden(item, &player.item_player(&self.rules))
            || item.durability >= max
        {
            return Err(ItemCode::NotAllowed);
        }
        let price = if self.simulation.shops.repair_rule {
            let combined = profile.item_view(view, item);
            let instance = profile.instance_view(item);
            let price = self.shop_rule(
                "repair_price",
                &[
                    player.inventory_rule_view(),
                    combined,
                    instance,
                    Value::Int(percent.into()),
                ],
            )?;
            read_signed_price(&price).ok_or(ItemCode::Unavailable)?
        } else {
            self.simulation
                .shops
                .prices
                .repair(combined_price(view), max, item.durability, percent)
                .ok_or(ItemCode::Unavailable)?
        };
        // Q-2025: the price is signed, but a request's price is not, so a negative price is never charged.
        let price = u64::try_from(price)
            .ok()
            .filter(|&price| price == req.price)
            .ok_or(ItemCode::PriceChanged)?;
        let money = balance(
            player.character.state.money,
            -i128::from(price),
            profile.money_max,
        )?;
        let mut repaired = item.clone();
        repaired.durability = max;
        let template = self.npcs.entities.get(&req.npc).ok_or(ItemCode::TooFar)?.template;
        let mut audit = log(
            &player.character,
            ItemLogKind::Repair,
            Some(repaired.clone()),
            price,
            false,
            now(),
        );
        audit.to = Some(ItemParty::Npc(template));
        self.simulation
            .storage
            .append_item_log(vec![audit])
            .map_err(|_| ItemCode::Other)?;

        let player = self.residents.get_mut(&entity).ok_or(ItemCode::Stale)?;
        let previous = player.character.state.inventory.clone();
        let mut planned = before.clone();
        planned.insert(at, repaired);
        player.character.state.money = money;
        if at.area == profile.worn() && item.durability > 0 {
            player.character.state.inventory = crate::inventory::into_slots(planned).into();
            player.rule_stats.equipment = profile.equipment(&player.character.state.inventory);
            player.refresh_wear_looks(profile);
            player.publish_inventory(profile, &self.rules, &previous, InventoryReason::Repair, None);
        } else {
            player.commit_inventory(
                profile,
                &self.rules,
                &self.simulation.stats,
                &previous,
                planned,
                InventoryReason::Repair,
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_isv_08_restock_uses_the_first_purchase_deadline() {
        let start = Instant::now();
        let mut stock = ShopStock::default();
        let listing = Listing {
            item: 1,
            cell: (0, 0),
            price: None,
            stock: Some(4),
            restock: 10,
        };
        let permanent = Listing {
            cell: (0, 1),
            restock: 0,
            ..listing
        };
        for entry in [listing, permanent] {
            assert_eq!(stock.cell(entry).unwrap().unwrap().left, 4);
            stock.buy(entry, 1, start);
            stock.buy(entry, 2, start + Duration::from_secs(9));
        }
        stock.restock(start + Duration::from_millis(9999));
        assert_eq!(stock.cell(listing).unwrap().unwrap().left, 1);
        stock.restock(start + Duration::from_secs(10));
        assert_eq!(stock.cell(listing).unwrap().unwrap().left, 4);
        assert_eq!(stock.cell(permanent).unwrap().unwrap().left, 1);
        // A refill also comes at the first look after its deadline has passed.
        stock.buy(listing, 3, start + Duration::from_secs(12));
        stock.restock(start + Duration::from_secs(21));
        assert_eq!(stock.cell(listing).unwrap().unwrap().left, 1);
        stock.restock(start + Duration::from_secs(30));
        assert_eq!(stock.cell(listing).unwrap().unwrap().left, 4);
    }

    /// ISV-062: rules that add limited listings give a cell the maximum and interval it already
    /// has; a listing with another maximum, or another interval, is `unavailable`.
    #[test]
    fn isv_062_a_limited_cell_refuses_another_maximum_or_interval() {
        let mut stock = ShopStock::default();
        let listing = Listing {
            item: 1,
            cell: (0, 0),
            price: None,
            stock: Some(4),
            restock: 10,
        };
        assert_eq!(stock.cell(listing).unwrap().unwrap().left, 4);
        for other in [
            Listing {
                stock: Some(5),
                ..listing
            },
            Listing {
                restock: 11,
                ..listing
            },
            Listing {
                stock: None,
                ..listing
            },
        ] {
            assert!(
                matches!(stock.cell(other), Err(ItemCode::Unavailable)),
                "{other:?}"
            );
        }
        assert_eq!(stock.cell(listing).unwrap().unwrap().left, 4);
    }
}
