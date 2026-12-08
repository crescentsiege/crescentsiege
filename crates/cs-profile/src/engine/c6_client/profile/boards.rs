use super::*;

pub(super) fn register(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    schema.register(binding(
        "blc.windows",
        map(
            ValueType::string(256),
            record(
                &[],
                &[
                    ("ids", map(ValueType::string(256), ValueType::string(256), 4096)),
                    ("search", array(ValueType::string(256), 4096)),
                ],
            ),
            64,
        ),
        ProfileValue::Record([].into()),
        "Windows.",
    ))?;
    schema.register(binding(
        "blc.board.row_colour",
        uint(4294967295),
        4294967295_i64.into(),
        "Board row colour.",
    ))?;
    schema.register(binding(
        "blc.board.select_colour",
        uint(4294967295),
        4278255360_i64.into(),
        "Board select colour.",
    ))?;
    schema.register(binding(
        "blc.board.page",
        ValueType::StringId,
        "board.sale.page".into(),
        "Board page.",
    ))?;
    schema.register(binding(
        "blc.board.wait",
        seconds(0.0),
        10.0.into(),
        "Board wait.",
    ))?;
    schema.register(binding(
        "blc.board.no_reply",
        ValueType::StringId,
        "board.sale.no_reply".into(),
        "Board no reply.",
    ))?;
    schema.register(binding(
        "blc.board.refresh_interval",
        seconds(0.0),
        3.0.into(),
        "Board refresh interval.",
    ))?;
    schema.register(binding(
        "blc.board.price_digits",
        ValueType::int(1, 19),
        8_i64.into(),
        "Board price digits.",
    ))?;
    schema.register(binding(
        "blc.board.fail_colour",
        uint(4294967295),
        4294901760_i64.into(),
        "Board fail colour.",
    ))?;
    schema.register(binding(
        "blc.end_screen.hold",
        ValueType::float(0.0, 5.0),
        1.0.into(),
        "End screen hold.",
    ))?;
    schema.register(binding(
        "blc.tips.enabled",
        ValueType::Bool,
        true.into(),
        "Tips enabled.",
    ))?;
    schema.register(binding("blc.tips.y", uint(65535), 200_i64.into(), "Tips y."))?;
    schema.register(binding(
        "blc.tips.first_gap",
        uint(65535),
        45_i64.into(),
        "Tips first gap.",
    ))?;
    schema.register(binding(
        "blc.tips.line_gap",
        uint(65535),
        25_i64.into(),
        "Tips line gap.",
    ))?;
    schema.register(binding(
        "blc.tips.title_size",
        ValueType::float(1.0, 96.0),
        28.0.into(),
        "Tips title size.",
    ))?;
    schema.register(binding(
        "blc.tips.line_size",
        ValueType::float(1.0, 96.0),
        18.0.into(),
        "Tips line size.",
    ))?;
    schema.register(binding(
        "blc.tips.colour",
        uint(4294967295),
        4294967040_i64.into(),
        "Tips colour.",
    ))?;
    schema.register(binding(
        "blc.tips.fade_in",
        seconds(0.0),
        0.5.into(),
        "Tips fade in.",
    ))?;
    schema.register(binding("blc.tips.hold", seconds(0.0), 3.5.into(), "Tips hold."))?;
    schema.register(binding(
        "blc.tips.fade_out",
        seconds(0.0),
        1.0.into(),
        "Tips fade out.",
    ))?;
    schema.register(binding(
        "blc.story.fade_out",
        seconds(0.0),
        3.9.into(),
        "Story fade out.",
    ))?;
    schema.register(binding("blc.story.hold", seconds(0.0), 0.1.into(), "Story hold."))?;
    schema.register(binding(
        "blc.story.fade_in",
        seconds(0.0),
        3.9.into(),
        "Story fade in.",
    ))?;
    schema.register(binding(
        "blc.story.caption_fade",
        seconds(0.0),
        0.8.into(),
        "Story caption fade.",
    ))?;
    schema.register(binding(
        "blc.story.close_fade",
        seconds(0.0),
        0.8.into(),
        "Story close fade.",
    ))?;
    schema.register(binding(
        "blc.story.colour",
        uint(4294967295),
        4294967295_i64.into(),
        "Story colour.",
    ))?;
    schema.register(binding(
        "blc.board.rows",
        optional(ValueType::int(1, 32)),
        ProfileValue::Unset,
        "Board rows.",
    ))?;
    schema.register(binding(
        "blc.board.group",
        optional(ValueType::string(4)),
        ProfileValue::Unset,
        "Board group.",
    ))?;
    schema.register(binding(
        "blc.tips.role",
        symbol(32),
        "banner".into(),
        "Font role for level tips.",
    ))?;
    schema.register(binding(
        "blc.board.columns",
        optional(array(
            record(
                &[
                    ("content", names(&["name", "title", "price", "number"])),
                    ("first", uint(65535)),
                ],
                &[],
            ),
            4,
        )),
        ProfileValue::Unset,
        "Board columns.",
    ))?;
    schema.register(binding(
        "blc.board.codes",
        map(
            names(&["query", "register", "remove", "trade"]),
            map(
                names(&[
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
                ]),
                record(
                    &[],
                    &[
                        ("text", ValueType::StringId),
                        ("display", names(&["info", "box", "none"])),
                        ("colour", uint(4294967295)),
                    ],
                ),
                64,
            ),
            8,
        ),
        ProfileValue::Record([].into()),
        "Board codes.",
    ))?;
    schema.register(binding(
        "blc.end_screen.sets",
        array(map(ValueType::string(256), ValueType::AssetId, 4096), 8),
        ProfileValue::List(vec![]),
        "End screen sets.",
    ))?;
    Ok(())
}
