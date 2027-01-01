//! Immutable NPC, spawn, walk-grid, respawn and level data for a server release.

mod shops;
#[macro_use]
mod tables;
pub(crate) mod events;
pub(crate) mod quests;
pub mod skills;
mod validate;
mod zones;

use std::collections::BTreeMap;
use std::sync::Arc;

use cs_formats::table::{BindError, Table, Value};
use cs_formats::walk::WalkGrid;
use cs_formats::zone_server::Spawn;
use cs_pack_core::{Resolver, Role};
use cs_profile::engine::npcs::{LEVELS, NPC_COMBAT, NPC_TEMPLATES, RESPAWN_POINTS};
use cs_profile::{Profile, compiled_table_id};
use cs_storage::ZoneId;

use crate::content::{ContentDiagnostics, ContentProblem, HostedZone};

pub use tables::{
    Aggression, AttackStyle, Level, Levels, NpcCombat, NpcCombatTable, NpcFeature, NpcFlag, NpcFlags,
    NpcKind, NpcTalk, NpcTemplate, NpcTemplates, RespawnPoint, RespawnPoints,
};

pub(crate) use shops::{Listing, MAX_ENTRIES, Shop};
pub(crate) use validate::{check_table_references, reference_targets};
pub use zones::GuardTargets;
pub(crate) use zones::{ZoneAssets, read_server_zone};

use cs_profile::engine::skill_server::{
    CLASS_CHANGES, SKILL_EFFECTS, SKILL_PAGES, SKILL_TREES, SKILLS, STATUSES,
};

pub(crate) const MODEL_TABLES: [&str; 10] = [
    NPC_TEMPLATES,
    NPC_COMBAT,
    RESPAWN_POINTS,
    LEVELS,
    SKILLS,
    SKILL_EFFECTS,
    STATUSES,
    SKILL_TREES,
    SKILL_PAGES,
    CLASS_CHANGES,
];

/// The two rows of a resolved NPC template (WLD-023, WLD-110).
#[derive(Debug, Clone, Copy)]
pub struct NpcDefinition<'a> {
    pub template: NpcTemplate<'a>,
    pub combat: NpcCombat<'a>,
}

impl<'a> NpcDefinition<'a> {
    /// Reads engine and profile columns by name (WLD-110).
    pub fn column(&self, name: &str) -> Option<Value<'a>> {
        self.template
            .columns()
            .get(name)
            .or_else(|| self.combat.columns().get(name))
    }

    /// SVD-002 (Q-1781): the template's `attack_range`, or, when unset, `melee_reach` (the profile's
    /// `npc.melee_reach`) plus its `body_radius`, so a chasing melee NPC stands within its range (WLD-056,
    /// WLD-060). An explicit value applies as given.
    pub fn attack_range(&self, melee_reach: f64) -> f32 {
        self.combat
            .attack_range
            .unwrap_or_else(|| (melee_reach + f64::from(self.template.body_radius)) as f32)
    }
}

/// A spawn row in file order, with its two template rows resolved.
#[derive(Debug, Clone, Copy)]
pub struct ResolvedSpawn<'a> {
    /// Zero-based row index in the zone's server file, including war spawns.
    pub index: usize,
    pub spawn: &'a Spawn,
    pub npc: NpcDefinition<'a>,
}

impl ResolvedSpawn<'_> {
    /// The spawn's zone-object override, falling back to the template.
    pub fn zone_object(&self) -> Option<u32> {
        self.spawn.zone_object.or(self.npc.template.zone_object)
    }

    /// SVD-010 (Q-1749): the NPC type the spawn assigns its copies, when it differs from the
    /// template's `type`; none keeps the template's.
    pub fn npc_type(&self) -> Option<u8> {
        self.spawn.npc_type.filter(|t| *t != self.npc.template.r#type)
    }
}

