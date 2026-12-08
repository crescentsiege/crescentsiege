use super::*;
use std::fmt::Write;

const AREAS: &str =
    include_str!("../../../cs-profile/tests/fixtures/complete-profile/tables/inventory_areas.toml");
const SERVICES: &str =
    include_str!("../../../cs-profile/tests/fixtures/complete-profile/tables/item_services.toml");
const MENUS: &str = include_str!("../../../cs-profile/tests/fixtures/complete-profile/tables/npc_menus.toml");
const FORMS: &str =
    include_str!("../../../cs-profile/tests/fixtures/complete-profile/tables/form_choices.toml");
const RECIPES: &str =
    include_str!("../../../cs-profile/tests/fixtures/complete-profile/tables/service_recipes.toml");

fn package(folder: &Path) {
    descriptor(folder, "companion", "");
    put(
        folder,
        "profile/profile.toml",
        "name = 'companion'\nversion = '1.0.0'\nprofile_api = '1.8'",
    );
    put(
        folder,
        "tables/items.toml",
        "[[row]]\nid = 1\nname = 'items.fixture'\ncategory = 'other'",
    );
    put(
        folder,
        "tables/skills.toml",
        "[[row]]\nid = 2\nname = 'skills.fixture'",
    );
    put(
        folder,
        "tables/drop_tables.toml",
        "[[row]]\nid = 1\nmode = 'one_of'",
    );
    for (table, source) in [
        ("inventory_areas", AREAS),
        ("item_services", SERVICES),
        ("npc_menus", MENUS),
        ("form_choices", FORMS),
        ("service_recipes", RECIPES),
    ] {
        put(folder, &format!("tables/{table}.toml"), source);
    }
}

#[test]
fn spec_122_build_and_release_resolve_companion_tables_and_recipes() {
    let dir = tempfile::tempdir().unwrap();
    let package_folder = dir.path().join("package");
    let store = dir.path().join("store");
    package(&package_folder);
    success(&mut build(&package_folder, &store));
    let spec = "companion@1.0.0";
    let assets = inspect(&store, ["--package", spec]);
    for (name, format) in [
        ("inventory_areas", 2),
        ("item_services", 2),
        ("npc_menus", 2),
        ("form_choices", 1),
        ("service_recipes", 2),
    ] {
        let id = format!("tables/{name}.cstbl");
        let asset = assets.iter().find(|asset| asset.id.as_str() == id).unwrap();
        assert_eq!(asset.format, format, "{id}");
        assert_eq!(
            asset.role,
            if name == "service_recipes" {
                Role::Server
            } else {
                Role::Both
            },
            "{id}"
        );
    }
    success(dated(&mut compose(&store, 1, &[spec])));

    let overlay = dir.path().join("overlay");
    descriptor(
        &overlay,
        "without-services",
        "overlays = ['companion']\nremove = ['tables/item_services.cstbl']",
    );
    success(&mut build(&overlay, &store));
    failed(
        dated(&mut compose(&store, 2, &[spec, "without-services@1.0.0"])),
        &[
            "tables/npc_menus.cstbl",
            "row key 1",
            "choices[0].arg",
            "item_services",
        ],
    );
}

