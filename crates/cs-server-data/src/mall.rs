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
