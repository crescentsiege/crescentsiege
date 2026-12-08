//! SRV-032, OPS-012. Both operator entry points validate before changing the live switches.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use cs_pack_core::Role;
use cs_profile::{Profile, engine::items::ITEMS};
use cs_storage::StorageHandle;
use tokio::sync::Mutex;
use tracing::{info, warn};

use super::ServerError;
use crate::config::ServerConfig;
use crate::content::{self, ContentBundle};
use crate::world::WorldData;
use crate::zone::Simulation;

const APPLIED: [&str; 2] = ["stall.enabled", "mall.enabled"];

/// The profile switches applied and the changed keys that require a restart.
#[derive(Debug)]
pub struct ReloadReport {
    restart_keys: Vec<String>,
}

impl fmt::Display for ReloadReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "Applied: {}", APPLIED.join(", "))?;
        if self.restart_keys.is_empty() {
            writeln!(f, "Restart required: none")
        } else {
            writeln!(f, "Restart required: {}", self.restart_keys.join(", "))
        }
    }
}

#[derive(Debug)]
pub(crate) struct ProfileReload {
    config: Arc<ServerConfig>,
    running: Arc<ContentBundle>,
    simulation: Arc<Simulation>,
    storage: StorageHandle,
    serial: Mutex<()>,
}

impl ProfileReload {
    pub(super) fn new(
        config: ServerConfig,
        running: Arc<ContentBundle>,
        simulation: Arc<Simulation>,
        storage: StorageHandle,
    ) -> Self {
        Self {
            config: Arc::new(config),
            running,
            simulation,
            storage,
            serial: Mutex::new(()),
        }
    }

    pub(crate) async fn run(&self) -> Result<ReloadReport, ServerError> {
        let _reload = self.serial.lock().await;
        let result = self.apply().await;
        if let Err(error) = &result {
            warn!(%error, "profile reload failed");
        }
        result
    }

    async fn apply(&self) -> Result<ReloadReport, ServerError> {
        let config = self.config.clone();
        let running = self.running.clone();
        let storage = self.storage.clone();
        let (report, stall_enabled, mall_enabled) = tokio::task::spawn_blocking(move || {
            // A panic fails this reload only (`ReloadTask`), handled (ENG-049).
            let _handled = cs_platform::crash::PanicsHandled::enter();
            let candidate = content::load_reload_content(&config.content, &running.release_identity())?;
            // Build and discard the startup world data so profile-dependent checks use the
            // same path. Listeners and world workers are started separately from this loader.
            WorldData::load(&candidate, &config, storage, config.storage.path.clone())?;
            Ok::<_, content::ContentError>((
                ReloadReport {
                    restart_keys: changed_keys(&running, &candidate),
                },
                candidate.profile.bool("stall.enabled").unwrap_or(true),
                candidate.profile.bool("mall.enabled").unwrap_or_default(),
            ))
        })
        .await
        .map_err(ServerError::ReloadTask)??;

        self.simulation
            .reload_market_availability(stall_enabled, mall_enabled)
            .await;
        info!(
            stall_enabled,
            mall_enabled,
            restart_required = ?report.restart_keys,
            "profile market availability reloaded"
        );
        Ok(report)
    }
}

fn changed_keys(running: &ContentBundle, candidate: &ContentBundle) -> Vec<String> {
    // The startup bundle is the runtime baseline for every key outside APPLIED, including
    // keys omitted from the new profile whose resolved value has gone back to its default.
    let mut changed: BTreeSet<String> = running
        .profile
        .values()
        .chain(candidate.profile.values())
        .map(|(key, _)| key)
        .filter(|key| !APPLIED.contains(key) && running.profile.get(key) != candidate.profile.get(key))
        .map(str::to_owned)
        .collect();

    let old_items = running.inventory.catalog.profile();
    let new_items = candidate.inventory.catalog.profile();
    for (key, differs) in [
        (
            "items.requirements",
            old_items.requirements() != new_items.requirements(),
        ),
        (
            "items.upgrade_glows",
            old_items.upgrade_glows() != new_items.upgrade_glows(),
        ),
        (
            "looks.wear_overlays",
            old_items.wear_overlays() != new_items.wear_overlays(),
        ),
        (
            "entities.bindings",
            running.profile.animation_bindings() != candidate.profile.animation_bindings(),
        ),
    ] {
        if differs {
            changed.insert(key.to_owned());
        }
    }

    if [&running.profile, &candidate.profile]
        .into_iter()
        .filter_map(|profile| profile.tables().schema(ITEMS))
        .flat_map(|schema| schema.columns())
        .any(|column| old_items.combine_mode(&column.name) != new_items.combine_mode(&column.name))
    {
        changed.insert("items.combine".to_owned());
    }

    let old_structured = structured_keys(running);
    let new_structured = structured_keys(candidate);
    for key in old_structured.keys().chain(new_structured.keys()) {
        if old_structured.get(key) != new_structured.get(key) {
            changed.insert(key.clone());
        }
    }
    changed.into_iter().collect()
}

fn structured_keys(bundle: &ContentBundle) -> BTreeMap<String, &toml::Value> {
    let mut values = BTreeMap::new();
    for asset in bundle.resolver.assets_for(Role::Both) {
        let file = asset.entry().id.as_str();
        if let Some(document) = bundle.profile.structured_file(file) {
            collect_structured_keys(&bundle.profile, file, "", document, &mut values);
        }
    }
    values
}

fn collect_structured_keys<'a>(
    profile: &Profile,
    file: &str,
    prefix: &str,
    document: &'a toml::Table,
    values: &mut BTreeMap<String, &'a toml::Value>,
) {
    for (name, value) in document {
        let key = format!("{prefix}{name}");
        // Some structured files also supply registered keys, already compared by effective value.
        if profile.get(&key).is_some()
            || (matches!(file, "profile/front.toml" | "profile/front/front.toml")
                && profile.get(&format!("front.{key}")).is_some())
        {
            continue;
        }
        if let Some(table) = value.as_table() {
            collect_structured_keys(profile, file, &format!("{key}."), table, values);
        } else {
            values.insert(format!("{file}:{key}"), value);
        }
    }
}
