//! Server snapshots used to identify hovered items and worn instances.

use std::collections::BTreeMap;

use cs_formats::table::{Table, Value as Column};
use cs_profile::engine::{
    items::{EQUIPMENT_SLOTS, ITEM_VARIANTS, ITEMS, ItemProfile},
    items_ui::{CellRole, layouts::matches_inventory_area},
};
use cs_ui::{
    input::CursorPosition,
    windows::{WindowId, WindowManager},
};
use cs_world::items::{ItemValue, ItemView, resolve_rows};

use crate::session::messages::{
    ItemInst, LootEntry, NpcWindow, Pos, ServerMessage, ShopEntry, TradeEntry, TradePhase, TradeSide,
};

use super::{Item, Kind, WindowFields, sell_price};
use crate::items::prices::Prices;
use crate::items::{
    Windows,
    core::Source,
    inventory::{self, Inventory},
    loot::Loot,
    storage::PageView,
};

#[derive(Debug, Default)]
pub(crate) struct Carried {
    // The client has no shared inventory storage here. A shared item core can supply these
    // authoritative places and totals through the same tooltip and durability inputs.
    items: BTreeMap<(u8, u16), ItemInst>,
    pub money: u64,
    pub weight: u32,
    pub capacity: u32,
}

impl Carried {
    pub fn get(&self, pos: Pos) -> Option<&ItemInst> {
        self.items.get(&(pos.area, pos.index))
    }

    pub fn worn(&self, area: u8) -> impl Iterator<Item = (u8, &ItemInst)> {
        self.items
            .range((area, 0)..=(area, 31))
            .map(|(&(_, slot), item)| (slot as u8, item))
    }
}

#[derive(Debug, Default)]
pub(super) struct Sources {
    shop: Option<Shop>,
    storage: Option<u8>,
    storage_items: BTreeMap<u16, ItemInst>,
    own_offer: Vec<TradeEntry>,
    partner_offer: Vec<TradeEntry>,
    loot: Vec<LootEntry>,
    money_loot: u64,
    inventory_received: bool,
}

#[derive(Debug)]
struct Shop {
    id: u32,
    currency: u8,
    tax: i16,
    entries: Vec<ShopEntry>,
    granted: BTreeMap<(u8, u8), ItemInst>,
    lifetime: u32,
}

impl Sources {
    /// Whether the inventory copy (IWN-003) has arrived.
    pub(super) fn inventory_received(&self) -> bool {
        self.inventory_received
    }