#[test]
fn t_tbl_022_companion_sources_refuse_invalid_rows() {
    let dir = tempfile::tempdir().unwrap();
    let package_folder = dir.path().join("package");
    let store = dir.path().join("store");
    package(&package_folder);
    for (name, source, old, new, diagnostic) in [
        ("inventory_areas", AREAS, "id = 4", "id = 16", "column \"id\""),
        ("inventory_areas", AREAS, "pages = 2", "pages = 5", "column pages"),
        (
            "inventory_areas",
            AREAS,
            "area = 1, index = 3",
            "area = 1, index = 24",
            "enabled_by.index",
        ),
        (
            "inventory_areas",
            AREAS,
            "area = 1, index = 3",
            "area = 3, index = 3",
            "enabled_by.area",
        ),
        (
            "inventory_areas",
            AREAS,
            "area = 1, index = 3",
            "area = 9, index = 3",
            "enabled_by.area",
        ),
        (
            "inventory_areas",
            AREAS,
            "kind = \"companion\"",
            "kind = \"worn\"",
            "only one worn",
        ),
        (
            "inventory_areas",
            AREAS,
            "distinct = \"category\"",
            "distinct = \"missing\"",
            "combined item column",
        ),
        (
            "inventory_areas",
            AREAS,
            "\"count = 1\"",
            "\"count =\"",
            "place_accept[0]",
        ),
        (
            "inventory_areas",
            AREAS,
            "key = \"fixture_bag\"",
            "key = \"Invalid\"",
            "column key",
        ),
        (
            "item_services",
            SERVICES,
            "number > 0",
            "number >",
            "inputs[0].accept",
        ),
        (
            "item_services",
            SERVICES,
            "count > 1",
            "count > & true",
            "inputs[0].limit_when",
        ),
        (
            "item_services",
            SERVICES,
            "number > 0",
            "unknown_column > 0",
            "inputs[0].accept",
        ),
        ("item_services", SERVICES, "slots = 2", "slots = 10", "slots"),
        (
            "item_services",
            SERVICES,
            "required = 1",
            "required = 3",
            "inputs[0].required",
        ),
        (
            "item_services",
            SERVICES,
            "limit_max = 1",
            "limit_max = 256",
            "limit_max",
        ),
        ("item_services", SERVICES, "role = 0", "role = 16", "role"),
        (
            "item_services",
            SERVICES,
            "count > 1",
            "count < 2) ",
            "inputs[0].limit_when",
        ),
        (
            "item_services",
            SERVICES,
            "slots = 2",
            "slots = 2, same_divisor = 0",
            "same_divisor",
        ),
        (
            "item_services",
            SERVICES,
            "slots = 2",
            "slots = 2, one_per_place = false, count = 0",
            "inputs[0].count",
        ),
        (
            "item_services",
            SERVICES,
            "slots = 2",
            "slots = 2, same_divisor = 1, same_modulus = 0",
            "inputs[0].same_modulus",
        ),
        (
            "item_services",
            SERVICES,
            "outcomes = [{ id = 1",
            "outcomes = [{ id = 0",
            "outcomes",
        ),
        (
            "npc_menus",
            MENUS,
            "action = \"service\", arg = 1",
            "action = \"service\", arg = 9",
            "choices[0].arg",
        ),
        (
            "npc_menus",
            MENUS,
            "action = \"menu\", arg = 2",
            "action = \"menu\", arg = 9",
            "choices[1].arg",
        ),
        (
            "npc_menus",
            MENUS,
            "action = \"storage\"",
            "action = \"sale_board\", arg = 2",
            "choices[0].arg",
        ),
        (
            "form_choices",
            FORMS,
            "skill = 2",
            "skill = 9",
            "missing key 9 in table skills",
        ),
        (
            "form_choices",
            FORMS,
            "cast_item = 1",
            "cast_item = 9",
            "missing key 9 in table items",
        ),
        (
            "form_choices",
            FORMS,
            "list = 1",
            "list = 65536",
            "column \"list\"",
        ),
    ] {
        let file = format!("tables/{name}.toml");
        let invalid = source.replace(old, new);
        assert_ne!(source, invalid);
        put(&package_folder, &file, invalid);
        failed(&mut build(&package_folder, &store), &[&file, diagnostic]);
        put(&package_folder, &file, source);
    }
}

#[test]
fn t_tbl_022_companion_row_caps_apply_to_the_whole_table() {
    let dir = tempfile::tempdir().unwrap();
    let package_folder = dir.path().join("package");
    let store = dir.path().join("store");
    package(&package_folder);
    for (name, limit, source) in [
        ("item_services", 256, SERVICES),
        ("npc_menus", 4096, MENUS),
        ("form_choices", 4096, FORMS),
    ] {
        let mut rows = String::new();
        for id in 0..=limit {
            writeln!(rows, "[[row]]\nid = {id}").unwrap();
            match name {
                "item_services" => writeln!(rows, "key = 'service_{id}'").unwrap(),
                "form_choices" => rows.push_str("list = 1\nname = 'forms.fixture'\nskill = 2\n"),
                _ => {}
            }
        }
        let file = format!("tables/{name}.toml");
        put(&package_folder, &file, rows);
        failed(
            &mut build(&package_folder, &store),
            &[
                &file,
                &format!("row key {limit}"),
                "column id",
                &format!("limit of {limit} rows"),
            ],
        );
        put(&package_folder, &file, source);
    }
}
