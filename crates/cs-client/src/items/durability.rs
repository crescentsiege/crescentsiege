//! Worn-equipment durability warning (IWN-060) and the own player's wear overlays (ITM-077).

use std::collections::BTreeSet;

use cs_ui::{NodeId, controls::ControlState, windows::WindowManager};
use cs_world::items::outfit::wear_overlay;

use super::{
    Windows,
    status::{PlayerValues, Presentation, holds},
    tooltip::{Carried, ItemContext, Kind, WindowFields, source::Data},
};
use crate::session::messages::ItemInst;

/// ITM-077: the own player's wear overlay per worn slot, from the inventory copy's durability (IWN-003)
/// and each item's combined `durability_max`, as (slot, `looks.wear_overlays` index) in slot order. A slot
/// whose item has no durability, or whose durability chooses no overlay, is not listed.
pub(crate) fn own_wear<'a>(
    data: Data<'_>,
    worn: impl IntoIterator<Item = (u8, &'a ItemInst)>,
) -> Vec<(u8, u8)> {
    let Some(profile) = data.profile else {
        return Vec::new();
    };
    let mut wear: Vec<_> = worn
        .into_iter()
        .filter_map(|(slot, instance)| {
            let max = data
                .view(instance.item)?
                .get("durability_max")
                .and_then(|value| value.as_u32())
                .unwrap_or(0);
            let index = wear_overlay(profile.wear_overlays(), instance.durability, max)?;
            Some((slot, u8::try_from(index).ok()?))
        })
        .collect();
    wear.sort_unstable();
    wear
}

const WINDOW: &str = "durability";

#[derive(Debug, Default)]
pub struct Durability {
    lit: BTreeSet<NodeId>,
}

impl Durability {
    pub(crate) fn update(
        &mut self,
        windows: &Windows,
        ui: &mut WindowManager,
        data: Data<'_>,
        player: &PlayerValues<'_>,
        carried: &Carried,
        presentation: Presentation<'_>,
    ) {
        let Presentation { rows, settings, text } = presentation;
        let profile = text.profile;
        let Some(id) = windows.id(WINDOW) else { return };
        let base = windows.control(ui, WINDOW, "durability_check_base");
        let mut claimed = BTreeSet::new();
        let mut lit = BTreeSet::new();
        let fields = WindowFields::default();
        for part in &rows.durability_parts {
            let Some(node) = windows.control(ui, WINDOW, &part.control) else {
                continue;
            };
            let mut matched = false;
            for (slot, instance) in data.worn_area().into_iter().flat_map(|area| carried.worn(area)) {
                if claimed.contains(&slot) || !part.slots.contains(&slot) {
                    continue;
                }
                let item = data.item(instance);
                let max = item.max_durability();
                let context = ItemContext {
                    item,
                    kind: Kind::Inventory,
                    window: &fields,
                    player,
                    now: 0,
                };
                if max != 0
                    && (instance.durability as f32 / max as f32) < settings.durability_warn_below
                    && holds(profile, &part.when, &context)
                {
                    claimed.insert(slot);
                    matched = true;
                }
            }
            if matched && base.is_some() {
                lit.insert(node);
            }
            if let Some(control) = ui.window_mut(id).and_then(|window| window.tree.node_mut(node)) {
                control.hidden = !lit.contains(&node);
            }
        }
        if lit.is_empty() {
            ui.hide_immediately(id);
        } else if ui.window(id).is_some_and(|window| !window.visible()) {
            ui.show_passive(id);
        }
        if let Some(window) = ui.window_mut(id) {
            let visible = !lit.is_empty();
            if let Some(base) = base {
                window.tree.set_hidden(base, !visible);
                if visible && self.lit.is_empty() {
                    restart(&mut window.tree, base);
                }
            }
            for &node in lit.difference(&self.lit) {
                restart(&mut window.tree, node);
            }
        }
        self.lit = lit;
    }
}

fn restart(tree: &mut cs_ui::tree::UiTree, id: NodeId) {
    let Some(node) = tree.node_mut(id) else { return };
    if let ControlState::Image(image) = &mut node.control {
        image.restart(false);
    }
    for child in node.children().to_vec() {
        restart(tree, child);
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::table::{NoResolver, RowInput, TableBuilder};
    use cs_profile::{
        MANIFEST_ID, MemorySource,
        engine::{engine_tables, items::ItemProfile, profile_schema},
    };

    use super::*;

    fn instance(item: u32, durability: u32) -> ItemInst {
        ItemInst {
            serial: 1,
            item,
            count: 1,
            durability,
            state: 0,
            expires: None,
            props: Vec::new(),
        }
    }

    #[test]
    fn itm_077_own_wear_comes_from_the_inventory_copys_durability() {
        let definitions = engine_tables().unwrap();
        let mut items = TableBuilder::new(definitions.get("items").unwrap());
        for (id, max) in [(1u32, 200u32), (2, 50), (3, 0)] {
            items.push_row(
                RowInput::new(())
                    .with("id", id)
                    .with("name", "fixture.item")
                    .with("durability_max", max),
            );
        }
        let items = items.finish(&NoResolver).unwrap();
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='wear-test'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks']",
            )
            .with(
                "profile/looks.toml",
                "[[wear_overlays]]\nat_most=0.3\ntexture='hard.ktx2'\n[[wear_overlays]]\nat_most=0.7\ntexture='soft.ktx2'",
            )
            .with("tables/items.cstbl", items.bytes());
        let profile = ItemProfile::load(&source, &profile_schema().unwrap(), &definitions).unwrap();
        let tables = std::collections::BTreeMap::from([(
            "items".into(),
            profile.profile().tables().open("items", items.bytes()).unwrap(),
        )]);
        let data = Data {
            profile: Some(&profile),
            tables: &tables,
        };
        let worn = [
            (9, instance(1, 61)), // 0.305: soft
            (7, instance(1, 60)), // 0.3: hard
            (8, instance(2, 36)), // 0.72: none
            (6, instance(3, 0)),  // no durability
            (5, instance(99, 0)), // unknown item
            (4, instance(2, 35)), // 0.7: soft
        ];
        let wear = |worn: &[(u8, ItemInst)]| own_wear(data, worn.iter().map(|(slot, item)| (*slot, item)));
        assert_eq!(wear(&worn), [(4, 1), (7, 0), (9, 1)]);
        assert_eq!(wear(&[]), []);
        let none = Data {
            profile: None,
            tables: &tables,
        };
        assert_eq!(own_wear(none, worn.iter().map(|(slot, item)| (*slot, item))), []);
    }
}