    pub fn observe(&mut self, carried: &mut Carried, message: &ServerMessage) {
        match message {
            ServerMessage::Inventory {
                money,
                weight,
                capacity,
                slots,
                ..
            } => {
                self.inventory_received = true;
                carried.money = *money;
                carried.weight = *weight;
                carried.capacity = *capacity;
                carried.items = slots
                    .iter()
                    .map(|slot| ((slot.pos.area, slot.pos.index), slot.inst.clone()))
                    .collect();
            }
            ServerMessage::InventoryUpdate {
                money,
                weight,
                changes,
                ..
            } => {
                if let Some(money) = money {
                    carried.money = *money;
                }
                if let Some(weight) = weight {
                    carried.weight = weight.weight;
                    carried.capacity = weight.capacity;
                }
                for change in changes {
                    if self.storage == Some(change.pos.area) {
                        replace(&mut self.storage_items, change.pos.index, &change.inst);
                    } else {
                        replace(
                            &mut carried.items,
                            (change.pos.area, change.pos.index),
                            &change.inst,
                        );
                    }
                }
            }
            ServerMessage::StorageOpen { area, slots, .. } => {
                self.storage = Some(*area);
                self.storage_items = slots
                    .iter()
                    .filter(|slot| slot.pos.area == *area)
                    .map(|slot| (slot.pos.index, slot.inst.clone()))
                    .collect();
            }
            ServerMessage::ShopOpen {
                shop,
                currency,
                tax_percent,
                entries,
                grant,
                ..
            } => {
                self.shop = Some(Shop {
                    id: *shop,
                    currency: *currency,
                    tax: *tax_percent,
                    entries: entries.clone(),
                    granted: grant
                        .map(|grant| {
                            entries
                                .iter()
                                .map(|entry| {
                                    (
                                        (entry.page, entry.place),
                                        // IWN-051 (Q-2624): a granted good is no instance yet; its tooltip
                                        // reads the combined `durability_max` as `durability` (`Item::listed`),
                                        // which only the item tables give, not this 0.
                                        ItemInst {
                                            item: entry.item,
                                            count: 1,
                                            durability: 0,
                                            state: grant.state,
                                            expires: None,
                                            serial: 0,
                                            props: Vec::new(),
                                        },
                                    )
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                    lifetime: grant.map_or(0, |grant| grant.lifetime),
                });
            }
            // IWN-027: repair mode is the inventory's alone (`Inventory::repair_percent`); here it only ends the shop.
            ServerMessage::RepairOpen { .. } => self.shop = None,
            ServerMessage::NpcWindowClose { window, .. } => match window {
                NpcWindow::Shop => self.shop = None,
                NpcWindow::Storage => {
                    self.storage = None;
                    self.storage_items.clear();
                }
                _ => {}
            },
            ServerMessage::TradeOffers { side, items, .. } => match side {
                TradeSide::Own => self.own_offer.clone_from(items),
                TradeSide::Partner => self.partner_offer.clone_from(items),
            },
            ServerMessage::TradeState {
                state: TradePhase::None,
                ..
            } => {
                self.own_offer.clear();
                self.partner_offer.clear();
            }
            ServerMessage::LootContents { money, entries, .. } => {
                self.loot.clone_from(entries);
                self.money_loot = *money;
            }
            ServerMessage::LootClosed { .. } => {
                self.loot.clear();
                self.money_loot = 0;
            }
            _ => {}
        }
    }
}

fn replace<K: Ord>(items: &mut BTreeMap<K, ItemInst>, key: K, item: &Option<ItemInst>) {
    if let Some(item) = item {
        items.insert(key, item.clone());
    } else {
        items.remove(&key);
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Data<'a> {
    pub profile: Option<&'a ItemProfile>,
    pub tables: &'a BTreeMap<String, Table>,
}

impl<'a> Data<'a> {
    pub fn view(self, number: u32) -> Option<ItemView<'a>> {
        let profile = self.profile?;
        let rows = resolve_rows(
            self.tables.get(ITEMS)?,
            self.tables.get(ITEM_VARIANTS),
            profile.variant_divisor(),
            profile.missing_variant_uses_base(),
            number,
        )?;
        Some(rows.view(profile, number))
    }

    pub fn item(self, instance: &'a ItemInst) -> Item<'a> {
        Item {
            number: instance.item,
            view: self.view(instance.item),
            instance: Some(instance),
            count: Some(instance.count.into()),
            listed: false,
        }
    }

    /// An item that is no instance yet: a shop's goods or an item in the loot window (IWN-051, Q-2624).
    pub(super) fn listing(self, number: u32, count: Option<u64>) -> Item<'a> {
        Item {
            number,
            view: self.view(number),
            instance: None,
            count,
            listed: true,
        }
    }

    fn area_table(self) -> Option<&'a Table> {
        self.tables.get("inventory_areas")
    }

    pub fn worn_area(self) -> Option<u8> {
        let Some(areas) = self.area_table() else {
            return Some(0);
        };
        areas.rows().find_map(|row| {
            (row.get("kind").and_then(name) == Some("worn"))
                .then(|| area_id(row.get("id")?))
                .flatten()
        })
    }

    /// IWN-002: a cell names its inventory area by the ISV-010 decimal ID or the area's key.
    fn area(self, reference: &str) -> Option<u8> {
        if let Some(areas) = self.area_table() {
            return areas.rows().find_map(|row| {
                let id = area_id(row.get("id")?)?;
                let key = row.get("key").and_then(name)?;
                matches_inventory_area(reference, id, key).then_some(id)
            });
        }
        // ISV-010 area IDs for an empty profile.
        [(0, "worn"), (1, "bag"), (2, "storage")]
            .into_iter()
            .find_map(|(id, key)| matches_inventory_area(reference, id, key).then_some(id))
    }

    /// The area of a service copy cell that names none: the first bag area.
    fn bag_area(self) -> Option<u8> {
        let Some(areas) = self.area_table() else {
            return Some(1);
        };
        areas.rows().find_map(|row| {
            (row.get("kind").and_then(name) == Some("bag"))
                .then(|| area_id(row.get("id")?))
                .flatten()
        })
    }

    fn repair_allowed(self, pos: Pos) -> bool {
        self.area_table().is_none_or(|table| {
            table
                .get(u32::from(pos.area))
                .is_some_and(|row| row.get("repair") != Some(Column::Bool(false)))
        })
    }

    fn slot_key(self, slot: u8) -> Option<&'a str> {
        self.tables
            .get(EQUIPMENT_SLOTS)?
            .get(u32::from(slot))?
            .get("key")
            .and_then(name)
    }
}

fn name(value: Column<'_>) -> Option<&str> {
    match value {
        Column::Str(name) | Column::Enum { name, .. } => Some(name),
        _ => None,
    }
}

fn area_id(value: Column<'_>) -> Option<u8> {
    let Column::UInt(id) = value else { return None };
    u8::try_from(id).ok()
}

/// The pages the paged item windows show this frame, so a hovered cell names the entry its window draws there.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Pages {
    /// The open shop window's page (IWN-062); none while no shop is open, as the shop window holds it, so the shop's
    /// quotes end with any close of the shop, the player's own included.
    pub shop: Option<u8>,
    /// The open storage window's page (IWN-070); none while no storage is open.
    pub storage: Option<PageView>,
}

pub(super) struct Hovered<'a> {
    pub kind: Kind,
    pub item: Item<'a>,
    pub pos: Option<Pos>,
    pub worn: bool,
    pub fields: WindowFields<'a>,
    pub repair: Option<bool>,
}

