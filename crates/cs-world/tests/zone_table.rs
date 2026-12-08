#![cfg(test)]

use std::collections::BTreeMap;

use cs_formats::table::{
    AssetLookup, ColumnDef, KeyRef, Lookup, RefResolver, ScalarType, Schema, SourceOptions, Value,
    compile_with_schema,
};
use cs_profile::{EffectiveTables, engine, engine::zone::ZONES};
use cs_world::zone::{Zones, ZonesError};

const TOML: &str = r#"
[[row]]
id = 65535
name = "zone.sample.name"
label = "zone.sample.label"
minimap_label = "zone.sample.minimap_label"
area_effect_filter = true
zone = "zones/sample.cszone"
environment = "env/sample.toml"
server = "zones/sample.cszsrv"
minimap = "map/sample.ktx2"
view_factor = 0.2
sun_hour = 23
clock_lock = 86399
clock_lock_date = [4, 3, 2]
weather_lock = 255
minimap_other_nations = false
name_distance = 12.5
name_ranked_unlimited = true
npc_collision = "other_nation"
music_town = 10
music_battle = [10, 11]
preload = ["map/sample.ktx2"]
arrival_notice = false
arrival_warp_list_only = true
room_titles_readable = true
home_nation = 1
hostility = 2
trade_other_nations = true
talk_other_nations = true
tax_nation = 3
tax_castle = 4
tax_town = 5
vote_picture = "map/vote.ktx2"
"#;

const CSV: &str = concat!(
    "id,name,label,minimap_label,area_effect_filter,zone,environment,server,minimap,view_factor,sun_hour,clock_lock,clock_lock_date,weather_lock,",
    "minimap_other_nations,name_distance,name_ranked_unlimited,npc_collision,music_town,music_battle,preload,",
    "arrival_notice,arrival_warp_list_only,room_titles_readable,home_nation,hostility,trade_other_nations,",
    "talk_other_nations,tax_nation,tax_castle,tax_town,vote_picture\n",
    "65535,zone.sample.name,zone.sample.label,zone.sample.minimap_label,true,zones/sample.cszone,env/sample.toml,zones/sample.cszsrv,map/sample.ktx2,",
    "0.2,23,86399,4;3;2,255,false,12.5,true,other_nation,10,10;11,map/sample.ktx2,false,true,true,1,2,true,true,3,4,5,map/vote.ktx2\n",
);

struct LocalAssets;

impl RefResolver for LocalAssets {
    fn table_key(&self, table: &str, key: KeyRef<'_>) -> Lookup {
        if table == "sound" && matches!(key, KeyRef::U32(10 | 11)) {
            Lookup::Found
        } else {
            Lookup::Missing
        }
    }

    fn asset_kind(&self, id: &str) -> AssetLookup<'_> {
        let kind = match id {
            "zones/sample.cszone" | "zones/sample.cszsrv" => "zone",
            "env/sample.toml" => "environment",
            "map/sample.ktx2" | "map/vote.ktx2" => "texture",
            _ => return AssetLookup::Missing,
        };
        AssetLookup::Found { kind }
    }
}

#[test]
fn t_zon_02_all_columns_compile_from_both_sources_and_are_readable() {
    let engine = engine::engine_tables().unwrap();
    assert!(engine.get("sound").is_some());
    let tables = EffectiveTables::engine_only(&engine);
    let schema = tables.schema(ZONES).unwrap();
    let options = SourceOptions {
        table_name: Some(ZONES.to_owned()),
        ..Default::default()
    };
    let toml = compile_with_schema(
        schema,
        "tables/zones.toml",
        TOML.as_bytes(),
        &LocalAssets,
        &options,
    )
    .unwrap();
    let csv =
        compile_with_schema(schema, "tables/zones.csv", CSV.as_bytes(), &LocalAssets, &options).unwrap();
    assert_eq!(toml.bytes, csv.bytes);
    assert!(toml.unchecked.is_empty());
    assert_eq!(schema.columns().len(), 32);

    let zones = Zones::open(&tables, &toml.bytes, 86_400).unwrap();
    assert_eq!(
        zones.table().get(65_535u32).unwrap().get("minimap_label"),
        Some(Value::Text("zone.sample.minimap_label"))
    );
    let row = zones.get(65_535u32).unwrap();
    assert_eq!(row.id, 65_535);
    assert_eq!(row.zone, "zones/sample.cszone");
    assert_eq!(row.environment, "env/sample.toml");
    assert_eq!(row.sun_hour, Some(23));
    assert_eq!(row.clock_lock, Some(86_399));
    assert_eq!(row.clock_lock_date.unwrap().iter().collect::<Vec<_>>(), [4, 3, 2]);
    assert_eq!(row.music_battle.iter().collect::<Vec<_>>(), [10, 11]);
    assert!(row.shares_world_with(&row));
    assert!(matches!(
        Zones::open(&tables, &toml.bytes, 86_399),
        Err(ZonesError::ClockLock { .. })
    ));
}

