//! Apply the server's contextual checks to the content visible to the packer.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use cs_formats::{
    strings,
    table::{Table, Value},
    zone_server::ZoneServer,
};
use cs_pack_core::AssetId;
use cs_profile::{
    Origin, Profile, ProfileValue,
    engine::{
        effects,
        items::{ITEM_VARIANTS, ITEMS, MISSING_VARIANT, VARIANT_DIVISOR, resolve_rows},
        merchant_tables::MALL_OFFERS,
        npcs::NPC_COMBAT,
    },
};
use cs_server_data::{
    ContentDiagnostics, ContentProblem,
    events::{self, EventAssets, ReferenceAssets, Scope},
    mall::select_offers,
    zones::{SpawnReferences, check_warp_groups},
};

use crate::{
    files::{Context, Result},
    progress::Progress,
};

pub(crate) struct Assets<'a> {
    pub(crate) zones: &'a BTreeMap<AssetId, Arc<ZoneServer>>,
    pub(crate) events: &'a EventAssets,
    pub(crate) event_exports: &'a BTreeSet<String>,
    /// Whether the profile's own `effects.events` are final here: the package holds the profile, or builds on
    /// none, or this is release composition. Otherwise `effect` actions are left to the release (FXR-098).
    pub(crate) profile_events: bool,
}

impl Assets<'_> {
    pub(crate) fn check<'a, 'b>(
        &self,
        profile: &Profile,
        table: impl Fn(&str) -> Option<&'a Table>,
        string_ids: impl IntoIterator<Item = &'b AssetId>,
        mut read: impl FnMut(&AssetId) -> Result<Cow<'b, [u8]>>,
        external_assets: bool,
        progress: &Progress,
    ) -> Result<()> {
        let mut diagnostics = ContentDiagnostics::default();
        let reference_assets = if self.events.is_empty() {
            ReferenceAssets::default()
        } else {
            let mut keys = BTreeSet::new();
            for id in string_ids {
                let data = read(id)?;
                let strings = strings::read(data, id.as_str()).context(id)?;
                keys.extend(strings.entries().map(|(id, _)| id.to_owned()));
            }
            ReferenceAssets::load(&table, &Arc::new(keys))
                // ITM-002A (Q-2198): an event's item numbers resolve by ITM-001, variants included, as the
                // server's own event data does.
                .with_item_variants(
                    profile
                        .int(cs_profile::engine::items::VARIANT_DIVISOR)
                        .and_then(|divisor| u32::try_from(divisor).ok())
                        .unwrap_or_default(),
                    profile.str(cs_profile::engine::items::MISSING_VARIANT) == Some("base"),
                )
        };
        let hooks = ["events.on_login", "events.on_level"].map(|key| {
            profile
                .int(key)
                .and_then(|id| u32::try_from(id).ok())
                .unwrap_or_default()
        });
        events::check(
            self.events,
            self.zones,
            &table,
            &reference_assets,
            hooks,
            Scope::Package { external_assets },
            &mut diagnostics,
        );
        events::warn_missing_rules(self.events, self.event_exports, &mut diagnostics.warnings);
        // NQS-022, FXR-098 (Q-1714, Q-1718): an `effect` action names an event the profile binds of its own, as the
        // server's event loader requires.
        if self.profile_events {
            let known: BTreeSet<&str> = effects::profile_events(profile).collect();
            events::check_effect_events(self.events, |name| known.contains(name), &mut diagnostics);
        }
        if let Some(schedules) = table("schedules") {
            events::check_schedules(self.events, schedules, external_assets, &mut diagnostics);
        }
        if let Some(combat) = table(NPC_COMBAT) {
            let hosted: Vec<_> = match table("zones") {
                Some(zones) => zones
                    .rows()
                    .filter_map(|row| match row.get("server") {
                        Some(Value::Asset(asset)) => asset.parse::<AssetId>().ok(),
                        _ => None,
                    })
                    .filter_map(|id| self.zones.get_key_value(&id))
                    .map(|(id, zone)| (id, zone.as_ref()))
                    .collect(),
                None => self.zones.iter().map(|(id, zone)| (id, zone.as_ref())).collect(),
            };
            let deferred = external_assets || hosted.is_empty();
            check_warp_groups(combat, hosted, deferred, &mut diagnostics);
        }
        // ROM-042 (Q-2696): a stage's `cleared` templates have a spawn row in the event's zone, whose server file the
        // package's `zones` table names; a zone not visible here is left to the release.
        if let Some(zones) = table("zones") {
            let servers: BTreeMap<u32, &ZoneServer> = zones
                .rows()
                .filter_map(|row| {
                    let cs_formats::table::KeyRef::U32(id) = row.key() else {
                        return None;
                    };
                    let Some(Value::Asset(asset)) = row.get("server") else {
                        return None;
                    };
                    let zone = self.zones.get(&asset.parse::<AssetId>().ok()?)?;
                    Some((id, zone.as_ref()))
                })
                .collect();
            cs_profile::engine::room_events::validate_cleared_spawns(profile, |zone| {
                servers
                    .get(&zone)
                    .map(|server| server.spawns.iter().map(|spawn| spawn.template).collect())
            })?;
        }
        let wars = war_ids(profile);
        let check_wars =
            !external_assets || matches!(profile.origin("war.definitions"), Some(Origin::File(_)));
        let spawns = SpawnReferences::new(
            table("war_objectives"),
            check_wars.then_some(&wars),
            external_assets,
        );
        for (id, zone) in self.zones {
            spawns.check(id, zone, &mut diagnostics);
        }

        if let Some(offers) = table(MALL_OFFERS) {
            check_mall(
                profile,
                offers,
                table(ITEMS),
                table(ITEM_VARIANTS),
                external_assets,
                &mut diagnostics,
            );
        }

        for warning in diagnostics.warnings {
            progress.diagnostic(format_args!("warning: {warning}"));
        }
        if diagnostics.problems.is_empty() {
            Ok(())
        } else {
            Err(diagnostics
                .problems
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n")
                .into())
        }
    }
}

fn war_ids(profile: &Profile) -> BTreeSet<u16> {
    profile
        .list("war.definitions")
        .unwrap_or_default()
        .iter()
        .filter_map(|war| {
            let ProfileValue::Record(fields) = war else {
                return None;
            };
            let ProfileValue::Int(id) = fields.get("id")? else {
                return None;
            };
            u16::try_from(*id).ok()
        })
        .collect()
}

fn check_mall(
    profile: &Profile,
    offers: &Table,
    items: Option<&Table>,
    variants: Option<&Table>,
    external_assets: bool,
    diagnostics: &mut ContentDiagnostics,
) {
    let divisor = profile
        .int(VARIANT_DIVISOR)
        .and_then(|id| u32::try_from(id).ok())
        .unwrap_or_default();
    let fallback = profile.str(MISSING_VARIANT) == Some("base");
    let item_exists = |item| {
        if external_assets && items.is_none() {
            return true;
        }
        // If the variant table can still be supplied by a dependency, resolve against the
        // base table and leave the variant lookup to release composition.
        let defer_variant = external_assets && variants.is_none();
        resolve_rows(items, variants, divisor, fallback || defer_variant, item).is_ok()
    };
    select_offers(
        offers,
        item_exists,
        |_| Some(()),
        |message| {
            diagnostics.problems.push(ContentProblem::asset(
                cs_profile::compiled_table_id(MALL_OFFERS),
                message,
            ));
        },
    );
}
