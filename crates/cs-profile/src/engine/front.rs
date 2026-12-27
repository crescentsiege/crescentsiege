//! Front-end profile formats, camera paths and creation tables.
//!
//! Screen mappings use a window table such as `[login]`, with concrete roles or quoted role-family
//! keys. Message mappings accept dotted role keys with a string ID or a table with `text` and
//! optional `title`. Camera and scene links use full profile asset IDs.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use cs_formats::layout::registry::WindowRegistry;
use cs_formats::table::{ColumnDef, ColumnType, IntType, KeyType, ScalarType, Schema, Table, Value, ids};
use toml::{Table as Doc, Value as Field};

use crate::load::{Resolved, walk};

use crate::{
    DeclareError, EngineTables, Entry, LoadError, MAX_FILE_BYTES, Problem, ProblemKind, Profile,
    ProfileSchema, ProfileSource, ProfileValue, RegisterError, ValueType,
};

pub const FRONT_FILE: &str = "profile/front/front.toml";
pub const SPLASH_FILE: &str = "profile/front/splash.toml";
pub const LOADING_FILE: &str = "profile/front/loading.toml";
pub const SCREENS_FILE: &str = "profile/ui/screens.toml";
pub const MESSAGES_FILE: &str = "profile/front/messages.toml";
pub const SCENES_PREFIX: &str = "profile/front/scenes/";
pub const CAMERA_PREFIX: &str = "profile/front/camera/";
pub const DEFAULT_CHARACTER_SLOTS: u8 = 3;
pub const MAX_CHARACTER_SLOTS: u8 = 16;
pub const MAX_WORLDS: usize = 64;
pub const MAX_NOTICES: usize = 3;
/// GST-040A: the scene descriptor name drawn behind the login screen.
pub const LOGIN_SCENE: &str = "front.login.scene";
/// GST-040A: the most `images` and `figures` rows a scene descriptor holds.
pub const MAX_SCENE_IMAGES: usize = 16;
pub const MAX_SCENE_FIGURES: usize = 16;

/// GST-040A: the asset ID of the scene descriptor `front.login.scene` names, `profile/front/scenes/<name>.toml`;
/// `None` when the setting is empty.
pub fn login_scene(profile: &Profile) -> Option<String> {
    profile
        .str(LOGIN_SCENE)
        .filter(|name| !name.is_empty())
        .map(|name| format!("{SCENES_PREFIX}{name}.toml"))
}

/// GST-114A: `overlay` (GST-114) or `screen`, character creation as its own screen.
pub const CREATE_FORM: &str = "front.create.form";
/// GST-114A: the create screen's model framing, in place of `iwn.preview` (IWN-023).
pub const CREATE_PREVIEW: &str = "front.create.preview";
/// GST-114A: the create screen's role for the area its model is drawn in.
pub const PREVIEW_AREA: &str = "preview_area";

/// GST-100A, GST-100B: `bar` (GST-100), `corners`, the older select window, or `groups`, a window placed part by part.
pub const SELECT_FORM: &str = "front.select.form";
/// GST-100B: the parts of a select window in groups, placed one by one in list order.
pub const SELECT_GROUPS: &str = "front.select.groups";
/// GST-100B: the most `front.select.groups` entries.
pub const MAX_SELECT_GROUPS: u32 = 16;
/// GST-120A: the rate, in radians a second, at which a held `turn_left` or `turn_right` turns the create preview.
pub const CREATE_TURN_RATE: &str = "front.create.turn_rate";
/// GST-120A: the create overlay's optional buttons that turn the preview while held.
pub const TURN_LEFT: &str = "turn_left";
pub const TURN_RIGHT: &str = "turn_right";
/// GST-100 (Q-2275): how many times a frame the `character_select` window is drawn, 1 or 2.
pub const SELECT_DRAWS: &str = "front.select.draws";
/// GST-092A: the string of the one information text for a used slot (arguments `level`, `class`, `name`).
pub const SELECT_INFO: &str = "front.select.info";
/// GST-092A: the string of the one information text for an empty slot.
pub const SELECT_EMPTY_HINT: &str = "front.select.empty_hint";
/// GST-092A: the select window's role for its one information text.
pub const SELECT_INFO_ROLE: &str = "info";

/// GST-052B: `panels` (GST-052) or `classic`, the account bar whose world list and notices slide in after a login.
pub const LOGIN_FORM: &str = "front.login.form";
/// GST-052B: the classic login's world-list group, which drops in from the top edge.
pub const WORLD_PANEL: &str = "world_panel";
/// GST-052B: the classic login's copyright line, shown from the login on (nullable).
pub const RIGHTS: &str = "rights";
/// GST-050A: `server` keeps the order `ServerList` gives; `population` sorts the worlds lightest first.
pub const WORLD_LIST_ORDER: &str = "front.world_list.order";
/// GST-054A: the first notice sent goes in the last box and the others move up one.
pub const NOTICE_FIRST_LAST: &str = "front.notice.first_last";
/// GST-071A: nation select shows one page per nation.
pub const NATION_PAGES: &str = "front.nation.pages";
/// GST-071A: the seconds a page turn takes.
pub const NATION_PAGE_FADE: &str = "front.nation.page_fade";

/// GST-052B: whether the login is the classic one (`front.login.form = "classic"`).
pub fn login_classic(profile: &Profile) -> bool {
    profile.str(LOGIN_FORM) == Some("classic")
}

/// GST-071A: whether nation select shows one page per nation (`front.nation.pages`).
pub fn nation_pages(profile: &Profile) -> bool {
    profile.bool(NATION_PAGES) == Some(true)
}

/// GST-100A: whether the select window is the older one (`front.select.form = "corners"`).
pub fn select_corners(profile: &Profile) -> bool {
    profile.str(SELECT_FORM) == Some("corners")
}

/// GST-100B: whether the select window is placed part by part (`front.select.form = "groups"`).
pub fn select_in_groups(profile: &Profile) -> bool {
    profile.str(SELECT_FORM) == Some("groups")
}

/// GST-100B: a `front.select.groups` entry. The control at `path` (w × h its authored size, its width first set to
/// ⌊`width` × W⌋ for an image with `width`) goes to x = ⌊ax × W − px × w⌋ + offset x, y = ⌊ay × H − py × h⌋ +
/// offset y, its children moving with it.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct SelectGroup {
    pub path: String,
    pub at: [f64; 2],
    pub pivot: [f64; 2],
    #[serde(default)]
    pub offset: [i32; 2],
    #[serde(default)]
    pub width: Option<f64>,
}

impl SelectGroup {
    /// The profile's `front.select.groups`, in list order (empty by default).
    pub fn list(profile: &Profile) -> Vec<Self> {
        super::profile_fields::read(profile, SELECT_GROUPS).unwrap_or_default()
    }
}

fn select_group_type() -> ValueType {
    let fraction = || ValueType::float(f32::MIN.into(), f32::MAX.into());
    super::profile_fields::record(
        &[
            ("path", ValueType::string(255)),
            ("at", ValueType::list(fraction(), 2, 2)),
            ("pivot", ValueType::list(fraction(), 2, 2)),
        ],
        &[
            ("offset", ValueType::list(ValueType::int(-4096, 4096), 2, 2)),
            ("width", ValueType::float(0.0, 1.0)),
        ],
    )
}

/// GST-120A: `front.create.turn_rate`, radians a second.
pub fn create_turn_rate(profile: &Profile) -> f32 {
    profile.float(CREATE_TURN_RATE).unwrap_or(1.5) as f32
}

/// GST-100 (Q-2275): how many times a frame the `character_select` window is drawn (`front.select.draws`): 2 draws it
/// once just before the UI pass and again in its place in it.
pub fn select_draws(profile: &Profile) -> u8 {
    profile
        .int(SELECT_DRAWS)
        .and_then(|draws| u8::try_from(draws).ok())
        .unwrap_or(1)
}

/// GST-092A: whether the select window binds `info`, which then takes the place of GST-092's three texts.
pub fn select_info_bound(profile: &Profile) -> bool {
    screen_path(profile, "character_select", SELECT_INFO_ROLE).is_some_and(|path| !path.is_empty())
}

/// GST-114A: whether character creation is its own screen (`front.create.form = "screen"`).
pub fn create_screen(profile: &Profile) -> bool {
    profile.str(CREATE_FORM) == Some("screen")
}

/// GST-114A: the create screen's model framing, drawn by IWN-023's rule with these values in place of
/// `iwn.preview`'s: the fitted height is F = h × `fit` + `margin` (metres, h the model height), viewed down by
/// `pitch` degrees, turned by `turn` degrees in IWN-023's sense, and lit by `light`.
#[derive(Debug, Clone, Copy, PartialEq, serde::Deserialize)]
pub struct CreatePreviewSettings {
    pub fit: f32,
    pub margin: f32,
    pub pitch: f32,
    pub turn: f32,
    #[serde(default)]
    pub filter: super::items_ui::PreviewFilter,
    pub light: super::merchant_profile::PreviewLight,
}

impl CreatePreviewSettings {
    pub fn from_profile(profile: &Profile) -> Option<Self> {
        super::profile_fields::read(profile, CREATE_PREVIEW)
    }
}

fn create_preview_type() -> ValueType {
    let positive = ValueType::float(f64::from(f32::from_bits(1)), f32::MAX.into());
    let degrees = ValueType::float(f32::MIN.into(), f32::MAX.into());
    super::profile_fields::record(
        &[
            ("fit", positive),
            ("margin", ValueType::float(0.0, f32::MAX.into())),
            ("pitch", degrees.clone()),
            ("turn", degrees),
            ("light", super::merchant_profile::preview_light_type()),
        ],
        &[(
            "filter",
            ValueType::enumeration(&super::items_ui::PreviewFilter::NAMES),
        )],
    )
}

fn create_preview_default() -> ProfileValue {
    ProfileValue::Record(BTreeMap::from([
        ("fit".into(), 1.38.into()),
        ("margin".into(), 0.0.into()),
        ("pitch".into(), 11.31.into()),
        ("turn".into(), (-18.0).into()),
        ("filter".into(), "point".into()),
        (
            "light".into(),
            ProfileValue::Record(BTreeMap::from([
                ("position".into(), vec![0.0, 2.0, 10.0].into()),
                ("colour".into(), 0xFFDC_FFDC_i64.into()),
                ("attenuation".into(), 0.5.into()),
                ("range".into(), 100.0.into()),
            ])),
        ),
    ]))
}

pub const CREATE_CHECKS: &[&str] = &[
    "name_empty",
    "name_length",
    "name_charset",
    "name_forbidden",
    "name_blocked",
    "race_unset",
    "class_unset",
    "points_left",
];
pub const LOADING_PHASES: &[&str] = &[
    "start",
    "effects",
    "zone",
    "terrain_alloc",
    "terrain_patches",
    "grass",
    "terrain_tiles",
    "terrain_lightmap",
    "water",
    "colour_map",
    "objects",
    "object_effects",
    "characters",
    "world_data",
];

pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    let argb = || ValueType::int(0, i64::from(u32::MAX));
    let pixel_pair = || ValueType::list(ValueType::int(-4096, 4096), 2, 2);
    for entry in [
        Entry::constant(
            "characters.slots",
            ValueType::int(1, i64::from(MAX_CHARACTER_SLOTS)),
            DEFAULT_CHARACTER_SLOTS,
            "Character slots per account and world.",
        ),
        Entry::switch(
            "characters.one_nation_per_account",
            ValueType::Bool,
            false,
            "Limit each account to one nation per world.",
        ),
        Entry::constant(
            "front.default_nation",
            ValueType::int(1, 255),
            1,
            "Nation used by front-end windows. An absent key selects the first nation row.",
        ),
        Entry::constant(
            "front.connect_timeout",
            ValueType::float(1.0, 120.0),
            15.0,
            "Connection timeout in seconds.",
        ),
        Entry::switch(
            "front.login.random_nation_layout",
            ValueType::Bool,
            false,
            "Randomize the login window's nation variant.",
        ),
        Entry::constant(
            "front.login.account_max_bytes",
            ValueType::int(1, 128),
            20,
            "Maximum account name length in bytes.",
        ),
        Entry::constant(
            "front.login.password_max_bytes",
            ValueType::int(1, 128),
            128,
            "Maximum password length in bytes.",
        ),
        Entry::switch(
            "front.login.options_confirm",
            ValueType::Bool,
            false,
            "Confirm before opening login options.",
        ),
        Entry::switch(
            "front.login.homepage_exits",
            ValueType::Bool,
            true,
            "Quit after opening the homepage.",
        ),
        Entry::constant(
            "front.login.timeout",
            ValueType::float(0.0, 86_400.0),
            600.0,
            "Login timeout in seconds.",
        ),
        Entry::switch(
            "front.login.keep_credentials",
            ValueType::Bool,
            true,
            "Keep credentials for a login retry.",
        ),
        Entry::constant(
            "front.login.retry_delay",
            ValueType::float(0.0, 60.0),
            2.0,
            "Login retry delay in seconds.",
        ),
        Entry::switch(
            "front.login.hide_window_on_ban",
            ValueType::Bool,
            false,
            "Hide the login window when banned.",
        ),
        Entry::switch(
            "front.login.centre_panels",
            ValueType::Bool,
            false,
            "Centre the account panel and the world list in the viewport.",
        ),
        Entry::switch(
            LOGIN_FORM,
            ValueType::enumeration(&["panels", "classic"]),
            "panels",
            "The login panels or the classic account bar with the world list and notices sliding in (GST-052B).",
        ),
        Entry::binding(
            LOGIN_SCENE,
            ValueType::string(64),
            "",
            "Scene descriptor drawn behind the login screen; empty for none (GST-040A).",
        ),
        Entry::switch(
            WORLD_LIST_ORDER,
            ValueType::enumeration(&["server", "population"]),
            "server",
            "The order of the world list: as the server sends it, or lightest population first (GST-050A).",
        ),
        Entry::constant(
            "front.world_list.separator",
            ValueType::string(4),
            "",
            "World group separator.",
        ),
        Entry::constant(
            "front.world_list.max_groups",
            ValueType::int(1, 64),
            20,
            "Maximum world groups shown.",
        ),
        Entry::constant(
            "front.world_list.offset_x",
            ValueType::int(-4096, 4096),
            20,
            "Group row horizontal offset.",
        ),
        Entry::constant(
            "front.world_list.colour",
            argb(),
            0xffff_ffffu32,
            "Unselected world group colour.",
        ),
        Entry::constant(
            "front.world_list.selected_colour",
            argb(),
            0xff00_ff00u32,
            "Selected world group colour.",
        ),
        Entry::constant(
            "front.introduction.offset",
            pixel_pair(),
            vec![-25, 30],
            "Introduction offset in pixels.",
        ),
        Entry::binding(
            "front.introduction.default",
            ValueType::string(255),
            "front.introduction.default",
            "Default introduction string.",
        ),
        Entry::constant(
            "front.notice.separator",
            ValueType::string(4),
            "#",
            "Notice item separator.",
        ),
        Entry::switch(
            NOTICE_FIRST_LAST,
            ValueType::Bool,
            false,
            "Show the first notice in the last box and the others one box up (GST-054A).",
        ),
        Entry::constant(
            "front.world_entry.origin",
            pixel_pair(),
            vec![-40, -245],
            "World entry origin in pixels.",
        ),
        Entry::constant(
            "front.world_entry.group_step",
            ValueType::int(-1024, 1024),
            25,
            "World group spacing.",
        ),
        Entry::constant(
            "front.world_entry.entry_step",
            ValueType::int(-1024, 1024),
            24,
            "World row spacing.",
        ),
        Entry::switch(
            "front.nation_select",
            ValueType::enumeration(&["auto", "always", "never"]),
            "auto",
            "When to show nation selection.",
        ),
        Entry::switch(
            NATION_PAGES,
            ValueType::Bool,
            false,
            "Show nation selection as one page per nation (GST-071A).",
        ),
        Entry::constant(
            NATION_PAGE_FADE,
            ValueType::float(0.0, 60.0),
            3.0,
            "Seconds a nation page turn takes (GST-071A).",
        ),
        Entry::binding(
            "front.select.level",
            ValueType::string(255),
            "front.select.level",
            "Character level string.",
        ),
        Entry::switch(
            "front.select.delete",
            ValueType::enumeration(&["disabled", "confirm_name"]),
            "confirm_name",
            "Character deletion mode.",
        ),
        Entry::switch(
            "front.select.handover",
            ValueType::enumeration(&["clip_end", "fade_end", "both"]),
            "clip_end",
            "When to start loading the world.",
        ),
        Entry::switch(
            "front.select.select_or_create",
            ValueType::Bool,
            false,
            "Whether the select bar may leave out its start control (GST-104A).",
        ),
        Entry::switch(
            SELECT_FORM,
            ValueType::enumeration(&["bar", "corners", "groups"]),
            "bar",
            "The select bar, the older select window with its buttons in the corners (GST-100A), or a window placed \
             part by part (GST-100B).",
        ),
        Entry::constant(
            SELECT_GROUPS,
            ValueType::list(select_group_type(), 0, MAX_SELECT_GROUPS),
            ProfileValue::List(Vec::new()),
            "The parts of a select window in groups, placed one by one in list order (GST-100B).",
        ),
        Entry::constant(
            SELECT_DRAWS,
            ValueType::int(1, 2),
            1,
            "How many times a frame the select window is drawn (GST-100).",
        ),
        Entry::binding(
            SELECT_INFO,
            ValueType::string(255),
            SELECT_INFO,
            "The one information text for a used slot (GST-092A).",
        ),
        Entry::binding(
            SELECT_EMPTY_HINT,
            ValueType::string(255),
            SELECT_EMPTY_HINT,
            "The one information text for an empty slot (GST-092A).",
        ),
        Entry::constant(
            "front.create.slide.speed",
            ValueType::float(1.0, 100_000.0),
            1300.0,
            "Create slide speed in pixels per second.",
        ),
        Entry::constant(
            "front.create.slide.min_step",
            ValueType::float(0.0, 1000.0),
            2.0,
            "Minimum create slide step in pixels.",
        ),
        Entry::constant(
            "front.create.slide.lead",
            ValueType::enumeration(SLIDE_GROUPS),
            "race_group",
            "Group controlling the slide duration.",
        ),
        Entry::constant(
            CREATE_TURN_RATE,
            ValueType::float(0.0, 20.0),
            1.5,
            "Radians a second a held turn button turns the create preview (GST-120A).",
        ),
        Entry::constant(
            "front.create.help_colour",
            argb(),
            0xffff_ff00u32,
            "Creation help text colour.",
        ),
        Entry::switch(
            CREATE_FORM,
            ValueType::enumeration(&["overlay", "screen"]),
            "overlay",
            "Character creation over the selection scene or as its own screen (GST-114A).",
        ),
        Entry::constant(
            CREATE_PREVIEW,
            create_preview_type(),
            create_preview_default(),
            "Framing and light of the create screen's model (GST-114A).",
        ),
        Entry::constant(
            "front.create.checks",
            ValueType::list(
                ValueType::enumeration(CREATE_CHECKS),
                0,
                CREATE_CHECKS.len() as u32,
            ),
            CREATE_CHECKS.to_vec(),
            "Ordered local creation checks.",
        ),
        Entry::constant(
            "front.loading.version_position",
            pixel_pair(),
            vec![10, 10],
            "Loading version offset in pixels.",
        ),
        Entry::binding(
            "front.loading.version",
            ValueType::string(255),
            "front.loading.version",
            "Loading version string.",
        ),
        Entry::switch(
            "front.loading.version_source",
            ValueType::enumeration(&["build", "content", "fixed"]),
            "build",
            "Source of the loading version number.",
        ),
        Entry::constant(
            "front.loading.version_value",
            ValueType::string(32),
            "",
            "Fixed loading version label.",
        ),
    ] {
        schema.register(entry)?;
    }
    for (band, level) in [("low", 1), ("medium", 4), ("high", 8), ("full", 12)] {
        schema.register(Entry::constant(
            &format!("front.world_entry.gauge.{band}"),
            ValueType::int(1, 64),
            level,
            "Number of world population gauge marks.",
        ))?;
    }
    Ok(())
}

pub(crate) fn declare(
    tables: &mut EngineTables,
    name: &str,
    columns: Vec<ColumnDef>,
) -> Result<(), DeclareError> {
    let schema = Schema::new(columns).map_err(|error| DeclareError::Schema {
        table: name.to_owned(),
        error,
    })?;
    tables.declare(name, schema)
}

pub(crate) fn list_column(name: &str, item: ScalarType, max_items: u32) -> ColumnDef {
    ColumnDef::new(name, ColumnType::List { item, max_items })
}

pub fn register_tables(tables: &mut EngineTables) -> Result<(), DeclareError> {
    use IntType::{I32, U8, U16, U32};
    let int = |name, ty| ColumnDef::scalar(name, ScalarType::int(ty));
    let bounded = |name, ty, min, max| {
        ColumnDef::scalar(
            name,
            ScalarType::Int {
                ty,
                min: Some(min),
                max: Some(max),
            },
        )
    };
    let text = |name| ColumnDef::scalar(name, ScalarType::Text);
    let asset = |name, kind: &str| {
        ColumnDef::scalar(
            name,
            ScalarType::Asset {
                kinds: vec![kind.to_owned()],
            },
        )
        .nullable()
    };
    let reference = |name, table: &str| {
        ColumnDef::scalar(
            name,
            ScalarType::Ref {
                table: table.to_owned(),
                key_type: KeyType::U32,
            },
        )
    };
    // TBL-004 uses u32 keys for the narrower IDs. The column ranges preserve the front-end limits.
    let small_id = || bounded("id", U32, 0, i128::from(u16::MAX)).key();
    let id = || int("id", U32).key();
    declare(
        tables,
        "nations",
        vec![
            bounded("id", U32, 1, 255).key(),
            text("name"),
            text("history").nullable(),
            text("create_text").nullable(),
            text("king_label").nullable(),
            asset("select_scene", "profile"),
        ],
    )?;
    declare(
        tables,
        "races",
        vec![
            small_id(),
            reference("nation", "nations"),
            text("name"),
            text("help").nullable(),
            reference("default_class", "classes"),
            int("looks", U32),
            asset("select_character", "character"),
            bounded("face_count", U8, 1, 100).with_default(1u8),
            bounded("hair_count", U8, 0, 100).with_default(0u8),
        ],
    )?;
    declare(
        tables,
        "classes",
        vec![
            small_id(),
            int("nation", U8).nullable(),
            text("name"),
            text("help").nullable(),
            reference("line", "classes").nullable(),
            int("create_slot", U8).nullable(),
            list_column("favoured", ScalarType::int(U16), 8).with_default(Vec::<u16>::new()),
        ],
    )?;
    declare(
        tables,
        "creation_stats",
        vec![
            small_id(),
            text("name"),
            text("help").nullable(),
            ColumnDef::scalar("ui_key", ScalarType::String { max_len: 16 }),
            int("order", U8),
        ],
    )?;
    declare(
        tables,
        "creation",
        vec![
            id(),
            reference("race", "races"),
            reference("class", "classes"),
            list_column("base", ScalarType::int(I32), 8),
            int("points", U16),
            int("looks", U32).nullable(),
            int("right_hand", U32),
            int("left_hand", U32),
            list_column("parts", ScalarType::int(U32), 32),
        ],
    )?;
    declare(
        tables,
        "race_looks",
        vec![
            id(),
            reference("race", "races"),
            reference("line", "classes"),
            int("looks", U32),
        ],
    )?;
    declare(
        tables,
        SELECT_RIGS,
        vec![
            id(),
            reference("race", "races"),
            reference("line", "classes"),
            ColumnDef::scalar(
                "character",
                ScalarType::Asset {
                    kinds: vec!["character".to_owned()],
                },
            ),
            list_column(
                "plugs",
                ScalarType::Asset {
                    kinds: vec!["plug".to_owned()],
                },
                MAX_RIG_PLUGS,
            )
            .with_default(Vec::<String>::new()),
        ],
    )
}

