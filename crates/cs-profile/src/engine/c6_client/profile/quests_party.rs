use super::*;

pub(super) fn register(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    schema.register(binding(
        "nqp.windows",
        map(
            ValueType::string(256),
            record(
                &[],
                &[
                    (
                        "ids",
                        map(
                            ValueType::string(256),
                            ValueType::OneOf(vec![
                                ValueType::string(256),
                                map(numeric_key(1, 255), ValueType::string(256), 8),
                            ]),
                            4096,
                        ),
                    ),
                    ("search", array(ValueType::string(256), 4096)),
                ],
            ),
            64,
        ),
        ProfileValue::Record([].into()),
        "Windows.",
    ))?;
    schema.register(binding(
        "nqp.npc.ignore_types",
        array(uint(255), 32),
        ProfileValue::List(vec![]),
        "Npc ignore types.",
    ))?;
    schema.register(binding(
        "nqp.dialogue.plate_title",
        ValueType::Bool,
        false.into(),
        "Prefer the name plate for a null dialogue title.",
    ))?;
    schema.register(binding(
        "nqp.dialogue.fit",
        ValueType::Bool,
        true.into(),
        "Dialogue fit.",
    ))?;
    schema.register(binding(
        "nqp.dialogue.line_gap",
        uint(255),
        5_i64.into(),
        "Dialogue line gap.",
    ))?;
    schema.register(binding(
        "nqp.dialogue.portrait_frame",
        seconds(f64::from(f32::from_bits(1))),
        0.5.into(),
        "Dialogue portrait frame.",
    ))?;
    schema.register(binding(
        "nqp.menu.page_size",
        ValueType::int(1, 12),
        10_i64.into(),
        "Menu page size.",
    ))?;
    schema.register(binding(
        "nqp.menu.previous",
        ValueType::StringId,
        "quests.menu.previous".into(),
        "Menu previous.",
    ))?;
    schema.register(binding(
        "nqp.menu.next",
        ValueType::StringId,
        "quests.menu.next".into(),
        "Menu next.",
    ))?;
    schema.register(binding(
        "nqp.popup.priority",
        uint(255),
        5_i64.into(),
        "Popup priority.",
    ))?;
    schema.register(binding(
        "nqp.popup.bottom",
        uint(65535),
        41_i64.into(),
        "Popup bottom.",
    ))?;
    schema.register(binding("nqp.popup.fade", seconds(0.0), 0.8.into(), "Popup fade."))?;
    schema.register(binding(
        "nqp.popup.max_time",
        seconds(f64::from(f32::from_bits(1))),
        30.0.into(),
        "Popup max time.",
    ))?;
    schema.register(binding(
        "nqp.popup.max_time_helper",
        seconds(f64::from(f32::from_bits(1))),
        30.0.into(),
        "Maximum helper popup time.",
    ))?;
    schema.register(binding(
        "nqp.popup.helper_colour",
        optional(uint(u32::MAX as i64)),
        ProfileValue::Unset,
        "Helper popup text colour.",
    ))?;
    schema.register(binding(
        "nqp.prompt.escape",
        ValueType::Bool,
        true.into(),
        "Prompt escape.",
    ))?;
    schema.register(binding(
        "nqp.quests.more",
        ValueType::StringId,
        "quests.more".into(),
        "Quests more.",
    ))?;
    schema.register(binding(
        "nqp.quests.skip_single",
        ValueType::Bool,
        true.into(),
        "Quests skip single.",
    ))?;
    for (key, description) in [
        ("nqp.reset.colour", "Stat-reset result colour."),
        ("nqp.warp.colour", "Warp result colour."),
        ("nqp.warp.no_money_colour", "Local warp money refusal colour."),
        ("nqp.party.line_colour", "Party message colour."),
        ("nqp.party.blocked_colour", "Blocked invitation colour."),
    ] {
        schema.register(binding(
            key,
            uint(u32::MAX as i64),
            i64::from(u32::MAX).into(),
            description,
        ))?;
    }
    schema.register(binding(
        "nqp.reset.unequipped_first",
        ValueType::Bool,
        false.into(),
        "Reset unequipped first.",
    ))?;
    schema.register(binding(
        "nqp.notice.style",
        uint(7),
        0_i64.into(),
        "Notice style.",
    ))?;
    schema.register(binding(
        "nqp.notice.order",
        uint(65535),
        0_i64.into(),
        "Notice order.",
    ))?;
    schema.register(binding(
        "nqp.warp.check_money",
        ValueType::Bool,
        true.into(),
        "Warp check money.",
    ))?;
    schema.register(binding(
        "nqp.warp.hold_movement",
        ValueType::Bool,
        true.into(),
        "Warp hold movement.",
    ))?;
    schema.register(binding(
        "nqp.warp.hold_max",
        ValueType::float(1.0, 60.0),
        10.0.into(),
        "Warp hold max.",
    ))?;
    schema.register(binding(
        "nqp.complete.progress",
        ValueType::Bool,
        true.into(),
        "Complete progress.",
    ))?;
    schema.register(binding(
        "nqp.complete.y",
        uint(65535),
        70_i64.into(),
        "Complete y.",
    ))?;
    schema.register(binding(
        "nqp.complete.fade_in",
        seconds(0.0),
        0.8.into(),
        "Complete fade in.",
    ))?;
    schema.register(binding(
        "nqp.complete.hold",
        seconds(0.0),
        2.0.into(),
        "Complete hold.",
    ))?;
    schema.register(binding(
        "nqp.complete.fade_out",
        seconds(0.0),
        0.8.into(),
        "Complete fade out.",
    ))?;
    schema.register(binding(
        "nqp.map.arrow_colour",
        uint(4294967295),
        4278255360_i64.into(),
        "Map arrow colour.",
    ))?;
    schema.register(binding(
        "nqp.markers.below",
        uint(65535),
        5_i64.into(),
        "Markers below.",
    ))?;
    schema.register(binding(
        "nqp.markers.hide_zero_experience_at",
        uint(65535),
        0_i64.into(),
        "Level at which offers with zero required experience have no available marker.",
    ))?;
    schema.register(binding(
        "nqp.journal.ungrouped",
        ValueType::Bool,
        true.into(),
        "Journal ungrouped.",
    ))?;
    schema.register(binding(
        "nqp.guide.above",
        uint(65535),
        5_i64.into(),
        "Guide above.",
    ))?;
    schema.register(binding(
        "nqp.guide.per_page",
        ValueType::int(1, 10),
        3_i64.into(),
        "Guide per page.",
    ))?;
    schema.register(binding(
        "nqp.guide.title_opens_viewer",
        ValueType::Bool,
        true.into(),
        "Guide title buttons open the quest viewer.",
    ))?;
    schema.register(binding(
        "nqp.tracker.max",
        ValueType::int(1, 16),
        4_i64.into(),
        "Tracker max.",
    ))?;
    schema.register(binding(
        "nqp.tracker.save",
        ValueType::Bool,
        true.into(),
        "Tracker save.",
    ))?;
    schema.register(binding(
        "nqp.tracker.full_colour",
        uint(4294967295),
        0xffff_ffff_i64.into(),
        "Colour of the tracker limit notice.",
    ))?;
    schema.register(binding(
        "nqp.tracker.title_bytes",
        uint(255),
        20_i64.into(),
        "Tracker title bytes.",
    ))?;
    schema.register(binding(
        "nqp.party.name_effect",
        crate::engine::hud::TextEffect::value_type(),
        "none".into(),
        "Text effect for party member names.",
    ))?;
    schema.register(binding(
        "nqp.party.leader_colour",
        uint(4294967295),
        4294967040_i64.into(),
        "Party leader colour.",
    ))?;
    schema.register(binding(
        "nqp.party.select_colour",
        uint(4294967295),
        4278255360_i64.into(),
        "Party select colour.",
    ))?;
    schema.register(binding(
        "nqp.party.info_colour",
        uint(4294967295),
        4294967040_i64.into(),
        "Party info colour.",
    ))?;
    schema.register(binding(
        "nqp.party.sign_colour",
        uint(4294967295),
        4278255360_i64.into(),
        "Party sign colour.",
    ))?;
    schema.register(binding(
        "nqp.party.layer_period",
        seconds(f64::from(f32::from_bits(1))),
        1.0.into(),
        "Party layer period.",
    ))?;
    schema.register(binding(
        "nqp.party.bar_rate",
        seconds(f64::from(f32::from_bits(1))),
        50.0.into(),
        "Party bar rate.",
    ))?;
    schema.register(binding(
        "nqp.party.repeat",
        seconds(0.0),
        3.0.into(),
        "Party repeat.",
    ))?;
    schema.register(binding(
        "nqp.party.check_level",
        ValueType::Bool,
        true.into(),
        "Party check level.",
    ))?;
    schema.register(binding(
        "nqp.party.provisional_row",
        ValueType::Bool,
        false.into(),
        "Party provisional row.",
    ))?;
    schema.register(binding(
        "nqp.party.invite_zone_close",
        ValueType::Bool,
        false.into(),
        "Party invite zone close.",
    ))?;
    schema.register(binding(
        "nqp.party.recruit_at",
        uint(255),
        0_i64.into(),
        "Party recruit at.",
    ))?;
    schema.register(binding(
        "nqp.party.leader_button",
        names(&["disband", "leave"]),
        "disband".into(),
        "Party leader button.",
    ))?;
    schema.register(binding(
        "nqp.board.rows",
        ValueType::int(1, 32),
        12_i64.into(),
        "Board rows.",
    ))?;
    schema.register(binding(
        "nqp.board.row_colour",
        uint(4294967295),
        4286643968_i64.into(),
        "Board row colour.",
    ))?;
    schema.register(binding(
        "nqp.board.page_resets",
        ValueType::Bool,
        false.into(),
        "Board page resets.",
    ))?;
    schema.register(binding(
        "nqp.board.auto_interval",
        seconds(f64::from(f32::from_bits(1))),
        5.0.into(),
        "Board auto interval.",
    ))?;
    schema.register(binding(
        "nqp.board.default_wanted",
        uint(4294967295),
        1_i64.into(),
        "Board default wanted.",
    ))?;
    schema.register(binding(
        "nqp.board.ask_colour",
        uint(4294967295),
        4286644223_i64.into(),
        "Board ask colour.",
    ))?;
    schema.register(binding(
        "nqp.board.zone_other",
        ValueType::StringId,
        "party.board.zone_other".into(),
        "Board zone other.",
    ))?;
    schema.register(binding(
        "nqp.board.kinds",
        ValueType::list(ValueType::StringId, 3, 3),
        ProfileValue::List(vec![
            "party.board.all".into(),
            "party.board.seekers".into(),
            "party.board.parties".into(),
        ]),
        "Board kinds.",
    ))?;
    schema.register(binding(
        "nqp.board.level_texts",
        array(ValueType::StringId, 17),
        ProfileValue::List(vec![]),
        "Board level texts.",
    ))?;
    schema.register(binding(
        "nqp.object.confirm",
        array(
            record(&[("kind", uint(65535)), ("text", ValueType::StringId)], &[]),
            16,
        ),
        ProfileValue::List(vec![]),
        "Object confirm.",
    ))?;
    schema.register(binding(
        "nqp.object.far",
        array(
            record(
                &[
                    ("kind", uint(65535)),
                    ("text", ValueType::StringId),
                    ("colour", uint(4294967295)),
                ],
                &[],
            ),
            16,
        ),
        ProfileValue::List(vec![]),
        "Object far lines.",
    ))?;
    schema.register(binding(
        "nqp.object.texts",
        array(
            record(
                &[("text", ValueType::StringId)],
                &[
                    (
                        "service",
                        names(&["bind", "warp", "event", "service", "none", "switch"]),
                    ),
                    (
                        "code",
                        names(&["ok", "failed", "not_allowed", "too_far", "nation", "busy"]),
                    ),
                    ("state", ValueType::Bool),
                    ("indoor", ValueType::Bool),
                    ("colour", uint(4294967295)),
                ],
            ),
            64,
        ),
        ProfileValue::List(vec![]),
        "Object texts.",
    ))?;
    schema.register(binding(
        "nqp.quests.box_codes",
        array(
            names(&[
                "ok",
                "not_allowed",
                "wrong_state",
                "requirements",
                "level",
                "class",
                "nation",
                "too_far",
                "too_many",
                "cooldown",
                "choose",
                "too_heavy",
                "no_space",
                "money_limit",
                "failed",
                "other",
            ]),
            16,
        ),
        ProfileValue::List(vec![]),
        "Quests box codes.",
    ))?;
    schema.register(binding(
        "nqp.warp.box_codes",
        array(
            names(&[
                "ok",
                "level",
                "level_range",
                "money",
                "nation",
                "war",
                "siege",
                "points",
                "not_allowed",
                "closed",
                "busy",
                "cooldown",
                "too_far",
                "full",
                "other",
            ]),
            15,
        ),
        ProfileValue::List(vec![]),
        "Warp box codes.",
    ))?;
    schema.register(binding(
        "nqp.viewer.kill_icon",
        optional(ValueType::AssetId),
        ProfileValue::Unset,
        "Viewer kill icon.",
    ))?;
    schema.register(binding(
        "nqp.party.leader_symbol",
        optional(ValueType::AssetId),
        ProfileValue::Unset,
        "Party leader symbol.",
    ))?;
    schema.register(binding(
        "nqp.viewer.reward_icons",
        record(
            &[],
            &[
                ("money", uint(4294967295)),
                ("experience", uint(4294967295)),
                ("stat_points", uint(4294967295)),
                ("skill_points", uint(4294967295)),
                ("national_points", uint(4294967295)),
            ],
        ),
        ProfileValue::Record([].into()),
        "Viewer reward icons.",
    ))?;
    schema.register(binding(
        "nqp.viewer.tags",
        array(
            record(
                &[
                    ("when", ValueType::string(4096)),
                    ("tag", ValueType::Bool),
                    ("shade", ValueType::Bool),
                ],
                &[],
            ),
            8,
        ),
        ProfileValue::List(vec![]),
        "Viewer tags.",
    ))?;
    schema.register(binding(
        "nqp.helper.requires",
        optional(record(
            &[
                ("quest", uint(4294967295)),
                ("status", names(&["available", "active", "done", "ready"])),
            ],
            &[],
        )),
        ProfileValue::Unset,
        "Helper requires.",
    ))?;
    schema.register(binding(
        "nqp.helper.tabs",
        array(
            record(
                &[("tab", names(&["quests", "guide", "help", "story", "options"]))],
                &[
                    ("button", ValueType::string(256)),
                    ("groups", array(ValueType::string(256), 4)),
                    (
                        "talk",
                        array(
                            record(
                                &[
                                    ("nation", uint(255)),
                                    ("text", ValueType::StringId),
                                    ("portrait", uint(4294967295)),
                                ],
                                &[],
                            ),
                            256,
                        ),
                    ),
                ],
            ),
            8,
        ),
        ProfileValue::List(vec![]),
        "Helper tabs.",
    ))?;
    schema.register(binding(
        "nqp.helper.always",
        array(symbol(32), 32),
        ProfileValue::List(vec![]),
        "Helper always.",
    ))?;
    schema.register(binding(
        "nqp.helper.once_queued",
        array(symbol(32), 32),
        ProfileValue::List(vec![]),
        "Helper once queued.",
    ))?;
    schema.register(binding(
        "nqp.helper.removes",
        array(record(&[("event", symbol(32)), ("removes", symbol(32))], &[]), 16),
        ProfileValue::List(vec![]),
        "Helper events that clear other events.",
    ))?;
    schema.register(binding(
        "nqp.helper.item_services",
        optional(array(ValueType::string(256), 256)),
        ProfileValue::Unset,
        "Item-service keys that raise helper messages.",
    ))?;
    schema.register(binding(
        "nqp.tracker.colours",
        record(
            &[],
            &[
                ("title", uint(4294967295)),
                ("title_ready", uint(4294967295)),
                ("line", uint(4294967295)),
                ("line_ready", uint(4294967295)),
            ],
        ),
        ProfileValue::Record(
            [
                ("title".into(), 4294967295_i64.into()),
                ("title_ready".into(), 4294967295_i64.into()),
                ("line".into(), 4294967295_i64.into()),
                ("line_ready".into(), 4294967295_i64.into()),
            ]
            .into(),
        ),
        "Tracker colours.",
    ))?;
    schema.register(binding(
        "nqp.intro",
        optional(record(
            &[
                ("quest", uint(4294967295)),
                ("text", ValueType::StringId),
                ("left", ValueType::AssetId),
                ("right", ValueType::AssetId),
                ("rate", seconds(f64::from(f32::from_bits(1)))),
                ("hold", seconds(0.0)),
            ],
            &[],
        )),
        ProfileValue::Unset,
        "Intro.",
    ))?;
    schema.register(binding(
        "nqp.party.class_icons",
        array(
            record(
                &[("image", ValueType::AssetId)],
                &[
                    ("classes", array(uint(65535), 256)),
                    ("nations", array(uint(255), 256)),
                ],
            ),
            64,
        ),
        ProfileValue::List(vec![]),
        "Party class icons.",
    ))?;
    schema.register(binding(
        "nqp.party.layers",
        array(
            record(
                &[
                    ("kind", ValueType::int(1, 255)),
                    ("suffix", ValueType::string(256)),
                ],
                &[],
            ),
            4,
        ),
        ProfileValue::List(vec![]),
        "Party layers.",
    ))?;
    schema.register(binding(
        "nqp.party.accept_zones",
        array(uint(65535), 256),
        ProfileValue::List(vec![]),
        "Party accept zones.",
    ))?;
    schema.register(binding(
        "nqp.party.locked_zones",
        array(uint(65535), 256),
        ProfileValue::List(vec![]),
        "Party locked zones.",
    ))?;
    schema.register(binding(
        "nqp.board.seek_message",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Message used to register a solo seeker from the board command.",
    ))?;
    schema.register(binding(
        "nqp.board.off_zones",
        array(uint(65535), 256),
        ProfileValue::List(vec![]),
        "Board off zones.",
    ))?;
    schema.register(binding(
        "nqp.board.zones",
        array(
            record(&[("text", ValueType::StringId)], &[("zone", uint(65535))]),
            32,
        ),
        ProfileValue::List(vec![]),
        "Board zones.",
    ))?;
    schema.register(binding(
        "nqp.board.zone_names",
        array(
            record(&[("zone", uint(65535)), ("text", ValueType::StringId)], &[]),
            64,
        ),
        ProfileValue::List(vec![]),
        "Board zone names.",
    ))?;
    schema.register(binding(
        "nqp.board.columns",
        array(
            record(
                &[
                    (
                        "content",
                        names(&[
                            "number", "kind", "message", "name", "classes", "zone", "levels", "members",
                        ]),
                    ),
                    ("first", uint(99)),
                ],
                &[],
            ),
            8,
        ),
        ProfileValue::List(vec![]),
        "Board columns.",
    ))?;
    schema.register(binding(
        "nqp.board.class_icons",
        array(
            record(
                &[("group", uint(31)), ("image", ValueType::AssetId)],
                &[("nations", array(uint(255), 256))],
            ),
            256,
        ),
        ProfileValue::List(vec![]),
        "Board class icons.",
    ))?;
    schema.register(binding(
        "nqp.helper.reopen.close",
        names(&["first", "first_keep_talk", "keep"]),
        "first".into(),
        "Helper reopen close.",
    ))?;
    schema.register(binding(
        "nqp.helper.reopen.escape",
        names(&["first", "first_keep_talk", "keep"]),
        "first".into(),
        "Helper reopen escape.",
    ))?;
    schema.register(binding(
        "nqp.helper.reopen.toggle",
        names(&["first", "first_keep_talk", "keep"]),
        "first".into(),
        "Helper reopen toggle.",
    ))?;
    schema.register(binding(
        "nqp.helper.reopen.toggle_keep",
        names(&["first", "first_keep_talk", "keep"]),
        "keep".into(),
        "Helper reopen toggle keep.",
    ))?;
    schema.register(binding(
        "nqp.helper.reopen.other",
        names(&["first", "first_keep_talk", "keep"]),
        "keep".into(),
        "Helper reopen other.",
    ))?;
    schema.register(binding(
        "nqp.helper.help_menu",
        optional(record(
            &[
                ("template", ValueType::string(256)),
                ("origin", ValueType::list(ValueType::int(-32768, 32767), 2, 2)),
                ("step", ValueType::list(ValueType::int(-32768, 32767), 2, 2)),
            ],
            &[],
        )),
        ProfileValue::Unset,
        "Helper help menu.",
    ))?;
    schema.register(binding(
        "nqp.helper.page_view",
        array(
            record(
                &[],
                &[
                    ("group", ValueType::string(256)),
                    ("replaces", array(ValueType::string(256), 4)),
                    ("tree", ValueType::string(256)),
                    ("line", ValueType::string(256)),
                    ("scroll", ValueType::string(256)),
                    ("line_gap", uint(255)),
                    ("min_pitch", uint(65535)),
                    ("scroll_step", uint(65535)),
                    ("from", names(&["help", "faq"])),
                    ("back", ValueType::string(256)),
                    ("text", ValueType::string(256)),
                    ("picture", ValueType::string(256)),
                    ("title_colour", uint(4294967295)),
                ],
            ),
            2,
        ),
        ProfileValue::List(vec![]),
        "Helper page view.",
    ))?;
    schema.register(binding(
        "nqp.helper.faq_view",
        optional(record(
            &[],
            &[
                ("group", ValueType::string(256)),
                ("replaces", array(ValueType::string(256), 4)),
                ("tree", ValueType::string(256)),
                ("line", ValueType::string(256)),
                ("scroll", ValueType::string(256)),
                ("line_gap", uint(255)),
                ("min_pitch", uint(65535)),
                ("scroll_step", uint(65535)),
                ("title", ValueType::string(256)),
                ("find", ValueType::string(256)),
                ("results", ValueType::string(256)),
            ],
        )),
        ProfileValue::Unset,
        "Helper faq view.",
    ))?;
    Ok(())
}
