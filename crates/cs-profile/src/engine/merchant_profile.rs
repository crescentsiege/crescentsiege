//! MCS-110, MCH-080, IXS-080 and IXC-080 profile declarations.

use crate::{Entry, ProfileSchema, ProfileValue, RegisterError, ValueType as V};

use serde::Deserialize;

use super::{
    hud::{Action, ActionArgument},
    profile_fields::{array, map, optional, read, record},
};

#[derive(Debug, Deserialize)]
pub struct PreviewStoreAction {
    pub action: Action,
    pub arg: Option<ActionArgument>,
    pub confirm: Option<String>,
}

pub fn preview_store_action(profile: &crate::Profile) -> Option<PreviewStoreAction> {
    read(profile, "ixc.preview.store_action")
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct PreviewLight {
    pub position: [f32; 3],
    pub colour: u32,
    pub attenuation: f32,
    pub range: f32,
}

pub(super) fn preview_light_type() -> V {
    preview_light_with(&[])
}

/// A preview light's record, with the `extra` optional fields after its own.
pub(super) fn preview_light_with(extra: &[(&str, V)]) -> V {
    let positive = V::float(f64::from(f32::from_bits(1)), f32::MAX.into());
    record(
        &[
            ("position", V::list(FINITE, 3, 3)),
            ("colour", U32),
            // REN-022 a0 is constant to the light's range and must be nonzero.
            ("attenuation", positive.clone()),
            ("range", positive),
        ],
        extra,
    )
}

pub fn preview_light(profile: &crate::Profile) -> Option<PreviewLight> {
    read(profile, "ixc.preview.light")
}

pub(crate) const FILES: &[(&str, &str)] = &[
    ("stalls", "profile/stalls.toml"),
    ("stalls_world", "profile/world/stalls.toml"),
    ("item_extras", "profile/item_extras.toml"),
    ("item_extras_world", "profile/world/item_extras.toml"),
    ("stalls_ui", "profile/ui/stalls.toml"),
    ("item_extras_ui", "profile/ui/item_extras.toml"),
];

pub(crate) fn group(key: &str) -> Option<&'static str> {
    match key {
        "preview.npcs"
        | "form_choice.timeout"
        | "fortune.per_day"
        | "fortune.timeout"
        | "fortune.cast_on_end"
        | "char_seal.result_state"
        | "char_seal.code_service"
        | "char_seal.cost"
        | "char_seal.min_level" => Some("item_extras_world"),
        "stall.forbidden_zones"
        | "stall.spacing"
        | "stall.move_tolerance"
        | "stall.close_when_empty"
        | "stall.setup_timeout"
        | "stall.browsers_max"
        | "stall.styles"
        | "stall.advert_scope"
        | "mall.balance_max"
        | "mall.deliver"
        | "mall.play_points"
        | "mall.play_minutes"
        | "mall.play_daily_max"
        | "mall.log_days" => Some("stalls_world"),
        _ => match key.split('.').next()? {
            "stall" | "mall" => Some("stalls"),
            "form_choice" | "showcase" | "char_seal" | "fortune" => Some("item_extras"),
            "mch" => Some("stalls_ui"),
            "ixc" => Some("item_extras_ui"),
            _ => None,
        },
    }
}

const U8: V = V::Int { min: 0, max: 255 };
const U16: V = V::Int { min: 0, max: 65_535 };
const U32: V = V::Int {
    min: 0,
    max: 4_294_967_295,
};
// PKG-034: TOML stores profile integers as signed 64-bit values.
const TOML_U64: V = V::Int {
    min: 0,
    max: i64::MAX,
};
const CONTROL: V = V::String { max_len: 255 };
const TEXT: V = V::StringId;
const CONDITION: V = V::String { max_len: 4096 };
const FINITE: V = V::Float {
    min: f32::MIN as f64,
    max: f32::MAX as f64,
};
const NONNEGATIVE: V = V::Float {
    min: 0.0,
    max: f32::MAX as f64,
};

fn fields<const N: usize>(values: [(&str, ProfileValue); N]) -> ProfileValue {
    ProfileValue::Record(
        values
            .into_iter()
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    )
}

/// Registers stall, mall, and item-extras profile entries.
pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    register_shared(schema)?;
    register_merchant_ui(schema)?;
    register_extras_ui(schema)
}

