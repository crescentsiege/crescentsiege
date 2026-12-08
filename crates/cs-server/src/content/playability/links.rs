//! TST-041 (Q-1631): every zone-object link of a zone spawn names a placed object of that zone.

use std::collections::{BTreeMap, BTreeSet};

use cs_formats::zone::Zone;
use cs_profile::engine::zone::ZONES;
use cs_storage::ZoneId;

use super::hosted_spawns;
use crate::content::{ContentBundle, ContentProblem, zone_asset};

pub(super) fn check(bundle: &ContentBundle, problems: &mut Vec<ContentProblem>) {
    let placed = placed_objects(bundle);
    // One error per template, zone and event id, however many spawns repeat the link.
    let mut dangling = BTreeMap::<_, BTreeSet<usize>>::new();
    for (hosted, row) in hosted_spawns(bundle) {
        // ENT-120: the spawn's link, else its template's.
        let Some(event_id) = row.zone_object() else {
            continue;
        };
        // A zone whose geometry cannot be read is reported by the zone checks.
        let Some(objects) = placed.get(&hosted.id) else {
            continue;
        };
        if !objects.contains(&event_id) {
            dangling
                .entry((
                    hosted.id,
                    row.npc.template.id,
                    event_id,
                    hosted.asset_id.to_string(),
                ))
                .or_default()
                .insert(row.index);
        }
    }
    for ((zone, template, event_id, asset), rows) in dangling {
        let rows = rows.iter().map(usize::to_string).collect::<Vec<_>>().join(", ");
        problems.push(ContentProblem::asset(
            asset,
            format!(
                "TST-041 links: template {template} in zone {zone} links event id {event_id}, \
                 which names no placed object in the zone (spawn rows {rows})"
            ),
        ));
    }
}

/// The `event_id`s of each hosted zone's placed objects (specs/17 §4), from its geometry file.
fn placed_objects(bundle: &ContentBundle) -> BTreeMap<ZoneId, BTreeSet<u32>> {
    let Some(zones) = bundle.tables.get(ZONES) else {
        return BTreeMap::new();
    };
    bundle
        .hosted_zones
        .keys()
        .filter_map(|&id| {
            let row = zones.get(u32::from(id))?;
            let asset = zone_asset(&bundle.resolver, &row).ok()?;
            let bytes = bundle.resolver.read(&asset).ok()?;
            let zone = Zone::from_slice(&bytes).ok()?;
            Some((id, zone.objects.iter().map(|object| object.event_id).collect()))
        })
        .collect()
}
