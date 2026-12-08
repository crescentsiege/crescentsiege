//! Engine zone table and profile declarations (ZON-010, ZON-012).

use cs_formats::table::{ColumnDef, ColumnType, FloatType, IntType, KeyType, ScalarType, Schema};

use crate::{DeclareError, EngineTables, Entry, ProfileSchema, ProfileValue, RegisterError, ValueType};

pub use super::render::{FAR as VIEW_DISTANCE_MAX, FOV as CAMERA_FOV, NEAR as CAMERA_NEAR};

pub const ZONES: &str = "zones";
pub const HOSTILITY: &str = "hostility";
pub const LIGHT_SLOTS: &str = "lights.zone_slots";
pub const LIGHT_RANGE: &str = "lights.zone_range";
pub const AREA_STOP_EFFECT: &str = "areas.stop_effect";
pub const AREA_NOTICE_COLOUR: &str = "areas.notice_colour";
pub const BIRD_RATE_KEYS: [&str; 4] = ["birds.rate_x", "birds.rate_z", "birds.rate_y1", "birds.rate_y2"];
pub const OBJECT_CELL_RANGE: &str = "objects.cell_range";
pub const FLAG_CULL_FAR: &str = "flags.cull_far";
pub const FLAG_CULL_RADIUS: &str = "flags.cull_radius";
pub const FLAG_PASS: &str = "flags.pass";
pub const ARRIVAL_COLOUR: &str = "zone.arrival_notice_colour";
pub const ARRIVAL_TIMING: &str = "zone.arrival_notice_timing";
pub const ARRIVAL_CLOCK: &str = "zone.arrival_notice_clock";
pub const VIEW_DISTANCE_MIN: &str = "view.distance_min";

pub const DEFAULT_LIGHT_SLOTS: u16 = 5;
pub const DEFAULT_LIGHT_RANGE: f32 = 100.0;
pub const DEFAULT_NOTICE_COLOUR: u32 = u32::MAX;
pub const DEFAULT_FLAG_CULL_FAR: f64 = 2.0 / 3.0;
pub const DEFAULT_FLAG_CULL_RADIUS: f64 = 66.0;
pub const DEFAULT_BIRD_RATES: [[f64; 3]; 4] = [
    [0.1, 0.2999, 0.0001],
    [0.02, 0.05999, 0.00001],
    [0.35, 0.6499, 0.0001],
    [0.18, 0.5299, 0.0001],
];

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    let white = i64::from(DEFAULT_NOTICE_COLOUR);
    for (key, max, default, description) in [
        (
            LIGHT_SLOTS,
            1024,
            i64::from(DEFAULT_LIGHT_SLOTS),
            "Number of zone light slots.",
        ),
        (
            AREA_STOP_EFFECT,
            white,
            0,
            "Player effect ID to stop in event areas. Zero disables it.",
        ),
        (
            AREA_NOTICE_COLOUR,
            white,
            white,
            "Default RGBA8 event notice colour, red in the lowest byte.",
        ),
        (
            ARRIVAL_COLOUR,
            white,
            white,
            "RGBA8 arrival notice colour, red in the lowest byte.",
        ),
    ] {
        schema.register(Entry::constant(key, ValueType::int(0, max), default, description))?;
    }
    for (key, min, default, description) in [
        (
            LIGHT_RANGE,
            0.0,
            f64::from(DEFAULT_LIGHT_RANGE),
            "Horizontal zone light selection range in metres.",
        ),
        (
            FLAG_CULL_FAR,
            0.0,
            DEFAULT_FLAG_CULL_FAR,
            "Multiplier of the far plane for flag culling.",
        ),
        (
            FLAG_CULL_RADIUS,
            0.0,
            DEFAULT_FLAG_CULL_RADIUS,
            "Multiplier of the flag basis sum for frustum culling.",
        ),
        (
            VIEW_DISTANCE_MIN,
            f64::from(f32::MIN_POSITIVE),
            128.0,
            "Minimum selectable view distance in metres.",
        ),
    ] {
        schema.register(Entry::constant(
            key,
            ValueType::float(min, f64::from(f32::MAX)),
            default,
            description,
        ))?;
    }
    for (key, values, default, description) in [
        (
            FLAG_PASS,
            &["sorted", "objects"][..],
            "sorted",
            "The draw pass that displays flags.",
        ),
        (
            ARRIVAL_CLOCK,
            &["first_frame", "zone_change"][..],
            "first_frame",
            "When the arrival notice timer starts.",
        ),
    ] {
        schema.register(Entry::switch(
            key,
            ValueType::enumeration(values),
            default,
            description,
        ))?;
    }
    schema.register(Entry::constant(
        OBJECT_CELL_RANGE,
        ValueType::list(
            ValueType::enumeration(&["inclusive", "exclusive_high", "exclusive_low"]),
            2,
            2,
        ),
        ProfileValue::List(vec!["inclusive".into(), "inclusive".into()]),
        "Candidate cell boundary handling for the x and z axes, in that order.",
    ))?;
    for (key, default) in BIRD_RATE_KEYS.into_iter().zip(DEFAULT_BIRD_RATES) {
        schema.register(triple(
            key,
            default,
            "Bird phase rates as minimum, maximum and step in radians per second.",
        ))?;
    }
    schema.register(triple(
        ARRIVAL_TIMING,
        [1.5, 3.0, 1.0],
        "Arrival notice fade-in, hold and fade-out in seconds.",
    ))
}