pub(crate) fn key_error(file: &str, key: &str, message: impl Into<String>) -> Problem {
    Problem::key(file, key, ProblemKind::Invalid(message.into()))
}

pub(crate) fn parse_document(file: &str, bytes: &[u8]) -> Checked<Doc> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(Box::new(Problem::file(
            file,
            ProblemKind::Invalid("profile file exceeds the byte limit".into()),
        )));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|err| Box::new(Problem::file(file, ProblemKind::Syntax(err.to_string()))))?;
    toml::from_str(text).map_err(|err| Box::new(Problem::file(file, ProblemKind::Syntax(err.to_string()))))
}

/// Paths are relative to a layout root and retain the case of the layout's IDs.
pub fn valid_control_path(path: &str) -> bool {
    path.is_empty()
        || path
            .split('/')
            .all(|id| !id.is_empty() && !id.chars().any(char::is_control))
}

pub(crate) fn word(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

pub(crate) struct Check<'a> {
    pub file: &'a str,
    pub key: String,
}

impl<'a> Check<'a> {
    pub fn root(file: &'a str) -> Self {
        Self {
            file,
            key: String::new(),
        }
    }

    pub fn at(&self, field: impl std::fmt::Display) -> Self {
        Self {
            file: self.file,
            key: if self.key.is_empty() {
                field.to_string()
            } else {
                format!("{}.{field}", self.key)
            },
        }
    }

    pub fn require(&self, valid: bool, message: &str) -> Checked {
        if valid { Ok(()) } else { Err(self.error(message)) }
    }

    pub fn error(&self, message: impl Into<String>) -> Box<Problem> {
        Box::new(key_error(self.file, &self.key, message))
    }

    pub fn fields(&self, table: &Doc, allowed: &[&str]) -> Checked {
        if let Some(key) = table.keys().find(|key| !allowed.contains(&key.as_str())) {
            return Err(self.at(key).error("unknown key"));
        }
        Ok(())
    }

    pub fn get<'v>(&self, table: &'v Doc, key: &str) -> Checked<&'v Field> {
        table
            .get(key)
            .ok_or_else(|| self.at(key).error("missing required key"))
    }

    pub fn table<'v>(&self, value: &'v Field) -> Checked<&'v Doc> {
        value.as_table().ok_or_else(|| self.error("expected a table"))
    }

    pub fn string<'v>(&self, value: &'v Field) -> Checked<&'v str> {
        value.as_str().ok_or_else(|| self.error("expected a string"))
    }

    pub fn named<'v>(&self, table: &'v Doc, key: &str) -> Checked<&'v str> {
        self.at(key).string(self.get(table, key)?)
    }

    pub fn one_of(&self, value: &Field, choices: &[&str]) -> Checked {
        self.require(
            choices.contains(&self.string(value)?),
            &format!("expected one of {}", choices.join(", ")),
        )
    }

    pub fn int(&self, value: &Field, min: i64, max: i64) -> Checked<i64> {
        value
            .as_integer()
            .filter(|n| (min..=max).contains(n))
            .ok_or_else(|| self.error(format!("expected an integer in {min}..={max}")))
    }

    pub fn number(&self, value: &Field, min: f64, max: f64) -> Checked<f64> {
        value
            .as_float()
            .or_else(|| value.as_integer().map(|n| n as f64))
            .filter(|n| (min..=max).contains(n))
            .ok_or_else(|| self.error(format!("expected a finite number in {min}..={max}")))
    }

    pub fn array<'v>(&self, value: &'v Field, min: usize, max: usize) -> Checked<&'v [Field]> {
        value
            .as_array()
            .filter(|a| (min..=max).contains(&a.len()))
            .map(Vec::as_slice)
            .ok_or_else(|| self.error(format!("expected an array with {min} to {max} elements")))
    }

    pub fn vector<const N: usize>(&self, value: &Field, min: f64, max: f64) -> Checked<[f64; N]> {
        let mut out = [0.0; N];
        for (index, (item, output)) in self.array(value, N, N)?.iter().zip(&mut out).enumerate() {
            *output = self.at(index).number(item, min, max)?;
        }
        Ok(out)
    }

    pub fn path(&self, value: &Field) -> Checked {
        self.require(valid_control_path(self.string(value)?), "invalid control path")
    }

    pub fn text(&self, value: &Field) -> Checked {
        self.require(ids::is_valid_string_id(self.string(value)?), "invalid string ID")
    }

    pub fn asset(&self, value: &Field) -> Checked {
        self.require(ids::is_valid_asset_id(self.string(value)?), "invalid asset ID")
    }

    pub fn window(&self, value: &Field, windows: &WindowRegistry) -> Checked {
        let name = self.string(value)?;
        self.require(windows.contains_key(name), &format!("unknown window {name:?}"))
    }
}

pub(crate) type Checked<T = ()> = Result<T, Box<Problem>>;
const F32_MAX: f64 = f32::MAX as f64;
const SLIDE_GROUPS: &[&str] = &["race_group", "class_group", "name_group"];

/// A validated GST-083 camera path. The tracks can end at different times.
#[derive(Debug, Clone, PartialEq)]
pub struct CameraPath {
    pub keys_per_second: f64,
    pub eye: Vec<[f32; 3]>,
    pub look_at: Vec<[f32; 3]>,
    pub up: [f32; 3],
}

impl CameraPath {
    pub fn parse(file: &str, bytes: &[u8]) -> Result<Self, LoadError> {
        parse_document(file, bytes)
            .and_then(|doc| Self::from_document(file, &doc))
            .map_err(|problem| LoadError {
                problems: vec![*problem],
            })
    }

    fn from_document(file: &str, doc: &Doc) -> Checked<Self> {
        let check = Check::root(file);
        check.fields(doc, &["format", "keys_per_second", "eye", "look_at", "up"])?;
        check.at("format").int(check.get(doc, "format")?, 1, 1)?;
        let track = |key| {
            let at = check.at(key);
            at.array(check.get(doc, key)?, 1, 4096)?
                .iter()
                .enumerate()
                .map(|(i, value)| {
                    at.at(i)
                        .vector::<3>(value, -F32_MAX, F32_MAX)
                        .map(|v| v.map(|x| x as f32))
                })
                .collect::<Checked<Vec<_>>>()
        };
        let up = match doc.get("up") {
            Some(value) => check
                .at("up")
                .vector::<3>(value, -F32_MAX, F32_MAX)?
                .map(|x| x as f32),
            None => [0.0, 1.0, 0.0],
        };
        check
            .at("up")
            .require(up.iter().any(|n| *n != 0.0), "up must be nonzero")?;
        Ok(Self {
            keys_per_second: check.at("keys_per_second").number(
                check.get(doc, "keys_per_second")?,
                1.0,
                240.0,
            )?,
            eye: track("eye")?,
            look_at: track("look_at")?,
            up,
        })
    }

    pub fn duration(&self) -> f64 {
        self.eye.len().max(self.look_at.len()) as f64 / self.keys_per_second
    }

    pub fn sample(&self, seconds: f64) -> ([f32; 3], [f32; 3]) {
        let t = (seconds * self.keys_per_second).max(0.0);
        let index = t.floor() as usize;
        let fraction = t.fract();
        let sample =
            |track: &[[f32; 3]]| match (track.get(index), track.get(index.saturating_add(1)), track.last()) {
                (Some(a), Some(b), _) => std::array::from_fn(|axis| {
                    let a = f64::from(a.get(axis).copied().unwrap_or_default());
                    let b = f64::from(b.get(axis).copied().unwrap_or_default());
                    (a + (b - a) * fraction) as f32
                }),
                (_, _, Some(last)) => *last,
                _ => [0.0; 3],
            };
        (sample(&self.eye), sample(&self.look_at))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageStyle {
    Wait,
    Ok,
    Cancel,
    YesNo,
    OkCancel,
    YesNoEntry,
    RenameWindow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageBehaviour {
    None,
    Quit,
    Options,
    RetryLogin,
    ConfirmNation,
    DeleteCharacter,
    Disconnect,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageRole {
    pub name: &'static str,
    pub style: MessageStyle,
    pub behaviour: MessageBehaviour,
    pub arguments: &'static [&'static str],
}

macro_rules! message_catalogue {
    ($(($style:ident, $behaviour:ident, $arguments:expr) => [$($role:literal),+]),+ $(,)?) => {
        &[$($(MessageRole { name: $role, style: MessageStyle::$style, behaviour: MessageBehaviour::$behaviour, arguments: $arguments },)+)+]
    };
}

pub const MESSAGE_ROLES: &[MessageRole] = message_catalogue![
    (Ok, Quit, &[]) => ["startup.outdated", "startup.use_launcher", "startup.invalid_data", "login.timeout", "select.blocked", "connection.lost"],
    (Wait, None, &[]) => ["login.connecting", "world.connecting"],
    (Ok, Quit, &["server", "code"]) => ["login.connect_failed", "world.connect_failed"],
    (Ok, None, &[]) => [
        "login.full", "login.maintenance", "login.refused", "login.bad_credentials",
        "register.ok", "register.name_taken", "register.name_invalid", "register.password_weak", "register.disabled", "register.rate_limited",
        "world.full", "world.closed", "world.maintenance", "world.banned", "select.no_free_slot", "select.delete_disabled",
        "create.name_empty", "create.name_charset", "create.name_forbidden", "create.name_blocked", "create.name_length", "create.race_unset", "create.class_unset",
        "create.points_left", "create.name_taken", "create.name_invalid", "create.slot_used", "create.not_allowed", "create.refused"
    ],
    (Ok, Quit, &["until"]) => ["login.banned"],
    (YesNo, RetryLogin, &[]) => ["login.already_online"],
    (Ok, None, &["seconds"]) => ["login.rate_limited"],
    (YesNo, Options, &[]) => ["login.options"],
    (Ok, None, &["server", "code"]) => ["world.login_failed"],
    (YesNo, ConfirmNation, &[]) => ["nation.confirm"],
    (YesNo, Quit, &[]) => ["select.exit"],
    (YesNoEntry, DeleteCharacter, &["name"]) => ["select.delete_prompt"],
    (Ok, None, &["code"]) => ["select.delete_failed.name_mismatch", "select.delete_failed.not_found", "select.delete_failed.level_too_high", "select.delete_failed.not_allowed"],
    (RenameWindow, None, &["name"]) => ["rename.required", "rename.too_long", "rename.invalid", "rename.taken", "rename.done", "rename.failed"],
    (Wait, None, &["seconds"]) => ["logout.countdown"],
    (Ok, Disconnect, &["detail"]) => ["disconnect.shutdown", "disconnect.kicked", "disconnect.banned", "disconnect.duplicate_login",
        "disconnect.protocol_error", "disconnect.timeout", "disconnect.version", "disconnect.maintenance", "disconnect.other"],
    (Ok, None, &["zone"]) => ["zone.load_failed"],
];

pub fn message_role(name: &str) -> Option<&'static MessageRole> {
    MESSAGE_ROLES.iter().find(|role| role.name == name)
}

const SCREEN_ROLES: &[(&str, &[(&str, &str)])] = &[
    (
        "login",
        &[
            ("panel", "panel_account"),
            ("account", "panel_account/account"),
            ("password", "panel_account/password"),
            ("submit", "panel_account/submit"),
            ("quit", "panel_account/quit"),
            ("options", "panel_account/options"),
            ("homepage", "panel_account/homepage"),
            ("register", "panel_account/register"),
            ("world_list", "world_list"),
            ("group_name.{n}", "world_list/group_{n}"),
            ("group_mark_left.{n}", "world_list/group_{n}_left"),
            ("group_mark_right.{n}", "world_list/group_{n}_right"),
            ("group_gauge.{n}.{m}", ""),
            ("connect", "world_list/connect"),
            ("notice.{k}", "notice_{k}"),
            ("notice_close.{k}", "notice_{k}/close"),
            ("notice_title.{k}.{n}", "notice_{k}/title_{n}"),
            ("notice_body.{k}.{n}", "notice_{k}/body_{n}"),
            ("introduction", "introduction"),
            ("king.{nation}", "introduction/king_{nation}"),
            ("intro_text.{nation}", "introduction/text_{nation}"),
            ("account_status", "account_status"),
            // GST-052B: used by the classic login only, with no default paths; `world_panel` is then required.
            (WORLD_PANEL, ""),
            (RIGHTS, ""),
        ],
    ),
    (
        "world_entry",
        &[("name", "entry/name"), ("gauge.{n}", "entry/gauge_{n}")],
    ),
    (
        "nation_select",
        &[
            ("nation_button.{nation}", "nation_{nation}"),
            ("nation_text.{nation}", "text_{nation}"),
            ("back", "back"),
            // GST-071A: used with `front.nation.pages` only.
            ("page.{nation}", "page_{nation}"),
            ("next.{nation}", "page_{nation}/next"),
            ("back.{nation}", "page_{nation}/back"),
        ],
    ),
    (
        "message_box",
        &[
            ("message", "message"),
            ("title", "title"),
            ("entry", "entry"),
            ("ok", "ok"),
            ("yes", "yes"),
            ("no", "no"),
            ("cancel", "cancel"),
        ],
    ),
    (
        "helper",
        &[
            ("tree_help", "tree_help"),
            ("txt_help", "txt_help"),
            ("edit_find", "edit_find"),
            ("txt_back", "txt_back"),
        ],
    ),
    (
        "nation_confirm",
        &[("text", "text"), ("ok", "ok"), ("cancel", "cancel")],
    ),
    (
        "character_select",
        &[
            ("start", "start"),
            ("create", "create"),
            ("delete", "delete"),
            ("back", "back"),
            ("exit", "exit"),
            ("left", "left"),
            ("right", "right"),
            ("name", "info_name"),
            ("level", "info_level"),
            ("class", "info_class"),
            // GST-092A: nullable, with no default path; when bound GST-092's three texts are not required.
            (SELECT_INFO_ROLE, ""),
        ],
    ),
    (
        "character_create",
        &[
            ("race_group", "races"),
            ("class_group", "classes"),
            ("name_group", "name"),
            ("race_button.{race}", "races/race_{race}"),
            ("description", "races/description"),
            ("create", "races/create"),
            ("cancel", "races/cancel"),
            ("class_button.{slot}", "classes/class_{slot}"),
            ("class_disabled.{slot}", "classes/class_{slot}_off"),
            ("stat_value.{key}", "classes/stat_{key}"),
            ("stat_plain.{key}", "classes/stat_{key}_plain"),
            ("stat_favoured.{key}", "classes/stat_{key}_favoured"),
            ("stat_area.{key}", "classes/stat_{key}_area"),
            ("stat_down.{key}", "classes/stat_{key}_down"),
            ("stat_up.{key}", "classes/stat_{key}_up"),
            ("points", "classes/points"),
            ("face_prev", "classes/face_prev"),
            ("face_next", "classes/face_next"),
            ("hair_prev", "classes/hair_prev"),
            ("hair_next", "classes/hair_next"),
            ("name", "name/name"),
            // GST-114A: no default path; the screen form refuses a profile that does not map it.
            (PREVIEW_AREA, ""),
            // GST-120A: optional, with no default paths; a profile that binds neither has no turning.
            (TURN_LEFT, ""),
            (TURN_RIGHT, ""),
        ],
    ),
    (
        "rename",
        &[
            ("message_panel", "message"),
            ("entry_panel", "entry"),
            ("message_text", "message/text"),
            ("message_ok", "message/ok"),
            ("entry_text", "entry/text"),
            ("entry_name", "entry/name"),
            ("entry_ok", "entry/ok"),
            ("entry_cancel", "entry/cancel"),
        ],
    ),
    (
        "loading",
        &[("info", "info"), ("progress", "progress"), ("version", "version")],
    ),
];

/// The condition under which a role is used (GST-041). While it holds the role is bound and required; otherwise
/// it is treated as *(optional)* (GST-012, Q-1662).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RoleCondition {
    /// The realm file has `website` (PKG-001).
    Website,
    /// The server allows registration (SES-004).
    Registration,
}

/// The GST-041 condition of a screen role; `None` for a role that is always used.
pub fn screen_role_condition(window: &str, role: &str) -> Option<RoleCondition> {
    match (window, role) {
        ("login", "homepage") => Some(RoleCondition::Website),
        ("login", "register") => Some(RoleCondition::Registration),
        _ => None,
    }
}

/// Role families left out without a report when unresolved: the GST control tables mark them *(optional)*
/// (GST-012, Q-1535), or their rule scans them without a report (GST-055's `gauge.{n}`, Q-1535; GST-059's
/// `group_gauge.{n}.{m}`, which has no default path, so only a profile that maps it has a flat list).
const OPTIONAL_SCREEN_ROLES: &[(&str, &str)] = &[
    ("login", "group_mark_left.{n}"),
    ("login", "group_mark_right.{n}"),
    ("login", "group_gauge.{n}.{m}"),
    ("login", RIGHTS),
    ("world_entry", "gauge.{n}"),
];

/// Role families that are numbered runs (HUD-007 `run`): scanned from `{n}` = 1 upwards, stopping at the first
/// number that does not resolve (GST-040's `group_name.{n}`, which sizes the group slots).
const RUN_SCREEN_ROLES: &[(&str, &str)] = &[("login", "group_name.{n}")];

/// A screen role's binding mark (HUD-007) as the GST control tables give it, for listing absent controls (LAY-060)
/// and for deciding which unresolved roles the client reports (GST-012). The order puts the strongest mark first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RoleMark {
    /// Unresolved is reported. The first element of a run is required too (HUD-007).
    Required,
    /// Required while the condition holds and otherwise treated as *(optional)* (GST-012, Q-1662).
    When(RoleCondition),
    /// An element after the first of a numbered run (HUD-007): the scan ends at the first number that does not
    /// resolve, without a report, so the elements after it are never looked up (GST-040, Q-1670).
    Run,
    /// Marked *(optional)* (GST-012).
    Optional,
}

impl RoleMark {
    /// Whether an unresolved role with this mark is logged (GST-012): every role except one a control table marks
    /// *(optional)*, one whose GST-041 condition does not hold (`holds` answers it) and a run's element after the
    /// first, where the scan stops without a report (HUD-007, GST-040, Q-1670). A run's first element is
    /// [RoleMark::Required], so an absent one is logged.
    pub fn reported(self, holds: impl FnOnce(RoleCondition) -> bool) -> bool {
        match self {
            Self::Required => true,
            Self::When(condition) => holds(condition),
            Self::Run | Self::Optional => false,
        }
    }
}

/// The mark of a concrete role of `window`; a family pattern takes the mark of its elements after the first.
pub fn screen_role_mark(window: &str, role: &str) -> RoleMark {
    let in_families = |families: &'static [(&'static str, &'static str)]| {
        families
            .iter()
            .filter(|(name, _)| *name == window)
            .find_map(|(_, pattern)| family(pattern, role))
    };
    if let Some(condition) = screen_role_condition(window, role) {
        RoleMark::When(condition)
    } else if in_families(OPTIONAL_SCREEN_ROLES).is_some() {
        RoleMark::Optional
    } else if let Some(indices) = in_families(RUN_SCREEN_ROLES) {
        if indices.get("n") == Some(&"1") {
            RoleMark::Required
        } else {
            RoleMark::Run
        }
    } else {
        RoleMark::Required
    }
}

/// MAP-198A, GST-104A (Q-2132): whether the profile leaves a screen role unused, so that a path that does not resolve
/// is not reported (GST-012) whatever its mark: with `front.select.select_or_create` true, Enter and a press in
/// `start_region` start or create, and the select bar's `start` is not required.
///
/// GST-114A: `preview_area` is used only by the create screen (`front.create.form = "screen"`), and GST-120A's
/// `turn_left` and `turn_right` only by the overlay.
///
/// GST-092A: with `info` bound, the select window's `name`, `level` and `class` are not required.
///
/// GST-052B: `world_panel` and `rights` are used by the classic login only.
///
/// GST-071A: the pages' roles are used with `front.nation.pages` only, and `back` may then be unbound.
pub fn screen_role_unused(profile: &Profile, window: &str, role: &str) -> bool {
    match (window, role) {
        ("character_select", "start") => profile.bool("front.select.select_or_create") == Some(true),
        ("character_create", PREVIEW_AREA) => !create_screen(profile),
        ("character_create", TURN_LEFT | TURN_RIGHT) => create_screen(profile),
        ("character_select", "name" | "level" | "class") => select_info_bound(profile),
        ("login", WORLD_PANEL | RIGHTS) => !login_classic(profile),
        ("nation_select", "back") => nation_pages(profile),
        ("nation_select", role)
            if ["page.{nation}", "next.{nation}", "back.{nation}"]
                .iter()
                .any(|pattern| family(pattern, role).is_some()) =>
        {
            !nation_pages(profile)
        }
        _ => false,
    }
}

type RoleArgs<'a> = BTreeMap<&'a str, &'a str>;

fn family<'a>(pattern: &'a str, role: &'a str) -> Option<RoleArgs<'a>> {
    let mut bindings = BTreeMap::new();
    let mut parts = role.split('.');
    for expected in pattern.split('.') {
        let actual = parts.next()?;
        if let Some(index) = expected.strip_prefix('{').and_then(|p| p.strip_suffix('}')) {
            if actual != expected {
                let valid = if index == "key" {
                    actual.len() <= 16 && word(actual)
                } else {
                    actual
                        .parse::<u16>()
                        .ok()
                        .is_some_and(|n| n.to_string() == actual)
                };
                if !valid {
                    return None;
                }
            }
            bindings.insert(index, actual);
        } else if actual != expected {
            return None;
        }
    }
    parts.next().is_none().then_some(bindings)
}

fn role_template(path: &str, mut substitute: impl FnMut(&str, bool) -> Option<String>) -> Option<String> {
    let mut out = String::new();
    let mut rest = path;
    while let Some((before, tail)) = rest.split_once('{') {
        let (key, after) = tail.split_once('}')?;
        if before.contains('}') {
            return None;
        }
        out.push_str(before);
        let padded = matches!(key, "nn" | "kk");
        let key = match key {
            "nn" => "n",
            "kk" => "k",
            key => key,
        };
        out.push_str(&substitute(key, padded)?);
        rest = after;
    }
    if rest.contains('}') {
        return None;
    }
    out.push_str(rest);
    Some(out)
}

/// The concrete role override wins over its family override. An empty mapping stays empty.
pub fn screen_path(profile: &Profile, window: &str, role: &str) -> Option<String> {
    let catalogue = screen_roles(window, profile.structured_file(LOADING_FILE))?;
    let (pattern, default, indices) = catalogue
        .iter()
        .find_map(|(pattern, default)| family(pattern, role).map(|indices| (*pattern, *default, indices)))?;
    let overrides = profile
        .structured_file(SCREENS_FILE)
        .and_then(|doc| doc.get(window))
        .and_then(Field::as_table);
    let template = overrides
        .and_then(|doc| role_field(doc, role).or_else(|| role_field(doc, pattern)))
        .and_then(Field::as_str)
        .unwrap_or(default);
    role_template(template, |key, padded| {
        let value = indices.get(key)?;
        Some(if padded {
            format!("{value:0>2}")
        } else {
            (*value).to_owned()
        })
    })
}

/// The path `profile/ui/screens.toml` maps a role of `window` to (GST-012), or `None` when the profile does not map
/// it and the role uses its default path. Only a role without indices has one fixed path, so a family role is
/// `None` here and [screen_path] gives its path. An empty path is the role mapped to absent.
pub fn screen_mapping<'a>(profile: &'a Profile, window: &str, role: &str) -> Option<&'a str> {
    screen_roles(window, profile.structured_file(LOADING_FILE))?
        .iter()
        .any(|(name, _)| *name == role && !role.contains('{'))
        .then_some(())?;
    let overrides = profile.structured_file(SCREENS_FILE)?.get(window)?.as_table()?;
    role_field(overrides, role)?.as_str()
}