fn register_shared(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    let stall_styles = array(record(&[("style", U8), ("board", V::int(1, 16))], &[]), 16);
    let stall_style_default = vec![fields([("style", 0.into()), ("board", 4.into())])];
    schema.register(Entry::switch(
        "stall.enabled",
        V::Bool,
        true,
        "Enable player stalls.",
    ))?;
    schema.register(Entry::constant(
        "stall.places",
        V::int(1, 32),
        12,
        "Number of stall places.",
    ))?;
    schema.register(Entry::constant(
        "stall.title_max",
        V::int(1, 64),
        48,
        "Maximum stall title bytes.",
    ))?;
    schema.register(Entry::constant(
        "stall.price_max",
        V::int(1, 9_007_199_254_740_991),
        999_999_999,
        "Maximum unit price.",
    ))?;
    schema.register(Entry::binding(
        "stall.forbidden_zones",
        array(U16, 256),
        Vec::<ProfileValue>::new(),
        "Zones prohibiting stalls.",
    ))?;
    schema.register(Entry::constant(
        "stall.spacing",
        V::float(0.0, 20.0),
        0.0,
        "Minimum distance between stalls in metres.",
    ))?;
    schema.register(Entry::constant(
        "stall.move_tolerance",
        V::float(0.0, 5.0),
        0.5,
        "Allowed setup movement in metres.",
    ))?;
    schema.register(Entry::switch(
        "stall.close_when_empty",
        V::Bool,
        true,
        "Close stalls after their last sale.",
    ))?;
    schema.register(Entry::constant(
        "stall.setup_timeout",
        V::float(0.0, 86_400.0),
        0.0,
        "Setup timeout in seconds.",
    ))?;
    schema.register(Entry::constant(
        "stall.range",
        V::float(1.0, 100.0),
        10.0,
        "Browse range in metres.",
    ))?;
    schema.register(Entry::constant(
        "stall.browsers_max",
        V::int(1, 64),
        8,
        "Maximum concurrent browsers.",
    ))?;
    schema.register(Entry::switch(
        "stall.advert_scope",
        V::enumeration(&["interest", "zone"]),
        "interest",
        "Audience for stall adverts.",
    ))?;
    schema.register(Entry::binding(
        "stall.styles",
        stall_styles,
        stall_style_default,
        "Board capacity by stall style.",
    ))?;
    schema.register(Entry::switch("mall.enabled", V::Bool, false, "Enable the mall."))?;
    schema.register(Entry::constant(
        "mall.balance_max",
        TOML_U64,
        1_000_000_000_000_i64,
        "Maximum points balance.",
    ))?;
    schema.register(Entry::switch(
        "mall.deliver",
        V::enumeration(&["bag", "storage"]),
        "bag",
        "Destination for mall purchases.",
    ))?;
    schema.register(Entry::constant(
        "mall.play_points",
        V::int(0, 4_294_967_295),
        0,
        "Points earned per play interval.",
    ))?;
    schema.register(Entry::constant(
        "mall.play_minutes",
        V::int(1, 1_440),
        60,
        "Minutes per play interval.",
    ))?;
    schema.register(Entry::constant(
        "mall.play_daily_max",
        TOML_U64,
        0,
        "Daily play points limit.",
    ))?;
    schema.register(Entry::constant(
        "mall.log_days",
        V::int(0, 3_650),
        0,
        "Days to keep mall logs.",
    ))?;
    schema.register(Entry::constant(
        "form_choice.timeout",
        V::float(1.0, 3_600.0),
        300.0,
        "Time to choose a form in seconds.",
    ))?;
    schema.register(Entry::constant(
        "showcase.delay",
        V::float(0.0, 60.0),
        0.0,
        "Showcase delay in seconds.",
    ))?;
    schema.register(Entry::binding(
        "preview.npcs",
        array(U32, 256),
        Vec::<ProfileValue>::new(),
        "NPC templates that open the preview on interaction.",
    ))?;
    schema.register(Entry::switch(
        "char_seal.enabled",
        V::Bool,
        false,
        "Enable character sealing.",
    ))?;
    schema.register(Entry::binding(
        "char_seal.seal_items",
        array(U32, 16),
        Vec::<ProfileValue>::new(),
        "Items that can seal a character.",
    ))?;
    schema.register(Entry::binding(
        "char_seal.sealed_items",
        array(U32, 16),
        Vec::<ProfileValue>::new(),
        "Items that can release a character.",
    ))?;
    schema.register(Entry::binding(
        "char_seal.result",
        optional(U32),
        ProfileValue::Unset,
        "Item produced by sealing.",
    ))?;
    schema.register(Entry::constant(
        "char_seal.result_state",
        V::int(0, 255),
        0,
        "State of the produced item.",
    ))?;
    schema.register(Entry::constant(
        "char_seal.cost",
        TOML_U64,
        0,
        "Money charged for sealing.",
    ))?;
    schema.register(Entry::constant(
        "char_seal.min_level",
        V::int(0, 65_535),
        1,
        "Minimum character level for sealing.",
    ))?;
    schema.register(Entry::binding(
        "char_seal.code_service",
        optional(U16),
        ProfileValue::Unset,
        "Item service providing the seal code.",
    ))?;
    schema.register(Entry::switch(
        "fortune.enabled",
        V::Bool,
        false,
        "Enable fortune draws.",
    ))?;
    schema.register(Entry::constant(
        "fortune.cards",
        V::int(1, 32),
        14,
        "Number of selectable cards.",
    ))?;
    schema.register(Entry::constant(
        "fortune.per_day",
        V::int(0, 255),
        1,
        "Daily draw limit.",
    ))?;
    schema.register(Entry::constant(
        "fortune.timeout",
        V::float(10.0, 3_600.0),
        600.0,
        "Fortune timeout in seconds.",
    ))?;
    schema.register(Entry::switch(
        "fortune.cast_on_end",
        V::Bool,
        true,
        "Apply the fortune skill when the session ends.",
    ))?;
    Ok(())
}

