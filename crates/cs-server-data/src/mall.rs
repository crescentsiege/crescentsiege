//! MCS-051 offer filtering and page placement.

use std::collections::{BTreeMap, btree_map::Entry};

use cs_formats::table::{RowRef, Table};

use crate::uint;

const MAX_OFFERS: usize = 1024;

/// Reports invalid rows and returns the highest valid offer ID in each occupied cell.
/// The caller supplies item resolution and any additional runtime eligibility checks.
pub fn select_offers<T>(
    table: &Table,
    item_exists: impl Fn(u32) -> bool,
    offer: impl Fn(RowRef<'_>) -> Option<T>,
    mut report: impl FnMut(String),
) -> BTreeMap<u32, T> {
    let mut cells = BTreeMap::new();
    for row in table.rows().take(MAX_OFFERS) {
        let number = |field| uint(&row, field);
        let (Some(id), Some(item), Some(page), Some(place)) = (
            number("id").and_then(|id| u32::try_from(id).ok()),
            number("item").and_then(|id| u32::try_from(id).ok()),
            number("page").and_then(|page| u8::try_from(page).ok()),
            number("place").and_then(|place| u8::try_from(place).ok()),
        ) else {
            report(format!("dropped invalid mall offer {:?}", number("id")));
            continue;
        };
        if !item_exists(item) {
            report(format!(
                "row key {id}, column item: missing item {item}; dropped invalid mall offer"
            ));
            continue;
        }
        let Some(offer) = offer(row) else {
            report(format!("dropped invalid mall offer {:?}", number("id")));
            continue;
        };
        match cells.entry((page, place)) {
            Entry::Vacant(cell) => {
                cell.insert((id, offer));
            }
            Entry::Occupied(mut cell) => {
                let (other, _) = cell.get();
                report(format!(
                    "mall offers {other} and {id} use page {page} place {place}; keeping the higher id",
                ));
                if id > *other {
                    cell.insert((id, offer));
                }
            }
        }
    }
    if table.row(MAX_OFFERS).is_some() {
        report("dropped mall offers above the 1024-row limit".into());
    }
    cells.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFFERS: &str = r#"column = [
        { name = "id", type = "u32", key = true },
        { name = "item", type = "u32", nullable = true },
        { name = "page", type = "u8" },
        { name = "place", type = "u8" },
        { name = "price", type = "u64", default = 1 },
    ]"#;

    fn offer(id: u32, item: &str, page: u8, place: u8, price: u64) -> String {
        format!("[[row]]\nid={id}\nitem={item}\npage={page}\nplace={place}\nprice={price}\n")
    }

    /// Selects with items 100 and 101 existing; an offer is its price, and price 0 is refused.
    fn select(rows: &str) -> (BTreeMap<u32, u64>, Vec<String>) {
        let table = crate::test_table(OFFERS, rows);
        let mut reports = Vec::new();
        let offers = select_offers(
            &table,
            |item| item == 100 || item == 101,
            |row| match row.get("price") {
                Some(cs_formats::table::Value::UInt(price)) if price > 0 => Some(price),
                _ => None,
            },
            |report| reports.push(report),
        );
        (offers, reports)
    }

    /// MCS-051: an offer whose item does not exist, or that is otherwise invalid, is dropped and
    /// reported; valid offers in different cells are all kept.
    #[test]
    fn mcs_051_offers_with_missing_items_or_invalid_rows_are_dropped_and_reported() {
        let rows = [
            offer(1, "100", 0, 0, 10),
            offer(2, "999", 0, 1, 10),
            offer(3, "101", 0, 2, 0),
            "[[row]]\nid=4\npage=0\nplace=3\n".to_owned(),
            offer(5, "101", 1, 0, 20),
        ]
        .concat();
        let (offers, reports) = select(&rows);
        assert_eq!(offers, BTreeMap::from([(1, 10), (5, 20)]));
        assert_eq!(
            reports,
            [
                "row key 2, column item: missing item 999; dropped invalid mall offer",
                "dropped invalid mall offer Some(3)",
                "dropped invalid mall offer Some(4)",
            ]
        );
    }

    /// MCS-051: two offers on one (page, place) are reported at load and the later id wins.
    #[test]
    fn mcs_051_two_offers_on_one_cell_keep_the_later_id() {
        let rows = [
            offer(3, "100", 2, 7, 30),
            offer(9, "101", 2, 7, 90),
            offer(12, "100", 2, 7, 120),
        ]
        .concat();
        let (offers, reports) = select(&rows);
        assert_eq!(offers, BTreeMap::from([(12, 120)]));
        assert_eq!(
            reports,
            [
                "mall offers 3 and 9 use page 2 place 7; keeping the higher id",
                "mall offers 9 and 12 use page 2 place 7; keeping the higher id",
            ]
        );
    }

    /// MCS-051: the table holds at most 1,024 rows; rows past that are dropped with one report.
    #[test]
    fn mcs_051_offers_past_the_row_limit_are_dropped_with_one_report() {
        let page = |id: u32| u8::try_from(id / 200).unwrap();
        let place = |id: u32| u8::try_from(id % 200).unwrap();
        let full: String = (0..1024)
            .map(|id| offer(id, "100", page(id), place(id), 1))
            .collect();
        let (offers, reports) = select(&full);
        assert_eq!(offers.len(), 1024);
        assert!(reports.is_empty(), "{reports:?}");

        let over: String = (0..1026)
            .map(|id| offer(id, "100", page(id), place(id), 1))
            .collect();
        let (offers, reports) = select(&over);
        assert_eq!(offers.len(), 1024);
        assert!(!offers.contains_key(&1024) && !offers.contains_key(&1025));
        assert_eq!(reports, ["dropped mall offers above the 1024-row limit"]);
    }
}