fn role_field<'a>(doc: &'a Doc, key: &str) -> Option<&'a Field> {
    if let Some(value) = doc.get(key) {
        return Some(value);
    }
    let (head, tail) = key.split_once('.')?;
    role_field(doc.get(head)?.as_table()?, tail)
}

fn screen_roles(window: &str, loading: Option<&Doc>) -> Option<&'static [(&'static str, &'static str)]> {
    if let Some((_, roles)) = SCREEN_ROLES.iter().find(|(name, _)| *name == window) {
        return Some(roles);
    }
    if loading
        .and_then(|doc| doc.get("variants"))
        .and_then(Field::as_array)
        .is_some_and(|rows| {
            rows.iter()
                .any(|row| row.get("window").and_then(Field::as_str) == Some(window))
        })
    {
        return screen_roles("loading", None);
    }
    None
}

/// Role names and family patterns whose paths are resolved by [screen_path].
pub fn screen_role_patterns(profile: &Profile, window: &str) -> impl Iterator<Item = &'static str> + use<> {
    screen_roles(window, profile.structured_file(LOADING_FILE))
        .into_iter()
        .flatten()
        .map(|(role, _)| *role)
}

fn validate_screens(document: &Doc, loading: Option<&Doc>) -> Checked {
    for (window, value) in document {
        let at = Check::root(SCREENS_FILE).at(window);
        let roles =
            screen_roles(window, loading).ok_or_else(|| at.error("unknown front-end screen window"))?;
        let mut seen = BTreeSet::new();
        leaf_fields(at.table(value)?, "", &mut |role, value| {
            let at = at.at(&role);
            at.require(seen.insert(role.clone()), "duplicate control role")?;
            let args = roles
                .iter()
                .find_map(|(name, _)| family(name, &role))
                .ok_or_else(|| at.error("unknown control role"))?;
            let path = at.string(value)?;
            let example = role_template(path, |key, pad| {
                (args.contains_key(key) && (!pad || key == "n" || key == "k")).then(|| "0".to_owned())
            });
            at.require(
                example.is_some_and(|path| valid_control_path(&path)),
                "invalid control path or placeholder",
            )
        })?;
    }
    Ok(())
}

/// GST-114A: the create screen draws its model in `preview_area`, which has no default path, so a profile that turns
/// the form on maps it to a control path in `profile/ui/screens.toml`.
fn validate_create_screen(profile: &Profile) -> Checked {
    if !create_screen(profile) {
        return Ok(());
    }
    Check::root(SCREENS_FILE)
        .at("character_create")
        .at(PREVIEW_AREA)
        .require(
            screen_path(profile, "character_create", PREVIEW_AREA).is_some_and(|path| !path.is_empty()),
            "front.create.form = \"screen\" needs a preview_area control path (GST-114A)",
        )
}

/// GST-100B: each `front.select.groups` entry names a control path, and a select window in groups needs at least one
/// entry.
fn validate_select_groups(profile: &Profile) -> Checked {
    let file = |key| match profile.origin(key) {
        Some(crate::Origin::File(file)) => file.as_str(),
        _ => FRONT_FILE,
    };
    let groups = profile.list(SELECT_GROUPS).unwrap_or_default();
    let at = Check::root(file(SELECT_GROUPS)).at("select.groups");
    for (index, group) in groups.iter().enumerate() {
        if let ProfileValue::Record(fields) = group
            && let Some(ProfileValue::Str(path)) = fields.get("path")
        {
            at.at(index).at("path").require(
                !path.is_empty() && valid_control_path(path),
                "invalid control path",
            )?;
        }
    }
    if !select_in_groups(profile) {
        return Ok(());
    }
    Check::root(file(SELECT_FORM)).at("select.groups").require(
        !groups.is_empty(),
        "front.select.form = \"groups\" needs at least one select.groups entry (GST-100B)",
    )
}

/// GST-052B: the classic login slides the world list's group in, and that group has no default path, so a profile
/// that turns the form on maps `world_panel` to a control path in `profile/ui/screens.toml`.
fn validate_classic_login(profile: &Profile) -> Checked {
    if !login_classic(profile) {
        return Ok(());
    }
    Check::root(SCREENS_FILE).at("login").at(WORLD_PANEL).require(
        screen_path(profile, "login", WORLD_PANEL).is_some_and(|path| !path.is_empty()),
        "front.login.form = \"classic\" needs a world_panel control path (GST-052B)",
    )
}

/// The login roles a list-control world list has no place for (GST-052A): the group names and marks of GST-052 and
/// the flat list's gauges (GST-059).
const GROUP_ROLES: &[&str] = &[
    "group_name.{n}",
    "group_mark_left.{n}",
    "group_mark_right.{n}",
    "group_gauge.{n}.1",
];

/// GST-052A (Q-2132): a login `world_list` binding whose path names a list control in the login layout is the list
/// form, one row per world. The form is decided by the control the path names, so a binding is refused when that is
/// ambiguous: a list control in one of the login's layouts and another control in another, or a list control beside
/// a group role (a group name, a group mark or a flat-list gauge) whose path resolves in the same layout. Layouts
/// the source cannot give are left to the registry's own checks.
fn validate_world_list_form(
    profile: &Profile,
    source: &dyn ProfileSource,
    windows: &WindowRegistry,
) -> Checked {
    use cs_formats::layout::{self, NodeKind, registry::WindowLayout};

    let Some(path) = screen_path(profile, "login", "world_list").filter(|path| !path.is_empty()) else {
        return Ok(());
    };
    let assets: Vec<&str> = match windows.get("login").and_then(|window| window.layout.as_ref()) {
        Some(WindowLayout::Shared(id)) => vec![id.as_str()],
        Some(WindowLayout::ByNation(nations)) => nations.values().map(String::as_str).collect(),
        None => return Ok(()),
    };
    let layouts: Vec<layout::Layout> = assets
        .into_iter()
        .filter_map(|id| source.read(id, MAX_FILE_BYTES).ok())
        .filter_map(|bytes| layout::read(&bytes).ok())
        .collect();
    let lists: Vec<bool> = layouts
        .iter()
        .filter_map(|layout| layout.root.find_path(path.split('/')))
        .map(|node| matches!(node.kind, NodeKind::List { .. }))
        .collect();
    if !lists.contains(&true) {
        return Ok(());
    }
    let at = Check::root(SCREENS_FILE).at("login");
    at.at("world_list").require(
        lists.iter().all(|list| *list),
        "names a list control in one login layout and another control in another (GST-052A)",
    )?;
    let max = MAX_WORLDS as u16;
    for layout in &layouts {
        for pattern in GROUP_ROLES {
            for n in 1..=max {
                let role = pattern.replace("{n}", &n.to_string());
                let Some(group) = screen_path(profile, "login", &role).filter(|path| !path.is_empty()) else {
                    continue;
                };
                at.at(&role).require(
                    layout.root.find_path(group.split('/')).is_none(),
                    "a list-control world list has no group names, marks or gauges (GST-052A)",
                )?;
            }
        }
    }
    Ok(())
}

fn leaf_fields(doc: &Doc, prefix: &str, visit: &mut impl FnMut(String, &Field) -> Checked) -> Checked {
    for (key, value) in doc {
        let name = format!("{prefix}{key}");
        match value {
            Field::Table(sub) if !sub.is_empty() => leaf_fields(sub, &format!("{name}."), visit)?,
            _ => visit(name, value)?,
        }
    }
    Ok(())
}

fn front_message_fields(doc: &Doc) -> Checked<Vec<(String, &Field)>> {
    fn walk<'a>(
        check: &Check<'_>,
        doc: &'a Doc,
        prefix: &str,
        out: &mut Vec<(String, &'a Field)>,
    ) -> Checked {
        for (key, value) in doc {
            let name = format!("{prefix}{key}");
            if message_role(&name).is_some() {
                out.push((name, value));
            } else if MESSAGE_ROLES.iter().any(|role| {
                role.name
                    .strip_prefix(&name)
                    .is_some_and(|rest| rest.starts_with('.'))
            }) {
                walk(check, check.at(&name).table(value)?, &format!("{name}."), out)?;
            } else {
                return Err(check.at(name).error("unknown message role"));
            }
        }
        Ok(())
    }
    let mut fields = Vec::new();
    walk(&Check::root(MESSAGES_FILE), doc, "", &mut fields)?;
    Ok(fields)
}

fn validate_messages(doc: &Doc) -> Checked {
    let mut seen = BTreeSet::new();
    for (role, value) in front_message_fields(doc)? {
        let at = Check::root(MESSAGES_FILE).at(&role);
        at.require(seen.insert(role.clone()), "duplicate message role")?;
        if value.is_str() {
            at.text(value)?;
        } else {
            let row = at.table(value)?;
            at.fields(row, &["text", "title"])?;
            at.at("text").text(at.get(row, "text")?)?;
            if let Some(title) = row.get("title") {
                at.at("title").text(title)?;
            }
        }
    }
    Ok(())
}

pub fn message_ids<'a>(profile: &'a Profile, role: &str) -> Option<(String, Option<&'a str>)> {
    message_role(role)?;
    let value = profile
        .structured_file(MESSAGES_FILE)
        .and_then(|doc| role_field(doc, role));
    let text = value.and_then(|value| {
        value
            .as_str()
            .or_else(|| value.get("text").and_then(Field::as_str))
    });
    let title = value.and_then(|value| value.get("title")).and_then(Field::as_str);
    Some((text.map_or_else(|| format!("front.{role}"), str::to_owned), title))
}

fn rows<'a>(check: &Check<'_>, document: &'a Doc, key: &str, max: usize) -> Checked<&'a [Field]> {
    match document.get(key) {
        Some(value) => check.at(key).array(value, 0, max),
        None => Ok(&[]),
    }
}

fn validate_splash(doc: &Doc, windows: &WindowRegistry) -> Checked {
    let at = Check::root(SPLASH_FILE);
    at.fields(
        doc,
        &[
            "window",
            "groups",
            "backdrop",
            "sound",
            "sound_delay",
            "sound_fade_group",
            "sound_fade",
            "skip",
        ],
    )?;
    if let Some(window) = doc.get("window") {
        at.at("window").window(window, windows)?;
    }
    // GST-030 (Q-2129): no groups means no splash.
    let groups = at.at("groups").array(at.get(doc, "groups")?, 0, 16)?;
    for (index, value) in groups.iter().enumerate() {
        let at = at.at("groups").at(index);
        let group = at.table(value)?;
        at.fields(group, &["id", "fade_in", "hold", "fade_out"])?;
        at.at("id").path(at.get(group, "id")?)?;
        for key in ["fade_in", "hold", "fade_out"] {
            at.at(key).number(at.get(group, key)?, 0.0, F32_MAX)?;
        }
    }
    if let Some(index) = doc.get("sound_fade_group") {
        let at = at.at("sound_fade_group");
        let last = groups
            .len()
            .checked_sub(1)
            .ok_or_else(|| at.error("there are no groups to fade on"))?;
        at.int(index, 0, last as i64)?;
    }
    if let Some(asset) = doc.get("sound") {
        at.at("sound").asset(asset)?;
    }
    for key in ["sound_delay", "sound_fade"] {
        if let Some(value) = doc.get(key) {
            at.at(key).number(value, 0.0, F32_MAX)?;
        }
    }
    if let Some(value) = doc.get("backdrop") {
        at.at("backdrop").int(value, 0, i64::from(u32::MAX))?;
    }
    if let Some(skip) = doc.get("skip") {
        at.at("skip").one_of(skip, &["key", "key_or_click", "none"])?;
    }
    Ok(())
}

fn validate_loading(doc: &Doc, windows: &WindowRegistry, profile: &Profile) -> Checked {
    let check = Check::root(LOADING_FILE);
    check.fields(doc, &["variants", "phases"])?;
    for (i, variant) in rows(&check, doc, "variants", 16)?.iter().enumerate() {
        let at = check.at("variants").at(i);
        let row = at.table(variant)?;
        at.fields(row, &["window", "zones", "when", "winner", "pictures", "war"])?;
        at.at("window").window(at.get(row, "window")?, windows)?;
        for (i, value) in rows(&at, row, "zones", 65535)?.iter().enumerate() {
            at.at("zones").at(i).int(value, 1, 65535)?;
        }
        if let Some(war) = row.get("war") {
            let id = at.at("war").int(war, 0, i64::from(u16::MAX))?;
            at.at("war").require(
                profile
                    .list("war.definitions")
                    .unwrap_or_default()
                    .iter()
                    .any(|row| {
                        matches!(row, crate::ProfileValue::Record(fields)
                        if fields.get("id") == Some(&crate::ProfileValue::Int(id)))
                    }),
                &format!("unknown war id {id}"),
            )?;
        }
        if let Some(when) = row.get("when") {
            at.at("when").one_of(when, &["war_open", "won", "lost"])?;
        }
        if let Some(winner) = row.get("winner") {
            at.at("winner").int(winner, 0, 255)?;
        }
        if let Some(pictures) = row.get("pictures") {
            let at = at.at("pictures");
            let pictures = at.table(pictures)?;
            at.require(pictures.len() <= 4, "expected at most four pictures")?;
            for (path, asset) in pictures {
                at.at(path)
                    .require(valid_control_path(path), "invalid control path")?;
                at.at(path).asset(asset)?;
            }
        }
    }
    let mut phases = BTreeSet::new();
    for (i, phase) in rows(&check, doc, "phases", 32)?.iter().enumerate() {
        let at = check.at("phases").at(i);
        let row = at.table(phase)?;
        at.fields(row, &["phase", "text", "bar"])?;
        let phase = at.named(row, "phase")?;
        at.at("phase").require(
            LOADING_PHASES.contains(&phase) && phases.insert(phase),
            "unknown or repeated phase",
        )?;
        at.at("text").text(at.get(row, "text")?)?;
        if let Some(bar) = row.get("bar") {
            let at = at.at("bar");
            match bar {
                Field::Array(_) => {
                    at.vector::<2>(bar, 0.0, 100.0)?;
                }
                Field::String(_) if phase == "world_data" => at.one_of(bar, &["count"])?,
                _ => {
                    at.number(bar, 0.0, 100.0)?;
                }
            }
        }
    }
    Ok(())
}

fn validate_slide(file: &str, value: &Field) -> Checked {
    let check = Check::root(file).at("create.slide.groups");
    let mut groups = BTreeMap::new();
    for (index, value) in check.array(value, 0, 3)?.iter().enumerate() {
        let at = check.at(index);
        let row = at.table(value)?;
        at.fields(row, &["group", "from", "margin", "cross_margin", "cross", "pace"])?;
        let group = at.named(row, "group")?;
        at.at("group")
            .require(SLIDE_GROUPS.contains(&group), "unknown create group role")?;
        at.at("from")
            .one_of(at.get(row, "from")?, &["left", "right", "bottom"])?;
        at.at("margin").number(at.get(row, "margin")?, -4096.0, 4096.0)?;
        if let Some(value) = row.get("cross_margin") {
            at.at("cross_margin").number(value, -4096.0, 4096.0)?;
        }
        // GST-116A: `centre` centres a left or right group on the other axis.
        if let Some(value) = row.get("cross") {
            at.at("cross").one_of(value, &["edge", "centre"])?;
        }
        let pace = at.named(row, "pace")?;
        at.at("pace").require(
            pace == "own"
                || pace
                    .strip_prefix("with:")
                    .is_some_and(|target| SLIDE_GROUPS.contains(&target) && target != group),
            "unknown slide pacing group",
        )?;
        at.at("group").require(
            groups.insert(group, (index, pace)).is_none(),
            "duplicate group role",
        )?;
    }
    for (group, (index, pace)) in &groups {
        if let Some(target) = pace.strip_prefix("with:") {
            check.at(index).at("pace").require(
                groups.get(target).is_some_and(|(_, pace)| *pace == "own"),
                &format!("{group} must follow a group with its own pacing"),
            )?;
        }
    }
    Ok(())
}

fn validate_scene(file: &str, doc: &Doc, slots: u8, paths: &BTreeSet<&str>) -> Checked {
    let check = Check::root(file);
    check.fields(
        doc,
        &[
            "zone",
            "backdrop",
            "time_of_day",
            "terrain_fixed_detail",
            "texture_filter",
            "camera",
            "fog",
            "opening",
            "camera_before_opening",
            "slots",
            "slot_order",
            "first_slot",
            "create_order",
            "moves",
            "lights",
            "environment_lights",
            "spot",
            "clips",
            "chosen_blend",
            "plug_joints",
            "shadow",
            "fade_per_second",
            "start_region",
            "view",
            "images",
            "figures",
            "sound",
            "objects",
            "light_on",
            "move_sound",
        ],
    )?;

    let check_path = |at: &Check<'_>, value: &Field| {
        at.asset(value)?;
        let value = at.string(value)?;
        at.require(paths.contains(value), &format!("unknown camera path {value:?}"))
    };
    if let Some(zone) = doc.get("zone") {
        check.at("zone").asset(zone)?;
    }
    if let Some(value) = doc.get("opening") {
        check_path(&check.at("opening"), value)?;
    }
    if let Some(value) = doc.get("texture_filter") {
        check.at("texture_filter").one_of(value, &["setting", "linear"])?;
    }
    if let Some(value) = doc.get("camera_before_opening") {
        check
            .at("camera_before_opening")
            .one_of(value, &["start", "end"])?;
    }
    if let Some(value) = doc.get("environment_lights") {
        check
            .at("environment_lights")
            .require(value.is_bool(), "expected a bool")?;
    }
    for (key, min, max) in [
        ("time_of_day", 0.0, 24.0),
        ("chosen_blend", 0.0, F32_MAX),
        ("fade_per_second", 0.0, F32_MAX),
    ] {
        if let Some(value) = doc.get(key) {
            check.at(key).number(value, min, max)?;
        }
    }
    for (key, max) in [("backdrop", i64::from(u32::MAX)), ("terrain_fixed_detail", 255)] {
        if let Some(value) = doc.get(key) {
            check.at(key).int(value, 0, max)?;
        }
    }
    if let Some(value) = doc.get("camera") {
        let at = check.at("camera");
        let row = at.table(value)?;
        at.fields(row, &["fov", "near", "far"])?;
        if let Some(value) = row.get("fov") {
            at.at("fov").number(
                value,
                f64::from(f32::MIN_POSITIVE),
                f64::from(std::f32::consts::PI.next_down()),
            )?;
        }
        let plane = |key, default| match row.get(key) {
            Some(value) => at.at(key).number(value, f64::from(f32::MIN_POSITIVE), F32_MAX),
            None => Ok(default),
        };
        let (near, far) = (plane("near", 0.1)?, plane("far", 500.0)?);
        at.at("far").require(
            (far as f32) > (near as f32),
            "far plane must follow the near plane",
        )?;
    }
    if let Some(value) = doc.get("fog") {
        let at = check.at("fog");
        let fog = at.table(value)?;
        at.fields(fog, &["colour", "start", "end"])?;
        at.at("colour")
            .int(at.get(fog, "colour")?, 0, i64::from(u32::MAX))?;
        let start = at.at("start").number(at.get(fog, "start")?, 0.0, F32_MAX)?;
        let end = at.at("end").number(at.get(fog, "end")?, 0.0, F32_MAX)?;
        at.at("end")
            .require((end as f32) > (start as f32), "fog end must follow its start")?;
    }
    let max_slot = i64::from(slots) - 1;
    let mut indices = BTreeSet::new();
    for (i, slot) in rows(&check, doc, "slots", usize::from(slots))?.iter().enumerate() {
        let at = check.at("slots").at(i);
        let row = at.table(slot)?;
        at.fields(
            row,
            &[
                "index",
                "position",
                "heading",
                "create_heading",
                "spot_from",
                "spot_at",
                "scale",
                "create_position",
                "create_scale",
            ],
        )?;
        let n = at.at("index").int(at.get(row, "index")?, 0, max_slot)?;
        at.at("index")
            .require(indices.insert(n), "duplicate slot index")?;
        for key in ["position", "spot_from"] {
            at.at(key).vector::<3>(at.get(row, key)?, -F32_MAX, F32_MAX)?;
        }
        // GST-080B: `spot_at`; GST-090A: `create_position`.
        for key in ["spot_at", "create_position"] {
            if let Some(value) = row.get(key) {
                at.at(key).vector::<3>(value, -F32_MAX, F32_MAX)?;
            }
        }
        // GST-090A: the slot character's and the create preview's uniform scale.
        for key in ["scale", "create_scale"] {
            if let Some(value) = row.get(key) {
                at.at(key).number(value, 0.1, 10.0)?;
            }
        }
        for key in ["heading", "create_heading"] {
            at.at(key).number(at.get(row, key)?, -F32_MAX, F32_MAX)?;
        }
    }
    if let Some(value) = doc.get("first_slot") {
        check.at("first_slot").int(value, 0, max_slot)?;
    }
    for key in ["slot_order", "create_order"] {
        if let Some(value) = doc.get(key) {
            let at = check.at(key);
            let mut seen = BTreeSet::new();
            for (i, value) in at
                .array(value, usize::from(slots), usize::from(slots))?
                .iter()
                .enumerate()
            {
                let at = at.at(i);
                let index = at.int(value, 0, max_slot)?;
                at.require(seen.insert(index), "duplicate slot index")?;
            }
        }
    }
    let mut moves = BTreeSet::new();
    for (i, value) in rows(
        &check,
        doc,
        "moves",
        usize::from(slots) * usize::from(slots.saturating_sub(1)),
    )?
    .iter()
    .enumerate()
    {
        let at = check.at("moves").at(i);
        let row = at.table(value)?;
        at.fields(row, &["from", "to", "path"])?;
        let from = at.at("from").int(at.get(row, "from")?, 0, max_slot)?;
        let to = at.at("to").int(at.get(row, "to")?, 0, max_slot)?;
        at.at("to").require(
            from != to && moves.insert((from, to)),
            "repeated or self-directed move",
        )?;
        check_path(&at.at("path"), at.get(row, "path")?)?;
    }
    validate_scene_presentation(&check, doc)?;
    validate_built_scene(&check, doc)?;
    validate_login_keys(&check, doc)
}

/// GST-080A: the most `objects` a scene draws.
pub const MAX_SCENE_OBJECTS: usize = 64;

/// GST-080A, GST-080B: `objects`, `move_sound`, and `light_on`, whose `hover` needs a `start_region`.
fn validate_built_scene(check: &Check<'_>, doc: &Doc) -> Checked {
    for (i, value) in rows(check, doc, "objects", MAX_SCENE_OBJECTS)?.iter().enumerate() {
        let at = check.at("objects").at(i);
        let row = at.table(value)?;
        at.fields(row, &["model", "position", "heading"])?;
        at.at("model").asset(at.get(row, "model")?)?;
        if let Some(value) = row.get("position") {
            at.at("position").vector::<3>(value, -F32_MAX, F32_MAX)?;
        }
        if let Some(value) = row.get("heading") {
            at.at("heading").number(value, -F32_MAX, F32_MAX)?;
        }
    }
    if let Some(value) = doc.get("move_sound") {
        check.at("move_sound").int(value, 0, i64::from(u32::MAX))?;
    }
    if let Some(value) = doc.get("light_on") {
        let at = check.at("light_on");
        at.one_of(value, &["slot", "hover"])?;
        at.require(
            value.as_str() != Some("hover") || doc.get("start_region").is_some(),
            "light_on = \"hover\" needs a start_region (GST-080B)",
        )?;
    }
    Ok(())
}