fn register_merchant_ui(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    let code = V::enumeration(&[
        "ok",
        "stale",
        "busy",
        "not_allowed",
        "requirements",
        "too_heavy",
        "no_space",
        "stack_limit",
        "not_enough_money",
        "money_limit",
        "too_far",
        "dead",
        "trading",
        "cooldown",
        "wrong_state",
        "no_target",
        "price_changed",
        "declined",
        "failed",
        "unavailable",
        "other",
    ]);
    let blocked = array(
        record(&[("window", CONTROL), ("text", TEXT)], &[("colour", U32)]),
        16,
    );
    let silent = array(code.clone(), 8);
    let refusals = array(
        record(
            &[("when", CONDITION), ("text", CONTROL)],
            &[("colour", U32), ("box", V::Bool)],
        ),
        16,
    );
    let add_failures = array(
        record(
            &[("text", CONTROL)],
            &[
                ("code", code.clone()),
                ("when", CONDITION),
                ("colour", U32),
                ("box", V::Bool),
            ],
        ),
        16,
    );
    let browse_failures = array(
        record(&[("text", CONTROL)], &[("code", code.clone()), ("box", V::Bool)]),
        16,
    );
    let refused_windows = array(
        record(
            &[("text", CONTROL)],
            &[
                ("window", CONTROL),
                ("action", super::hud::action_type(true)),
                ("arg", super::hud::argument_type(true)),
                ("colour", U32),
                ("box", V::Bool),
            ],
        ),
        16,
    );
    let styles = array(
        record(
            &[("style", U8)],
            &[
                ("model", V::asset_id()),
                ("offset", FINITE),
                ("board", CONTROL),
                ("board_gap", V::int(i32::MIN.into(), i32::MAX.into())),
                ("board_cells", V::int(0, 16)),
            ],
        ),
        16,
    );
    let style_default = vec![fields([
        ("style", 0.into()),
        ("offset", 0.8.into()),
        ("board", "".into()),
        ("board_gap", 20.into()),
        ("board_cells", 4.into()),
    ])];
    let text_style = record(
        &[],
        &[
            ("role", CONTROL),
            ("size", NONNEGATIVE),
            ("bold", V::Bool),
            ("colour", U32),
            ("effect", V::enumeration(&["none", "shadow", "drop", "outline"])),
        ],
    );
    let plate = record(&[], &[("show", V::Bool), ("style", text_style)]);
    let plate_default = fields([("show", false.into())]);
    let box_codes = map(code, TEXT, 16);

    register_windows(schema, "mch")?;
    let cells = record(
        &[],
        &[
            "stall",
            "stall_counts",
            "copy",
            "copy_counts",
            "board",
            "mall",
            "mall_counts",
        ]
        .map(|name| (name, array(CONTROL, 64))),
    );
    schema.register(Entry::binding(
        "mch.cells",
        map(CONTROL, cells, 4096),
        fields([]),
        "Stall, board and mall control lists by window.",
    ))?;
    schema.register(Entry::binding(
        "mch.notice_colour",
        U32,
        0xffffff00_i64,
        "Colour for merchant notices.",
    ))?;
    schema.register(Entry::binding(
        "mch.stall.notice_colour",
        U32,
        0xffffff00_i64,
        "Colour for stall activity notices.",
    ))?;
    schema.register(Entry::binding(
        "mch.stall.blocked_by",
        blocked.clone(),
        Vec::<ProfileValue>::new(),
        "Windows that prevent opening a stall.",
    ))?;
    schema.register(Entry::binding(
        "mch.stall.silent_codes",
        silent,
        Vec::<ProfileValue>::new(),
        "Result codes without notices.",
    ))?;
    schema.register(Entry::binding(
        "mch.stall.refusals",
        refusals,
        Vec::<ProfileValue>::new(),
        "Conditions that prevent listing an item.",
    ))?;
    schema.register(Entry::constant(
        "mch.stall.price_digits",
        V::int(1, 19),
        19,
        "Maximum digits in the price input.",
    ))?;
    schema.register(Entry::binding(
        "mch.stall.add_failures",
        add_failures,
        Vec::<ProfileValue>::new(),
        "Messages for listing failures.",
    ))?;
    schema.register(Entry::binding(
        "mch.stall.browse_failures",
        browse_failures,
        Vec::<ProfileValue>::new(),
        "Messages for browsing failures.",
    ))?;
    schema.register(Entry::binding(
        "mch.stall.refused_windows",
        refused_windows,
        Vec::<ProfileValue>::new(),
        "Windows and actions blocked during stall operation.",
    ))?;
    schema.register(Entry::constant(
        "mch.stall.advert_interval",
        V::float(0.0, 3_600.0),
        0.0,
        "Seconds between adverts.",
    ))?;
    schema.register(Entry::binding(
        "mch.stall.styles",
        styles,
        style_default,
        "Counter models and board windows by stall style.",
    ))?;
    schema.register(Entry::constant(
        "mch.stall.board_range",
        V::float(0.0, 100.0),
        10.0,
        "Board visibility range in metres.",
    ))?;
    schema.register(Entry::binding(
        "mch.stall.board_when",
        CONDITION,
        "true",
        "Entity condition for showing a stall board.",
    ))?;
    schema.register(Entry::constant(
        "mch.stall.board_raise",
        V::float(0.0, 2.0),
        0.1,
        "Board raise as a fraction of merchant height.",
    ))?;
    schema.register(Entry::constant(
        "mch.stall.view_radius",
        V::float(0.0, 16.0),
        0.0,
        "Model radius multiplier for stall board visibility.",
    ))?;
    schema.register(Entry::constant(
        "mch.stall.view_margin",
        V::float(0.0, 100.0),
        0.0,
        "Additional stall board visibility radius in metres.",
    ))?;
    schema.register(Entry::constant(
        "mch.stall.view_height",
        optional(V::float(0.0, 10.0)),
        ProfileValue::Unset,
        "Height of the upper visibility sphere in metres. Unset uses the head point.",
    ))?;
    schema.register(Entry::binding(
        "mch.stall.plate",
        plate,
        plate_default,
        "Stall title plate style.",
    ))?;
    schema.register(Entry::constant(
        "mch.stall.browse_idle",
        V::float(0.0, 3_600.0),
        0.0,
        "Idle browse timeout in seconds.",
    ))?;
    schema.register(Entry::binding(
        "mch.mall.blocked_by",
        blocked,
        Vec::<ProfileValue>::new(),
        "Windows that prevent opening the mall.",
    ))?;
    schema.register(Entry::binding(
        "mch.mall.confirm",
        optional(TEXT),
        ProfileValue::Unset,
        "Optional mall opening question.",
    ))?;
    schema.register(Entry::binding(
        "mch.mall.box_codes",
        box_codes,
        fields([]),
        "Result codes shown in an acknowledgement box.",
    ))?;
    schema.register(Entry::switch(
        "mch.mall.deliver_bag",
        V::Bool,
        true,
        "Check bag room before a mall purchase.",
    ))?;
    Ok(())
}

