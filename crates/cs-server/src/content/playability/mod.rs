//! TST-041 structural playability checks for the release.

mod clips;
mod damageability;
mod effects;
mod hud;
mod links;

use std::collections::BTreeMap;

use cs_formats::table::Table;
use cs_pack_core::{AssetId, AssetKind, Resolver, Role};

use crate::data::ResolvedSpawn;

use super::{ContentBundle, ContentDiagnostics, ContentProblem, HostedZone};

/// `tables` holds every table of the release, client-role ones included (see [hud::check]).
pub(super) fn check(
    bundle: &ContentBundle,
    tables: &BTreeMap<String, Table>,
    diagnostics: &mut ContentDiagnostics,
) {
    clips::check(bundle, &mut diagnostics.problems);
    links::check(bundle, &mut diagnostics.problems);
    hud::check(bundle, tables, diagnostics);
    damageability::check(bundle, diagnostics);
    effects::check(bundle, &mut diagnostics.problems);
}

fn hosted_spawns(bundle: &ContentBundle) -> impl Iterator<Item = (&HostedZone, ResolvedSpawn<'_>)> {
    // Resolve by file index so the checks include war-gated rows.
    bundle.hosted_zones.values().flat_map(move |hosted| {
        (0..hosted.data.spawns.len()).filter_map(move |index| {
            bundle
                .server_data
                .spawn(hosted.id, index)
                .map(|row| (hosted, row))
        })
    })
}

fn read_client_asset(resolver: &Resolver, id: &str, kind: AssetKind) -> Result<Vec<u8>, String> {
    let asset_id: AssetId = id.parse().map_err(|_| format!("invalid asset ID {id:?}"))?;
    let asset = resolver
        .get(&asset_id)
        .ok_or_else(|| format!("missing asset {id}"))?;
    let entry = asset.entry();
    if entry.kind != kind || entry.role == Role::Server {
        return Err(format!("{id}: expected client-accessible {kind}"));
    }
    resolver.read(&asset_id).map_err(|error| format!("{id}: {error}"))
}