impl<'a> Hovered<'a> {
    pub(super) fn new(kind: Kind, item: Item<'a>) -> Self {
        Self {
            kind,
            item,
            pos: None,
            worn: false,
            fields: WindowFields::default(),
            repair: None,
        }
    }
}

pub(super) struct View<'a> {
    pub sources: &'a Sources,
    pub carried: &'a Carried,
    pub data: Data<'a>,
    /// Which area each inventory cell shows, including the selected extra bag (MAP-403).
    pub inventory: &'a Inventory,
    /// Which entry, or the money, each loot cell shows (IWN-095).
    pub loot: &'a Loot,
    /// The inputs of the shared `sell_price` rule (ISV-140) for `{sell_price}`; without them, its default.
    pub prices: Option<Prices<'a>>,
}

impl<'a> View<'a> {
    pub fn equipment(
        &self,
        fallback: &[crate::front::messages::EquippedItem],
    ) -> BTreeMap<&'a str, Item<'a>> {
        let mut equipment = BTreeMap::new();
        if let Some(area) = self.data.worn_area() {
            for (slot, inst) in self.carried.worn(area) {
                let item = self.data.item(inst);
                if let (Some(key), Some(_)) = (self.data.slot_key(slot), item.view) {
                    equipment.insert(key, item);
                }
            }
        }
        if !self.sources.inventory_received {
            for worn in fallback {
                // A worn item is an instance whose durability is not known yet, not a listed one.
                let item = Item {
                    listed: false,
                    ..self.data.listing(worn.item, None)
                };
                if let (Some(key), Some(_)) = (self.data.slot_key(worn.slot), item.view) {
                    equipment.entry(key).or_insert(item);
                }
            }
        }
        equipment
    }