fn register_extras_ui(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    let tab_id = V::int(0, 7);
    let sub_tabs = array(record(&[("sub_tab", tab_id.clone())], &[("label", TEXT)]), 8);
    let tabs = array(
        record(
            &[("tab", tab_id), ("kind", V::enumeration(&["item", "form"]))],
            &[("sub_tabs", sub_tabs), ("label", TEXT)],
        ),
        8,
    );
    let tabs_default = vec![fields([
        ("tab", 0.into()),
        ("kind", "item".into()),
        (
            "sub_tabs",
            vec![fields([
                ("sub_tab", 0.into()),
                ("label", "ixc.preview.all".into()),
            ])]
            .into(),
        ),
    ])];
    let preview_light_default = fields([
        ("position", vec![0.0, 2.0, 10.0].into()),
        ("colour", 0xffffffff_i64.into()),
        ("attenuation", 1.0.into()),
        ("range", 100.0.into()),
    ]);
    let store_action = optional(record(
        &[("action", super::hud::action_type(true))],
        &[("arg", super::hud::argument_type(true)), ("confirm", TEXT)],
    ));
    let names_default = vec!["str_text"];
    let refused_states = array(record(&[("state", U8), ("text", TEXT), ("colour", U32)], &[]), 16);
    let tooltip_rows = array(super::items_ui::rows::tooltip_line(), 16);
    let tooltip_default = vec![
        fields([("text", "{sealed_name}".into())]),
        fields([("text", "{sealed_level}".into())]),
    ];
    let info_text = V::OneOf(vec![TEXT, record(&[("literal", CONDITION)], &[])]);
    let info_strings = array(record(&[("control", CONTROL), ("text", info_text)], &[]), 32);
    let page_labels = array(
        record(
            &[("classes", array(U16, 256)), ("controls", array(CONTROL, 256))],
            &[],
        ),
        32,
    );
    let fortune_light = record(
        &[
            ("base", NONNEGATIVE),
            ("amplitude", NONNEGATIVE),
            ("speed", NONNEGATIVE),
        ],
        &[],
    );
    let fortune_light_default = fields([
        ("base", 0.05.into()),
        ("amplitude", 0.05.into()),
        ("speed", 0.2.into()),
    ]);
    let frames = array(V::asset_id(), 64);
    let loops = array(
        record(
            &[
                ("control", CONTROL),
                ("frames", frames.clone()),
                ("start", NONNEGATIVE),
                ("rate", NONNEGATIVE),
                ("repeat", V::Bool),
            ],
            &[],
        ),
        8,
    );
    let final_frames = optional(record(&[("control", CONTROL), ("frames", frames)], &[]));

    register_windows(schema, "ixc")?;
    let place = record(&[("area", U8), ("index", U16)], &[]);
    let places = array(record(&[("control", CONTROL), ("pos", place)], &[]), 64);
    for (window, ty) in [
        (
            "preview",
            record(
                &[],
                &["entries", "entry_names", "entry_texts"].map(|name| (name, array(CONTROL, 64))),
            ),
        ),
        (
            "char_seal_items",
            record(
                &[],
                &["copy", "copy_counts"].map(|name| (name, array(CONTROL, 64))),
            ),
        ),
        (
            "char_seal_info",
            record(&[], &[("places", places.clone()), ("place_counts", places)]),
        ),
    ] {
        schema.register(Entry::binding(
            &format!("ixc.cells.{window}"),
            ty,
            fields([]),
            "Ordered cell and text bindings for the item-extras window.",
        ))?;
    }
    schema.register(Entry::switch(
        "ixc.form.empty_groups",
        V::Bool,
        false,
        "Include form groups without available entries.",
    ))?;
    schema.register(Entry::binding(
        "ixc.form.group_text",
        TEXT,
        "ixc.form.group",
        "Group label with a level argument.",
    ))?;
    schema.register(Entry::binding(
        "ixc.form.group_colour",
        U32,
        0xffffffff_i64,
        "Colour for eligible groups.",
    ))?;
    schema.register(Entry::binding(
        "ixc.form.group_colour_low",
        U32,
        0xff808080_i64,
        "Colour for groups above the character level.",
    ))?;
    schema.register(Entry::binding(
        "ixc.form.row_colour",
        U32,
        0xffffffff_i64,
        "Colour of form rows.",
    ))?;
    schema.register(Entry::binding(
        "ixc.form.focus_colour",
        U32,
        0xffffff00_i64,
        "Colour of the selection outline.",
    ))?;
    schema.register(Entry::constant(
        "ixc.form.focus_margin",
        V::int(-16, 16),
        2,
        "Selection outline margin in pixels.",
    ))?;
    schema.register(Entry::binding(
        "ixc.form.in_form_text",
        TEXT,
        "ixc.form.in_form",
        "Refusal text when already in a form.",
    ))?;
    schema.register(Entry::binding(
        "ixc.form.level_text",
        TEXT,
        "ixc.form.too_low",
        "Refusal text when below the required level.",
    ))?;
    schema.register(Entry::binding(
        "ixc.form.confirm",
        TEXT,
        "ixc.form.confirm_text",
        "Confirmation before choosing a form.",
    ))?;
    schema.register(Entry::binding(
        "ixc.preview.tab_layout",
        optional(V::asset_id()),
        ProfileValue::Unset,
        "Layout for the preview tab strip.",
    ))?;
    schema.register(Entry::binding(
        "ixc.preview.tabs",
        tabs,
        tabs_default,
        "Ordered preview tabs and subtabs.",
    ))?;
    schema.register(Entry::binding(
        "ixc.preview.tab_marker",
        optional(CONTROL),
        ProfileValue::Unset,
        "Image control marking the selected tab.",
    ))?;
    schema.register(Entry::binding(
        "ixc.preview.subtab_label_controls",
        array(CONTROL, 8),
        Vec::<ProfileValue>::new(),
        "Child paths for subtab labels.",
    ))?;
    schema.register(Entry::binding(
        "ixc.preview.page_format",
        TEXT,
        "ixc.preview.page",
        "Page caption with page and pages arguments.",
    ))?;
    schema.register(Entry::constant(
        "ixc.preview.start_angle",
        V::float(-360.0, 360.0),
        0.0,
        "Initial model angle in degrees.",
    ))?;
    schema.register(Entry::constant(
        "ixc.preview.turn_speed",
        V::float(0.0, 720.0),
        90.0,
        "Model rotation in degrees per second.",
    ))?;
    schema.register(Entry::constant(
        "ixc.preview.height",
        V::float(0.1, 10.0),
        2.0,
        "Preview model height in metres.",
    ))?;
    schema.register(Entry::binding(
        "ixc.preview.light",
        preview_light_type(),
        preview_light_default,
        "Preview light position and falloff.",
    ))?;
    schema.register(Entry::binding(
        "ixc.preview.store_action",
        store_action,
        ProfileValue::Unset,
        "Optional HUD action for the store button.",
    ))?;
    schema.register(Entry::binding(
        "ixc.showcase.name_controls",
        array(CONTROL, 4),
        names_default,
        "Ordered controls for the showcased item name.",
    ))?;
    schema.register(Entry::constant(
        "ixc.showcase.fade_in",
        V::float(0.0, 30.0),
        0.5,
        "Showcase fade-in in seconds.",
    ))?;
    schema.register(Entry::constant(
        "ixc.showcase.hold",
        V::float(0.0, 30.0),
        3.0,
        "Full visibility in seconds.",
    ))?;
    schema.register(Entry::constant(
        "ixc.showcase.fade_out",
        V::float(0.0, 30.0),
        0.5,
        "Showcase fade-out in seconds.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.intro",
        TEXT,
        "ixc.seal.intro_text",
        "Introduction to character sealing.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.money_format",
        TEXT,
        "ixc.seal.money",
        "Caption with grouped money.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.refused_states",
        refused_states,
        Vec::<ProfileValue>::new(),
        "Item states refused for sealing or release.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.confirm_seal",
        TEXT,
        "ixc.seal.confirm_seal_text",
        "Confirmation before sealing.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.confirm_unseal",
        TEXT,
        "ixc.seal.confirm_unseal_text",
        "Confirmation before release.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.slot_format",
        TEXT,
        "ixc.seal.slot",
        "Character slot caption template.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.slot_empty",
        TEXT,
        "ixc.seal.empty",
        "Empty character slot caption.",
    ))?;
    schema.register(Entry::constant(
        "ixc.seal.code_max",
        V::int(1, 32),
        32,
        "Maximum code bytes.",
    ))?;
    schema.register(Entry::switch(
        "ixc.seal.code_cancellable",
        V::Bool,
        true,
        "Allow closing the code entry panel.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.code_missing",
        TEXT,
        "ixc.seal.text.code_missing",
        "Message for a missing seal code.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.no_slot",
        TEXT,
        "ixc.seal.text.no_slot",
        "Message for no available character slot.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.sealed",
        TEXT,
        "ixc.seal.text.sealed",
        "Message after successful sealing.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.released",
        TEXT,
        "ixc.seal.text.released",
        "Message after successful release.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.seal_failed",
        TEXT,
        "ixc.seal.text.seal_failed",
        "Fallback message for failed sealing.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.release_failed",
        TEXT,
        "ixc.seal.text.release_failed",
        "Fallback message for failed release.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.info_failed",
        TEXT,
        "ixc.seal.text.info_failed",
        "Fallback message for failed information lookup.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.ok_colour",
        U32,
        0xffffffff_i64,
        "Colour of successful seal notices.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.error_colour",
        U32,
        0xffff0000_i64,
        "Colour of seal errors.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.sound",
        optional(V::asset_id()),
        ProfileValue::Unset,
        "Sound after a successful seal.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.tooltip.rows",
        tooltip_rows,
        tooltip_default,
        "Tooltip rows for sealed characters.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.progress_format",
        CONDITION,
        "{:.0}",
        "Numeric format for sealed progress.",
    ))?;
    schema.register(Entry::switch(
        "ixc.seal.tooltip.replace",
        V::Bool,
        false,
        "Replace ordinary level and progress rows.",
    ))?;
    schema.register(Entry::constant(
        "ixc.seal.info_interval",
        V::float(0.0, 60.0),
        1.0,
        "Seconds between sealed information requests.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.info.strings",
        info_strings,
        Vec::<ProfileValue>::new(),
        "Text templates by sealed information control.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.info.page_labels",
        page_labels,
        Vec::<ProfileValue>::new(),
        "Class-dependent page label controls.",
    ))?;
    schema.register(Entry::binding(
        "ixc.seal.info.single_cell",
        super::profile_fields::optional(CONTROL),
        ProfileValue::Unset,
        "One control that shows the record's last item instead of every place cell (Q-2010).",
    ))?;
    schema.register(Entry::binding(
        "ixc.fortune.greeting",
        TEXT,
        "ixc.fortune.greeting_text",
        "Greeting with the local character name.",
    ))?;
    schema.register(Entry::constant(
        "ixc.fortune.rate",
        V::float(0.05, 20.0),
        1.0,
        "Animation time units per second.",
    ))?;
    schema.register(Entry::binding(
        "ixc.fortune.fade_strings.pick",
        array(CONTROL, 8),
        Vec::<ProfileValue>::new(),
        "Text controls faded on the pick page.",
    ))?;
    schema.register(Entry::binding(
        "ixc.fortune.fade_strings.card",
        array(CONTROL, 8),
        Vec::<ProfileValue>::new(),
        "Text controls faded on the card page.",
    ))?;
    schema.register(Entry::binding(
        "ixc.fortune.fade_strings.result",
        array(CONTROL, 8),
        Vec::<ProfileValue>::new(),
        "Text controls faded on the result page.",
    ))?;
    schema.register(Entry::constant(
        "ixc.fortune.pick_offset",
        V::int(-100, 100),
        20,
        "Selected card offset in pixels.",
    ))?;
    schema.register(Entry::binding(
        "ixc.fortune.light",
        fortune_light,
        fortune_light_default,
        "Card light animation parameters.",
    ))?;
    schema.register(Entry::binding(
        "ixc.fortune.loops",
        loops,
        Vec::<ProfileValue>::new(),
        "Repeating or one-shot card image sequences.",
    ))?;
    schema.register(Entry::constant(
        "ixc.fortune.cycle",
        V::float(0.0, 1_000.0),
        0.0,
        "Animation cycle length in time units.",
    ))?;
    schema.register(Entry::binding(
        "ixc.fortune.final",
        final_frames,
        ProfileValue::Unset,
        "Result image sequence.",
    ))?;
    schema.register(Entry::constant(
        "ixc.fortune.final_hold",
        V::float(0.0, 1.0),
        0.4,
        "Full-opacity result frame time.",
    ))?;
    schema.register(Entry::switch(
        "ixc.fortune.escape",
        V::Bool,
        true,
        "Allow Escape to close the fortune window.",
    ))?;
    Ok(())
}