/// GST-090: the first slot index below `slots` that the scene has no `slots` entry for. Only a scene a nation selects
/// in (its `select_scene`) must have them all; any other descriptor, such as a login scene (GST-040A), needs none.
fn missing_slot(file: &str, doc: &Doc, slots: u8) -> Checked {
    let indices: BTreeSet<i64> = doc
        .get("slots")
        .and_then(Field::as_array)
        .into_iter()
        .flatten()
        .filter_map(|slot| slot.get("index")?.as_integer())
        .collect();
    match (0..i64::from(slots)).find(|n| !indices.contains(n)) {
        Some(n) => Err(Check::root(file)
            .at("slots")
            .error(format!("missing character slot {n}"))),
        None => Ok(()),
    }
}

/// GST-040A: the keys that serve the login screen, `view`, `images`, `figures` and `sound`.
fn validate_login_keys(check: &Check<'_>, doc: &Doc) -> Checked {
    if let Some(value) = doc.get("view") {
        let at = check.at("view");
        let row = at.table(value)?;
        at.fields(row, &["eye", "at"])?;
        let eye = at.at("eye").vector::<3>(at.get(row, "eye")?, -F32_MAX, F32_MAX)?;
        let target = at.at("at").vector::<3>(at.get(row, "at")?, -F32_MAX, F32_MAX)?;
        // The pose's up is +Y: the view direction may not be vertical (or zero).
        at.at("at").require(
            (target[0] as f32 - eye[0] as f32) != 0.0 || (target[2] as f32 - eye[2] as f32) != 0.0,
            "the view may not look straight up or down",
        )?;
    }
    for (i, value) in rows(check, doc, "images", MAX_SCENE_IMAGES)?.iter().enumerate() {
        let at = check.at("images").at(i);
        let row = at.table(value)?;
        at.fields(row, &["texture", "at", "scale"])?;
        at.at("texture").asset(at.get(row, "texture")?)?;
        at.at("at").vector::<2>(at.get(row, "at")?, -F32_MAX, F32_MAX)?;
        if let Some(value) = row.get("scale") {
            at.at("scale").number(value, 0.0, F32_MAX)?;
        }
    }
    for (i, value) in rows(check, doc, "figures", MAX_SCENE_FIGURES)?.iter().enumerate() {
        let at = check.at("figures").at(i);
        let row = at.table(value)?;
        at.fields(row, &["model", "clip", "position", "heading"])?;
        at.at("model").asset(at.get(row, "model")?)?;
        let clip = at.get(row, "clip")?;
        let at_clip = at.at("clip");
        if clip.is_integer() {
            at_clip.int(clip, 0, i64::from(u16::MAX))?;
        } else {
            let name = at_clip.string(clip)?;
            at_clip.require(
                !name.is_empty()
                    && name.len() <= cs_formats::character::clips::MAX_NAME_BYTES
                    && !name.chars().any(char::is_control),
                "invalid clip name",
            )?;
        }
        if let Some(value) = row.get("position") {
            at.at("position").vector::<3>(value, -F32_MAX, F32_MAX)?;
        }
        if let Some(value) = row.get("heading") {
            at.at("heading").number(value, -F32_MAX, F32_MAX)?;
        }
    }
    if let Some(value) = doc.get("sound") {
        let at = check.at("sound");
        let row = at.table(value)?;
        at.fields(row, &["sound", "restart_every"])?;
        at.at("sound")
            .int(at.get(row, "sound")?, 0, i64::from(u32::MAX))?;
        at.at("restart_every").number(
            at.get(row, "restart_every")?,
            f64::from(f32::MIN_POSITIVE),
            F32_MAX,
        )?;
    }
    Ok(())
}

fn validate_scene_presentation(check: &Check<'_>, doc: &Doc) -> Checked {
    for (i, value) in rows(check, doc, "lights", 4)?.iter().enumerate() {
        let at = check.at("lights").at(i);
        let row = at.table(value)?;
        at.fields(
            row,
            &[
                "kind",
                "position",
                "direction",
                "diffuse",
                "specular",
                "ambient",
                "range",
                "attenuation",
                "falloff",
                "inner",
                "outer",
            ],
        )?;
        at.at("kind")
            .one_of(at.get(row, "kind")?, &["point", "directional", "spot"])?;
        for (key, value) in row {
            match key.as_str() {
                "kind" => {}
                "position" | "direction" => {
                    at.at(key).vector::<3>(value, -F32_MAX, F32_MAX)?;
                }
                "diffuse" | "specular" | "ambient" => {
                    at.at(key).vector::<4>(value, 0.0, F32_MAX)?;
                }
                "attenuation" => {
                    at.at(key).vector::<3>(value, 0.0, F32_MAX)?;
                }
                _ => {
                    at.at(key).number(value, 0.0, F32_MAX)?;
                }
            }
        }
        if row
            .get("inner")
            .zip(row.get("outer"))
            .is_some_and(|(a, b)| crate::settings_schema::number(a) > crate::settings_schema::number(b))
        {
            return Err(at.at("inner").error("inner cone exceeds the outer cone"));
        }
    }
    if let Some(value) = doc.get("spot") {
        let at = check.at("spot");
        let row = at.table(value)?;
        at.fields(
            row,
            &[
                "colour",
                "range",
                "attenuation",
                "falloff",
                "outer",
                "inner_max",
                "open_rate",
                "open_per",
            ],
        )?;
        for (key, value) in row {
            match key.as_str() {
                "colour" => {
                    at.at(key).int(value, 0, i64::from(u32::MAX))?;
                }
                "attenuation" => {
                    at.at(key).vector::<3>(value, 0.0, F32_MAX)?;
                }
                "open_per" => at.at(key).one_of(value, &["second", "frame"])?,
                _ => {
                    at.at(key).number(value, 0.0, F32_MAX)?;
                }
            }
        }
        let get = |key, default| {
            row.get(key)
                .and_then(crate::settings_schema::number)
                .unwrap_or(default)
        };
        at.at("inner_max").require(
            get("inner_max", 0.5) <= get("outer", 1.5),
            "inner cone exceeds the outer cone",
        )?;
    }
    if let Some(value) = doc.get("clips") {
        let at = check.at("clips");
        let row = at.table(value)?;
        at.fields(row, &["waiting", "in_view", "chosen"])?;
        for (key, value) in row {
            let at = at.at(key);
            let name = at.string(value)?;
            at.require(
                !name.is_empty()
                    && name.len() <= cs_formats::character::clips::MAX_NAME_BYTES
                    && !name.chars().any(char::is_control),
                "invalid clip name",
            )?;
        }
    }
    if let Some(value) = doc.get("plug_joints") {
        let at = check.at("plug_joints");
        let row = at.table(value)?;
        at.fields(row, &["right", "left", "shield"])?;
        for (key, value) in row {
            at.at(key).int(value, 0, i64::from(u32::MAX))?;
        }
    }
    if let Some(value) = doc.get("shadow") {
        let at = check.at("shadow");
        let row = at.table(value)?;
        at.fields(row, &["texture_size", "lod_offset", "quad_size", "alpha"])?;
        for (key, value) in row {
            match key.as_str() {
                "texture_size" => {
                    at.at(key).int(value, 8, 256)?;
                }
                "lod_offset" => {
                    at.at(key).int(value, 0, 3)?;
                }
                "alpha" => {
                    at.at(key).number(value, 0.0, 1.0)?;
                }
                _ => {
                    at.at(key).number(value, 0.1, 50.0)?;
                }
            }
        }
    }
    if let Some(value) = doc.get("start_region") {
        let at = check.at("start_region");
        let [l, t, r, b] = at.vector::<4>(value, 0.0, 1.0)?;
        at.require(l <= r && t <= b, "inverted start region")?;
    }
    Ok(())
}

#[derive(Debug, Clone, Default)]
pub struct LoadedData {
    pub windows: WindowRegistry,
    /// The registry's window names in file order (UIS-026, Q-1778).
    pub window_order: Vec<String>,
    pub camera_paths: BTreeMap<String, CameraPath>,
    /// None indicates the built-in bindings. Some(empty) is a complete, empty replacement.
    pub bindings: Option<Vec<super::controls::Binding>>,
    pub settings: Option<super::settings::SettingsProfile>,
    pub creation: CreationTables,
    pub cursors: super::cursors::CursorMap,
    pub helper: super::helper::Helper,
    /// Warnings the reference checks found that do not stop the load (GST-093, Q-2250), handed to the profile's.
    pub(crate) warnings: Vec<crate::LoadWarning>,
}

pub(crate) fn is_document(id: &str) -> bool {
    matches!(
        id,
        FRONT_FILE
            | SPLASH_FILE
            | LOADING_FILE
            | SCREENS_FILE
            | super::ui::CURSORS_FILE
            | MESSAGES_FILE
            | super::controls::CONTROLS_FILE
            | super::controls::BINDINGS_FILE
            | super::controls::MESSAGES_FILE
            | super::settings::FILE
            | super::helper::LEGACY_FILE
    ) || [SCENES_PREFIX, CAMERA_PREFIX].iter().any(|prefix| {
        id.strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(".toml"))
            .is_some_and(|name| !name.is_empty() && !name.contains('/'))
    })
}

pub(crate) fn present_scalar_groups(
    flat: &BTreeSet<String>,
    files: &[String],
    declared: &[String],
) -> BTreeSet<String> {
    flat.iter()
        .cloned()
        .chain(
            [
                ("front", FRONT_FILE),
                ("controls", super::controls::CONTROLS_FILE),
            ]
            .into_iter()
            .filter(|(group, file)| {
                files.iter().any(|id| id == file) && declared.iter().any(|name| name == group)
            })
            .map(|(group, _)| group.to_owned()),
        )
        .collect()
}

pub(crate) fn load_values(
    schema: &ProfileSchema,
    file: &str,
    doc: &toml::Table,
    values: &mut BTreeMap<String, Resolved>,
    problems: &mut Vec<Problem>,
) {
    let mut scalar = doc.clone();
    if let Some(characters) = scalar.remove("characters") {
        if let Some(doc) = characters.as_table() {
            walk(
                schema,
                file,
                "characters",
                Some("characters"),
                doc,
                values,
                problems,
            );
        } else {
            problems.push(key_error(file, "characters", "expected a table"));
        }
    }
    if let Some(music) = scalar.get("music") {
        if music.is_str() {
            scalar.insert("music".into(), toml::Value::Array(vec![music.clone()]));
        } else if file == FRONT_FILE {
            problems.push(key_error(file, "music", "expected a music asset ID"));
        }
    }
    if file == FRONT_FILE && scalar.remove("splash").is_some() {
        problems.push(key_error(
            file,
            "splash",
            "splash data belongs in profile/front/splash.toml",
        ));
    }
    if let Some(groups) = scalar
        .get_mut("create")
        .and_then(toml::Value::as_table_mut)
        .and_then(|create| create.get_mut("slide"))
        .and_then(toml::Value::as_table_mut)
        .and_then(|slide| slide.remove("groups"))
        && let Err(problem) = validate_slide(file, &groups)
    {
        problems.push(*problem);
    }
    walk(schema, file, "front", None, &scalar, values, problems);
}

pub(crate) fn read_documents(
    source: &dyn ProfileSource,
    files: &[String],
    problems: &mut Vec<Problem>,
) -> BTreeMap<String, Doc> {
    let mut documents = BTreeMap::new();
    for (prefix, max) in [(SCENES_PREFIX, 8), (CAMERA_PREFIX, 64)] {
        if let Some(file) = files
            .iter()
            .filter(|file| file.starts_with(prefix) && is_document(file))
            .nth(max)
        {
            problems.push(key_error(
                file,
                "name",
                format!("at most {max} files are allowed under {prefix}"),
            ));
            return documents;
        }
    }
    for file in files.iter().filter(|id| is_document(id)) {
        let result = source
            .read(file, MAX_FILE_BYTES)
            .map_err(|error| Box::new(Problem::file(file, ProblemKind::Source(error))))
            .and_then(|bytes| parse_document(file, &bytes));
        match result {
            Ok(doc) => {
                documents.insert(file.clone(), doc);
            }
            Err(problem) => problems.push(*problem),
        }
    }
    documents
}

pub(crate) fn validate_files(
    profile: &Profile,
    source: &dyn ProfileSource,
    problems: &mut Vec<Problem>,
) -> LoadedData {
    use super::{controls, settings};
    let bytes = source
        .read(cs_formats::layout::registry::ASSET_ID, MAX_FILE_BYTES)
        .ok();
    let windows = bytes
        .as_deref()
        .and_then(|bytes| cs_formats::layout::registry::read(bytes).ok())
        .unwrap_or_default();
    let window_order = bytes
        .filter(|_| !windows.is_empty())
        .and_then(|bytes| cs_formats::layout::registry::file_order(&bytes).ok())
        .unwrap_or_default();
    let mut data = LoadedData {
        windows,
        window_order,
        helper: super::helper::Helper::from_profile(profile),
        ..LoadedData::default()
    };
    let document = |id| profile.structured_file(id);
    let mut check = |result: Checked| {
        if let Err(problem) = result {
            problems.push(*problem);
        }
    };
    check(controls::validate_values(profile, &data.windows));
    if let Some(doc) = document(SPLASH_FILE) {
        check(validate_splash(doc, &data.windows));
    }
    if let Some(doc) = document(LOADING_FILE) {
        check(validate_loading(doc, &data.windows, profile));
    }
    if let Some(doc) = document(SCREENS_FILE) {
        check(validate_screens(doc, document(LOADING_FILE)));
    }
    check(validate_world_list_form(profile, source, &data.windows));
    check(validate_create_screen(profile));
    check(validate_select_groups(profile));
    check(validate_classic_login(profile));
    if let Some(doc) = document(MESSAGES_FILE) {
        check(validate_messages(doc));
    }
    if let Some(doc) = document(controls::MESSAGES_FILE) {
        check(controls::validate_messages(doc));
    }
    if let Some(value) = profile
        .origin("front.notice.separator")
        .and_then(|origin| match origin {
            crate::Origin::File(file) => Some(file.as_str()),
            crate::Origin::Default => None,
        })
    {
        check(Check::root(value).at("notice.separator").require(
            profile.str("front.notice.separator") != Some(""),
            "separator must be at least one byte",
        ));
    }
    if let Some(checks) = profile.list("front.create.checks") {
        let mut seen = BTreeSet::new();
        for (i, value) in checks.iter().enumerate() {
            if let ProfileValue::Str(value) = value {
                let file = match profile.origin("front.create.checks") {
                    Some(crate::Origin::File(file)) => file.as_str(),
                    _ => FRONT_FILE,
                };
                check(
                    Check::root(file)
                        .at("create.checks")
                        .at(i)
                        .require(seen.insert(value), "duplicate creation check"),
                );
            }
        }
    }

    let paths: BTreeSet<_> = profile
        .structured_files()
        .filter(|(id, _)| id.starts_with(CAMERA_PREFIX))
        .map(|(id, _)| id)
        .collect();
    for (id, doc) in profile.structured_files() {
        if id.starts_with(CAMERA_PREFIX) {
            match CameraPath::from_document(id, doc) {
                Ok(path) => {
                    data.camera_paths.insert(id.to_owned(), path);
                }
                Err(problem) => problems.push(*problem),
            }
        } else if id.starts_with(SCENES_PREFIX)
            && let Err(problem) = validate_scene(id, doc, character_slots(profile), &paths)
        {
            problems.push(*problem);
        }
    }
    if let Some(doc) = document(controls::BINDINGS_FILE) {
        let check = Check::root(controls::BINDINGS_FILE).at("bind");
        match controls::bindings_from_document(doc) {
            Ok(bindings) => {
                for (i, bind) in bindings.iter().enumerate() {
                    if let Some(window) = controls::action_window(&bind.action)
                        && !data.windows.contains_key(window)
                    {
                        problems.push(
                            *check
                                .at(i)
                                .at("action")
                                .error(format!("unknown window {window:?}")),
                        );
                    }
                }
                data.bindings = Some(bindings);
            }
            Err(problem) => problems.push(*problem),
        }
    }
    if let Some(doc) = document(settings::FILE) {
        match settings::from_document(doc.clone(), profile, &data.windows, data.bindings.as_deref()) {
            Ok(settings) => data.settings = Some(settings),
            Err(problem) => problems.push(*problem),
        }
    }

    if let Some(doc) = document(super::ui::CURSORS_FILE) {
        match super::cursors::CursorMap::from_document(doc) {
            Ok(map) => data.cursors = map,
            Err(problem) => problems.push(*problem),
        }
    }
    if source.is_complete() && problems.is_empty() {
        match CreationTables::load(profile, source) {
            Ok(creation) => {
                data.creation = creation;
                if let Err(problem) = data
                    .cursors
                    .validate_nations(&data.creation.nation_ids())
                    .and_then(|()| {
                        data.cursors
                            .validate_images(|image| image.load(source).map(|_| ()))
                    })
                {
                    problems.push(*problem);
                }
            }

            Err(problem) => problems.push(*problem),
        }
        if problems.is_empty()
            && let Err(problem) = validate_references(profile, source, &data.creation, &mut data.warnings)
        {
            problems.push(*problem);
        }
    }
    data
}

pub fn character_slots(profile: &Profile) -> u8 {
    profile
        .int("characters.slots")
        .and_then(|n| u8::try_from(n).ok())
        .unwrap_or(DEFAULT_CHARACTER_SLOTS)
}

/// Table absence and a present, empty table have different meanings (GST-113).
#[derive(Debug, Clone, Default)]
pub struct CreationTables {
    tables: BTreeMap<String, Arc<Table>>,
}

pub const CREATION_TABLES: &[(&str, usize)] = &[
    ("nations", 8),
    ("races", 32),
    ("classes", 64),
    ("creation_stats", 8),
    ("creation", 256),
    ("race_looks", 2048),
    (SELECT_RIGS, 256),
];

/// GST-091A: the nullable table of select rigs, which replace `races.select_character` for the race and class line
/// they match.
pub const SELECT_RIGS: &str = "select_rigs";
/// GST-091A: the most plugs a select rig draws.
pub const MAX_RIG_PLUGS: u32 = 4;

/// GST-091A: a `select_rigs` row: the select character to draw and its plugs, each on its own joint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectRig {
    pub character: String,
    pub plugs: Vec<String>,
}

/// The singleton rows used when their respective table is absent.
pub const DEFAULT_NATION: u32 = 1;
pub const DEFAULT_RACE: u32 = 1;
pub const DEFAULT_CLASS: u32 = 1;
/// The synthetic keys used by a composed release when the referenced table is absent.
pub fn is_default_table_key(name: &str, key: cs_formats::table::KeyRef<'_>) -> bool {
    use cs_formats::table::KeyRef::U32;

    matches!(
        (name, key),
        (
            "nations" | "races" | "classes" | "creation" | "clan_tiers",
            U32(1)
        ) | ("clan_duties", U32(1 | 2))
    )
}

