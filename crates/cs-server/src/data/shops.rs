//! ISV-060 and ISV-061 release data.

use std::collections::BTreeMap;
use std::sync::Arc;

use cs_formats::table::{RowRef, Table, Value};
use cs_profile::{
    compiled_table_id,
    engine::item_server::{SHOP_ITEMS, SHOPS},
};

use crate::content::{ContentDiagnostics, ContentProblem};

pub(crate) const MAX_ENTRIES: usize = 1024;

#[derive(Debug)]
pub(crate) struct Shop {
    pub(crate) id: u32,
    pub(crate) currency: u8,
    pub(crate) buys: bool,
    pub(crate) pages: u8,
    pub(crate) page_size: u8,
    pub(crate) grant_state: u8,
    pub(crate) grant_lifetime: u32,
    pub(crate) entries: Vec<Listing>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Listing {
    pub(crate) item: u32,
    pub(crate) cell: (u8, u8),
    pub(crate) price: Option<u64>,
    pub(crate) stock: Option<u32>,
    pub(crate) restock: u32,
}

fn number<T: TryFrom<u64>>(row: &RowRef<'_>, name: &str) -> Option<T> {
    let Value::UInt(value) = row.get(name)? else {
        return None;
    };
    value.try_into().ok()
}

impl Shop {
    fn read(row: &RowRef<'_>) -> Option<Self> {
        Some(Self {
            id: number(row, "id")?,
            currency: number(row, "currency")?,
            buys: row.get("buys") == Some(Value::Bool(true)),
            pages: number(row, "pages")?,
            page_size: number(row, "page_size")?,
            grant_state: number(row, "grant_state")?,
            grant_lifetime: number(row, "grant_lifetime")?,
            entries: Vec::new(),
        })
    }

    pub(crate) fn contains(&self, (page, place): (u8, u8)) -> bool {
        page < self.pages && place < self.page_size
    }
}

impl Listing {
    fn read(row: &RowRef<'_>) -> Option<Self> {
        Some(Self {
            item: number(row, "item")?,
            cell: (number(row, "page")?, number(row, "place")?),
            price: number(row, "price"),
            stock: number(row, "stock"),
            restock: number(row, "restock")?,
        })
    }
}

pub(super) fn load(
    tables: &BTreeMap<String, Arc<Table>>,
    diagnostics: &mut ContentDiagnostics,
) -> BTreeMap<u32, Shop> {
    let mut shops: BTreeMap<_, _> = tables
        .get(SHOPS)
        .into_iter()
        .flat_map(|table| table.rows())
        .filter_map(|row| Shop::read(&row))
        .map(|shop| (shop.id, shop))
        .collect();
    for row in tables.get(SHOP_ITEMS).into_iter().flat_map(|table| table.rows()) {
        let shop = number(&row, "shop").and_then(|id: u32| shops.get_mut(&id));
        match (shop, Listing::read(&row)) {
            (Some(shop), Some(listing)) if shop.contains(listing.cell) => shop.entries.push(listing),
            _ => diagnostics.problems.push(ContentProblem::asset(
                compiled_table_id(SHOP_ITEMS),
                format!("row {} has an invalid shop or coordinate", row.key()),
            )),
        }
    }
    for shop in shops.values_mut() {
        shop.entries.sort_unstable_by_key(|entry| entry.cell);
        if shop.entries.len() > MAX_ENTRIES {
            diagnostics.warnings.push(ContentProblem::asset(
                compiled_table_id(SHOP_ITEMS),
                format!(
                    "shop {} exceeds {MAX_ENTRIES} entries; excess rows dropped",
                    shop.id
                ),
            ));
            shop.entries.truncate(MAX_ENTRIES);
        }
    }
    shops
}