fn register_windows(schema: &mut ProfileSchema, feature: &str) -> Result<(), RegisterError> {
    let window = record(
        &[],
        &[
            ("ids", map(CONTROL, CONTROL, 4096)),
            ("search", array(CONTROL, 4096)),
        ],
    );
    schema.register(Entry::binding(
        &format!("{feature}.windows"),
        map(CONTROL, window, 4096),
        fields([]),
        "Control remaps and ordered search paths by window.",
    ))
}

pub(crate) fn validate(
    profile: &crate::Profile,
    source: &dyn crate::ProfileSource,
    problems: &mut Vec<crate::Problem>,
) {
    let mut invalid = |key: &str, message: String| {
        if let Some(crate::Origin::File(file)) = profile.origin(key) {
            problems.push(crate::Problem::key(
                file,
                key,
                crate::ProblemKind::Invalid(message),
            ));
        }
    };
    let board_when = "mch.stall.board_when";
    if profile
        .str(board_when)
        .is_some_and(|when| !super::hud::colour_condition(when))
    {
        invalid(board_when, "invalid HUD colour condition".into());
    }
    for (key, id) in [
        ("stall.styles", "style"),
        ("mch.stall.styles", "style"),
        ("ixc.preview.tabs", "tab"),
    ] {
        if let Some(ProfileValue::List(rows)) = profile.get(key) {
            if !distinct_ids(rows, id) {
                invalid(key, format!("duplicate {id} ID"));
            }
            if key == "ixc.preview.tabs" {
                for (index, row) in rows.iter().enumerate() {
                    if let Some(ProfileValue::List(sub_tabs)) = field(row, "sub_tabs")
                        && !distinct_ids(sub_tabs, "sub_tab")
                    {
                        invalid(key, format!("row {index}: duplicate sub_tab ID"));
                    }
                }
            }
        }
    }

    if let Some(ProfileValue::List(rows)) = profile.get("mch.stall.refused_windows") {
        for (index, row) in rows.iter().enumerate() {
            let window = field(row, "window").is_some();
            let action = field(row, "action").is_some();
            if window == action || window && field(row, "arg").is_some() {
                invalid(
                    "mch.stall.refused_windows",
                    format!("row {index}: expected a window or an action with optional arg"),
                );
            }
        }
    }

    // 2J (Q-1620): in the three stall lists `text` is a string ID or `""` (silent).
    for key in [
        "mch.stall.refusals",
        "mch.stall.add_failures",
        "mch.stall.browse_failures",
    ] {
        if let Some(ProfileValue::List(rows)) = profile.get(key) {
            for (index, row) in rows.iter().enumerate() {
                if let Some(ProfileValue::Str(text)) = field(row, "text")
                    && !text.is_empty()
                    && !cs_formats::table::ids::is_valid_string_id(text)
                {
                    invalid(key, format!("row {index}, text: expected a string ID or \"\""));
                }
            }
        }
    }

    for key in ["mch.stall.refusals", "mch.stall.add_failures"] {
        if let Some(ProfileValue::List(rows)) = profile.get(key) {
            let parse = super::items_ui::conditions::item_parser(profile.tables());
            for (index, row) in rows.iter().enumerate() {
                if let Some(ProfileValue::Str(condition)) = field(row, "when")
                    && let Err(error) = parse(condition)
                {
                    invalid(key, format!("row {index}, when: {error}"));
                }
            }
        }
    }

    for key in ["mch.windows", "ixc.windows"] {
        if let Some(ProfileValue::Record(windows)) = profile.get(key) {
            for (name, window) in windows {
                if let Some(ProfileValue::Record(ids)) = field(window, "ids") {
                    let mut canonical = std::collections::BTreeSet::new();
                    for (id, target) in ids {
                        if !control_path(id)
                            || !canonical.insert(id.to_ascii_lowercase())
                            || !matches!(target, ProfileValue::Str(path) if path.is_empty() || control_path(path))
                        {
                            invalid(key, format!("{name}: invalid or duplicate remap {id:?}"));
                        }
                    }
                }
                if let Some(ProfileValue::List(search)) = field(window, "search")
                    && search
                        .iter()
                        .any(|path| !matches!(path, ProfileValue::Str(path) if control_path(path)))
                {
                    invalid(key, format!("{name}: invalid search path"));
                }
            }
        }
    }

    let key = "char_seal.code_service";
    let target = super::companion_tables::ITEM_SERVICES;
    if source.is_complete()
        && !source.is_excluded(&crate::compiled_table_id(target))
        && let Some(id) = profile.int(key)
    {
        match profile.tables().open_from(source, target) {
            Ok(table) if table.get(id as u32).is_some() => {}
            Ok(_) => invalid(key, format!("missing key {id} in {target}")),
            Err(error) => invalid(key, error.to_string()),
        }
    }
}

fn field<'a>(row: &'a ProfileValue, key: &str) -> Option<&'a ProfileValue> {
    match row {
        ProfileValue::Record(fields) => fields.get(key),
        _ => None,
    }
}

fn distinct_ids(rows: &[ProfileValue], key: &str) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    rows.iter().all(|row| match field(row, key) {
        Some(ProfileValue::Int(id)) => seen.insert(*id),
        _ => false,
    })
}

fn control_path(path: &str) -> bool {
    !path.is_empty() && path.split('/').count() <= 16 && super::front::valid_control_path(path)
}
