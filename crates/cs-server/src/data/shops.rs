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

/// ISV-061 (Q-1743): the largest listing price, and the largest combined `price` of a listed item,
/// that a price rule takes exactly as a Luau number (ARCH-055, WLD-111): 2^53 − 1.
pub(crate) const MAX_PRICE: u64 = cs_script::MAX_SAFE_INTEGER as u64 - 1;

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

/// Reads the shops and their listings. `combined_price` gives a listed item's combined `price`
/// (ITM-025), or `None` for an item the catalog does not resolve (reported by the item-number
/// check). A listing whose own `price`, or whose item's combined `price`, is 2^53 or more is an
/// invalid row (ISV-061, Q-1743): reported, naming the table, row and column, and dropped, so no
/// price rule ever sees it.
pub(super) fn load(
    tables: &BTreeMap<String, Arc<Table>>,
    combined_price: impl Fn(u32) -> Option<u64>,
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
        let mut problem = |message: String| {
            diagnostics.problems.push(ContentProblem::asset(
                compiled_table_id(SHOP_ITEMS),
                format!("row {} {message}", row.key()),
            ));
        };
        match (shop, Listing::read(&row)) {
            (Some(shop), Some(listing)) if shop.contains(listing.cell) => {
                let mut valid = true;
                if let Some(price) = listing.price.filter(|&price| price > MAX_PRICE) {
                    problem(format!(
                        "column price: {price} is above {MAX_PRICE}, the largest price a price rule takes"
                    ));
                    valid = false;
                }
                if let Some(price) = combined_price(listing.item).filter(|&price| price > MAX_PRICE) {
                    problem(format!(
                        "column item: item {}'s combined price {price} is above {MAX_PRICE}, the largest \
                         price a price rule takes",
                        listing.item
                    ));
                    valid = false;
                }
                if valid {
                    shop.entries.push(listing);
                }
            }
            _ => problem("has an invalid shop or coordinate".to_owned()),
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use crate::data::skills::test_table;

    /// ISV-061 (Q-1743): a `shop_items.price`, or a listed item's combined `price`, of 2^53 or
    /// more is an invalid row: reported at load, naming the table, row and column, and absent
    /// from the shop; a row at 2^53 − 1 is listed. The table's own schema refuses a 2^53
    /// `price` when the table is compiled, so only the combined price reaches the loader.
    #[test]
    fn isv_061_q_1743_a_listing_price_of_2_53_or_more_is_an_invalid_row_at_load() {
        let largest = MAX_PRICE;
        let rows = format!(
            "[[row]]\nshop = 7\nitem = 11\npage = 0\nplace = 0\nprice = {largest}\n\
             [[row]]\nshop = 7\nitem = 12\npage = 0\nplace = 2\n\
             [[row]]\nshop = 7\nitem = 13\npage = 0\nplace = 3\n"
        );
        let refused = format!(
            "[[row]]\nshop = 7\nitem = 11\npage = 0\nplace = 1\nprice = {}\n",
            largest + 1
        );
        let engine = cs_profile::engine::engine_tables().unwrap();
        let refused = cs_formats::table::source::compile_format(
            engine.get(SHOP_ITEMS).unwrap(),
            "tables/shop_items.toml",
            refused.as_bytes(),
            cs_formats::table::source::SourceFormat::Toml,
            &cs_formats::table::NoResolver,
            &cs_formats::table::source::SourceOptions::default(),
        );
        assert!(refused.is_err(), "the schema refuses a 2^53 price");
        let tables = BTreeMap::from([
            (SHOPS.to_owned(), test_table(SHOPS, "[[row]]\nid = 7\n")),
            (SHOP_ITEMS.to_owned(), test_table(SHOP_ITEMS, &rows)),
        ]);
        // Item 12's combined price is 2^53; item 13's is 2^53 − 1; item 11's is 5.
        let combined = |item| match item {
            11 => Some(5),
            12 => Some(largest + 1),
            13 => Some(largest),
            _ => None,
        };
        let mut diagnostics = ContentDiagnostics::default();
        let shops = load(&tables, combined, &mut diagnostics);
        let problems: Vec<_> = diagnostics.problems.iter().map(ToString::to_string).collect();
        assert_eq!(
            problems,
            [format!(
                "tables/shop_items.cstbl: row (7, 0, 2) column item: item 12's combined price {} \
                     is above {largest}, the largest price a price rule takes",
                largest + 1
            ),]
        );
        let listed: Vec<_> = shops[&7]
            .entries
            .iter()
            .map(|entry| (entry.cell, entry.price))
            .collect();
        assert_eq!(listed, [((0, 0), Some(largest)), ((0, 3), None)]);
    }
}