#[test]
fn t_zon_02_bad_refs_ranges_and_lists_include_source_locations() {
    let engine = engine::engine_tables().unwrap();
    let schema = engine.get(ZONES).unwrap();
    let too_many_tracks = format!("music_battle = [{}]", vec!["10"; 17].join(","));
    let too_many_preloads = format!("preload = [{}]", vec!["\"map/sample.ktx2\""; 257].join(","));
    let cases = [
        ("music_town", "music_town = 10", "music_town = 12"),
        (
            "music_battle",
            "music_battle = [10, 11]",
            "music_battle = [10, 12]",
        ),
        ("id", "id = 65535", "id = 65536"),
        ("view_factor", "view_factor = 0.2", "view_factor = 0.19"),
        ("sun_hour", "sun_hour = 23", "sun_hour = 24"),
        ("sun_hour", "sun_hour = 23", "sun_hour = 0"),
        (
            "clock_lock_date",
            "clock_lock_date = [4, 3, 2]",
            "clock_lock_date = [4, 3]",
        ),
        ("name_distance", "name_distance = 12.5", "name_distance = -0.5"),
        ("music_battle", "music_battle = [10, 11]", &too_many_tracks),
        ("preload", "preload = [\"map/sample.ktx2\"]", &too_many_preloads),
    ];
    for (name, good, bad) in cases {
        let error = compile_with_schema(
            schema,
            "tables/zones.toml",
            TOML.replace(good, bad).as_bytes(),
            &LocalAssets,
            &SourceOptions::default(),
        )
        .unwrap_err();
        let location = error[0].location.unwrap();
        let line = TOML.lines().position(|line| line == good).unwrap() + 1;
        assert_eq!(error[0].column_name.as_deref(), Some(name));
        assert_eq!(location.line, line);
        assert!(location.column >= 1);
        assert!(error[0].to_string().starts_with("tables/zones.toml:"));
    }

    for (column, input) in [
        ("id", CSV.replace("65535,", "0,")),
        ("music_town", CSV.replace(",10,10;11,", ",12,10;11,")),
        ("music_battle", CSV.replace("10;11", &vec!["10"; 17].join(";"))),
    ] {
        let errors = compile_with_schema(
            schema,
            "tables/zones.csv",
            input.as_bytes(),
            &LocalAssets,
            &SourceOptions::default(),
        )
        .unwrap_err();
        assert_eq!(errors[0].column_name.as_deref(), Some(column));
        assert_eq!(errors[0].location.unwrap().line, 2);
        assert!(errors[0].to_string().starts_with("tables/zones.csv:2:"));
    }
}

#[test]
fn t_zon_02_profile_adds_a_column_and_row_defaults_are_used() {
    let engine = engine::engine_tables().unwrap();
    let base = engine.get(ZONES).unwrap();
    let mut columns = base.columns().to_vec();
    columns.push(ColumnDef::scalar("weather_debug", ScalarType::Bool).with_default(false));
    let schema = Schema::new(columns).unwrap();
    let tables = EffectiveTables::build(&engine, BTreeMap::from([(ZONES.to_owned(), schema)])).unwrap();
    let schema = tables.schema(ZONES).unwrap();
    let source = r#"
[[row]]
id = 1
name = "zone.sample.name"
label = "zone.sample.label"
zone = "zones/sample.cszone"
environment = "env/sample.toml"
weather_debug = true
[[row]]
id = 2
name = "zone.other.name"
label = "zone.other.label"
zone = "zones/sample.cszone"
environment = "env/sample.toml"
"#;
    let table = compile_with_schema(
        schema,
        "tables/zones.toml",
        source.as_bytes(),
        &LocalAssets,
        &SourceOptions::default(),
    )
    .unwrap();
    let zones = Zones::open(&tables, &table.bytes, 86_400).unwrap();
    let (a, b) = (zones.get(1u32).unwrap(), zones.get(2u32).unwrap());
    assert!(a.shares_world_with(&b));
    assert!(a.preload.is_empty());
    assert!(a.music_battle.is_empty());
    assert_eq!(a.music_town, None);
    assert_eq!(a.sun_hour, None);
    assert!(a.clock_lock_date.is_none());
    assert_eq!(a.view_factor, 1.0);
    assert_eq!(
        zones.table().get(1u32).unwrap().get("minimap_label"),
        Some(Value::Null)
    );
    assert!(a.minimap_other_nations && a.arrival_notice);
    let debug = zones.table().column::<bool>("weather_debug").unwrap();
    assert_eq!(debug.iter().collect::<Vec<_>>(), [true, false]);
}

#[test]
fn t_zon_02_clock_lock_and_date_must_be_paired() {
    let engine = engine::engine_tables().unwrap();
    let tables = EffectiveTables::engine_only(&engine);
    let schema = tables.schema(ZONES).unwrap();
    for (line, column) in [
        ("clock_lock = 86399\n", "clock_lock"),
        ("clock_lock_date = [4, 3, 2]\n", "clock_lock_date"),
    ] {
        let bytes = compile_with_schema(
            schema,
            "tables/zones.toml",
            TOML.replace(line, "").as_bytes(),
            &LocalAssets,
            &SourceOptions::default(),
        )
        .unwrap()
        .bytes;
        let error = Zones::open(&tables, &bytes, 86_400).unwrap_err();
        assert!(matches!(error, ZonesError::ClockLockPair { missing, .. } if missing == column));
        let diagnostic = error.to_string();
        assert!(diagnostic.contains("tables/zones.cstbl"));
        assert!(diagnostic.contains("row key 65535"));
        assert!(diagnostic.contains(column));
    }
}