fn triple(key: &str, default: [f64; 3], description: &str) -> Entry {
    Entry::constant(
        key,
        ValueType::list(ValueType::float(0.0, f64::from(f32::MAX)), 3, 3),
        ProfileValue::List(default.into_iter().map(ProfileValue::from).collect()),
        description,
    )
}

pub fn register_tables(tables: &mut EngineTables) -> Result<(), DeclareError> {
    let sound = ScalarType::Ref {
        table: "sound".to_owned(),
        key_type: KeyType::U32,
    };
    let asset = |kind: &str| ScalarType::Asset {
        kinds: vec![kind.to_owned()],
    };
    let flag = |name, default| ColumnDef::scalar(name, ScalarType::Bool).with_default(default);
    let u8_column = |name| ColumnDef::scalar(name, ScalarType::int(IntType::U8));
    let columns = vec![
        ColumnDef::scalar(
            "id",
            ScalarType::Int {
                ty: IntType::U32,
                min: Some(1),
                max: Some(65_535),
            },
        )
        .key(),
        ColumnDef::scalar("name", ScalarType::Text),
        ColumnDef::scalar("label", ScalarType::Text),
        ColumnDef::scalar("minimap_label", ScalarType::Text).nullable(),
        flag("area_effect_filter", false),
        ColumnDef::scalar("zone", asset("zone")),
        ColumnDef::scalar("environment", asset("environment")),
        ColumnDef::scalar("server", asset("zone")).nullable(),
        ColumnDef::scalar("minimap", asset("texture")).nullable(),
        ColumnDef::scalar(
            "view_factor",
            ScalarType::Float {
                ty: FloatType::F32,
                min: Some(f64::from(0.2_f32)),
                max: Some(3.0),
            },
        )
        .with_default(1.0),
        ColumnDef::scalar(
            "sun_hour",
            ScalarType::Int {
                ty: IntType::U8,
                min: Some(1),
                max: Some(23),
            },
        )
        .nullable(),
        ColumnDef::scalar("clock_lock", ScalarType::int(IntType::U32)).nullable(),
        ColumnDef::new(
            "clock_lock_date",
            ColumnType::Array {
                item: ScalarType::int(IntType::U64),
                len: 3,
            },
        )
        .nullable(),
        u8_column("weather_lock").nullable(),
        flag("minimap_other_nations", true),
        ColumnDef::scalar(
            "name_distance",
            ScalarType::Float {
                ty: FloatType::F32,
                min: Some(0.0),
                max: None,
            },
        )
        .with_default(0.0),
        flag("name_ranked_unlimited", false),
        ColumnDef::scalar(
            "npc_collision",
            ScalarType::Enum {
                values: vec!["all".to_owned(), "other_nation".to_owned()],
            },
        )
        .with_default("all"),
        ColumnDef::scalar("music_town", sound.clone()).nullable(),
        ColumnDef::new(
            "music_battle",
            ColumnType::List {
                item: sound,
                max_items: 16,
            },
        )
        .with_default(Vec::<u32>::new()),
        ColumnDef::new(
            "preload",
            ColumnType::List {
                item: ScalarType::Asset { kinds: Vec::new() },
                max_items: 256,
            },
        )
        .with_default(Vec::<String>::new()),
        flag("arrival_notice", true),
        flag("arrival_warp_list_only", false),
        flag("room_titles_readable", false),
        u8_column("home_nation").with_default(0),
        u8_column("hostility").nullable(),
        flag("trade_other_nations", false),
        flag("talk_other_nations", false),
        u8_column("tax_nation").with_default(0),
        u8_column("tax_castle").with_default(0),
        u8_column("tax_town").with_default(0),
        ColumnDef::scalar("vote_picture", asset("texture")).nullable(),
    ];
    let schema = Schema::new(columns).map_err(|error| DeclareError::Schema {
        table: ZONES.to_owned(),
        error,
    })?;
    tables.declare(ZONES, schema)?;

    let policy = |name, values: &[&str], default| {
        ColumnDef::scalar(
            name,
            ScalarType::Enum {
                values: values.iter().map(|value| (*value).to_owned()).collect(),
            },
        )
        .with_default(default)
    };
    let hostility = Schema::new(vec![
        ColumnDef::scalar(
            "id",
            ScalarType::Int {
                ty: IntType::U32,
                min: Some(0),
                max: Some(i128::from(u8::MAX)),
            },
        )
        .key(),
        policy(
            "players",
            &[
                "never",
                "other_nation",
                "all",
                "not_clan",
                "not_alliance",
                "not_party",
                "not_team",
            ],
            "never",
        ),
        policy(
            "npcs",
            &["never", "other_nation", "nation_zero", "not_nation_npc", "all"],
            "other_nation",
        ),
        flag("opponent", true),
        ColumnDef::new(
            "neutral_nations",
            ColumnType::List {
                item: ScalarType::int(IntType::U8),
                max_items: 8,
            },
        )
        .with_default(Vec::<u8>::new()),
    ])
    .map_err(|error| DeclareError::Schema {
        table: HOSTILITY.to_owned(),
        error,
    })?;
    tables.declare(HOSTILITY, hostility)
}
