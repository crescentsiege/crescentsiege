use super::*;

pub(super) fn register(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    schema.register(binding(
        "wkc.windows",
        map(
            ValueType::string(256),
            record(
                &[],
                &[
                    ("ids", map(ValueType::string(256), ValueType::string(256), 4096)),
                    ("search", array(ValueType::string(256), 4096)),
                    ("number", names(&["02"])),
                ],
            ),
            64,
        ),
        ProfileValue::Record([].into()),
        "Windows.",
    ))?;
    schema.register(binding(
        "wkc.wait_timeout",
        ValueType::float(f64::from(f32::from_bits(1)), 3600.0),
        10.0.into(),
        "Wait timeout.",
    ))?;
    schema.register(binding(
        "wkc.number.group",
        ValueType::string(4),
        ",".into(),
        "Number group.",
    ))?;
    schema.register(binding(
        "wkc.timer.slots",
        ValueType::int(1, 8),
        5_i64.into(),
        "Timer slots.",
    ))?;
    schema.register(binding(
        "wkc.timer.anchor",
        ValueType::string(256),
        "hp_bar/img_mail_normal".into(),
        "Timer anchor.",
    ))?;
    schema.register(binding(
        "wkc.timer.rise",
        array(ValueType::int(-128, 127), 8),
        ProfileValue::List(vec![
            0_i64.into(),
            2_i64.into(),
            4_i64.into(),
            3_i64.into(),
            2_i64.into(),
        ]),
        "Timer rise.",
    ))?;
    schema.register(binding(
        "wkc.objective_colour",
        uint(4294967295),
        4294967295_i64.into(),
        "Objective colour.",
    ))?;
    schema.register(binding(
        "wkc.objective_route",
        names(&["chat", "info"]),
        "chat".into(),
        "Objective route.",
    ))?;
    schema.register(binding(
        "wkc.counts_colour",
        uint(4294967295),
        4294967295_i64.into(),
        "Counts colour.",
    ))?;
    schema.register(binding(
        "wkc.zone_rule_not",
        array(uint(255), 256),
        ProfileValue::List(vec![]),
        "Zone rule not.",
    ))?;
    schema.register(binding(
        "wkc.no_reply",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "No reply.",
    ))?;
    schema.register(binding(
        "wkc.unknown_result",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Unknown result.",
    ))?;
    schema.register(binding(
        "wkc.objective_own",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Objective own.",
    ))?;
    schema.register(binding(
        "wkc.objective_other",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Objective other.",
    ))?;
    schema.register(binding(
        "wkc.counts_line",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Counts line.",
    ))?;
    schema.register(binding(
        "wkc.board.empty",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Board empty.",
    ))?;
    // WKC-002 names messages by the case-sensitive wire name and checks
    // operation names in the context of the message (see check_war_codes).
    let codes = map(
        names(&[
            "ok",
            "not_allowed",
            "not_open",
            "wrong_zone",
            "not_found",
            "offline",
            "dead",
            "other_nation",
            "not_leader",
            "not_member",
            "busy",
            "already",
            "full",
            "level",
            "not_enough_money",
            "not_enough_treasury",
            "money_limit",
            "too_long",
            "invalid",
            "no_space",
            "limit",
            "declined",
            "cancelled",
            "not_nominee",
            "not_ruler",
            "not_senator",
            "too_soon",
            "no_ruler",
            "in_progress",
            "not_in_progress",
            "password",
            "not_ready",
            "in_party",
            "nothing",
            "unavailable",
            "not_enough_points",
            "failed",
            "other",
        ]),
        record(
            &[],
            &[
                ("text", ValueType::StringId),
                ("show", names(&["box", "ruler_box", "info", "none"])),
                ("colour", uint(4294967295)),
            ],
        ),
        38,
    );
    schema.register(binding(
        "wkc.codes",
        map(
            ValueType::string(32),
            ValueType::OneOf(vec![codes.clone(), map(symbol(32), codes, 12)]),
            16,
        ),
        ProfileValue::Record([].into()),
        "Result text and display by reply, operation and code.",
    ))?;
    schema.register(binding(
        "wkc.war_map",
        array(
            record(
                &[
                    ("window", ValueType::string(256)),
                    ("zones", array(uint(65535), 16)),
                ],
                &[
                    ("page", uint(65535)),
                    ("group", ValueType::string(256)),
                    ("area", ValueType::string(256)),
                    (
                        "pictures",
                        array(
                            record(
                                &[
                                    ("owner", uint(255)),
                                    ("texture", ValueType::AssetId),
                                    (
                                        "uv",
                                        ValueType::list(
                                            ValueType::float(-f64::from(f32::MAX), f64::from(f32::MAX)),
                                            4,
                                            4,
                                        ),
                                    ),
                                ],
                                &[],
                            ),
                            8,
                        ),
                    ),
                    (
                        "labels",
                        record(
                            &[],
                            &[("style", ValueType::string(256)), ("colour", uint(4294967295))],
                        ),
                    ),
                    ("totals", map(numeric_key(0, 255), ValueType::string(256), 8)),
                    ("scores", map(numeric_key(0, 255), ValueType::string(256), 8)),
                    ("show", array(ValueType::string(256), 64)),
                    ("toggle", ValueType::string(256)),
                    ("full_view", ValueType::string(256)),
                    ("start_shown", ValueType::Bool),
                    ("default_owner", uint(255)),
                ],
            ),
            8,
        ),
        ProfileValue::List(vec![]),
        "War map.",
    ))?;
    schema.register(binding(
        "wkc.objective_flags",
        array(
            record(
                &[
                    ("war", uint(65535)),
                    ("index", uint(255)),
                    ("slot", ValueType::int(1, 255)),
                    (
                        "textures",
                        array(
                            record(&[("owner", uint(255)), ("texture", ValueType::AssetId)], &[]),
                            8,
                        ),
                    ),
                ],
                &[],
            ),
            256,
        ),
        ProfileValue::List(vec![]),
        "Objective flags.",
    ))?;
    schema.register(binding(
        "wkc.objective_sound",
        array(
            record(
                &[
                    ("war", uint(65535)),
                    (
                        "owner",
                        ValueType::OneOf(vec![uint(255), names(&["own", "other"])]),
                    ),
                    ("sound", uint(4294967295)),
                ],
                &[],
            ),
            32,
        ),
        ProfileValue::List(vec![]),
        "Objective sound.",
    ))?;
    schema.register(binding(
        "wkc.titles",
        array(
            record(&[("title", uint(65535)), ("text", ValueType::StringId)], &[]),
            64,
        ),
        ProfileValue::List(vec![]),
        "Titles.",
    ))?;
    schema.register(binding(
        "wkc.strip.styles",
        array(ValueType::string(256), 8),
        ProfileValue::List(vec![]),
        "Strip styles.",
    ))?;
    schema.register(binding(
        "wkc.strip.foldable",
        array(ValueType::string(256), 8),
        ProfileValue::List(vec!["notice".into()]),
        "Strip foldable.",
    ))?;
    schema.register(binding(
        "wkc.strip.fold_carriers",
        array(ValueType::string(256), 8),
        ProfileValue::List(vec!["quest".into()]),
        "Strip fold carriers.",
    ))?;
    schema.register(binding(
        "wkc.strip.fold_min",
        uint(255),
        2_i64.into(),
        "Strip fold min.",
    ))?;
    schema.register(binding(
        "wkc.strip.clock_12h",
        ValueType::Bool,
        true.into(),
        "Strip clock 12h.",
    ))?;
    schema.register(binding(
        "wkc.strip.clock_title",
        optional(ValueType::string(256)),
        ProfileValue::Unset,
        "Strip clock title.",
    ))?;
    schema.register(binding(
        "wkc.strip.clock",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Strip clock.",
    ))?;
    schema.register(binding(
        "wkc.event.marker",
        uint(4294967295),
        0_i64.into(),
        "Event marker.",
    ))?;
    schema.register(binding(
        "wkc.duel.no_party",
        ValueType::Bool,
        true.into(),
        "Duel no party.",
    ))?;
    schema.register(binding(
        "wkc.duel.colour",
        uint(4294967295),
        4294967295_i64.into(),
        "Duel colour.",
    ))?;
    // WKC-071 (Q-2505): false: the `none` after the player's own No or Cancel prints nothing.
    schema.register(binding(
        "wkc.duel.own_answer_text",
        ValueType::Bool,
        true.into(),
        "Duel own answer text.",
    ))?;
    schema.register(binding(
        "wkc.arena.paging",
        ValueType::Bool,
        true.into(),
        "Arena paging.",
    ))?;
    schema.register(binding(
        "wkc.arena.music",
        uint(4294967295),
        0_i64.into(),
        "Arena music.",
    ))?;
    schema.register(binding(
        "wkc.arena.music_fade",
        ValueType::float(0.0, 60.0),
        0.0.into(),
        "Arena music fade.",
    ))?;
    schema.register(binding(
        "wkc.arena.chat_colour",
        uint(4294967295),
        4294967295_i64.into(),
        "Arena chat colour.",
    ))?;
    schema.register(binding(
        "wkc.arena.manager_colour",
        uint(4294967295),
        4294967295_i64.into(),
        "Arena manager colour.",
    ))?;
    schema.register(binding(
        "wkc.arena.ready_colour",
        uint(4294967295),
        4294967295_i64.into(),
        "Arena ready colour.",
    ))?;
    schema.register(binding(
        "wkc.report.max_bytes",
        ValueType::int(1, 64),
        30_i64.into(),
        "Report max bytes.",
    ))?;
    schema.register(binding(
        "wkc.report.authority",
        ValueType::string(4096),
        "gm_level >= 2 | title:1".into(),
        "Report authority.",
    ))?;
    // WKC-081A (Q-2421): `selected` shows the selected report's votes in `text_agree0` and `text_opposite0`.
    // Q-2519: `text` shows them in one text, `text_yesno`, with `wkc.report.votes_text`.
    schema.register(binding(
        "wkc.report.votes",
        names(&["rows", "selected", "text"]),
        "rows".into(),
        "Report votes.",
    ))?;
    // WKC-081A (Q-2519): the selected report's votes in `text_yesno`, with `{yes}` and `{no}`.
    schema.register(binding(
        "wkc.report.votes_text",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Report votes text.",
    ))?;
    // WKC-081 (Q-2555): the page texts of `report_check`; unset, the bare number.
    for (name, description) in [
        (
            "wkc.report.page_text",
            "The current page's text ({page}); unset shows the bare number (WKC-081, Q-2555).",
        ),
        (
            "wkc.report.pages_text",
            "The page count's text ({pages}); unset shows the bare number (WKC-081, Q-2555).",
        ),
    ] {
        schema.register(binding(
            name,
            optional(ValueType::StringId),
            ProfileValue::Unset,
            description,
        ))?;
    }
    schema.register(binding(
        "wkc.report.selected_colour",
        uint(4294967295),
        4294901760_i64.into(),
        "Report selected colour.",
    ))?;
    schema.register(binding(
        "wkc.arena.keys",
        record(
            &[],
            &[
                ("join", ValueType::string(4)),
                ("create", ValueType::string(4)),
                ("visit", ValueType::string(4)),
            ],
        ),
        ProfileValue::Record([].into()),
        "Arena keys.",
    ))?;
    schema.register(binding(
        "wkc.arena.state_colour",
        record(
            &[],
            &[("waiting", uint(4294967295)), ("playing", uint(4294967295))],
        ),
        ProfileValue::Record(
            [
                ("waiting".into(), 4294967295_i64.into()),
                ("playing".into(), 4294967295_i64.into()),
            ]
            .into(),
        ),
        "Arena state colour.",
    ))?;
    schema.register(binding(
        "wkc.arena.stadium",
        map(numeric_key(1, 255), ValueType::StringId, 255),
        ProfileValue::Record([].into()),
        "Arena stadium.",
    ))?;
    schema.register(binding(
        "wkc.arena.stadium_picture",
        map(numeric_key(1, 255), ValueType::AssetId, 255),
        ProfileValue::Record([].into()),
        "Arena stadium picture.",
    ))?;
    schema.register(binding(
        "wkc.arena.rule",
        map(numeric_key(1, 255), ValueType::StringId, 255),
        ProfileValue::Record([].into()),
        "Arena rule.",
    ))?;
    schema.register(binding(
        "wkc.report.fields",
        record(
            &[],
            &[
                ("target", ValueType::StringId),
                ("reporter", ValueType::StringId),
                ("agreement", ValueType::StringId),
                ("date", ValueType::StringId),
            ],
        ),
        ProfileValue::Record([].into()),
        "Report fields.",
    ))?;
    schema.register(binding(
        "wkc.report.labels",
        record(
            &[],
            &[
                ("cancel", ValueType::StringId),
                ("close", ValueType::StringId),
                ("consent", ValueType::StringId),
                ("object", ValueType::StringId),
            ],
        ),
        ProfileValue::Record([].into()),
        "Report labels.",
    ))?;
    schema.register(binding(
        "wkc.election.pages",
        array(
            record(
                &[("page", uint(255))],
                &[
                    ("back_to", uint(255)),
                    (
                        "texts",
                        map(
                            ValueType::string(256),
                            ValueType::OneOf(vec![
                                ValueType::StringId,
                                map(symbol(32), ValueType::StringId, 16),
                            ]),
                            32,
                        ),
                    ),
                    (
                        "buttons",
                        array(
                            record(
                                &[
                                    ("control", ValueType::string(256)),
                                    ("label", ValueType::StringId),
                                    ("action", ValueType::string(256)),
                                ],
                                &[("for_nomination", ValueType::Bool)],
                            ),
                            5,
                        ),
                    ),
                ],
            ),
            32,
        ),
        ProfileValue::List(vec![]),
        "Election pages.",
    ))?;
    schema.register(binding(
        "wkc.map_vote.pages",
        array(
            record(
                &[("page", uint(255))],
                &[
                    (
                        "view",
                        names(&[
                            "menu",
                            "maps",
                            "chosen",
                            "voted",
                            "results",
                            "not_authorised",
                            "already_voted",
                            "vote_over",
                        ]),
                    ),
                    ("back_to", uint(255)),
                    ("texts", map(ValueType::string(256), ValueType::StringId, 32)),
                    (
                        "buttons",
                        array(
                            record(
                                &[
                                    ("control", ValueType::string(256)),
                                    ("label", ValueType::StringId),
                                    ("action", ValueType::string(256)),
                                ],
                                &[("for_nomination", ValueType::Bool)],
                            ),
                            3,
                        ),
                    ),
                ],
            ),
            32,
        ),
        ProfileValue::List(vec![]),
        "Map vote pages.",
    ))?;
    schema.register(binding(
        "wkc.map_vote.reply_pages",
        record(
            &[],
            &[
                ("voted", uint(255)),
                ("vote_over", uint(255)),
                ("already_voted", uint(255)),
                ("not_authorised", uint(255)),
            ],
        ),
        ProfileValue::Record([].into()),
        "Map vote reply pages.",
    ))?;
    schema.register(binding(
        "wkc.map_vote.frame_colour",
        uint(4294967295),
        4278255360_i64.into(),
        "Map vote frame colour.",
    ))?;
    schema.register(binding(
        "wkc.election.start_page",
        uint(255),
        0_i64.into(),
        "Election start page.",
    ))?;
    schema.register(binding(
        "wkc.election.lost_page",
        uint(255),
        0_i64.into(),
        "Election lost page.",
    ))?;
    schema.register(binding(
        "wkc.election.schedule_page",
        uint(255),
        0_i64.into(),
        "Election schedule page.",
    ))?;
    schema.register(binding(
        "wkc.election.nominate_back",
        uint(255),
        0_i64.into(),
        "Election nominate back.",
    ))?;
    schema.register(binding(
        "wkc.election.war",
        optional(uint(65535)),
        ProfileValue::Unset,
        "Election war.",
    ))?;
    schema.register(binding(
        "wkc.election.name_max",
        ValueType::int(1, 32),
        20_i64.into(),
        "Election name max.",
    ))?;
    schema.register(binding(
        "wkc.election.board_spacing",
        uint(255),
        6_i64.into(),
        "Election board spacing.",
    ))?;
    schema.register(binding(
        "wkc.ruler_choice",
        map(
            symbol(32),
            ValueType::OneOf(vec![
                ValueType::StringId,
                record(
                    &[("text", ValueType::StringId)],
                    &[
                        ("ok", ValueType::string(256)),
                        ("against", ValueType::string(256)),
                        ("cancel", ValueType::string(256)),
                    ],
                ),
            ]),
            19,
        ),
        ProfileValue::Record([].into()),
        "Ruler choice.",
    ))?;
    schema.register(binding(
        "wkc.ruler.commands",
        array(
            record(
                &[
                    ("word", ValueType::StringId),
                    (
                        "command",
                        names(&["royal_order", "prize", "exp_event", "coin_event", "weather"]),
                    ),
                ],
                &[
                    (
                        "args",
                        array(names(&["text", "name", "amount", "rate", "weather"]), 4),
                    ),
                    ("weather", uint(65535)),
                ],
            ),
            32,
        ),
        ProfileValue::List(vec![]),
        "Ruler commands.",
    ))?;
    schema.register(binding(
        "wkc.ruler.order_max",
        ValueType::int(1, 256),
        100_i64.into(),
        "Ruler order max.",
    ))?;
    schema.register(binding(
        "wkc.ruler.exp_rates",
        optional(array(uint(255), 256)),
        ProfileValue::Unset,
        "Ruler exp rates.",
    ))?;
    schema.register(binding(
        "wkc.ruler.coin_rates",
        optional(array(uint(255), 256)),
        ProfileValue::Unset,
        "Ruler coin rates.",
    ))?;
    schema.register(binding(
        "wkc.ruler.weather_exclusive",
        array(ValueType::list(uint(65535), 2, 2), 64),
        ProfileValue::List(vec![]),
        "Ruler weather exclusive.",
    ))?;
    schema.register(binding(
        "wkc.treasury.ruler",
        map(numeric_key(0, 255), ValueType::StringId, 256),
        ProfileValue::Record([].into()),
        "Treasury ruler.",
    ))?;
    schema.register(binding(
        "wkc.treasury.citizen",
        map(numeric_key(0, 255), ValueType::StringId, 256),
        ProfileValue::Record([].into()),
        "Treasury citizen.",
    ))?;
    schema.register(binding(
        "wkc.treasury.item_check",
        names(&["exact", "base"]),
        "exact".into(),
        "Treasury item check.",
    ))?;
    schema.register(binding(
        "wkc.introduction.error_colour",
        uint(4294967295),
        4294901760_i64.into(),
        "Introduction error colour.",
    ))?;
    schema.register(binding(
        "wkc.siege.guard",
        record(
            &[],
            &[
                ("btn_request", ValueType::string(256)),
                ("btn_schedule", ValueType::string(256)),
                ("btn_sudden", ValueType::string(256)),
                ("btn_close", ValueType::string(256)),
            ],
        ),
        ProfileValue::Record(
            [
                ("btn_request".into(), "request:challengers".into()),
                ("btn_schedule".into(), "request:schedule".into()),
                ("btn_sudden".into(), "request:assault".into()),
                ("btn_close".into(), "close".into()),
            ]
            .into(),
        ),
        "Siege guard.",
    ))?;
    schema.register(binding(
        "wkc.siege.day",
        map(numeric_key(1, 7), ValueType::StringId, 7),
        ProfileValue::Record([].into()),
        "Siege day.",
    ))?;
    schema.register(binding(
        "wkc.siege.kind",
        map(symbol(32), ValueType::StringId, 16),
        ProfileValue::Record([].into()),
        "Siege kind.",
    ))?;
    schema.register(binding(
        "wkc.siege.towns",
        array(
            record(
                &[("control", ValueType::string(256)), ("town", uint(7))],
                &[
                    ("message", ValueType::StringId),
                    ("prompt", ValueType::StringId),
                    ("changed", ValueType::StringId),
                ],
            ),
            8,
        ),
        ProfileValue::List(vec![]),
        "Siege towns.",
    ))?;
    schema.register(binding(
        "wkc.siege.fee_button",
        ValueType::string(256),
        "none".into(),
        "Siege fee button.",
    ))?;
    schema.register(binding(
        "wkc.siege.maintenance",
        ValueType::string(256),
        "close".into(),
        "Siege maintenance.",
    ))?;
    schema.register(binding(
        "wkc.siege.info_colour",
        uint(4294967295),
        4294967295_i64.into(),
        "Siege info colour.",
    ))?;
    schema.register(binding(
        "wkc.siege.flag_slot",
        optional(ValueType::int(1, 255)),
        ProfileValue::Unset,
        "Siege flag slot.",
    ))?;
    schema.register(binding(
        "wkc.cloak.mode",
        names(&["rows", "grid"]),
        "rows".into(),
        "Cloak mode.",
    ))?;
    schema.register(binding(
        "wkc.cloak.turn_step",
        ValueType::float(0.0, 360.0),
        10.0.into(),
        "Cloak turn step.",
    ))?;
    schema.register(binding(
        "wkc.cloak.turn_start",
        ValueType::float(-360.0, 360.0),
        (-20.0).into(),
        "Cloak turn start.",
    ))?;
    schema.register(binding(
        "wkc.cloak.flip",
        ValueType::float(0.0, 120.0),
        0.0.into(),
        "Cloak flip.",
    ))?;
    schema.register(binding(
        "wkc.cloak.select_colour",
        uint(4294967295),
        4278255360_i64.into(),
        "Cloak select colour.",
    ))?;
    schema.register(binding(
        "wkc.cloak.symbol_action",
        ValueType::string(256),
        "social:symbol".into(),
        "Cloak symbol action.",
    ))?;
    schema.register(binding(
        "wkc.cloak.current",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Cloak current.",
    ))?;
    schema.register(binding(
        "wkc.cloak.none",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Cloak none.",
    ))?;
    schema.register(binding(
        "wkc.cloak.confirm_repaint",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Cloak confirm repaint.",
    ))?;
    schema.register(binding(
        "wkc.cloak.confirm_tinted",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Cloak confirm tinted.",
    ))?;
    schema.register(binding(
        "wkc.cloak.grade",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Cloak grade line around CSC-014's grade text ({grade}); unset shows the bare line (Q-1550).",
    ))?;
    schema.register(binding(
        "wkc.cloak.tint_refused",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Cloak tint refused.",
    ))?;
    schema.register(binding(
        "wkc.cloak.black_refused",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Cloak colour 0, 0, 0 refused by `apply`; unset shows no box (WKC-108A, Q-2497).",
    ))?;
    schema.register(binding(
        "wkc.cloak.price",
        record(
            &[],
            &[("money", ValueType::StringId), ("points", ValueType::StringId)],
        ),
        ProfileValue::Record([].into()),
        "Cloak price.",
    ))?;
    schema.register(binding(
        "wkc.catapult.forms",
        array(uint(4294967295), 256),
        ProfileValue::List(vec![]),
        "Catapult forms.",
    ))?;
    schema.register(binding(
        "wkc.catapult.y",
        ValueType::int(-16384, 16384),
        80_i64.into(),
        "Catapult y.",
    ))?;
    schema.register(binding(
        "wkc.report.reported",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "The reported player's box ({reporter}, {charge}, {date}); unset shows the bare charge (WKC-080, Q-2533).",
    ))?;
    for name in [
        "wkc.duel.in_party",
        "wkc.duel.challenged",
        "wkc.duel.waiting",
        "wkc.duel.fighting",
        "wkc.duel.result.won",
        "wkc.duel.result.lost",
        "wkc.duel.result.draw",
        "wkc.arena.kind.clan",
        "wkc.arena.kind.single",
        "wkc.arena.state.waiting",
        "wkc.arena.state.playing",
        "wkc.arena.visit",
        "wkc.arena.password_prompt",
        "wkc.arena.not_manager",
        "wkc.arena.count_prompt",
        "wkc.report.prompt",
        "wkc.report.empty",
        "wkc.report.too_long",
        "wkc.question.prompt",
        "wkc.question.asked",
        "wkc.question.answered",
        "wkc.question.no_answer",
        "wkc.question.detained",
        "wkc.question.remaining",
        "wkc.election.no_ruler",
        "wkc.election.nominate_text",
        "wkc.election.no_schedule",
        "wkc.election.enter_name",
        "wkc.election.bad_name",
        "wkc.election.no_clan",
        "wkc.ruler.exp_rates_text",
        "wkc.ruler.coin_rates_text",
        "wkc.ruler.same_weather",
        "wkc.ruler.clear_only",
        "wkc.siege.fee_prompt",
        "wkc.siege.fee_changed",
        "wkc.treasury.amount",
        "wkc.treasury.have_item",
        "wkc.treasury.check",
        "wkc.introduction.default",
        "wkc.introduction.too_long",
        "wkc.introduction.saved",
        "wkc.introduction.failed",
        "wkc.siege.dates",
        "wkc.siege.dates_none",
        "wkc.siege.cancel_confirm",
        "wkc.siege.no_nation",
        "wkc.siege.applicants_text",
        "wkc.siege.chosen_text",
        "wkc.siege.fee_text",
        "wkc.siege.no_tax",
        "wkc.siege.collect_text",
        "wkc.cloak.confirm",
    ] {
        schema.register(binding(
            name,
            optional(ValueType::StringId),
            ProfileValue::Unset,
            "Optional display text binding.",
        ))?;
    }
    Ok(())
}