    /// IWN-058A (Q-2596): the worn item to compare `item` with: in the first place of the item's `slots` (IWN-012's
    /// choice of a place, IWN-025) that holds one, so a pair with one occupied place gives that one. None when no
    /// such place holds an item.
    pub fn compare_item(&self, item: Item<'_>) -> Option<(Pos, &'a ItemInst)> {
        let area = self.data.worn_area()?;
        let Some(ItemValue::List(slots)) = item.view?.get("slots") else {
            return None;
        };
        slots.into_iter().find_map(|slot| {
            let Column::UInt(slot) = slot else { return None };
            let pos = Pos {
                area,
                index: u16::try_from(slot).ok()?,
            };
            Some((pos, self.carried.get(pos)?))
        })
    }

    pub fn hover_on_page<'s>(
        &self,
        windows: &Windows,
        ui: &WindowManager,
        (id, drawn, service): (WindowId, &[super::DrawnCell], &'s [super::ServiceCell]),
        point: CursorPosition,
        money_items: &[u32],
        pages: Pages,
    ) -> Option<Hovered<'s>>
    where
        'a: 's,
    {
        let window = ui.window(id)?;
        // IWN-050A (Q-2506): a service window's staged and result cells are icons like any other, shown in the context
        // `service`; the service window lists only those that show an item and may show a tooltip now.
        if let Some(cell) = service.iter().rev().find(|cell| {
            window.tree.is_visible(cell.node)
                && window
                    .tree
                    .node(cell.node)
                    .is_some_and(|node| node.icon_hit_test(point))
        }) {
            let data: Data<'s> = self.data;
            let mut hovered = Hovered::new(Kind::Service, data.item(&cell.item));
            hovered.pos = cell.pos;
            return Some(hovered);
        }
        let name = window.name();
        let bindings = windows.bindings(name)?;
        let hit = bindings.cells.iter().rev().find_map(|cell| {
            let node = windows.node(ui, name, &cell.control)?;
            (window.tree.is_visible(node)
                && window
                    .tree
                    .node(node)
                    .is_some_and(|node| node.icon_hit_test(point)))
            .then_some((cell, node))
        });
        // IWN-001: an empty cell has no tooltip, also while the bag copy still holds the item it showed (a unit
        // staged in a service window, an item offered in trade, an icon held in the hand; Q-1909).
        let drawn = hit.and_then(|(_, node)| drawn.iter().find(|(cell, _)| *cell == node));
        let drawn_count = match drawn {
            Some((_, None)) => return None,
            Some(&(_, Some(count))) => Some(count),
            None => None,
        };
        let cell = hit.map(|(cell, _)| cell);
        if cell.is_none() && name == "loot" && self.sources.money_loot > 0 {
            let node = windows.control(ui, name, "text_money")?;
            if window.tree.is_visible(node) && window.tree.node(node)?.hit_test(point) {
                return Some(Hovered::new(
                    Kind::Loot,
                    self.data
                        .listing(*money_items.first()?, Some(self.sources.money_loot)),
                ));
            }
        }
        let cell = cell?;
        let index = cell.index;
        let mut hovered = match cell.role {
            CellRole::Inv | CellRole::Copy => {
                let area = if name == inventory::NAME {
                    self.inventory.cell_area(ui, windows, cell)?
                } else {
                    &cell.area
                };
                self.carried_item(name, area, index, cell.role, pages)
            }
            CellRole::Storage => {
                // IWN-070: the cell shows the storage place of the current page, as the storage window maps it.
                let inst = self.sources.storage_items.get(&pages.storage?.index(index)?)?;
                Some(Hovered::new(Kind::Storage, self.data.item(inst)))
            }
            CellRole::TradeOwn | CellRole::TradePartner => {
                let offers = if cell.role == CellRole::TradeOwn {
                    &self.sources.own_offer
                } else {
                    &self.sources.partner_offer
                };
                let entry = offers.iter().find(|entry| u16::from(entry.index) == index)?;
                Some(Hovered::new(Kind::Trade, self.data.item(&entry.inst)))
            }
            // IWN-095: the cell shows what the loot window put there: with money as a cell, the money in cell 0 and
            // entry i in cell i + 1.
            CellRole::Loot => match self.loot.cell_source(index)? {
                Source::Loot(index) => {
                    let entry = self.sources.loot.iter().find(|entry| entry.index == index)?;
                    Some(Hovered::new(
                        Kind::Loot,
                        self.data.listing(entry.item, Some(entry.count.into())),
                    ))
                }
                Source::LootMoney(icon) if self.sources.money_loot > 0 => Some(Hovered::new(
                    Kind::Loot,
                    self.data.listing(icon, Some(self.sources.money_loot)),
                )),
                _ => None,
            },
            CellRole::Shop => {
                let page = pages.shop?;
                let shop = self.sources.shop.as_ref()?;
                let entry = shop
                    .entries
                    .iter()
                    .find(|entry| entry.page == page && u16::from(entry.place) == index)?;
                // IWN-051 (Q-2624): a shop's goods are listed, with or without the shop's grant.
                let item = shop.granted.get(&(entry.page, entry.place)).map_or_else(
                    || self.data.listing(entry.item, Some(1)),
                    |inst| Item {
                        listed: true,
                        ..self.data.item(inst)
                    },
                );
                let mut hovered = Hovered::new(Kind::ShopBuy, item);
                hovered.fields = WindowFields {
                    shop: Some(shop.id),
                    currency: Some(shop.currency),
                    tax_percent: Some(shop.tax),
                    buy_price: Some(entry.price),
                    expires_minutes: (shop.lifetime != 0).then_some(shop.lifetime / 60),
                    ..WindowFields::default()
                };
                Some(hovered)
            }
            _ => None,
        }?;
        // Q-1909: `{count}` is the count the cell draws: a partly staged or offered stack shows its remaining units.
        if let Some(count) = drawn_count {
            hovered.item.count = Some(count.into());
        }
        Some(hovered)
    }