/// Built during release validation and shared by the server through its content bundle.
#[derive(Debug, Default)]
pub struct ServerData {
    templates: Option<NpcTemplates>,
    combat: Option<NpcCombatTable>,
    respawn_points: Option<RespawnPoints>,
    respawn_keys: BTreeMap<(u32, u8), u32>,
    levels: Option<Levels>,
    zones: BTreeMap<ZoneId, zones::ZoneData>,
    pub(crate) form_choices: Option<Arc<Table>>,
    pub(crate) fortune_weights: Option<Arc<Table>>,
    pub(crate) fortunes: Option<Arc<Table>>,
    pub(crate) npc_menus: Option<Arc<Table>>,
    pub(crate) mall_offers: BTreeMap<u32, crate::mall::Offer>,
    pub(crate) shops: BTreeMap<u32, Shop>,
    pub skills: skills::SkillTables,
    pub(crate) events: events::Events,
    pub(crate) quests: quests::Quests,
    pub(crate) classes: Option<Arc<Table>>,
}

impl ServerData {
    pub fn templates(&self) -> Option<&NpcTemplates> {
        self.templates.as_ref()
    }

    pub fn combat(&self) -> Option<&NpcCombatTable> {
        self.combat.as_ref()
    }

    pub fn respawn_points(&self) -> Option<&RespawnPoints> {
        self.respawn_points.as_ref()
    }

    pub fn levels(&self) -> Option<&Levels> {
        self.levels.as_ref()
    }

    /// Q-1749: the lowest-id NPC template whose `type` is `npc_type`, the template whose `talk`,
    /// `menu`, `shop` and `service` columns route an NPC assigned that type. None when no
    /// template of the release carries it.
    pub fn type_template(&self, npc_type: u8) -> Option<u32> {
        self.templates.as_ref()?.type_template(npc_type)
    }