pub const DEFAULT_CREATION: CreationRow = CreationRow {
    base: Vec::new(),
    points: 0,
    looks: None,
    right_hand: 0,
    left_hand: 0,
    parts: Vec::new(),
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreationRow {
    pub base: Vec<i32>,
    pub points: u16,
    pub looks: Option<u32>,
    pub right_hand: u32,
    pub left_hand: u32,
    pub parts: Vec<u32>,
}

impl CreationTables {
    pub fn table(&self, name: &str) -> Option<&Table> {
        self.tables.get(name).map(Arc::as_ref)
    }

    pub fn nation_ids(&self) -> Vec<u32> {
        self.table("nations").map_or_else(
            || vec![DEFAULT_NATION],
            |table| table.rows().filter_map(row_key).collect(),
        )
    }

    pub fn default_nation(&self, profile: &Profile) -> Option<u32> {
        if matches!(
            profile.origin("front.default_nation"),
            Some(crate::Origin::File(_))
        ) {
            return profile
                .int("front.default_nation")
                .and_then(|n| u32::try_from(n).ok());
        }
        self.nation_ids().first().copied()
    }

    pub fn race_ids(&self) -> Vec<u32> {
        self.table("races").map_or_else(
            || vec![DEFAULT_RACE],
            |table| table.rows().filter_map(row_key).collect(),
        )
    }

    pub fn class_ids(&self) -> Vec<u32> {
        self.table("classes").map_or_else(
            || vec![DEFAULT_CLASS],
            |table| table.rows().filter_map(row_key).collect(),
        )
    }

    pub fn default_class(&self, race: u32) -> Option<u32> {
        match self.table("races") {
            Some(table) => row_uint(table.get(race)?, "default_class"),
            None => (race == DEFAULT_RACE).then_some(DEFAULT_CLASS),
        }
    }

    pub fn class_for_slot(&self, nation: u32, slot: u32) -> Option<u32> {
        let Some(table) = self.table("classes") else {
            return (slot == 1).then_some(DEFAULT_CLASS);
        };
        let mut generic = None;
        for row in table
            .rows()
            .filter(|row| row_uint(*row, "create_slot") == Some(slot))
        {
            match row_uint(row, "nation") {
                Some(id) if id == nation => return row_key(row),
                None => generic = row_key(row),
                _ => {}
            }
        }
        generic
    }

    /// The class line of `class` (GST-111): its `line`, or the class itself.
    fn line(&self, class: u32) -> u32 {
        self.table("classes")
            .and_then(|table| table.get(class))
            .and_then(|row| row_uint(row, "line"))
            .unwrap_or(class)
    }

    /// GST-091A: the `select_rigs` row whose race is `race` and whose line is `class`'s line; `None` without the table
    /// or such a row.
    pub fn select_rig(&self, race: u32, class: u32) -> Option<SelectRig> {
        let line = self.line(class);
        let row = self
            .table(SELECT_RIGS)?
            .rows()
            .find(|row| row_uint(*row, "race") == Some(race) && row_uint(*row, "line") == Some(line))?;
        let character = match row.get("character")? {
            Value::Asset(id) | Value::Str(id) => id.to_owned(),
            _ => return None,
        };
        let plugs = match row.get("plugs") {
            Some(Value::List(items)) => items
                .iter()
                .filter_map(|item| match item {
                    Value::Asset(id) | Value::Str(id) => Some((*id).to_owned()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        Some(SelectRig { character, plugs })
    }

    pub fn looks(&self, race: u32, class: u32) -> Option<u32> {
        let line = self.line(class);
        if let Some(looks) = self
            .table("race_looks")
            .and_then(|table| {
                table
                    .rows()
                    .find(|row| row_uint(*row, "race") == Some(race) && row_uint(*row, "line") == Some(line))
            })
            .and_then(|row| row_uint(row, "looks"))
        {
            return Some(looks);
        }
        match self.table("races") {
            Some(table) => row_uint(table.get(race)?, "looks"),
            None => (race == DEFAULT_RACE).then_some(0),
        }
    }

    pub fn creation(&self, race: u32, class: u32) -> Option<CreationRow> {
        let Some(table) = self.table("creation") else {
            return (race == DEFAULT_RACE && class == DEFAULT_CLASS).then_some(DEFAULT_CREATION);
        };
        let row = table
            .rows()
            .find(|row| row_uint(*row, "race") == Some(race) && row_uint(*row, "class") == Some(class))?;
        let base = match row.get("base")? {
            Value::List(items) => items
                .iter()
                .filter_map(|item| match item {
                    Value::Int(value) => i32::try_from(*value).ok(),
                    _ => None,
                })
                .collect(),
            _ => return None,
        };
        let parts = match row.get("parts")? {
            Value::List(items) => items.iter().filter_map(unsigned_table_value).collect(),
            _ => return None,
        };
        Some(CreationRow {
            base,
            parts,
            points: u16::try_from(row_uint(row, "points")?).ok()?,
            looks: row_uint(row, "looks"),
            right_hand: row_uint(row, "right_hand")?,
            left_hand: row_uint(row, "left_hand")?,
        })
    }

    /// Shared creation checks for a client preview and the server's request validation (GST-112).
    pub fn permits_creation(
        &self,
        nation: u32,
        race: u32,
        class: u32,
        face: u8,
        hair: u8,
        spent: &[u16],
    ) -> bool {
        let (expected_nation, face_count, hair_count) = match self.table("races") {
            Some(table) => match table.get(race) {
                Some(row) => (
                    row_uint(row, "nation"),
                    row_uint(row, "face_count").unwrap_or(1),
                    row_uint(row, "hair_count").unwrap_or(0),
                ),
                None => return false,
            },
            None if race == DEFAULT_RACE => (Some(DEFAULT_NATION), 1, 0),
            None => return false,
        };
        self.creation(race, class).is_some_and(|row| {
            expected_nation == Some(nation)
                && u32::from(face) < face_count
                && u32::from(hair) < hair_count.max(1)
                && spent.len() == row.base.len()
                && spent.iter().map(|n| u32::from(*n)).sum::<u32>() == u32::from(row.points)
                && self.permits_stat_allocations(spent)
        })
    }

    fn permits_stat_allocations(&self, spent: &[u16]) -> bool {
        let Some(limits) = self.table(super::server::CREATION_STAT_LIMITS) else {
            return true;
        };
        let mut stats: Vec<_> = self
            .table("creation_stats")
            .into_iter()
            .flat_map(Table::rows)
            .collect();
        stats.sort_by_key(|row| row_uint(*row, "order"));
        spent.iter().zip(stats).all(|(&points, stat)| {
            row_key(stat).and_then(|id| limits.get(id)).is_none_or(|limit| {
                let points = u32::from(points);
                row_uint(limit, "min_points").is_some_and(|min| points >= min)
                    && row_uint(limit, "max_points").is_some_and(|max| points <= max)
            })
        })
    }

    fn load(profile: &Profile, source: &dyn ProfileSource) -> Checked<Self> {
        let mut tables = BTreeMap::new();
        let files: BTreeSet<_> = source
            .list("tables/")
            .map_err(|e| Box::new(Problem::file("tables/", ProblemKind::Source(e))))?
            .into_iter()
            .collect();
        for name in CREATION_TABLES.iter().map(|(name, _)| *name).chain([
            "forms",
            super::server::STATS,
            super::server::CREATION_STAT_LIMITS,
        ]) {
            let file = crate::compiled_table_id(name);
            if !files.contains(&file) || profile.tables().schema(name).is_none() {
                continue;
            }
            let table = profile
                .tables()
                .open_from(source, name)
                .map_err(|e| Box::new(Problem::file(&file, ProblemKind::Invalid(e.to_string()))))?;
            validate_table(name, &table)?;
            tables.insert(name.to_owned(), Arc::new(table));
        }
        let data = Self { tables };
        data.validate_rows(profile)?;
        Ok(data)
    }

    fn validate_rows(&self, profile: &Profile) -> Checked {
        let nations = self.nation_ids();
        let races = self.race_ids();
        let classes = self.class_ids();
        let stats: BTreeSet<_> = self
            .table("creation_stats")
            .into_iter()
            .flat_map(|table| table.rows())
            .filter_map(row_key)
            .collect();
        if let Some(limits) = self.table(super::server::CREATION_STAT_LIMITS) {
            let file = crate::compiled_table_id(super::server::CREATION_STAT_LIMITS);
            for row in limits.rows() {
                Check::root(&file).at(row.key()).at("id").require(
                    row_key(row).is_some_and(|id| stats.contains(&id)),
                    "unknown creation stat ID",
                )?;
            }
        }
        if let Some(table) = self.table(super::server::STATS) {
            for id in &stats {
                Check::root("tables/creation_stats.cstbl")
                    .at(id)
                    .at("id")
                    .require(
                        table.get(*id).is_some(),
                        "creation stat has no matching stats row",
                    )?;
            }
        }
        if let Some(nation) = self.default_nation(profile) {
            let file = match profile.origin("front.default_nation") {
                Some(crate::Origin::File(file)) => file.as_str(),
                _ => FRONT_FILE,
            };
            Check::root(file)
                .at("default_nation")
                .require(nations.contains(&nation), "unknown nation ID")?;
        }
        for (name, columns) in [
            ("races", &[("nation", &nations), ("default_class", &classes)][..]),
            ("classes", &[("nation", &nations), ("line", &classes)][..]),
            ("creation", &[("race", &races), ("class", &classes)][..]),
            ("race_looks", &[("race", &races), ("line", &classes)][..]),
            (SELECT_RIGS, &[("race", &races), ("line", &classes)][..]),
        ] {
            if let Some(table) = self.table(name) {
                let file = crate::compiled_table_id(name);
                for row in table.rows() {
                    for (column, valid) in columns {
                        if let Some(id) = row_uint(row, column) {
                            Check::root(&file)
                                .at(row.key())
                                .at(column)
                                .require(valid.contains(&id), &format!("unknown ID {id}"))?;
                        }
                    }
                }
            }
        }
        if let Some(table) = self.table("classes") {
            for row in table.rows() {
                if let Some(Value::List(items)) = row.get("favoured") {
                    for item in &items {
                        let at = Check::root("tables/classes.cstbl").at(row.key()).at("favoured");
                        at.require(
                            unsigned_table_value(item).is_some_and(|n| stats.contains(&n)),
                            "unknown creation stat ID",
                        )?;
                    }
                }
            }
        }
        if let Some(table) = self.table("creation") {
            for row in table.rows() {
                let at = Check::root("tables/creation.cstbl").at(row.key()).at("base");
                at.require(
                    matches!(row.get("base"), Some(Value::List(values)) if values.len() == stats.len()),
                    "expected one base value per creation stat",
                )?;
            }
        }
        Ok(())
    }
}

fn row_key(row: cs_formats::table::RowRef<'_>) -> Option<u32> {
    match row.key() {
        cs_formats::table::KeyRef::U32(value) => Some(value),
        _ => None,
    }
}

fn unsigned_table_value(value: &Value<'_>) -> Option<u32> {
    match value {
        Value::UInt(n) => u32::try_from(*n).ok(),
        _ => None,
    }
}

fn row_uint(row: cs_formats::table::RowRef<'_>, column: &str) -> Option<u32> {
    unsigned_table_value(&row.get(column)?)
}

/// Checks row limits and invariants that a CSTBL column schema cannot express.
pub fn validate_table(name: &str, table: &Table) -> Checked {
    super::server::validate_table(name, table)?;
    let file = crate::compiled_table_id(name);
    let check = Check::root(&file);
    if let Some((_, max)) = CREATION_TABLES.iter().find(|(table, _)| *table == name) {
        check
            .at("rows")
            .require(table.len() <= *max, &format!("expected at most {max} rows"))?;
    } else if name != "forms" {
        return Ok(());
    }
    let mut pairs = BTreeSet::new();
    let mut names = BTreeSet::new();
    for row in table.rows() {
        let at = check.at(row.key());
        let value = |key| row_uint(row, key);
        match name {
            "creation" => at.at("class").require(
                pairs.insert((value("race"), value("class"))),
                "duplicate race/class pair",
            )?,
            "race_looks" | SELECT_RIGS => at.at("line").require(
                pairs.insert((value("race"), value("line"))),
                "duplicate race/class line pair",
            )?,
            "classes" if value("create_slot").is_some() => at.at("create_slot").require(
                pairs.insert((value("nation"), value("create_slot"))),
                "duplicate class slot in the same nation",
            )?,
            "creation_stats" => {
                if let Some(Value::Str(value)) = row.get("ui_key") {
                    at.at("ui_key").require(
                        word(value) && names.insert(value),
                        "invalid or repeated creation stat UI key",
                    )?;
                }
                at.at("order").require(
                    pairs.insert((value("order"), None)),
                    "duplicate creation stat order",
                )?;
            }
            "forms" => {
                if let Some(Value::List(disabled)) = row.get("disabled") {
                    for (i, value) in disabled.iter().enumerate() {
                        let at = at.at("disabled").at(i);
                        at.require(
                            matches!(value, Value::Str(name) if super::controls::action(name).is_some()),
                            "unknown disabled action",
                        )?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn validate_references(
    profile: &Profile,
    source: &dyn ProfileSource,
    creation: &CreationTables,
    warnings: &mut Vec<crate::LoadWarning>,
) -> Checked {
    let mut references = References::new(profile, source, creation);
    let result = references.validate();
    warnings.append(&mut references.warnings);
    result
}

struct References<'a> {
    profile: &'a Profile,
    source: &'a dyn ProfileSource,
    creation: &'a CreationTables,
    assets: Option<BTreeSet<String>>,
    /// The compiled string namespaces of the default language.
    strings: Option<cs_formats::strings::Catalog>,
    /// The same with loose sources (STR-003) for the namespaces that have no compiled one (GST-110, Q-2250).
    loose_strings: Option<cs_formats::strings::Catalog>,
    tables: BTreeMap<&'static str, Option<Table>>,
    warnings: Vec<crate::LoadWarning>,
}

impl<'a> References<'a> {
    fn new(profile: &'a Profile, source: &'a dyn ProfileSource, creation: &'a CreationTables) -> Self {
        Self {
            profile,
            source,
            creation,
            assets: None,
            strings: None,
            loose_strings: None,
            tables: BTreeMap::new(),
            warnings: Vec::new(),
        }
    }

    fn validate(&mut self) -> Checked {
        use super::{audio, controls};
        let root = |key, default_file, file_key| {
            let file = match self.profile.origin(key) {
                Some(crate::Origin::File(file)) => file.as_str(),
                _ => default_file,
            };
            Check::root(file).at(file_key)
        };
        // The legacy flat file allowed soft audio references. GST-181 applies to the canonical file.
        if matches!(self.profile.origin(audio::FRONT_MUSIC), Some(crate::Origin::File(file)) if file == FRONT_FILE)
            && let Some(id) = audio::front_music(self.profile)
        {
            self.asset_of_kinds(
                &root(audio::FRONT_MUSIC, FRONT_FILE, "music"),
                id,
                &["sound", "music"],
            )?;
        }
        for (key, file_key) in [
            ("front.introduction.default", "introduction.default"),
            ("front.select.level", "select.level"),
            (SELECT_INFO, "select.info"),
            (SELECT_EMPTY_HINT, "select.empty_hint"),
            ("front.loading.version", "loading.version"),
        ] {
            if matches!(self.profile.origin(key), Some(crate::Origin::File(_)))
                && let Some(id) = self.profile.str(key)
                && id != key
            {
                self.text(&root(key, FRONT_FILE, file_key), id)?;
            }
        }
        if let Some(doc) = self.profile.structured_file(MESSAGES_FILE) {
            for (role, value) in front_message_fields(doc)? {
                let at = Check::root(MESSAGES_FILE).at(role);
                if let Some(id) = value.as_str() {
                    self.text(&at, id)?;
                } else {
                    for key in ["text", "title"] {
                        if let Some(id) = value.get(key).and_then(Field::as_str) {
                            self.text(&at.at(key), id)?;
                        }
                    }
                }
            }
        }
        if let Some(doc) = self.profile.structured_file(controls::MESSAGES_FILE) {
            for (role, value) in doc {
                if let Some(id) = value.get("text").and_then(Field::as_str) {
                    self.text(&Check::root(controls::MESSAGES_FILE).at(role).at("text"), id)?;
                }
            }
        }
        if let Some(rows) = self
            .profile
            .structured_file(controls::CONTROLS_FILE)
            .and_then(|doc| doc.get("interact"))
            .and_then(|section| section.get("confirm"))
            .and_then(Field::as_array)
        {
            for (i, row) in rows.iter().enumerate() {
                if let Some(id) = row.get("text").and_then(Field::as_str) {
                    self.text(
                        &Check::root(controls::CONTROLS_FILE)
                            .at("interact.confirm")
                            .at(i)
                            .at("text"),
                        id,
                    )?;
                }
            }
        }

        for (key, table) in [
            ("controls.move_marker", "effects"),
            ("aim.circle_effect", "effects"),
            ("move.platform_zones", "zones"),
            ("move.indoor.zones", "zones"),
            ("move.npc_always_collide", "looks"),
            ("move.npc_never_collide", "looks"),
        ] {
            let file_key = key.split_once('.').map_or(key, |(_, key)| key);
            let at = root(key, controls::CONTROLS_FILE, key);
            let at = if at.file == controls::CONTROLS_FILE {
                at
            } else {
                Check::root(at.file).at(file_key)
            };
            if let Some(n) = self
                .profile
                .int(key)
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n != 0)
            {
                self.numeric(&at, table, n)?;
            }
            for (i, value) in self.profile.list(key).unwrap_or_default().iter().enumerate() {
                if let ProfileValue::Int(n) = value
                    && let Ok(n) = u32::try_from(*n)
                {
                    self.numeric(&at.at(i), table, n)?;
                }
            }
        }
        if let Some(id) = self
            .profile
            .structured_file(SPLASH_FILE)
            .and_then(|doc| doc.get("sound"))
            .and_then(Field::as_str)
        {
            self.asset(&Check::root(SPLASH_FILE).at("sound"), id, "sound")?;
        }
        for (id, scene) in self
            .profile
            .structured_files()
            .filter(|(id, _)| id.starts_with(SCENES_PREFIX))
        {
            if let Some(zone) = scene.get("zone").and_then(Field::as_str) {
                self.asset(&Check::root(id).at("zone"), zone, "zone")?;
            }
        }
        self.loading()?;
        self.creation()
    }

    fn loading(&mut self) -> Checked {
        let Some(doc) = self.profile.structured_file(LOADING_FILE) else {
            return Ok(());
        };
        let check = Check::root(LOADING_FILE);
        let nations = self.creation.nation_ids();
        for (i, variant) in rows(&check, doc, "variants", 16)?.iter().enumerate() {
            let check = check.at("variants").at(i);
            if let Some(nation) = variant
                .get("winner")
                .and_then(Field::as_integer)
                .and_then(|n| u32::try_from(n).ok())
            {
                check
                    .at("winner")
                    .require(nation == 0 || nations.contains(&nation), "unknown nation ID")?;
            }
            if let Some(zones) = variant.get("zones").and_then(Field::as_array) {
                for (i, zone) in zones.iter().enumerate() {
                    if let Some(zone) = zone.as_integer().and_then(|n| u32::try_from(n).ok()) {
                        self.numeric(&check.at("zones").at(i), "zones", zone)?;
                    }
                }
            }
            if let Some(pictures) = variant.get("pictures").and_then(Field::as_table) {
                for (path, asset) in pictures {
                    if let Some(asset) = asset.as_str() {
                        self.asset(&check.at("pictures").at(path), asset, "texture")?;
                    }
                }
            }
        }
        for (i, phase) in rows(&check, doc, "phases", 32)?.iter().enumerate() {
            if let Some(text) = phase.get("text").and_then(Field::as_str) {
                self.text(&check.at("phases").at(i).at("text"), text)?;
            }
        }
        Ok(())
    }

    fn creation(&mut self) -> Checked {
        let mut scenes = BTreeMap::new();
        if let Some(nations) = self.creation.table("nations") {
            for row in nations.rows() {
                if let (Some(nation), Some(Value::Asset(scene))) = (row_key(row), row.get("select_scene")) {
                    // GST-080 (Q-2250): only a scene outside the scene folder is refused. One the profile lacks is
                    // logged at run time and treated as no scene, so it has no slots or clips to check.
                    Check::root("tables/nations.cstbl")
                        .at(nation)
                        .at("select_scene")
                        .require(scene.starts_with(SCENES_PREFIX), "unknown select scene")?;
                    // GST-090: a scene a nation selects in must have every slot; other descriptors need none.
                    if let Some(doc) = self.profile.structured_file(scene) {
                        missing_slot(scene, doc, character_slots(self.profile))?;
                        scenes.insert(nation, scene);
                    }
                }
            }
        }
        for name in ["nations", "races", "classes", "creation_stats"] {
            if let Some(table) = self.creation.table(name) {
                let file = crate::compiled_table_id(name);
                for row in table.rows() {
                    for col in table.schema().columns() {
                        if matches!(col.ty, ColumnType::Scalar(ScalarType::Text))
                            && let Some(Value::Text(id)) = row.get(&col.name)
                        {
                            self.text_with_loose(&Check::root(&file).at(row.key()).at(&col.name), id)?;
                        }
                    }
                }
            }
        }
        for name in ["races", "race_looks", "creation"] {
            if let Some(table) = self.creation.table(name) {
                let file = crate::compiled_table_id(name);
                for row in table.rows() {
                    if let Some(look) = row_uint(row, "looks").filter(|id| *id != 0) {
                        self.numeric(&Check::root(&file).at(row.key()).at("looks"), "looks", look)?;
                    }
                }
            }
        }
        if let Some(races) = self.creation.table("races") {
            for row in races.rows() {
                let Some(Value::Asset(character)) = row.get("select_character") else {
                    continue;
                };
                let at = Check::root("tables/races.cstbl")
                    .at(row.key())
                    .at("select_character");
                self.asset(&at, character, "character")?;
                if let Some(scene) = row_uint(row, "nation").and_then(|nation| scenes.get(&nation)) {
                    self.clips(&at, &row.key().to_string(), character, scene)?;
                }
            }
        }
        // GST-091A: a select rig's character and plugs are known assets of their kinds; its clips warn as a race's
        // select character's do.
        if let Some(rigs) = self.creation.table(SELECT_RIGS) {
            let file = crate::compiled_table_id(SELECT_RIGS);
            for row in rigs.rows() {
                let at = Check::root(&file).at(row.key());
                if let Some(Value::Asset(character)) = row.get("character") {
                    let at = at.at("character");
                    self.asset(&at, character, "character")?;
                    let race = row_uint(row, "race");
                    let nation = race
                        .and_then(|race| self.creation.table("races")?.get(race))
                        .and_then(|race| row_uint(race, "nation"));
                    if let (Some(race), Some(scene)) = (race, nation.and_then(|nation| scenes.get(&nation))) {
                        self.clips(&at, &race.to_string(), character, scene)?;
                    }
                }
                if let Some(Value::List(plugs)) = row.get("plugs") {
                    for (i, plug) in plugs.iter().enumerate() {
                        if let Value::Asset(plug) = plug {
                            self.asset(&at.at("plugs").at(i), plug, "plug")?;
                        }
                    }
                }
            }
        }
        if let Some(forms) = self.creation.table("forms") {
            for row in forms.rows() {
                let at = Check::root("tables/forms.cstbl").at(row.key());
                if let Some(look) = row_uint(row, "look") {
                    self.numeric(&at.at("look"), "looks", look)?;
                }
                if let Some(nation) = row_uint(row, "nation").filter(|id| *id != 0) {
                    at.at("nation")
                        .require(self.creation.nation_ids().contains(&nation), "unknown nation ID")?;
                }
                if let Some(Value::List(values)) = row.get("classes") {
                    let classes = self.creation.class_ids();
                    for (i, class) in values.iter().enumerate() {
                        at.at("classes").at(i).require(
                            unsigned_table_value(class).is_some_and(|n| classes.contains(&n)),
                            "unknown class ID",
                        )?;
                    }
                }
            }
        }
        Ok(())
    }

    /// GST-093 (Q-2250): a clip of `scene` that the clip table of `race`'s select `character` lacks is a warning,
    /// once per race and clip; the character's descriptor and clip table must still read.
    fn clips(&mut self, at: &Check<'_>, race: &str, character: &str, scene: &str) -> Checked {
        use cs_formats::character::{clips, descriptor};
        let bytes = self
            .source
            .read(character, descriptor::MAX_CHARACTER_BYTES)
            .map_err(|error| at.error(error.to_string()))?;
        let descriptor = descriptor::parse(&bytes).map_err(|error| at.error(error.to_string()))?;
        self.asset(at, &descriptor.clips, "animation")?;
        let bytes = self
            .source
            .read(&descriptor.clips, clips::MAX_BYTES)
            .map_err(|error| at.error(error.to_string()))?;
        let clips = clips::parse(&bytes).map_err(|error| at.error(error.to_string()))?;
        let configured = self
            .profile
            .structured_file(scene)
            .and_then(|doc| doc.get("clips"));
        let mut warned = BTreeSet::new();
        for role in ["waiting", "in_view", "chosen"] {
            let name = configured
                .and_then(|doc| doc.get(role))
                .and_then(Field::as_str)
                .unwrap_or(role);
            if clips.by_name(name).is_none() && warned.insert(name) {
                self.warnings.push(crate::LoadWarning::at(
                    scene,
                    format!("clips.{role}"),
                    &format!("race {race}'s select character {character} has no clip {name:?}"),
                ));
            }
        }
        Ok(())
    }

    fn asset(&mut self, at: &Check<'_>, id: &str, kind: &str) -> Checked {
        self.asset_of_kinds(at, id, &[kind])
    }

    fn asset_of_kinds(&mut self, at: &Check<'_>, id: &str, kinds: &[&str]) -> Checked {
        if self.assets.is_none() {
            self.assets = Some(
                self.source
                    .list("")
                    .map_err(|error| at.error(error.to_string()))?
                    .into_iter()
                    .collect(),
            );
        }
        if !self.assets.as_ref().is_some_and(|assets| assets.contains(id)) {
            return Err(at.error(format!("unknown {} asset {id:?}", kinds.join(" or "))));
        }
        if let Some(actual) = self.source.asset_kind(id)
            && !kinds.contains(&actual.as_str())
        {
            return Err(at.error(format!(
                "expected {} asset, found {} for {id:?}",
                kinds.join(" or "),
                actual.as_str()
            )));
        }
        Ok(())
    }

    fn text(&mut self, at: &Check<'_>, id: &str) -> Checked {
        self.string_defined(at, id, false)
    }

    /// GST-110 (Q-2250): a text column's string ID may also come from a loose source.
    fn text_with_loose(&mut self, at: &Check<'_>, id: &str) -> Checked {
        self.string_defined(at, id, true)
    }

    fn string_defined(&mut self, at: &Check<'_>, id: &str, loose: bool) -> Checked {
        at.require(ids::is_valid_string_id(id), "invalid string ID")?;
        let language = super::fonts::default_language(self.profile).to_ascii_lowercase();
        let slot = if loose {
            &mut self.loose_strings
        } else {
            &mut self.strings
        };
        if slot.is_none() {
            *slot = Some(string_catalog(self.source, &language, loose).map_err(|error| at.error(error))?);
        }
        at.require(
            slot.as_ref()
                .and_then(|catalog| catalog.get(&language, id))
                .is_some(),
            &format!("unknown string ID {id:?}"),
        )
    }

    fn numeric(&mut self, at: &Check<'_>, name: &'static str, id: u32) -> Checked {
        if let std::collections::btree_map::Entry::Vacant(entry) = self.tables.entry(name) {
            let file = crate::compiled_table_id(name);
            let files = self
                .source
                .list("tables/")
                .map_err(|error| at.error(error.to_string()))?;
            let table = if files.contains(&file) {
                Some(
                    self.profile
                        .tables()
                        .open_from(self.source, name)
                        .map_err(|error| at.error(error.to_string()))?,
                )
            } else {
                None
            };
            entry.insert(table);
        }
        at.require(
            self.tables
                .get(name)
                .and_then(Option::as_ref)
                .is_some_and(|table| table.find(id).is_some()),
            &format!("unknown {name} ID {id}"),
        )
    }
}

/// The string catalog of `language`: its compiled namespaces, and with `loose` its loose sources
/// (`strings/<lang>/<namespace>.toml`, STR-003) for each namespace that has no compiled one, as the items and skills
/// string checks read them (a compiled namespace wins).
fn string_catalog(
    source: &dyn ProfileSource,
    language: &str,
    loose: bool,
) -> Result<cs_formats::strings::Catalog, String> {
    use cs_formats::strings;
    let prefix = format!("strings/{language}/");
    let files = source.list(&prefix).map_err(|error| error.to_string())?;
    let mut catalog = strings::Catalog::new(language).map_err(|error| error.to_string())?;
    for file in &files {
        let name = file.strip_prefix(&prefix).unwrap_or(file);
        if file.ends_with(".csstr") {
            let bytes = source
                .read(file, strings::MAX_FILE_BYTES)
                .map_err(|error| error.to_string())?;
            catalog.insert(file, bytes).map_err(|error| error.to_string())?;
        } else if loose
            && !name.contains('/')
            && let Some(namespace) = name.strip_suffix(".toml")
        {
            let compiled = strings::asset_path(language, namespace).map_err(|error| error.to_string())?;
            if files.contains(&compiled) {
                continue;
            }
            let bytes = source
                .read(file, strings::MAX_FILE_BYTES)
                .map_err(|error| error.to_string())?;
            let table = strings::parse_source(language, namespace, &bytes)
                .map_err(|error| format!("{file}: {error}"))?;
            let bytes = strings::write(&table).map_err(|error| error.to_string())?;
            catalog
                .insert(&compiled, bytes)
                .map_err(|error| error.to_string())?;
        }
    }
    Ok(catalog)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MANIFEST_ID, MemorySource, engine};

    const MANIFEST: &str = "name = 'test'\nversion = '1.0.0'\nprofile_api = '3.0'\n";

    fn load(source: MemorySource) -> Result<Profile, LoadError> {
        Profile::load(
            &source.with(MANIFEST_ID, MANIFEST),
            &engine::profile_schema().unwrap(),
            &engine::engine_tables().unwrap(),
        )
    }

    #[test]
    fn gst_080_select_fog_validates_colour_bounds_required_fields_and_order() {
        let file = "profile/front/select/sample.toml";
        for (fog, bad_key) in [
            ("{colour = 0xFF203040, start = 40, end = 560}", None),
            ("{colour = -1, start = 40, end = 560}", Some("colour")),
            ("{colour = 0x100000000, start = 40, end = 560}", Some("colour")),
            ("{colour = 1, start = -1, end = 560}", Some("start")),
            ("{colour = 1, start = 40, end = 40}", Some("end")),
            ("{colour = 1, start = 40, end = inf}", Some("end")),
            ("{colour = 1, start = 40}", Some("end")),
        ] {
            let doc = toml::from_str(&format!("fog = {fog}")).unwrap();
            let result = validate_scene(file, &doc, 0, &BTreeSet::new());
            if let Some(key) = bad_key {
                let message = result.unwrap_err().to_string();
                assert!(
                    message.contains(file) && message.contains(&format!("fog.{key}")),
                    "{message}"
                );
            } else {
                assert!(result.is_ok(), "{result:?}");
            }
        }
    }

    #[test]
    fn t_gst_11_create_slide_cross_margin_accepts_its_signed_range() {
        let source = |margin: &str| {
            MemorySource::new().with(
                FRONT_FILE,
                format!("[create.slide]\ngroups = [{{ group = 'race_group', from = 'left', margin = 50, pace = 'own'{margin} }}]"),
            )
        };
        for margin in ["", ", cross_margin = -4096", ", cross_margin = 4096"] {
            assert!(load(source(margin)).is_ok());
        }
        for margin in [
            ", cross_margin = -4097",
            ", cross_margin = 4097",
            ", cross_margin = inf",
        ] {
            assert!(
                load(source(margin))
                    .unwrap_err()
                    .to_string()
                    .contains("cross_margin")
            );
        }
    }

    // HUD-007, GST-040: `group_name.{n}` is a run scanned from 1; its first element is required and the rest are
    // `run`. GST-055, Q-1535: the `gauge.{n}` scan reports nothing, so each gauge is optional.
    #[test]
    fn hud_007_gst_040_group_names_are_a_run_and_gauges_are_scanned_without_a_report() {
        assert_eq!(screen_role_mark("login", "group_name.1"), RoleMark::Required);
        for role in ["group_name.2", "group_name.20", "group_name.{n}"] {
            assert_eq!(screen_role_mark("login", role), RoleMark::Run, "{role}");
        }
        for role in ["gauge.1", "gauge.2", "gauge.12"] {
            assert_eq!(
                screen_role_mark("world_entry", role),
                RoleMark::Optional,
                "{role}"
            );
        }
        for role in ["group_mark_left.1", "group_mark_right.3"] {
            assert_eq!(screen_role_mark("login", role), RoleMark::Optional, "{role}");
        }
        // GST-059: every `group_gauge.{n}.{m}` is optional and has no default path, so only a profile that maps it
        // has a flat list.
        for role in ["group_gauge.1.1", "group_gauge.3.12"] {
            assert_eq!(screen_role_mark("login", role), RoleMark::Optional, "{role}");
        }
        let default = load(MemorySource::new()).unwrap();
        assert_eq!(
            screen_path(&default, "login", "group_gauge.2.1").as_deref(),
            Some("")
        );
        let mapped = load(MemorySource::new().with(
            SCREENS_FILE,
            "[login]\n'group_gauge.{n}.{m}' = 'rows/row_{n}/g{m}'",
        ))
        .unwrap();
        assert_eq!(
            screen_path(&mapped, "login", "group_gauge.2.3").as_deref(),
            Some("rows/row_2/g3")
        );
        // The families belong to their windows only.
        assert_eq!(
            screen_role_mark("world_entry", "group_name.2"),
            RoleMark::Required
        );
        assert_eq!(screen_role_mark("login", "gauge.2"), RoleMark::Required);
        assert_eq!(screen_role_mark("world_entry", "name"), RoleMark::Required);
        assert_eq!(
            screen_role_mark("login", "homepage"),
            RoleMark::When(RoleCondition::Website)
        );

        // GST-012: the client logs every unresolved role but an optional one, one whose condition fails and a run's
        // element after the first (Q-1670).
        assert!(RoleMark::Required.reported(|_| false));
        assert!(!RoleMark::Run.reported(|_| true));
        assert!(screen_role_mark("login", "group_name.1").reported(|_| false));
        assert!(!screen_role_mark("login", "group_name.5").reported(|_| true));
        assert!(!RoleMark::Optional.reported(|_| true));
        assert!(RoleMark::When(RoleCondition::Registration).reported(|c| c == RoleCondition::Registration));
        assert!(!RoleMark::When(RoleCondition::Website).reported(|c| c == RoleCondition::Registration));
    }

    #[test]
    fn t_gst_02_unresolved_control_paths_and_empty_profile() {
        let profile = load(MemorySource::new().with(
            SCREENS_FILE,
            "[login]\naccount = 'missing/account'\nregister = ''\n'group_name.{n}' = 'different/Group_{nn}'",
        ))
        .unwrap();
        assert_eq!(
            screen_path(&profile, "login", "account").as_deref(),
            Some("missing/account")
        );
        assert_eq!(screen_path(&profile, "login", "register").as_deref(), Some(""));
        assert_eq!(
            screen_path(&profile, "login", "group_name.3").as_deref(),
            Some("different/Group_03")
        );
        assert_eq!(
            screen_path(&profile, "login", "quit").as_deref(),
            Some("panel_account/quit")
        );
        assert_eq!(
            message_ids(&profile, "login.full"),
            Some(("front.login.full".into(), None))
        );
        let default = load(MemorySource::new()).unwrap();
        let creation = &default.front_data().creation;
        assert_eq!(creation.nation_ids(), [1]);
        assert_eq!(creation.race_ids(), [1]);
        assert_eq!(creation.class_ids(), [1]);
        assert_eq!(creation.default_class(1), Some(1));
        assert_eq!(creation.class_for_slot(1, 1), Some(1));
        assert_eq!(creation.creation(1, 1), Some(DEFAULT_CREATION));
        assert!(creation.permits_creation(1, 1, 1, 0, 0, &[]));
        assert!(!creation.permits_creation(1, 1, 1, 1, 0, &[]));
        assert_eq!(
            screen_path(&default, "loading", "version").as_deref(),
            Some("version")
        );
    }

    #[test]
    fn t_gst_02_refusals_point_at_file_and_key() {
        let scene = "profile/front/scenes/demo.toml";
        let too_many = format!(
            "groups = [{}]",
            vec!["{id='logo',fade_in=1,hold=0,fade_out=1}"; 17].join(",")
        );
        for (file, text, key) in [
            (
                MESSAGES_FILE,
                "'login.bad_role' = 'test.message'",
                "login.bad_role",
            ),
            (FRONT_FILE, "connect_timeout = 121", "connect_timeout"),
            (FRONT_FILE, "[characters]\nslots = 17", "characters.slots"),
            (FRONT_FILE, "[notice]\nseparator = ''", "notice.separator"),
            (
                FRONT_FILE,
                "[create]\nchecks = ['points_left', 'points_left']",
                "create.checks.1",
            ),
            (
                SCREENS_FILE,
                "[login]\n'group_name.{n}' = 'group/{kk}'",
                "login.group_name.{n}",
            ),
            (scene, "slots = 1", "slots"),
            (SPLASH_FILE, too_many.as_str(), "groups"),
            (
                LOADING_FILE,
                "variants = [{window='missing'}]",
                "variants.0.window",
            ),
            (FRONT_FILE, "music = 'audio/absent.csaud'", "music"),
        ] {
            let error = load(MemorySource::new().with(file, text)).unwrap_err();
            assert!(
                error
                    .problems
                    .iter()
                    .any(|p| p.file == file && p.key.as_deref() == Some(key)),
                "{error}"
            );
        }
    }

    #[test]
    fn gst_030_q2129_a_splash_may_list_no_groups_but_then_fades_on_none() {
        if let Err(error) = load(MemorySource::new().with(SPLASH_FILE, "groups = []")) {
            assert!(!error.problems.iter().any(|p| p.file == SPLASH_FILE), "{error}");
        }
        let error =
            load(MemorySource::new().with(SPLASH_FILE, "groups = []\nsound_fade_group = 0")).unwrap_err();
        assert!(
            error
                .problems
                .iter()
                .any(|p| p.file == SPLASH_FILE && p.key.as_deref() == Some("sound_fade_group")),
            "{error}"
        );
    }

    #[test]
    fn gst_083_tracks_hold_separately_and_refuse_bad_values() {
        let file = "profile/front/camera/demo.toml";
        let text = "format=1\nkeys_per_second=2\neye=[[0,0,0],[2,4,0]]\nlook_at=[[0,0,1]]";
        let path = CameraPath::parse(file, text.as_bytes()).unwrap();
        assert_eq!(path.duration(), 1.0);
        assert_eq!(path.up, [0.0, 1.0, 0.0]);
        assert_eq!(path.sample(0.25), ([1.0, 2.0, 0.0], [0.0, 0.0, 1.0]));
        assert_eq!(path.sample(50.0), ([2.0, 4.0, 0.0], [0.0, 0.0, 1.0]));
        for (bad, key) in [
            (text.replace("format=1", "format=2"), "format"),
            (text.replace("second=2", "second=nan"), "keys_per_second"),
            (text.replace("[0,0,1]", "[0,0]"), "look_at.0"),
            (format!("{text}\nup=[0,0,0]"), "up"),
        ] {
            let error = CameraPath::parse(file, bad.as_bytes()).unwrap_err();
            assert_eq!(error.problems[0].file, file);
            assert_eq!(error.problems[0].key.as_deref(), Some(key));
        }
    }

    #[test]
    fn gst_110_creation_tables_read_composed_assets_and_refuse_duplicate_pairs() {
        use cs_formats::table::{NoResolver, RowInput, TableBuilder};
        let tables = engine::engine_tables().unwrap();
        let mut builder = TableBuilder::new(tables.get("creation").unwrap());
        let push = |builder: &mut TableBuilder<()>, id| {
            let mut row = RowInput::new(());
            row.push("id", id, None);
            row.push("race", 1u32, None);
            row.push("class", 1u32, None);
            row.push("base", Vec::<i32>::new(), None);
            row.push("points", 0u16, None);
            row.push("right_hand", 0u32, None);
            row.push("left_hand", 0u32, None);
            row.push("parts", Vec::<u32>::new(), None);
            assert!(builder.push_row(row));
        };
        push(&mut builder, 4u32);
        let table = builder.finish(&NoResolver).unwrap();
        let profile = load(MemorySource::new().with("tables/creation.cstbl", table.bytes())).unwrap();
        assert_eq!(
            profile.front_data().creation.creation(1, 1),
            Some(DEFAULT_CREATION)
        );

        let mut builder = TableBuilder::new(tables.get("creation").unwrap());
        push(&mut builder, 4u32);
        push(&mut builder, 5u32);
        let table = builder.finish(&NoResolver).unwrap();
        let error = load(MemorySource::new().with("tables/creation.cstbl", table.bytes())).unwrap_err();
        assert_eq!(error.problems[0].file, "tables/creation.cstbl");
        assert_eq!(error.problems[0].key.as_deref(), Some("5.class"));
    }

    #[test]
    fn gst_111_looks_use_the_class_line_and_fall_back_to_the_race() {
        use cs_formats::table::{NoResolver, RowInput, TableBuilder};

        let tables = engine::engine_tables().unwrap();
        let mut races = TableBuilder::new(tables.get("races").unwrap());
        for (id, looks) in [(1u32, 14u32), (2, 15)] {
            let mut row = RowInput::new(());
            row.push("id", id, None);
            row.push("nation", 1u32, None);
            row.push("name", "front.fixture.race", None);
            row.push("default_class", 1u32, None);
            row.push("looks", looks, None);
            assert!(races.push_row(row));
        }
        let mut classes = TableBuilder::new(tables.get("classes").unwrap());
        for id in [1u32, 2, 3] {
            let mut row = RowInput::new(());
            row.push("id", id, None);
            row.push("name", "front.fixture.class", None);
            row.push("favoured", Vec::<u16>::new(), None);
            if id == 2 {
                row.push("line", 1u32, None);
            }
            assert!(classes.push_row(row));
        }
        let mut race_looks = TableBuilder::new(tables.get("race_looks").unwrap());
        let mut row = RowInput::new(());
        row.push("id", 1u32, None);
        row.push("race", 1u32, None);
        row.push("line", 1u32, None);
        row.push("looks", 29u32, None);
        assert!(race_looks.push_row(row));
        let mut looks = TableBuilder::new(tables.get("looks").unwrap());
        for id in [14u32, 15, 29] {
            let row = RowInput::new(())
                .with("id", id)
                .with("character", "characters/sample.cschr");
            assert!(looks.push_row(row));
        }
        let strings = cs_formats::strings::parse_source(
            "en",
            "front",
            b"'front.fixture.race'='Sample race'\n'front.fixture.class'='Sample class'",
        )
        .unwrap();

        let profile = load(
            MemorySource::new()
                .with("tables/races.cstbl", races.finish(&NoResolver).unwrap().bytes())
                .with(
                    "tables/classes.cstbl",
                    classes.finish(&NoResolver).unwrap().bytes(),
                )
                .with(
                    "tables/race_looks.cstbl",
                    race_looks.finish(&NoResolver).unwrap().bytes(),
                )
                .with("tables/looks.cstbl", looks.finish(&NoResolver).unwrap().bytes())
                .with(
                    "strings/en/front.csstr",
                    cs_formats::strings::write(&strings).unwrap(),
                ),
        )
        .unwrap();
        let creation = &profile.front_data().creation;
        assert_eq!(creation.looks(1, 1), Some(29));
        assert_eq!(creation.looks(1, 2), Some(29));
        assert_eq!(creation.looks(1, 3), Some(14));
        assert_eq!(creation.looks(2, 2), Some(15));
        assert_eq!(creation.looks(3, 2), None);
    }

    /// GST-091A: `select_rigs` rows match a race and a class line, and give a character and at most 4 plugs, known
    /// assets of their kinds; a race and line pair appears once, and its race and line are known IDs.
    #[test]
    fn gst_091a_select_rigs_match_race_and_line_and_are_checked() {
        use cs_formats::table::{NoResolver, RowInput, TableBuilder};

        let tables = engine::engine_tables().unwrap();
        let mut races = TableBuilder::new(tables.get("races").unwrap());
        for id in [1u32, 2] {
            let row = RowInput::new(())
                .with("id", id)
                .with("nation", 1u32)
                .with("name", "front.fixture.race")
                .with("default_class", 1u32)
                .with("looks", 0u32);
            assert!(races.push_row(row));
        }
        let mut classes = TableBuilder::new(tables.get("classes").unwrap());
        for id in [1u32, 2, 3] {
            let mut row = RowInput::new(())
                .with("id", id)
                .with("name", "front.fixture.class")
                .with("favoured", Vec::<u16>::new());
            if id == 2 {
                row = row.with("line", 1u32);
            }
            assert!(classes.push_row(row));
        }
        let races = races.finish(&NoResolver).unwrap().bytes().to_vec();
        let classes = classes.finish(&NoResolver).unwrap().bytes().to_vec();
        let rigs = |rows: &[(u32, u32, u32, &[&str])]| {
            let mut rigs = TableBuilder::new(tables.get(SELECT_RIGS).unwrap());
            for &(id, race, line, plugs) in rows {
                let row = RowInput::new(())
                    .with("id", id)
                    .with("race", race)
                    .with("line", line)
                    .with("character", "characters/rig.cschr")
                    .with(
                        "plugs",
                        plugs.iter().map(|plug| (*plug).to_owned()).collect::<Vec<_>>(),
                    );
                assert!(rigs.push_row(row));
            }
            rigs.finish(&NoResolver).unwrap().bytes().to_vec()
        };
        let strings = cs_formats::strings::parse_source(
            "en",
            "front",
            b"'front.fixture.race'='Sample race'\n'front.fixture.class'='Sample class'",
        )
        .unwrap();
        let source = |rigs: Vec<u8>| {
            MemorySource::new()
                .with("tables/races.cstbl", races.clone())
                .with("tables/classes.cstbl", classes.clone())
                .with("tables/select_rigs.cstbl", rigs)
                .with("characters/rig.cschr", "format = 1")
                .with("plugs/axe.csplug", "format = 1")
                .with(
                    "strings/en/front.csstr",
                    cs_formats::strings::write(&strings).unwrap(),
                )
        };
        let profile = load(source(rigs(&[(1, 1, 1, &["plugs/axe.csplug"]), (2, 2, 3, &[])]))).unwrap();
        let creation = &profile.front_data().creation;
        let rig = SelectRig {
            character: "characters/rig.cschr".into(),
            plugs: vec!["plugs/axe.csplug".into()],
        };
        assert_eq!(creation.select_rig(1, 1), Some(rig.clone()));
        assert_eq!(creation.select_rig(1, 2), Some(rig), "by the class's line");
        assert_eq!(creation.select_rig(1, 3), None);
        assert_eq!(creation.select_rig(2, 3).unwrap().plugs, Vec::<String>::new());
        assert_eq!(creation.select_rig(2, 1), None);
        let without = load(MemorySource::new()).unwrap();
        assert_eq!(
            without.front_data().creation.select_rig(1, 1),
            None,
            "the table is nullable"
        );

        for (rows, key) in [
            (rigs(&[(1, 1, 1, &[]), (2, 1, 1, &[])]), "2.line"),
            (rigs(&[(1, 3, 1, &[])]), "1.race"),
            (rigs(&[(1, 1, 4, &[])]), "1.line"),
            (rigs(&[(1, 1, 1, &["plugs/missing.csplug"])]), "1.plugs.0"),
        ] {
            let error = load(source(rows)).unwrap_err();
            assert!(
                error
                    .problems
                    .iter()
                    .any(|problem| problem.file == "tables/select_rigs.cstbl"
                        && problem.key.as_deref() == Some(key)),
                "{key}: {error}"
            );
        }
    }

    /// GST-080A, GST-080B: a scene's `objects`, `move_sound` and `light_on` are checked, `light_on = "hover"` needs a
    /// `start_region`, and a slot may give `spot_at`.
    #[test]
    fn gst_080a_gst_080b_built_scene_keys_are_checked() {
        let file = "profile/front/scenes/built.toml";
        let good = "
            objects = [{ model = 'meshes/chairs.glb' }, { model = 'meshes/b.glb', position = [0, -1, 2], heading = 0.5 }]
            view = { eye = [0, -0.2, 7.4], at = [0, -0.4, 0] }
            light_on = 'hover'
            start_region = [0.36, 0.44, 0.64, 0.86]
            move_sound = 2501
            [[slots]]
            index = 0
            position = [0, -1.16, 2.72]
            heading = 0
            create_heading = 0
            spot_from = [0, 2.96, 4.68]
            spot_at = [0, 1.16, 0.78]
        ";
        let source = |scene: &str| {
            MemorySource::new()
                .with(FRONT_FILE, "[characters]\nslots = 1\n")
                .with(file, scene)
                .with("strings/en/front.csstr", fixture_strings())
                .with("tables/nations.cstbl", nation_selecting_in(file))
        };
        load(source(good)).unwrap();
        load(source(&good.replace("light_on = 'hover'", "light_on = 'slot'"))).unwrap();
        for (bad, key) in [
            (
                good.replace("start_region = [0.36, 0.44, 0.64, 0.86]", ""),
                "light_on",
            ),
            (good.replace("'hover'", "'always'"), "light_on"),
            (
                good.replace("{ model = 'meshes/chairs.glb' }", "{ position = [0, 0, 0] }"),
                "objects.0.model",
            ),
            (
                good.replace(
                    "{ model = 'meshes/chairs.glb' }",
                    "{ model = 'meshes/chairs.glb', scale = 2 }",
                ),
                "objects.0.scale",
            ),
            (
                good.replace("heading = 0.5 }", "heading = 'left' }"),
                "objects.1.heading",
            ),
            (
                good.replace("spot_at = [0, 1.16, 0.78]", "spot_at = [0, 1]"),
                "slots.0.spot_at",
            ),
            (good.replace("move_sound = 2501", "move_sound = -1"), "move_sound"),
            (
                good.replace("move_sound = 2501", "move_sound = 'turn'"),
                "move_sound",
            ),
        ] {
            let error = load(source(&bad)).unwrap_err();
            assert!(
                error
                    .problems
                    .iter()
                    .any(|problem| problem.file == file && problem.key.as_deref() == Some(key)),
                "{key}: {error}"
            );
        }
    }

    /// GST-100 (Q-2275): `front.select.draws` is 1 or 2, default 1.
    #[test]
    fn gst_100_select_draws_is_one_or_two_default_one() {
        assert_eq!(select_draws(&load(MemorySource::new()).unwrap()), 1);
        let profile = load(MemorySource::new().with(FRONT_FILE, "[select]\ndraws = 2\n")).unwrap();
        assert_eq!(select_draws(&profile), 2);
        for draws in [0, 3] {
            let error = load(MemorySource::new().with(FRONT_FILE, format!("[select]\ndraws = {draws}\n")))
                .unwrap_err();
            assert!(error.to_string().contains("select.draws"), "{draws}: {error}");
        }
    }

    /// GST-092A, GST-100A: `front.select.form` (default `bar`), `front.select.info` and `front.select.empty_hint`;
    /// with `info` bound, the select window's `name`, `level` and `class` are not required.
    #[test]
    fn gst_092a_gst_100a_select_form_and_info_keys() {
        let profile = load(MemorySource::new()).unwrap();
        assert_eq!(profile.str(SELECT_FORM), Some("bar"));
        assert!(!select_corners(&profile));
        assert_eq!(profile.str(SELECT_INFO), Some(SELECT_INFO));
        assert_eq!(profile.str(SELECT_EMPTY_HINT), Some(SELECT_EMPTY_HINT));
        assert!(!select_info_bound(&profile), "info has no default path");
        for role in ["name", "level", "class"] {
            assert!(!screen_role_unused(&profile, "character_select", role));
        }
        assert_eq!(
            screen_role_mark("character_select", SELECT_INFO_ROLE),
            RoleMark::Required
        );

        let strings = cs_formats::strings::parse_source(
            "en",
            "front",
            b"'front.fixture.info'='{level} {class} {name}'\n'front.fixture.empty'='Empty'",
        )
        .unwrap();
        let profile = load(
            MemorySource::new()
                .with(
                    FRONT_FILE,
                    "[select]\nform = 'corners'\ninfo = 'front.fixture.info'\nempty_hint = 'front.fixture.empty'\n",
                )
                .with(SCREENS_FILE, "[character_select]\ninfo = 'text00'\n")
                .with("strings/en/front.csstr", cs_formats::strings::write(&strings).unwrap()),
        )
        .unwrap();
        assert!(select_corners(&profile));
        assert_eq!(profile.str(SELECT_INFO), Some("front.fixture.info"));
        assert_eq!(profile.str(SELECT_EMPTY_HINT), Some("front.fixture.empty"));
        assert!(select_info_bound(&profile));
        assert_eq!(
            screen_path(&profile, "character_select", SELECT_INFO_ROLE).as_deref(),
            Some("text00")
        );
        for role in ["name", "level", "class"] {
            assert!(screen_role_unused(&profile, "character_select", role), "{role}");
        }
        assert!(!screen_role_unused(&profile, "character_select", "start"));

        let error = load(MemorySource::new().with(FRONT_FILE, "[select]\nform = 'stacked'\n")).unwrap_err();
        assert!(error.to_string().contains("select.form"), "{error}");
        let error = load(MemorySource::new().with(FRONT_FILE, "[select]\ninfo = 'front.fixture.absent'\n"))
            .unwrap_err();
        assert!(error.to_string().contains("select.info"), "{error}");
    }

    /// GST-100B: `front.select.form = "groups"` with `front.select.groups`, a list of at most 16 `{ path, at, pivot,
    /// offset = [0, 0], width = none }`, required and not empty with `groups`; absent, the list is empty and the form
    /// `bar`. A bad form, an empty list with `groups`, a bad path, a width outside 0 … 1 and a 17th entry are refused.
    #[test]
    fn gst_100b_select_groups_are_read_and_required_with_the_groups_form() {
        let profile = load(MemorySource::new()).unwrap();
        assert!(!select_in_groups(&profile));
        assert_eq!(SelectGroup::list(&profile), []);

        let groups = "groups = [\n\
            { path = 'start', at = [0.5, 1], pivot = [0.5, 1], offset = [0, -12] },\n\
            { path = 'frame/top', at = [0, 0], pivot = [0, 0], width = 0.75 },\n]\n";
        let profile =
            load(MemorySource::new().with(FRONT_FILE, format!("[select]\nform = 'groups'\n{groups}")))
                .unwrap();
        assert!(select_in_groups(&profile));
        assert!(!select_corners(&profile));
        assert_eq!(
            SelectGroup::list(&profile),
            [
                SelectGroup {
                    path: "start".into(),
                    at: [0.5, 1.0],
                    pivot: [0.5, 1.0],
                    offset: [0, -12],
                    width: None,
                },
                SelectGroup {
                    path: "frame/top".into(),
                    at: [0.0, 0.0],
                    pivot: [0.0, 0.0],
                    offset: [0, 0],
                    width: Some(0.75),
                },
            ]
        );
        // The list is read in any form; only `groups` places by it.
        let profile = load(MemorySource::new().with(FRONT_FILE, format!("[select]\n{groups}"))).unwrap();
        assert!(!select_in_groups(&profile));
        assert_eq!(SelectGroup::list(&profile).len(), 2);

        let entry = |extra: &str| format!("{{ path = 'start', at = [0, 0], pivot = [0, 0]{extra} }}");
        let seventeen = vec![entry(""); 17].join(", ");
        for (front, key) in [
            ("[select]\nform = 'stacked'\n".to_owned(), "select.form"),
            ("[select]\nform = 'groups'\n".to_owned(), "select.groups"),
            (
                "[select]\nform = 'groups'\ngroups = []\n".to_owned(),
                "select.groups",
            ),
            (
                format!(
                    "[select]\nform = 'groups'\ngroups = [{}]\n",
                    entry("").replace("'start'", "'a//b'")
                ),
                "select.groups.0.path",
            ),
            (
                format!(
                    "[select]\nform = 'groups'\ngroups = [{}]\n",
                    entry("").replace("'start'", "''")
                ),
                "select.groups.0.path",
            ),
            (
                format!(
                    "[select]\nform = 'groups'\ngroups = [{}]\n",
                    entry(", width = 1.5")
                ),
                "select.groups",
            ),
            (
                format!(
                    "[select]\nform = 'groups'\ngroups = [{}]\n",
                    entry(", width = -0.1")
                ),
                "select.groups",
            ),
            (
                format!(
                    "[select]\nform = 'groups'\ngroups = [{}]\n",
                    entry(", offset = [0]")
                ),
                "select.groups",
            ),
            (
                "[select]\nform = 'groups'\ngroups = [{ path = 'start', at = [0, 0] }]\n".to_owned(),
                "select.groups",
            ),
            (
                format!("[select]\nform = 'groups'\ngroups = [{seventeen}]\n"),
                "select.groups",
            ),
        ] {
            let error = load(MemorySource::new().with(FRONT_FILE, front.as_str())).unwrap_err();
            assert!(error.to_string().contains(key), "{front}: {error}");
        }
        let sixteen = vec![entry(""); 16].join(", ");
        load(MemorySource::new().with(
            FRONT_FILE,
            format!("[select]\nform = 'groups'\ngroups = [{sixteen}]\n"),
        ))
        .unwrap();
    }

    /// GST-120A: `front.create.turn_rate` (rad/s, default 1.5, 0 to 20); `turn_left` and `turn_right` have no default
    /// path and are used by the overlay form only.
    #[test]
    fn gst_120a_turn_rate_range_and_turn_roles() {
        let profile = load(MemorySource::new()).unwrap();
        assert_eq!(create_turn_rate(&profile), 1.5);
        for role in [TURN_LEFT, TURN_RIGHT] {
            assert_eq!(
                screen_path(&profile, "character_create", role).as_deref(),
                Some("")
            );
            assert!(!screen_role_unused(&profile, "character_create", role));
        }
        for (rate, expected) in [("0", 0.0), ("20", 20.0), ("2.25", 2.25)] {
            let profile =
                load(MemorySource::new().with(FRONT_FILE, format!("[create]\nturn_rate = {rate}\n")))
                    .unwrap();
            assert_eq!(create_turn_rate(&profile), expected, "{rate}");
        }
        for rate in ["-0.5", "20.5", "inf", "'fast'"] {
            let error = load(MemorySource::new().with(FRONT_FILE, format!("[create]\nturn_rate = {rate}\n")))
                .unwrap_err();
            assert!(error.to_string().contains("create.turn_rate"), "{rate}: {error}");
        }
        let profile = load(
            MemorySource::new()
                .with(FRONT_FILE, "[create]\nform = 'screen'\n")
                .with(
                    SCREENS_FILE,
                    "[character_create]\npreview_area = 'model'\nturn_left = 'left'\nturn_right = 'right'\n",
                ),
        )
        .unwrap();
        for role in [TURN_LEFT, TURN_RIGHT] {
            assert!(screen_role_unused(&profile, "character_create", role), "{role}");
        }
        assert_eq!(
            screen_path(&profile, "character_create", TURN_LEFT).as_deref(),
            Some("left")
        );
    }

    /// GST-116A: a `front.create.slide` group may give `cross = "centre"` (or `edge`, the default); anything else is
    /// refused.
    #[test]
    fn gst_116a_slide_cross_is_edge_or_centre() {
        let source = |cross: &str| {
            MemorySource::new().with(
                FRONT_FILE,
                format!("[create.slide]\ngroups = [{{ group = 'race_group', from = 'left', margin = 50, pace = 'own'{cross} }}]"),
            )
        };
        for cross in ["", ", cross = 'edge'", ", cross = 'centre'"] {
            load(source(cross)).unwrap();
        }
        for cross in [", cross = 'center'", ", cross = 1"] {
            let error = load(source(cross)).unwrap_err();
            assert!(
                error.to_string().contains("create.slide.groups.0.cross"),
                "{cross}: {error}"
            );
        }
    }

    /// GST-090A: a slot's optional `scale` and `create_scale` lie in 0.1 … 10, and `create_position` is three numbers.
    #[test]
    fn gst_090a_slot_scale_and_create_place_are_checked() {
        let file = "profile/front/scenes/sample.toml";
        let source = |extra: &str| {
            MemorySource::new()
                .with(FRONT_FILE, "[characters]\nslots=1")
                .with(file, format!("{ONE_SLOT}{extra}"))
                .with("strings/en/front.csstr", fixture_strings())
                .with("tables/nations.cstbl", nation_selecting_in(file))
        };
        load(source("")).unwrap();
        load(source(
            "scale = 0.1\ncreate_scale = 10\ncreate_position = [-1, 0.5, 2]\n",
        ))
        .unwrap();
        load(source("scale = 2.5\ncreate_scale = 0.75\n")).unwrap();
        for (bad, key) in [
            ("scale = 0.05\n", "slots.0.scale"),
            ("scale = 10.5\n", "slots.0.scale"),
            ("scale = 'big'\n", "slots.0.scale"),
            ("create_scale = 0\n", "slots.0.create_scale"),
            ("create_scale = 11\n", "slots.0.create_scale"),
            ("create_position = [1, 2]\n", "slots.0.create_position"),
            ("create_position = [1, 2, inf]\n", "slots.0.create_position"),
            ("create_size = 1\n", "slots.0.create_size"),
        ] {
            let error = load(source(bad)).unwrap_err();
            assert!(
                error.problems.iter().any(|problem| problem.file == file
                    && problem
                        .key
                        .as_deref()
                        .is_some_and(|at| at == key || at.starts_with(&format!("{key}.")))),
                "{bad}: {error}"
            );
        }
    }

    /// A compiled nations table with one nation (name, history and king label `front.fixture.nation`) that selects
    /// in `scene`.
    fn nation_selecting_in(scene: &str) -> Vec<u8> {
        use cs_formats::table::{NoResolver, RowInput, TableBuilder};
        let tables = engine::engine_tables().unwrap();
        let mut nations = TableBuilder::new(tables.get("nations").unwrap());
        nations.push_row(
            RowInput::new(())
                .with("id", 1u32)
                .with("name", "front.fixture.nation")
                .with("history", "front.fixture.nation")
                .with("king_label", "front.fixture.nation")
                .with("select_scene", scene),
        );
        nations.finish(&NoResolver).unwrap().bytes().to_vec()
    }

    #[test]
    fn gst_090_scene_requires_every_slot_index() {
        let file = "profile/front/scenes/sample.toml";
        let first =
            "[[slots]]\nindex=0\nposition=[1,2,3]\nheading=0.5\ncreate_heading=0.25\nspot_from=[4,5,6]\n";
        let second = first.replace("index=0", "index=1");
        let nations = nation_selecting_in(file);
        let source = |scene: String| {
            MemorySource::new()
                .with(FRONT_FILE, "[characters]\nslots=2")
                .with(file, scene)
                .with("strings/en/front.csstr", fixture_strings())
                .with("tables/nations.cstbl", nations.clone())
        };
        assert!(load(source(format!("{second}{first}"))).is_ok());
        for bad in [
            first.to_owned(),
            format!("{first}{first}"),
            format!("{first}{}", second.replace("index=1", "index=2")),
        ] {
            let error = load(source(bad)).unwrap_err();
            assert!(
                error.problems.iter().any(|problem| problem.file == file
                    && problem.key.as_deref().is_some_and(|key| key.starts_with("slots"))),
                "{error}"
            );
        }
    }

    /// GST-040A, GST-090: `front.login.scene` names a scene descriptor by name; its `view`, `images`, `figures` and
    /// `sound` are checked. Only a scene a nation selects in needs every slot, whether or not it is the login scene.
    #[test]
    fn gst_040a_gst_090_login_scene_keys_are_checked_and_only_a_select_scene_needs_slots() {
        let file = "profile/front/scenes/intro.toml";
        let scene = "
            backdrop = 0xFF000000
            view = { eye = [0.2, 0.9, -1.6], at = [-0.2, 1.1, 0.1] }
            images = [{ texture = 'textures/moon.ktx2', at = [100, 50], scale = 1.3 }, { texture = 'textures/b.ktx2', at = [0, 0] }]
            figures = [{ model = 'characters/a.cschr', clip = 0 }, { model = 'characters/b.cschr', clip = 'idle', position = [1, 0, 2], heading = 0.5 }]
            sound = { sound = 35, restart_every = 21.66 }
        ";
        let front = "login.scene = 'intro'\n[characters]\nslots = 2\n";
        let profile = load(MemorySource::new().with(FRONT_FILE, front).with(file, scene)).unwrap();
        assert_eq!(login_scene(&profile).as_deref(), Some(file));
        let profile = load(MemorySource::new()).unwrap();
        assert_eq!(profile.str(LOGIN_SCENE), Some(""));
        assert_eq!(login_scene(&profile), None, "default none");

        // Not named as the login scene and selected in by no nation, the same file needs no slots either.
        let unnamed = "[characters]\nslots = 2\n";
        load(MemorySource::new().with(FRONT_FILE, unnamed).with(file, scene)).unwrap();

        for (bad, key) in [
            ("view = { eye = [0, 2, 0], at = [0, 1, 0] }", "view.at"),
            ("view = { eye = [0, 2, 0] }", "view.at"),
            (
                "view = { eye = [0, 2, 0], at = [1, 1, 0], up = [0, 1, 0] }",
                "view.up",
            ),
            ("images = [{ at = [0, 0] }]", "images.0.texture"),
            (
                "images = [{ texture = 'textures/a.ktx2', at = [0] }]",
                "images.0.at",
            ),
            (
                "images = [{ texture = 'textures/a.ktx2', at = [0, 0], scale = -1 }]",
                "images.0.scale",
            ),
            ("figures = [{ clip = 0 }]", "figures.0.model"),
            ("figures = [{ model = 'characters/a.cschr' }]", "figures.0.clip"),
            (
                "figures = [{ model = 'characters/a.cschr', clip = -1 }]",
                "figures.0.clip",
            ),
            (
                "figures = [{ model = 'characters/a.cschr', clip = '' }]",
                "figures.0.clip",
            ),
            (
                "figures = [{ model = 'characters/a.cschr', clip = 0, slot = 1 }]",
                "figures.0.slot",
            ),
            ("sound = { sound = 35, restart_every = 0 }", "sound.restart_every"),
            ("sound = { sound = -1, restart_every = 2 }", "sound.sound"),
            ("sound = { restart_every = 2 }", "sound.sound"),
        ] {
            let error = load(MemorySource::new().with(FRONT_FILE, front).with(file, bad)).unwrap_err();
            assert!(
                error
                    .problems
                    .iter()
                    .any(|problem| problem.file == file && problem.key.as_deref() == Some(key)),
                "{bad}: {error}"
            );
        }

        // A nation that selects in a scene needs its slots, as the login scene or not.
        let nations = nation_selecting_in(file);
        for front in [front, unnamed] {
            let error = load(
                MemorySource::new()
                    .with(FRONT_FILE, front)
                    .with(file, scene)
                    .with("strings/en/front.csstr", fixture_strings())
                    .with("tables/nations.cstbl", nations.clone()),
            )
            .unwrap_err();
            assert!(
                error
                    .problems
                    .iter()
                    .any(|problem| problem.file == file && problem.key.as_deref() == Some("slots")),
                "{front}: {error}"
            );
        }
    }

    /// Compiled `front` strings for the creation fixtures: `front.fixture.nation` and `front.fixture.known`.
    fn fixture_strings() -> Vec<u8> {
        let strings = cs_formats::strings::parse_source(
            "en",
            "front",
            b"'front.fixture.nation'='Nation'\n'front.fixture.known'='Known'",
        )
        .unwrap();
        cs_formats::strings::write(&strings).unwrap()
    }

    const ONE_SLOT: &str =
        "[[slots]]\nindex=0\nposition=[1,2,3]\nheading=0.5\ncreate_heading=0.25\nspot_from=[4,5,6]\n";

    /// GST-080, GST-110 (Q-2250): a nation's `select_scene` is an asset under `profile/front/scenes/`; one outside
    /// that folder is refused at load. One the profile lacks is not refused: the client logs it and treats it as no
    /// scene, so it has no slots or clips to check.
    #[test]
    fn gst_080_q2250_only_a_select_scene_outside_the_scene_folder_is_refused() {
        let file = "profile/front/scenes/sample.toml";
        let camera = "profile/front/camera/sample.toml";
        let source = |scene: &str| {
            MemorySource::new()
                .with(FRONT_FILE, "[characters]\nslots=1")
                .with(file, ONE_SLOT)
                .with(
                    camera,
                    "format=1\nkeys_per_second=2\neye=[[0,0,0]]\nlook_at=[[0,0,1]]",
                )
                .with("strings/en/front.csstr", fixture_strings())
                .with("tables/nations.cstbl", nation_selecting_in(scene))
        };
        for scene in [file, "profile/front/scenes/absent.toml"] {
            let profile = load(source(scene)).unwrap();
            assert_eq!(profile.front_data().creation.nation_ids(), [1], "{scene}");
            assert!(profile.warnings().is_empty(), "{scene}: {:?}", profile.warnings());
        }
        let error = load(source(camera)).unwrap_err();
        assert!(
            error
                .problems
                .iter()
                .any(|problem| problem.file == "tables/nations.cstbl"
                    && problem.key.as_deref() == Some("1.select_scene")
                    && problem.to_string().contains("unknown select scene")),
            "{error}"
        );
    }

    /// GST-110, STR-002: every `text` column of `nations`, `races`, `classes` and `creation_stats` names a string ID
    /// of the default language; an unknown one is refused at its row and column.
    #[test]
    fn gst_110_creation_text_columns_name_known_string_ids() {
        use cs_formats::table::{NoResolver, RowInput, TableBuilder};
        fn row(table: &str, bad: Option<(&str, &str)>) -> RowInput<()> {
            let text = |column: &str| match bad {
                Some((name, id)) if name == column => id.to_owned(),
                _ => "front.fixture.known".to_owned(),
            };
            let row = RowInput::new(()).with("id", 1u32);
            match table {
                "nations" => row
                    .with("name", text("name"))
                    .with("history", text("history"))
                    .with("create_text", text("create_text"))
                    .with("king_label", text("king_label")),
                "races" => row
                    .with("nation", 1u32)
                    .with("name", text("name"))
                    .with("help", text("help"))
                    .with("default_class", 1u32)
                    .with("looks", 0u32),
                "classes" => row
                    .with("name", text("name"))
                    .with("help", text("help"))
                    .with("favoured", Vec::<u16>::new()),
                _ => row
                    .with("name", text("name"))
                    .with("help", text("help"))
                    .with("ui_key", "power")
                    .with("order", 0u8),
            }
        }
        let tables = engine::engine_tables().unwrap();
        for table in ["nations", "races", "classes", "creation_stats"] {
            let schema = tables.get(table).unwrap();
            let file = crate::compiled_table_id(table);
            let source = |row| {
                let mut builder = TableBuilder::new(schema);
                assert!(builder.push_row(row));
                MemorySource::new()
                    .with(file.clone(), builder.finish(&NoResolver).unwrap().bytes())
                    .with("strings/en/front.csstr", fixture_strings())
            };
            load(source(row(table, None))).unwrap();
            let columns: Vec<_> = schema
                .columns()
                .iter()
                .filter(|col| matches!(col.ty, ColumnType::Scalar(ScalarType::Text)))
                .map(|col| col.name.clone())
                .collect();
            assert!(columns.len() >= 2, "{table}");
            for column in columns {
                let error = load(source(row(table, Some((&column, "front.fixture.unknown"))))).unwrap_err();
                assert!(
                    error.problems.iter().any(|problem| problem.file == file
                        && problem.key.as_deref() == Some(format!("1.{column}").as_str())
                        && problem
                            .to_string()
                            .contains("unknown string ID \"front.fixture.unknown\"")),
                    "{table}.{column}: {error}"
                );
            }
        }
    }

    /// GST-091, GST-093 (Q-2250): a race's `select_character` must be a known character asset whose descriptor and
    /// clip table read. In the scene its nation selects in, a clip of the scene's `clips` (default `waiting`,
    /// `in_view` and `chosen`) that its clip table lacks is a load warning, once per race and clip, not a refusal.
    #[test]
    fn gst_091_gst_093_q2250_missing_select_clips_warn_and_unknown_select_characters_are_refused() {
        use cs_formats::character::{
            clips::{Clip, ClipTable},
            descriptor::Character,
        };
        use cs_formats::table::{NoResolver, RowInput, TableBuilder};
        let scene_file = "profile/front/scenes/sample.toml";
        let character = "characters/sample.cschr";
        let clips_file = "characters/sample.csclips";
        let tables = engine::engine_tables().unwrap();
        let races = |character: &str| {
            let mut races = TableBuilder::new(tables.get("races").unwrap());
            assert!(
                races.push_row(
                    RowInput::new(())
                        .with("id", 4u32)
                        .with("nation", 1u32)
                        .with("name", "front.fixture.known")
                        .with("default_class", 1u32)
                        .with("looks", 0u32)
                        .with("select_character", character)
                )
            );
            races.finish(&NoResolver).unwrap().bytes().to_vec()
        };
        let source = |selected: &str, scene: &str, names: &[&str]| {
            let clips = names
                .iter()
                .zip(0u8..)
                .map(|(name, i)| Clip::new(*name, f32::from(i) * 10.0, f32::from(i) * 10.0 + 5.0))
                .collect();
            MemorySource::new()
                .with(FRONT_FILE, "[characters]\nslots=1")
                .with(scene_file, format!("{ONE_SLOT}{scene}"))
                .with("strings/en/front.csstr", fixture_strings())
                .with("tables/nations.cstbl", nation_selecting_in(selected))
                .with("tables/races.cstbl", races(character))
                .with(
                    character,
                    Character::new("characters/sample.csskel", "characters/sample.cstime", clips_file)
                        .to_toml(),
                )
                .with(clips_file, ClipTable::new(clips).unwrap().to_toml())
        };
        let warnings = |selected: &str, scene: &str, names: &[&str]| -> Vec<String> {
            load(source(selected, scene, names))
                .unwrap()
                .warnings()
                .iter()
                .map(ToString::to_string)
                .collect()
        };
        let named = "[clips]\nwaiting='idle'\nin_view='idle'\nchosen='bow'\n";
        assert_eq!(
            warnings(scene_file, "", &["waiting", "in_view", "chosen"]),
            Vec::<String>::new()
        );
        assert_eq!(
            warnings(scene_file, named, &["idle", "bow"]),
            Vec::<String>::new()
        );
        let missing = |role: &str, clip: &str| {
            format!("{scene_file} clips.{role}: race 4's select character {character} has no clip \"{clip}\"")
        };
        assert_eq!(
            warnings(scene_file, "", &["waiting", "in_view"]),
            [missing("chosen", "chosen")]
        );
        assert_eq!(
            warnings(scene_file, "", &[]),
            [
                missing("waiting", "waiting"),
                missing("in_view", "in_view"),
                missing("chosen", "chosen")
            ]
        );
        // `idle` serves two roles and is warned about once.
        assert_eq!(
            warnings(scene_file, named, &["waiting", "in_view", "bow"]),
            [missing("waiting", "idle")]
        );
        assert_eq!(
            warnings(scene_file, named, &["other"]),
            [missing("waiting", "idle"), missing("chosen", "bow")]
        );
        // A nation whose scene file is absent has no scene, so no clips are checked.
        assert_eq!(
            warnings("profile/front/scenes/absent.toml", "", &[]),
            Vec::<String>::new()
        );

        // The select character itself must be a known asset.
        let error = load(
            source(scene_file, "", &["waiting", "in_view", "chosen"])
                .with("tables/races.cstbl", races("characters/absent.cschr")),
        )
        .unwrap_err();
        assert!(
            error
                .problems
                .iter()
                .any(|problem| problem.file == "tables/races.cstbl"
                    && problem.key.as_deref() == Some("4.select_character")
                    && problem.to_string().contains("unknown character asset")),
            "{error}"
        );
        // And its clip table must read.
        let error =
            load(source(scene_file, "", &["waiting"]).with(clips_file, "[[clip]]\nname = 1")).unwrap_err();
        assert!(
            error
                .problems
                .iter()
                .any(|problem| problem.file == "tables/races.cstbl"
                    && problem.key.as_deref() == Some("4.select_character")),
            "{error}"
        );
    }

    /// GST-110, STR-003 (Q-2250): a text column's string ID may come from a loose source
    /// `strings/<lang>/<namespace>.toml`, as the client's catalog reads them; a compiled namespace wins over the loose
    /// file of the same namespace, and an ID defined in neither is refused.
    #[test]
    fn gst_110_q2250_text_columns_read_loose_sources_and_a_compiled_namespace_wins() {
        use cs_formats::table::{NoResolver, RowInput, TableBuilder};
        let tables = engine::engine_tables().unwrap();
        let nations = |name: &str| {
            let mut nations = TableBuilder::new(tables.get("nations").unwrap());
            assert!(nations.push_row(RowInput::new(()).with("id", 1u32).with("name", name)));
            nations.finish(&NoResolver).unwrap().bytes().to_vec()
        };
        let loose = "'front.fixture.loose' = 'Loose'\n";
        let source = |name: &str| {
            MemorySource::new()
                .with("tables/nations.cstbl", nations(name))
                .with("strings/en/front.toml", loose)
                .with("strings/en/realm.toml", "'realm.fixture.loose' = 'Loose realm'\n")
        };
        let refused = |source: MemorySource, id: &str| {
            let error = load(source).unwrap_err();
            assert!(
                error
                    .problems
                    .iter()
                    .any(|problem| problem.file == "tables/nations.cstbl"
                        && problem.key.as_deref() == Some("1.name")
                        && problem
                            .to_string()
                            .contains(&format!("unknown string ID \"{id}\""))),
                "{id}: {error}"
            );
        };
        // Loose sources only.
        load(source("front.fixture.loose")).unwrap();
        load(source("realm.fixture.loose")).unwrap();
        refused(source("front.fixture.unknown"), "front.fixture.unknown");
        // A compiled `front` namespace replaces the loose `front` file, but not the loose `realm` one.
        let compiled = |id: &str| source(id).with("strings/en/front.csstr", fixture_strings());
        load(compiled("front.fixture.known")).unwrap();
        load(compiled("realm.fixture.loose")).unwrap();
        refused(compiled("front.fixture.loose"), "front.fixture.loose");
    }

    #[test]
    fn gst_180_front_defaults_and_numeric_limits_match_the_profile_keys() {
        let schema = engine::profile_schema().unwrap();
        for (key, default, min, max) in [
            ("default_nation", 1, 1, 255),
            ("login.account_max_bytes", 20, 1, 128),
            ("login.password_max_bytes", 128, 1, 128),
            ("world_list.max_groups", 20, 1, 64),
            ("world_list.offset_x", 20, -4096, 4096),
            ("world_list.colour", 0xffff_ffff, 0, 0xffff_ffff),
            ("world_list.selected_colour", 0xff00_ff00, 0, 0xffff_ffff),
            ("world_entry.group_step", 25, -1024, 1024),
            ("world_entry.entry_step", 24, -1024, 1024),
            ("world_entry.gauge.low", 1, 1, 64),
            ("world_entry.gauge.medium", 4, 1, 64),
            ("world_entry.gauge.high", 8, 1, 64),
            ("world_entry.gauge.full", 12, 1, 64),
            ("select.draws", 1, 1, 2),
            ("create.help_colour", 0xffff_ff00, 0, 0xffff_ffff),
        ] {
            let entry = schema.entry(&format!("front.{key}")).unwrap();
            assert_eq!(entry.default, ProfileValue::Int(default), "{key}");
            assert_eq!(entry.ty, ValueType::int(min, max), "{key}");
        }
        for (key, default, min, max) in [
            ("connect_timeout", 15.0, 1.0, 120.0),
            ("login.timeout", 600.0, 0.0, 86_400.0),
            ("login.retry_delay", 2.0, 0.0, 60.0),
            ("create.slide.speed", 1300.0, 1.0, 100_000.0),
            ("create.slide.min_step", 2.0, 0.0, 1000.0),
        ] {
            let entry = schema.entry(&format!("front.{key}")).unwrap();
            assert_eq!(entry.default, ProfileValue::Float(default), "{key}");
            assert_eq!(entry.ty, ValueType::float(min, max), "{key}");
        }
        let profile = load(MemorySource::new()).unwrap();
        for (key, expected) in [
            ("login.random_nation_layout", false),
            ("login.options_confirm", false),
            ("login.homepage_exits", true),
            ("login.keep_credentials", true),
            ("login.hide_window_on_ban", false),
            ("login.centre_panels", false),
            ("select.select_or_create", false),
        ] {
            assert_eq!(profile.bool(&format!("front.{key}")), Some(expected), "{key}");
        }
        for (key, expected) in [
            ("world_list.separator", ""),
            ("introduction.default", "front.introduction.default"),
            ("notice.separator", "#"),
            ("nation_select", "auto"),
            ("select.level", "front.select.level"),
            ("select.delete", "confirm_name"),
            ("select.handover", "clip_end"),
            ("create.slide.lead", "race_group"),
            ("loading.version", "front.loading.version"),
            ("loading.version_source", "build"),
            ("loading.version_value", ""),
        ] {
            assert_eq!(profile.str(&format!("front.{key}")), Some(expected), "{key}");
        }
        for (key, [x, y]) in [
            ("introduction.offset", [-25, 30]),
            ("world_entry.origin", [-40, -245]),
            ("loading.version_position", [10, 10]),
        ] {
            assert_eq!(
                profile.list(&format!("front.{key}")),
                Some([ProfileValue::Int(x), ProfileValue::Int(y)].as_slice()),
                "{key}"
            );
        }
        assert!(profile.str("front.music").is_none_or(str::is_empty));
        assert_eq!(
            profile.list("front.create.checks").unwrap(),
            [
                "name_empty",
                "name_length",
                "name_charset",
                "name_forbidden",
                "name_blocked",
                "race_unset",
                "class_unset",
                "points_left",
            ]
            .map(ProfileValue::from)
        );
    }

    #[test]
    fn gst_182_front_profile_bounds_identify_the_offending_file_and_key() {
        let scene = "profile/front/scenes/sample.toml";
        let camera = "profile/front/camera/sample.toml";
        // One schema and table set for every case keeps the test fast.
        let schema = engine::profile_schema().unwrap();
        let tables = engine::engine_tables().unwrap();
        for (file, key, document) in [
            (
                FRONT_FILE,
                "characters.slots",
                "[characters]\nslots=17".to_owned(),
            ),
            (
                FRONT_FILE,
                "world_list.max_groups",
                "[world_list]\nmax_groups=65".to_owned(),
            ),
            (
                SPLASH_FILE,
                "groups",
                format!(
                    "groups=[{}]",
                    "{id='logo',fade_in=1,hold=0,fade_out=1},".repeat(17)
                ),
            ),
            (
                scene,
                "lights",
                format!(
                    "slots=[{{index=0,position=[0,0,0],heading=0,create_heading=0,spot_from=[0,1,0]}}]\nlights=[{}]",
                    "{kind='point'},".repeat(5)
                ),
            ),
            (
                LOADING_FILE,
                "variants",
                format!("variants=[{}]", "{window='loading'},".repeat(17)),
            ),
            (
                LOADING_FILE,
                "phases",
                format!(
                    "phases=[{}]",
                    "{phase='start',text='front.loading.start'},".repeat(33)
                ),
            ),
            (
                MESSAGES_FILE,
                "select.sample",
                "'select.sample'='front.select.sample'".to_owned(),
            ),
        ] {
            let source = MemorySource::new()
                .with(FRONT_FILE, "[characters]\nslots=1")
                .with(file, document);
            let errors = Profile::load(&source.with(MANIFEST_ID, MANIFEST), &schema, &tables).unwrap_err();
            assert!(
                errors
                    .problems
                    .iter()
                    .any(|problem| problem.file == file && problem.key.as_deref() == Some(key)),
                "{errors}"
            );
        }
        for count in [4096, 4097] {
            let text = format!(
                "format=1\nkeys_per_second=1\nlook_at=[[0,0,1]]\neye=[{}]",
                "[0,0,0],".repeat(count)
            );
            let parsed = CameraPath::parse(camera, text.as_bytes());
            if count == 4096 {
                assert_eq!(parsed.unwrap().eye.len(), 4096);
            } else {
                let problem = parsed.unwrap_err();
                assert_eq!(problem.problems[0].file, camera);
                assert_eq!(problem.problems[0].key.as_deref(), Some("eye"));
            }
        }
    }

    #[test]
    fn gst_190_message_catalogue_pins_styles_actions_and_arguments() {
        use MessageBehaviour::*;
        use MessageStyle::*;

        let rows: &[(MessageStyle, MessageBehaviour, &[&str], &str)] = &[
            (
                Ok,
                Quit,
                &[],
                "startup.outdated startup.use_launcher startup.invalid_data login.timeout select.blocked connection.lost",
            ),
            (Wait, None, &[], "login.connecting world.connecting"),
            (
                Ok,
                Quit,
                &["server", "code"],
                "login.connect_failed world.connect_failed",
            ),
            (
                Ok,
                None,
                &[],
                "login.full login.maintenance login.refused login.bad_credentials register.ok register.name_taken register.name_invalid register.password_weak register.disabled register.rate_limited world.full world.closed world.maintenance world.banned select.no_free_slot select.delete_disabled create.name_empty create.name_charset create.name_forbidden create.name_length create.name_blocked create.race_unset create.class_unset create.points_left create.name_taken create.name_invalid create.slot_used create.not_allowed create.refused",
            ),
            (Ok, Quit, &["until"], "login.banned"),
            (YesNo, RetryLogin, &[], "login.already_online"),
            (Ok, None, &["seconds"], "login.rate_limited"),
            (YesNo, Options, &[], "login.options"),
            (Ok, None, &["server", "code"], "world.login_failed"),
            (YesNo, ConfirmNation, &[], "nation.confirm"),
            (YesNo, Quit, &[], "select.exit"),
            (YesNoEntry, DeleteCharacter, &["name"], "select.delete_prompt"),
            (
                Ok,
                None,
                &["code"],
                "select.delete_failed.name_mismatch select.delete_failed.not_found select.delete_failed.level_too_high select.delete_failed.not_allowed",
            ),
            (
                RenameWindow,
                None,
                &["name"],
                "rename.required rename.too_long rename.invalid rename.taken rename.done rename.failed",
            ),
            (Wait, None, &["seconds"], "logout.countdown"),
            (
                Ok,
                Disconnect,
                &["detail"],
                "disconnect.shutdown disconnect.kicked disconnect.banned disconnect.duplicate_login disconnect.protocol_error disconnect.timeout disconnect.version disconnect.maintenance disconnect.other",
            ),
            (Ok, None, &["zone"], "zone.load_failed"),
        ];
        let mut names = BTreeSet::new();
        for &(style, behaviour, args, roles) in rows {
            for name in roles.split_whitespace() {
                assert!(names.insert(name));
                let role = message_role(name).unwrap();
                assert_eq!(
                    (role.style, role.behaviour, role.arguments),
                    (style, behaviour, args),
                    "{name}"
                );
            }
        }
        assert_eq!(names.len(), MESSAGE_ROLES.len());
    }

    #[test]
    fn gst_150_and_153_winner_and_world_data_count_are_validated() {
        let strings = cs_formats::strings::parse_source("en", "front", b"'front.phase' = 'Phase'").unwrap();
        let source = MemorySource::new().with("profile/ui/windows.toml", "[demo]")
            .with("strings/en/front.csstr", cs_formats::strings::write(&strings).unwrap())
            .with(LOADING_FILE, "variants=[{window='demo',winner=1}]\nphases=[{phase='objects',text='front.phase',bar=42},{phase='world_data',text='front.phase',bar='count'}]");
        assert!(load(source).is_ok());
    }
    #[test]
    fn gst_150_loading_war_references_are_checked() {
        let load_variants = |loading: &str| {
            let source = MemorySource::new()
                .with(MANIFEST_ID, format!("{MANIFEST}[parts]\nvalues=['war']"))
                .with(
                    "profile/war.toml",
                    "[[war]]\nid=65535\nname='war.example'\nzones=[7]",
                )
                .with("profile/ui/windows.toml", "[demo]")
                .with(LOADING_FILE, loading);
            Profile::load(
                &source,
                &engine::profile_schema().unwrap(),
                &engine::engine_tables().unwrap(),
            )
        };
        for war in ["", ",war=65535"] {
            assert!(load_variants(&format!("variants=[{{window='demo'{war}}}]")).is_ok());
        }
        for war in ["0", "5", "65536", "-1", "'65535'"] {
            let error = load_variants(&format!("variants=[{{window='demo',war={war}}}]")).unwrap_err();
            assert!(
                error.problems.iter().any(|problem| problem.file == LOADING_FILE
                    && problem.key.as_deref().is_some_and(|key| key.ends_with(".war"))),
                "{error}"
            );
        }
        assert!(load_variants("variants=[{window='demo',war=").is_err());
        assert!(load_variants(&" ".repeat(crate::MAX_FILE_BYTES + 1)).is_err());
        let rows = "{window='demo',war=65535},".repeat(16);
        assert!(load_variants(&format!("variants=[{rows}]")).is_ok());
        assert!(load_variants(&format!("variants=[{rows}{{window='demo'}}]")).is_err());
    }

    // GST-114A: `front.create.form` defaults to `overlay`; `front.create.preview` has its own defaults (fit 1.38, margin
    // 0, Q-2278; pitch 11.31, turn -18, IWN-023's light and filter) and reads a profile's own values.
    #[test]
    fn gst_114a_create_form_and_preview_defaults_and_values() {
        let profile = load(MemorySource::new()).unwrap();
        assert_eq!(profile.str(CREATE_FORM), Some("overlay"));
        assert!(!create_screen(&profile));
        let light = super::super::merchant_profile::PreviewLight {
            position: [0.0, 2.0, 10.0],
            colour: 0xFFDC_FFDC,
            attenuation: 0.5,
            range: 100.0,
        };
        assert_eq!(
            CreatePreviewSettings::from_profile(&profile),
            Some(CreatePreviewSettings {
                fit: 1.38,
                margin: 0.0,
                pitch: 11.31,
                turn: -18.0,
                filter: super::super::items_ui::PreviewFilter::Point,
                light,
            })
        );
        let screens = "[character_create]\npreview_area = 'model'\n";
        let profile = load(
            MemorySource::new()
                .with(
                    FRONT_FILE,
                    "[create]\nform = 'screen'\npreview = { fit = 1.5, margin = 0, pitch = 5, turn = 30, \
                     light = { position = [1, 2, 3], colour = 0xFF102030, attenuation = 1, range = 9 } }\n",
                )
                .with(SCREENS_FILE, screens),
        )
        .unwrap();
        assert!(create_screen(&profile));
        let settings = CreatePreviewSettings::from_profile(&profile).unwrap();
        assert_eq!(
            [settings.fit, settings.margin, settings.pitch, settings.turn],
            [1.5, 0.0, 5.0, 30.0]
        );
        assert_eq!(settings.light.colour, 0xFF10_2030);
        for preview in [
            "{ fit = 1, margin = -0.1, pitch = 1, turn = 1, light = { position = [0, 0, 0], colour = 0, attenuation = 1, range = 1 } }",
            "{ fit = 0, margin = 0, pitch = 1, turn = 1, light = { position = [0, 0, 0], colour = 0, attenuation = 1, range = 1 } }",
            "{ fit = 1, margin = 0, pitch = 1, turn = 1 }",
        ] {
            assert!(
                load(MemorySource::new().with(FRONT_FILE, format!("[create]\npreview = {preview}\n")))
                    .is_err(),
                "{preview}"
            );
        }
        assert!(load(MemorySource::new().with(FRONT_FILE, "[create]\nform = 'window'\n")).is_err());
    }

    // GST-114A: `preview_area` is required in the screen form: a profile turning it on without mapping the role is
    // refused with the screens file and role named; the overlay form leaves the role unused.
    #[test]
    fn gst_114a_the_screen_form_requires_a_preview_area_path() {
        let error = load(MemorySource::new().with(FRONT_FILE, "[create]\nform = 'screen'\n")).unwrap_err();
        assert!(
            error.problems.iter().any(|problem| problem.file == SCREENS_FILE
                && problem.key.as_deref() == Some("character_create.preview_area")),
            "{error}"
        );
        let error = load(
            MemorySource::new()
                .with(FRONT_FILE, "[create]\nform = 'screen'\n")
                .with(SCREENS_FILE, "[character_create]\npreview_area = ''\n"),
        )
        .unwrap_err();
        assert!(error.to_string().contains("preview_area"), "{error}");
        let overlay = load(MemorySource::new()).unwrap();
        assert!(screen_role_unused(&overlay, "character_create", PREVIEW_AREA));
        assert!(!screen_role_unused(&overlay, "character_create", "cancel"));
        assert_eq!(
            screen_path(&overlay, "character_create", PREVIEW_AREA).as_deref(),
            Some("")
        );
        let screen = load(
            MemorySource::new()
                .with(FRONT_FILE, "[create]\nform = 'screen'\n")
                .with(SCREENS_FILE, "[character_create]\npreview_area = 'races/model'\n"),
        )
        .unwrap();
        assert!(!screen_role_unused(&screen, "character_create", PREVIEW_AREA));
        assert_eq!(
            screen_role_mark("character_create", PREVIEW_AREA),
            RoleMark::Required
        );
        assert_eq!(
            screen_path(&screen, "character_create", PREVIEW_AREA).as_deref(),
            Some("races/model")
        );
    }

    // GST-050A, GST-054A: `front.world_list.order` (default `server`, or `population`) and `front.notice.first_last`
    // (default false) read a profile's own values and refuse others.
    #[test]
    fn gst_050a_gst_054a_world_order_and_first_notice_last_keys() {
        let schema = engine::profile_schema().unwrap();
        let order = schema.entry(WORLD_LIST_ORDER).unwrap();
        assert_eq!(order.default, ProfileValue::from("server"));
        assert_eq!(order.ty, ValueType::enumeration(&["server", "population"]));
        let first_last = schema.entry(NOTICE_FIRST_LAST).unwrap();
        assert_eq!(first_last.default, ProfileValue::Bool(false));
        let profile = load(MemorySource::new()).unwrap();
        assert_eq!(profile.str(WORLD_LIST_ORDER), Some("server"));
        assert_eq!(profile.bool(NOTICE_FIRST_LAST), Some(false));
        let profile = load(MemorySource::new().with(
            FRONT_FILE,
            "[world_list]\norder = 'population'\n[notice]\nfirst_last = true\n",
        ))
        .unwrap();
        assert_eq!(profile.str(WORLD_LIST_ORDER), Some("population"));
        assert_eq!(profile.bool(NOTICE_FIRST_LAST), Some(true));
        for bad in ["[world_list]\norder = 'name'\n", "[notice]\nfirst_last = 1\n"] {
            assert!(load(MemorySource::new().with(FRONT_FILE, bad)).is_err(), "{bad}");
        }
    }

    // GST-052B: `front.login.form` defaults to `panels`; the classic form requires a `world_panel` path, which has no
    // default, and `world_panel` and `rights` are unused in the panels form. `rights` is nullable: never reported.
    #[test]
    fn gst_052b_the_classic_login_requires_a_world_panel_path() {
        let panels = load(MemorySource::new()).unwrap();
        assert_eq!(panels.str(LOGIN_FORM), Some("panels"));
        assert!(!login_classic(&panels));
        for role in [WORLD_PANEL, RIGHTS] {
            assert!(screen_role_unused(&panels, "login", role), "{role}");
            assert_eq!(screen_path(&panels, "login", role).as_deref(), Some(""), "{role}");
        }
        assert!(!screen_role_unused(&panels, "login", "panel"));
        assert_eq!(screen_role_mark("login", RIGHTS), RoleMark::Optional);
        assert_eq!(screen_role_mark("login", WORLD_PANEL), RoleMark::Required);

        let error = load(MemorySource::new().with(FRONT_FILE, "[login]\nform = 'classic'\n")).unwrap_err();
        assert!(
            error
                .problems
                .iter()
                .any(|problem| problem.file == SCREENS_FILE
                    && problem.key.as_deref() == Some("login.world_panel")),
            "{error}"
        );
        let classic = load(
            MemorySource::new()
                .with(FRONT_FILE, "[login]\nform = 'classic'\n")
                .with(
                    SCREENS_FILE,
                    "[login]\nworld_panel = 'servers'\nrights = 'copyright'\n",
                ),
        )
        .unwrap();
        assert!(login_classic(&classic));
        for role in [WORLD_PANEL, RIGHTS] {
            assert!(!screen_role_unused(&classic, "login", role), "{role}");
        }
        assert_eq!(
            screen_path(&classic, "login", WORLD_PANEL).as_deref(),
            Some("servers")
        );
        assert!(load(MemorySource::new().with(FRONT_FILE, "[login]\nform = 'bar'\n")).is_err());
    }

    // GST-071A: `front.nation.pages` (default false) and `front.nation.page_fade` (default 3 s); the pages' roles are
    // used only with pages on, and `back` may then be unbound.
    #[test]
    fn gst_071a_nation_page_keys_and_roles() {
        let schema = engine::profile_schema().unwrap();
        let fade = schema.entry(NATION_PAGE_FADE).unwrap();
        assert_eq!(fade.default, ProfileValue::Float(3.0));
        assert_eq!(fade.ty, ValueType::float(0.0, 60.0));
        let off = load(MemorySource::new()).unwrap();
        assert_eq!(off.bool(NATION_PAGES), Some(false));
        assert!(!nation_pages(&off));
        assert_eq!(off.float(NATION_PAGE_FADE), Some(3.0));
        for role in ["page.1", "next.2", "back.1"] {
            assert!(screen_role_unused(&off, "nation_select", role), "{role}");
        }
        assert!(!screen_role_unused(&off, "nation_select", "back"));
        assert_eq!(
            screen_path(&off, "nation_select", "next.2").as_deref(),
            Some("page_2/next")
        );

        let on =
            load(MemorySource::new().with(FRONT_FILE, "[nation]\npages = true\npage_fade = 1.5\n")).unwrap();
        assert!(nation_pages(&on));
        assert_eq!(on.float(NATION_PAGE_FADE), Some(1.5));
        for role in ["page.1", "next.2", "back.1"] {
            assert!(!screen_role_unused(&on, "nation_select", role), "{role}");
            assert_eq!(
                screen_role_mark("nation_select", role),
                RoleMark::Required,
                "{role}"
            );
        }
        assert!(screen_role_unused(&on, "nation_select", "back"));
        assert!(!screen_role_unused(&on, "nation_select", "nation_button.1"));
        for bad in ["page_fade = -1", "page_fade = 61", "pages = 'yes'"] {
            assert!(
                load(MemorySource::new().with(FRONT_FILE, format!("[nation]\n{bad}\n"))).is_err(),
                "{bad}"
            );
        }
    }
}