    fn carried_item(
        &self,
        window: &str,
        area: &str,
        index: u16,
        role: CellRole,
        pages: Pages,
    ) -> Option<Hovered<'a>> {
        let area = if area.is_empty() && role == CellRole::Copy {
            self.data.bag_area()
        } else {
            self.data.area(area)
        }?;
        let pos = Pos { area, index };
        let item = self.data.item(self.carried.get(pos)?);
        let kind = match window {
            "inventory" => Kind::Inventory,
            "shop" => Kind::ShopSell,
            "storage" => Kind::Storage,
            "trade" => Kind::Trade,
            _ => Kind::Service,
        };
        let mut hovered = Hovered::new(kind, item);
        hovered.pos = Some(pos);
        hovered.worn = role == CellRole::Inv && self.data.worn_area() == Some(area);
        // IWN-027: the repair tooltip shows only while the inventory is in repair mode.
        if kind == Kind::Inventory
            && let Some(percent) = self.inventory.repair_percent()
        {
            hovered.repair = Some(self.data.repair_allowed(pos));
            hovered.fields.price_percent = Some(percent);
        }
        if kind == Kind::ShopSell
            && pages.shop.is_some()
            && let Some(shop) = &self.sources.shop
        {
            hovered.fields.shop = Some(shop.id);
            hovered.fields.currency = Some(shop.currency);
            hovered.fields.tax_percent = Some(shop.tax);
            hovered.fields.sell_price = self
                .data
                .profile
                .map(|profile| sell_price(profile.profile(), self.prices, item));
        }
        Some(hovered)
    }
}
