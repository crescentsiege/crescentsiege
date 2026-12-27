use super::*;

pub(super) fn register(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    schema.register(binding(
        "hlp.minimap.note_tip_offset",
        ValueType::list(ValueType::int(i16::MIN.into(), i16::MAX.into()), 2, 2),
        ProfileValue::List(vec![32_i64.into(), 32_i64.into()]),
        "Minimap note tooltip offset from the marker's top-left in pixels.",
    ))?;
    schema.register(binding(
        "hlp.help.line_gap",
        uint(255),
        3_i64.into(),
        "Help line gap.",
    ))?;
    schema.register(binding(
        "hlp.help.colour",
        uint(4294967295),
        4294967295_i64.into(),
        "Help colour.",
    ))?;
    schema.register(binding(
        "hlp.cmd.row_gap",
        uint(255),
        2_i64.into(),
        "Cmd row gap.",
    ))?;
    schema.register(binding(
        "hlp.cmd.selection_colour",
        uint(4294967295),
        4278255360_i64.into(),
        "Cmd selection colour.",
    ))?;
    schema.register(binding(
        "hlp.cmd.focus_colour",
        uint(4294967295),
        4294967040_i64.into(),
        "Cmd focus colour.",
    ))?;
    schema.register(binding(
        "hlp.world_map.arrow_colour",
        uint(4294967295),
        4278255360_i64.into(),
        "World map arrow colour.",
    ))?;
    schema.register(binding(
        "hlp.world_map.arrow_divisor",
        ValueType::int(1, 255),
        60_i64.into(),
        "World map arrow divisor.",
    ))?;
    schema.register(binding(
        "hlp.world_map.npc_colour",
        uint(4294967295),
        4294967295_i64.into(),
        "World map npc colour.",
    ))?;
    schema.register(binding(
        "hlp.world_map.gm_level",
        uint(255),
        1_i64.into(),
        "World map gm level.",
    ))?;
    schema.register(binding(
        "hlp.world_map.gm_move",
        ValueType::string(256),
        "goto {zone} {x} {z}".into(),
        "World map gm move.",
    ))?;
    schema.register(binding(
        "hlp.world_map.note_bytes",
        uint(40),
        40_i64.into(),
        "World map note bytes.",
    ))?;
    schema.register(binding(
        "hlp.world_map.max_notes",
        uint(256),
        256_i64.into(),
        "World map max notes.",
    ))?;
    schema.register(binding(
        "hlp.world_map.editor_gap",
        uint(255),
        16_i64.into(),
        "World map editor gap.",
    ))?;
    schema.register(binding(
        "hlp.world_map.list_spacing",
        ValueType::list(uint(64), 3, 3),
        ProfileValue::List(vec![3_i64.into(), 4_i64.into(), 8_i64.into()]),
        "World map page list row spacing in pixels, by the world map's size index 0, 1 and 2.",
    ))?;
    schema.register(binding(
        "hlp.town.refuse_zones",
        array(uint(65535), 16),
        ProfileValue::List(vec![]),
        "Town refuse zones.",
    ))?;
    schema.register(binding(
        "hlp.town.hp_exempt_zones",
        array(uint(65535), 16),
        ProfileValue::List(vec![]),
        "Town hp exempt zones.",
    ))?;
    schema.register(binding(
        "hlp.town.min_hp_percent",
        uint(100),
        0_i64.into(),
        "Town min hp percent.",
    ))?;
    schema.register(binding(
        "hlp.town.colour",
        uint(4294967295),
        4294967295_i64.into(),
        "Town colour.",
    ))?;
    schema.register(binding(
        "hlp.town.only_levels",
        array(uint(255), 4),
        ProfileValue::List(vec![]),
        "Town only levels.",
    ))?;
    schema.register(binding(
        "hlp.money_bonus.colour",
        uint(4294967295),
        4294967295_i64.into(),
        "Money bonus colour.",
    ))?;
    schema.register(binding(
        "hud.cmd.categories",
        array(
            record(
                &[("text", ValueType::StringId)],
                &[("tooltip", ValueType::StringId)],
            ),
            16,
        ),
        ProfileValue::List(vec![]),
        "Cmd categories.",
    ))?;
    schema.register(binding(
        "hud.notice.line_gap",
        uint(255),
        5_i64.into(),
        "Notice line gap.",
    ))?;
    schema.register(binding(
        "hlp.help.page_step",
        optional(uint(255)),
        ProfileValue::Unset,
        "Help page step.",
    ))?;
    schema.register(binding(
        "hlp.subbar.collapse",
        optional(record(
            &[("measure", ValueType::string(256))],
            &[
                ("hide", array(ValueType::string(256), 8)),
                ("shift", array(ValueType::string(256), 8)),
            ],
        )),
        ProfileValue::Unset,
        "Subbar collapse.",
    ))?;
    schema.register(binding(
        "hlp.subbar.buttons",
        array(
            record(
                &[
                    ("control", ValueType::string(256)),
                    ("action", ValueType::string(256)),
                ],
                &[
                    (
                        "arg",
                        ValueType::OneOf(vec![
                            ValueType::string(256),
                            record(
                                &[("text", ValueType::StringId), ("window", ValueType::string(256))],
                                &[],
                            ),
                        ]),
                    ),
                    ("delay", seconds(0.0)),
                    (
                        "show_when",
                        ValueType::OneOf(vec![array(ValueType::string(256), 16), ValueType::string(256)]),
                    ),
                    ("off_zones", array(uint(65535), 16)),
                    ("confirm", ValueType::StringId),
                ],
            ),
            32,
        ),
        ProfileValue::List(vec![]),
        "Subbar buttons.",
    ))?;
    schema.register(binding(
        "hlp.world_map.open",
        array(
            record(
                &[("page", uint(65535)), ("zones", array(uint(65535), 256))],
                &[("areas", array(uint(65535), 256))],
            ),
            64,
        ),
        ProfileValue::List(vec![]),
        "World map open.",
    ))?;
    schema.register(binding(
        "hlp.world_map.links",
        array(
            record(
                &[("area", ValueType::string(256))],
                &[("highlight", ValueType::string(256)), ("page", uint(65535))],
            ),
            32,
        ),
        ProfileValue::List(vec![]),
        "World map links.",
    ))?;
    schema.register(binding(
        "hlp.world_map.npc_mark",
        optional(record(
            &[("image", ValueType::AssetId), ("size", ValueType::int(1, 65535))],
            &[("hover_image", ValueType::AssetId)],
        )),
        ProfileValue::Unset,
        "World map npc mark.",
    ))?;
    schema.register(binding(
        "hlp.world_map.find_colours",
        record(
            &[],
            &[
                ("npc", uint(4294967295)),
                ("monster", uint(4294967295)),
                ("chosen", uint(4294967295)),
            ],
        ),
        ProfileValue::Record(
            [
                ("npc".into(), 4294967295_i64.into()),
                ("monster".into(), 4294967295_i64.into()),
                ("chosen".into(), 4294967040_i64.into()),
            ]
            .into(),
        ),
        "World map find colours.",
    ))?;
    schema.register(binding(
        "hlp.world_map.find_arrow",
        optional(record(
            &[
                ("frames", array(ValueType::AssetId, 8)),
                ("step", seconds(f64::from(f32::from_bits(1)))),
                ("size", ValueType::int(1, 65535)),
            ],
            &[],
        )),
        ProfileValue::Unset,
        "World map find arrow.",
    ))?;
    schema.register(binding(
        "hlp.world_map.note_kinds",
        array(
            record(
                &[
                    ("kind", uint(255)),
                    ("image", ValueType::AssetId),
                    ("size", ValueType::int(1, 65535)),
                    ("button", ValueType::string(256)),
                ],
                &[],
            ),
            // HLP-071 (Q-2411): at most 32 kinds.
            32,
        ),
        ProfileValue::List(vec![]),
        "World map note kinds.",
    ))?;
    schema.register(binding(
        "hlp.events.zones",
        array(
            record(
                &[("zones", array(uint(65535), 256)), ("event", symbol(32))],
                &[("nations", array(uint(255), 256)), ("clear", ValueType::Bool)],
            ),
            16,
        ),
        ProfileValue::List(vec![]),
        "Events zones.",
    ))?;
    schema.register(binding(
        "hlp.events.items",
        array(
            record(
                &[
                    ("reasons", array(symbol(32), 256)),
                    ("rarities", array(uint(255), 256)),
                    ("event", symbol(32)),
                ],
                &[],
            ),
            8,
        ),
        ProfileValue::List(vec![]),
        "Events items.",
    ))?;
    schema.register(binding(
        "hlp.events.experience_bonus",
        array(
            record(
                &[("times", ValueType::int(2, 10000)), ("event", symbol(32))],
                &[("key", ValueType::int(-2147483648, 2147483647))],
            ),
            16,
        ),
        ProfileValue::List(vec![]),
        "Events experience bonus.",
    ))?;
    schema.register(binding(
        "hlp.events.money_bonus",
        array(
            record(
                &[("times", ValueType::int(2, 10000)), ("event", symbol(32))],
                &[("key", ValueType::int(-2147483648, 2147483647))],
            ),
            16,
        ),
        ProfileValue::List(vec![]),
        "Events money bonus.",
    ))?;
    schema.register(binding(
        "hlp.money_bonus.effects",
        array(
            record(
                &[("times", ValueType::int(2, 10000)), ("effect", uint(4294967295))],
                &[],
            ),
            16,
        ),
        ProfileValue::List(vec![]),
        "Money bonus effects.",
    ))?;
    Ok(())
}
