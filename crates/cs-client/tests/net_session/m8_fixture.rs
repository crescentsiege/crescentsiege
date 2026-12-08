//! Adapt T-ISV-16's release inputs to the live client's plaintext test harness.

use std::collections::BTreeMap;

use cs_pack_core::Role;
use cs_server::server::Server;
use tempfile::TempDir;

use crate::fixture::{release_with_roles, server_config};

#[path = "../../../cs-server/tests/zone/m8_exit/fixture.rs"]
#[allow(
    dead_code,
    clippy::needless_update,
    reason = "the shared fixture also builds variants and can target a larger release builder"
)]
mod server_fixture;

#[derive(Default)]
pub(super) struct ReleaseOverrides<'a> {
    extra_files: BTreeMap<&'static str, &'a str>,
    asset_roles: BTreeMap<&'static str, Role>,
}

pub(super) struct BuiltRelease {
    files: BTreeMap<String, Vec<u8>>,
    roles: BTreeMap<&'static str, Role>,
}

pub(super) fn build_synthetic_release(overrides: ReleaseOverrides<'_>) -> BuiltRelease {
    BuiltRelease {
        files: overrides
            .extra_files
            .into_iter()
            .map(|(path, text)| (path.into(), text.as_bytes().to_vec()))
            .collect(),
        roles: overrides.asset_roles,
    }
}

pub(super) async fn server() -> (TempDir, Server) {
    let BuiltRelease { files, roles } = server_fixture::release();
    let (dir, mut config) = server_config();
    release_with_roles(
        &dir.path().join("content"),
        |base| {
            base.remove("profile/logout.toml");
            base.extend(files);
            // WAR-006 uses this flag for the shared service NPCs. The bot can
            // address them directly without the client's hostile-target check.
            let templates = base.get_mut("tables/npc_templates.toml").unwrap();
            let mut table: toml::Table = toml::from_str(std::str::from_utf8(templates).unwrap()).unwrap();
            for npc in table.get_mut("row").unwrap().as_array_mut().unwrap() {
                let npc = npc.as_table_mut().unwrap();
                if npc.get("kind").and_then(toml::Value::as_str) == Some("npc") {
                    npc.insert("attackable".into(), toml::Value::Boolean(false));
                }
            }
            *templates = toml::to_string(&table).unwrap().into_bytes();
        },
        &roles,
    );
    // Keep the same seed and tick control as the bot run.
    config.worlds.first_mut().unwrap().simulation_seed = Some(836_019);
    config.manual_zone_ticks_for_test = true;
    config.limits.rate_items_burst = 4096;
    let server = Server::start(config).await.unwrap();
    (dir, server)
}