    pub fn npc(&self, id: u32) -> Option<NpcDefinition<'_>> {
        Some(NpcDefinition {
            template: self.templates.as_ref()?.get(id)?,
            combat: self.combat.as_ref()?.get(id)?,
        })
    }

    /// WLD-097. Looks up the nation's row, then the zone's row for any nation.
    pub fn respawn_point(&self, zone: ZoneId, nation: u8) -> Option<RespawnPoint<'_>> {
        let zone = u32::from(zone);
        let key = self
            .respawn_keys
            .get(&(zone, nation))
            .or_else(|| self.respawn_keys.get(&(zone, 0)))?;
        self.respawn_points.as_ref()?.get(*key)
    }

    /// Spawns to create at zone start (SVD-012), in file order.
    /// The ordinary zone's start-up spawns: those without `war` and without an event room (SVD-010: a spawn with
    /// `room` n ≥ 1 is not created in the ordinary zone).
    pub fn spawns(&self, zone: ZoneId) -> impl Iterator<Item = ResolvedSpawn<'_>> {
        self.spawns_in(zone, 0)
    }

    /// The start-up spawns of event room `room` of `zone` (ROM-002): `room` 0 rows are in every room and in the
    /// ordinary zone, `room` n ≥ 1 rows only in room n.
    pub fn spawns_in(&self, zone: ZoneId, room: u16) -> impl Iterator<Item = ResolvedSpawn<'_>> {
        self.zones.get(&zone).into_iter().flat_map(move |zone| {
            zone.server
                .spawns
                .iter()
                .enumerate()
                .filter(|(_, spawn)| spawn.war.is_none())
                .filter(move |(_, spawn)| spawn.room == 0 || spawn.room == room)
                .filter_map(|(index, spawn)| self.resolve_spawn(zone, index, spawn))
        })
    }

    /// ROM-002: the room numbers a zone's server file offers: the highest `room` of its spawns, or `None` when no
    /// spawn names a room (the event's `rooms` then gives them).
    pub fn room_numbers(&self, zone: ZoneId) -> Option<u16> {
        self.zones
            .get(&zone)?
            .server
            .spawns
            .iter()
            .map(|spawn| spawn.room)
            .max()
            .filter(|&room| room > 0)
    }

    /// Gets a spawn by its file index, including spawns gated by a war.
    pub fn spawn(&self, zone: ZoneId, index: usize) -> Option<ResolvedSpawn<'_>> {
        let zone = self.zones.get(&zone)?;
        self.resolve_spawn(zone, index, zone.server.spawns.get(index)?)
    }

    fn resolve_spawn<'a>(
        &'a self,
        zone: &zones::ZoneData,
        index: usize,
        spawn: &'a Spawn,
    ) -> Option<ResolvedSpawn<'a>> {
        let (template, combat) = (*zone.spawn_rows.get(index)?)?;
        Some(ResolvedSpawn {
            index,
            spawn,
            npc: NpcDefinition {
                template: self.templates.as_ref()?.row(template)?,
                combat: self.combat.as_ref()?.row(combat)?,
            },
        })
    }

    /// WLD-062 (Q-2087): the zone's guard search narrowing; the defaults for an unknown zone.
    pub fn guard_targets(&self, zone: ZoneId) -> GuardTargets {
        self.zones.get(&zone).map(|zone| zone.guards).unwrap_or_default()
    }

    pub fn walk_grid(&self, zone: ZoneId) -> Option<&WalkGrid> {
        self.zones.get(&zone)?.grid.as_deref()
    }

    /// SVD-021 and SVD-022. Zones without grids use their terrain bounds.
    pub fn is_npc_walkable(&self, zone: ZoneId, point: [f32; 2]) -> bool {
        self.zones.get(&zone).is_some_and(|zone| {
            zone.grid.as_ref().map_or_else(
                || zone.bounds.is_some_and(|bounds| bounds.contains(point)),
                |grid| grid.is_walkable(point),
            )
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn load(
        tables: &BTreeMap<String, Arc<Table>>,
        hosted: &BTreeMap<ZoneId, HostedZone>,
        geometry: &BTreeMap<ZoneId, cs_pack_core::AssetId>,
        assets: &ZoneAssets,
        client_tables: &BTreeMap<String, Table>,
        resolver: &Resolver,
        profile: &Profile,
        diagnostics: &mut ContentDiagnostics,
        inventory: &crate::inventory::InventoryProfile,
    ) -> Self {
        validate::check_rows(tables, hosted, profile, diagnostics);
        let zones = zones::load(tables, hosted, geometry, assets, resolver, profile, diagnostics);
        let shops = shops::load(
            tables,
            |item| {
                inventory
                    .catalog
                    .resolve(item)
                    .and_then(|view| match view.get("price") {
                        Some(cs_world::items::ItemValue::UInt(price)) => Some(price),
                        _ => None,
                    })
            },
            diagnostics,
        );
        let mall_offers = crate::mall::load_offers(tables, inventory, diagnostics);
        let events = events::Events::load(
            &assets.events,
            &assets.server,
            tables,
            client_tables,
            &assets.strings,
            profile,
            diagnostics,
        );
        let problems = &mut diagnostics.problems;
        let respawn_points = bind(tables, RESPAWN_POINTS, RespawnPoints::bind, problems);
        let respawn_keys = respawn_points
            .iter()
            .flat_map(RespawnPoints::iter)
            .map(|row| ((row.zone, row.nation), row.id))
            .collect();
        Self {
            templates: bind(tables, NPC_TEMPLATES, NpcTemplates::bind, problems),
            combat: bind(tables, NPC_COMBAT, NpcCombatTable::bind, problems),
            respawn_points,
            respawn_keys,
            levels: bind(tables, LEVELS, Levels::bind, problems),
            events,
            quests: quests::Quests::load(tables, profile),
            classes: tables.get("classes").cloned(),
            zones,
            form_choices: tables.get("form_choices").cloned(),
            fortune_weights: tables.get("fortune_weights").cloned(),
            fortunes: tables.get("fortunes").cloned(),
            npc_menus: tables.get("npc_menus").cloned(),
            mall_offers,
            shops,
            skills: skills::SkillTables::load(tables, problems),
        }
    }
}

fn bind<T>(
    tables: &BTreeMap<String, Arc<Table>>,
    name: &str,
    bind: impl FnOnce(Arc<Table>) -> Result<T, BindError>,
    problems: &mut Vec<ContentProblem>,
) -> Option<T> {
    bind(Arc::clone(tables.get(name)?))
        .inspect_err(|err| problems.push(ContentProblem::asset(compiled_table_id(name), err.to_string())))
        .ok()
}

pub(crate) fn required_table_role(name: &str) -> Option<Role> {
    cs_profile::engine::npcs::table_role(name).or(match name {
        "shops" | "shop_items" | "drop_tables" | "drop_entries" | "production" | "service_recipes"
        | "quest_scripts" | "schedules" | "fortune_weights" => Some(Role::Server),
        "item_services" | "form_choices" | "fortunes" => Some(Role::Both),
        "fortune_cards" => Some(Role::Client),
        _ => None,
    })
}
