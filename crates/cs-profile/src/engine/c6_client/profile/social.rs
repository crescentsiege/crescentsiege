use super::*;

pub(super) fn register(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    schema.register(binding(
        "social.windows",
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
        "social.gates.clan_refresh",
        ValueType::float(0.0, 60.0),
        5.0.into(),
        "Gates clan refresh.",
    ))?;
    schema.register(binding(
        "social.gates.clan_admit",
        ValueType::float(0.0, 60.0),
        3.0.into(),
        "Gates clan admit.",
    ))?;
    schema.register(binding(
        "social.gates.clan_appoint",
        ValueType::float(0.0, 60.0),
        3.0.into(),
        "Gates clan appoint.",
    ))?;
    schema.register(binding(
        "social.gates.clan_remove",
        ValueType::float(0.0, 60.0),
        3.0.into(),
        "Gates clan remove.",
    ))?;
    schema.register(binding(
        "social.gates.clan_transfer",
        ValueType::float(0.0, 60.0),
        5.0.into(),
        "Gates clan transfer.",
    ))?;
    schema.register(binding(
        "social.gates.clan_donate",
        ValueType::float(0.0, 60.0),
        5.0.into(),
        "Gates clan donate.",
    ))?;
    schema.register(binding(
        "social.gates.clan_method",
        ValueType::float(0.0, 60.0),
        5.0.into(),
        "Gates clan method.",
    ))?;
    schema.register(binding(
        "social.gates.alliance_list",
        ValueType::float(0.0, 60.0),
        3.0.into(),
        "Gates alliance list.",
    ))?;
    schema.register(binding(
        "social.gates.symbol_request",
        ValueType::float(0.0, 60.0),
        1.0.into(),
        "Gates symbol request.",
    ))?;
    schema.register(binding(
        "social.gates.ranking",
        ValueType::float(0.0, 60.0),
        1.0.into(),
        "Gates ranking.",
    ))?;
    schema.register(binding(
        "social.gates.friend_refresh",
        ValueType::float(0.0, 60.0),
        3.0.into(),
        "Gates friend refresh.",
    ))?;
    schema.register(binding(
        "social.gates.friend_add",
        ValueType::float(0.0, 60.0),
        3.0.into(),
        "Gates friend add.",
    ))?;
    schema.register(binding(
        "social.gates.friend_remove",
        ValueType::float(0.0, 60.0),
        3.0.into(),
        "Gates friend removal.",
    ))?;
    schema.register(binding(
        "social.gates.mail_list",
        ValueType::float(0.0, 60.0),
        2.0.into(),
        "Gates mail list.",
    ))?;
    schema.register(binding(
        "social.results",
        array(
            record(
                &[
                    ("action", ValueType::string(256)),
                    ("code", ValueType::string(256)),
                ],
                &[
                    ("text", ValueType::StringId),
                    ("colour", uint(4294967295)),
                    ("show", names(&["line", "box", "none"])),
                    ("close", ValueType::string(256)),
                ],
            ),
            512,
        ),
        ProfileValue::List(vec![]),
        "Results.",
    ))?;
    schema.register(binding(
        "social.fail_colour",
        uint(4294967295),
        4294916923_i64.into(),
        "Fail colour.",
    ))?;
    schema.register(binding(
        "clans.line_needs_symbol",
        ValueType::Bool,
        true.into(),
        "Line needs symbol.",
    ))?;
    schema.register(binding(
        "clans.title_symbols",
        array(
            // CSC-012 (Q-1667): a row names either a title or an MSG-010 entity state bit.
            ValueType::OneOf(vec![
                record(&[("title", uint(65535)), ("texture", ValueType::AssetId)], &[]),
                record(&[("state_bit", uint(31)), ("texture", ValueType::AssetId)], &[]),
            ]),
            256,
        ),
        ProfileValue::List(vec![]),
        "Title or state bit textures drawn in the rank mark position when no rank mark is drawn.",
    ))?;
    schema.register(binding(
        "clans.refresh_clears",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Count text while an explicit clan refresh is pending.",
    ))?;
    let range = || ValueType::list(uint(255), 2, 2);
    schema.register(binding(
        "clans.grade_plugs",
        array(
            record(
                &[
                    ("tiers", range()),
                    ("grades", range()),
                    ("plug_model", uint(4294967295)),
                ],
                &[],
            ),
            64,
        ),
        ProfileValue::List(vec![]),
        "Ordered tier and grade ranges selecting a clan grade plug model.",
    ))?;
    schema.register(binding(
        "clans.rank_effect",
        optional(record(&[("places", range()), ("effect", uint(4294967295))], &[])),
        ProfileValue::Unset,
        "Effect attached to the grade plug for the specified clan places.",
    ))?;
    schema.register(binding(
        "clans.duty_symbols",
        array(
            record(
                &[
                    ("duty", uint(255)),
                    ("nation", uint(255)),
                    ("texture", ValueType::AssetId),
                ],
                &[],
            ),
            256,
        ),
        ProfileValue::List(vec![]),
        "Duty symbols.",
    ))?;
    schema.register(binding(
        "clans.symbol.draw_size",
        ValueType::list(ValueType::int(1, 4096), 2, 2),
        ProfileValue::List(vec![16_i64.into(), 16_i64.into()]),
        "Symbol draw size.",
    ))?;
    schema.register(binding(
        "clans.symbol.preview_name_y",
        ValueType::int(i64::from(i32::MIN), i64::from(i32::MAX)),
        15_i64.into(),
        "Clan symbol preview name offset from the area top, in pixels.",
    ))?;
    schema.register(binding(
        "clans.symbol.preview_gap",
        ValueType::int(i64::from(i32::MIN), i64::from(i32::MAX)),
        2_i64.into(),
        "Gap between the preview symbol and the name, in pixels.",
    ))?;
    schema.register(binding(
        "clans.symbol.placeholder",
        optional(ValueType::AssetId),
        ProfileValue::Unset,
        "Symbol placeholder.",
    ))?;
    schema.register(binding(
        "rankings.mark_textures",
        array(
            record(&[("mark", uint(65535)), ("texture", ValueType::AssetId)], &[]),
            256,
        ),
        ProfileValue::List(vec![]),
        "Mark textures.",
    ))?;
    schema.register(binding(
        "rankings.mark_wide",
        array(uint(65535), 256),
        ProfileValue::List(vec![]),
        "Mark wide.",
    ))?;
    // CSC-025 (Q-2425): the clan in a window of its own; unset keeps the clan pages.
    let path = || ValueType::string(256);
    let editor = || {
        record(
            &[
                ("button", path()),
                ("group", path()),
                ("entry", path()),
                ("ok", path()),
                ("cancel", path()),
            ],
            &[("count", path())],
        )
    };
    let member_row = record(
        &[
            ("group", path()),
            ("select", path()),
            ("duty", path()),
            ("name", path()),
            ("level", path()),
        ],
        &[("note", path()), ("last", path()), ("picture", path())],
    );
    schema.register(binding(
        "clans.window",
        optional(record(
            &[("rows", ValueType::list(member_row, 1, 32))],
            &[
                ("tabs", map(path(), path(), 16)),
                (
                    "class_pictures",
                    array(
                        record(
                            &[("suffix", ValueType::string(64))],
                            &[
                                ("classes", array(uint(65535), 64)),
                                ("nations", array(uint(255), 16)),
                            ],
                        ),
                        64,
                    ),
                ),
                ("online_text", ValueType::StringId),
                (
                    "last_text",
                    record(
                        &[
                            ("online", ValueType::StringId),
                            ("hours", ValueType::StringId),
                            ("days", ValueType::StringId),
                            ("unknown", ValueType::StringId),
                        ],
                        &[],
                    ),
                ),
                ("notice", editor()),
                ("note", editor()),
            ],
        )),
        ProfileValue::Unset,
        "The clan window shown in place of the clan pages: its tabs, member rows, class pictures, texts and editors.",
    ))?;
    schema.register(binding(
        "clans.tab",
        record(
            &[
                ("control", ValueType::string(256)),
                ("alt_control", ValueType::string(256)),
                ("active", ValueType::string(256)),
                ("alt_active", ValueType::string(256)),
            ],
            &[],
        ),
        ProfileValue::Record(
            [
                ("control".into(), "btn_clan".into()),
                ("alt_control".into(), "btn_knights".into()),
                ("active".into(), "btn_clan_active".into()),
                ("alt_active".into(), "btn_knights_active".into()),
            ]
            .into(),
        ),
        "Clan tab controls; an empty `active` or `alt_active` shows no active image (CSC-020).",
    ))?;
    schema.register(binding(
        "clans.list_rows",
        ValueType::int(1, 256),
        40_i64.into(),
        "List rows.",
    ))?;
    schema.register(binding(
        "clans.member_colours",
        record(
            &[],
            &[("online", uint(4294967295)), ("offline", uint(4294967295))],
        ),
        ProfileValue::Record(
            [
                ("online".into(), 4278255360_i64.into()),
                ("offline".into(), 4286611584_i64.into()),
            ]
            .into(),
        ),
        "Member colours.",
    ))?;
    schema.register(binding(
        "clans.offline_duty",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Offline duty.",
    ))?;
    schema.register(binding(
        "clans.buttons",
        array(
            record(
                &[
                    ("control", ValueType::string(256)),
                    ("shown_when", ValueType::string(4096)),
                ],
                &[],
            ),
            32,
        ),
        ProfileValue::List(vec![
            ProfileValue::Record(
                [
                    ("control".into(), "btn_clan_admit".into()),
                    ("shown_when".into(), "me:clan_perm:invite".into()),
                ]
                .into(),
            ),
            ProfileValue::Record(
                [
                    ("control".into(), "Btn_clan_Appoint".into()),
                    (
                        "shown_when".into(),
                        "me:clan_perm:appoint & !me:selected_self".into(),
                    ),
                ]
                .into(),
            ),
            ProfileValue::Record(
                [
                    ("control".into(), "Btn_clan_Remove".into()),
                    ("shown_when".into(), "me:clan_perm:remove".into()),
                ]
                .into(),
            ),
            ProfileValue::Record(
                [
                    ("control".into(), "Btn_clan_transfer".into()),
                    (
                        "shown_when".into(),
                        "me:clan_perm:transfer & me:selected_self".into(),
                    ),
                ]
                .into(),
            ),
            ProfileValue::Record(
                [
                    ("control".into(), "btn_union".into()),
                    (
                        "shown_when".into(),
                        "me:clan_feature:alliance | me:in_alliance".into(),
                    ),
                ]
                .into(),
            ),
            ProfileValue::Record(
                [
                    ("control".into(), "btn_clan_save".into()),
                    ("shown_when".into(), "me:clan_feature:donate".into()),
                ]
                .into(),
            ),
            ProfileValue::Record(
                [
                    ("control".into(), "btn_clan_point".into()),
                    ("shown_when".into(), "me:clan_feature:donate".into()),
                ]
                .into(),
            ),
        ]),
        "Buttons.",
    ))?;
    schema.register(binding(
        "clans.appoint_duty",
        uint(255),
        2_i64.into(),
        "Appoint duty.",
    ))?;
    schema.register(binding(
        "clans.confirm_remove",
        ValueType::Bool,
        true.into(),
        "Confirm remove.",
    ))?;
    schema.register(binding(
        "clans.create_checks",
        array(
            record(
                &[
                    ("fail_when", ValueType::string(4096)),
                    ("text", ValueType::StringId),
                ],
                &[],
            ),
            32,
        ),
        ProfileValue::List(vec![ProfileValue::Record(
            [
                ("fail_when".into(), "me:in_clan".into()),
                ("text".into(), "clans.create.in_clan".into()),
            ]
            .into(),
        )]),
        "Create checks.",
    ))?;
    schema.register(binding(
        "clans.invite.box_timeout",
        ValueType::float(0.0, 3600.0),
        30.0.into(),
        "Invite box timeout.",
    ))?;
    schema.register(binding(
        "clans.event_channel",
        symbol(32),
        "clan".into(),
        "Event channel.",
    ))?;
    schema.register(binding(
        "clans.event_colour",
        uint(4294967295),
        4278255360_i64.into(),
        "Event colour.",
    ))?;
    schema.register(binding(
        "clans.notice_show",
        names(&["strip", "notice", "none"]),
        "strip".into(),
        "Notice show.",
    ))?;
    schema.register(binding(
        "clans.notice_style",
        uint(7),
        0_i64.into(),
        "Notice style.",
    ))?;
    schema.register(binding(
        "clans.notice_kind",
        symbol(32),
        "system".into(),
        "Notice kind.",
    ))?;
    schema.register(binding(
        "clans.points.divisor",
        ValueType::int(1, 4294967295),
        1_i64.into(),
        "Points divisor.",
    ))?;
    schema.register(binding(
        "clans.points.list_colour",
        uint(4294967295),
        4278255360_i64.into(),
        "Points list colour.",
    ))?;
    schema.register(binding(
        "clans.points.line_colour",
        uint(4294967295),
        4294967295_i64.into(),
        "Points line colour.",
    ))?;
    schema.register(binding(
        "clans.war.colour",
        uint(4294967295),
        4294967040_i64.into(),
        "War colour.",
    ))?;
    // CSC-056 (Q-2505): false: the `declined` or `withdrawn` after the player's own No or Cancel shows no row.
    schema.register(binding(
        "clans.war.own_answer_text",
        ValueType::Bool,
        true.into(),
        "War own answer text.",
    ))?;
    schema.register(binding(
        "clans.symbol.cache_max",
        uint(65536),
        2048_i64.into(),
        "Symbol cache max.",
    ))?;
    schema.register(binding(
        "clans.notice_title",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Notice title.",
    ))?;
    // CSC-110A (Q-2424): with `{count}` (friends listed) and `{max}` (`friends.max`), into the friends page's
    // optional `str_num` after every change of the list; unset writes nothing.
    schema.register(binding(
        "friends.count_text",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Count text.",
    ))?;
    schema.register(binding(
        "alliances.count_text",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Count text.",
    ))?;
    schema.register(binding(
        "alliances.count_text_member",
        optional(ValueType::StringId),
        ProfileValue::Unset,
        "Count text member.",
    ))?;
    // CSC-052 (Q-2447): the alliance in a window of its own; unset keeps the alliance pages.
    let officer = record(&[("group", path()), ("duty", path()), ("name", path())], &[]);
    let alliance_clan = record(
        &[("group", path()), ("select", path()), ("name", path())],
        &[("officers", array(officer, 8))],
    );
    schema.register(binding(
        "alliances.window",
        optional(record(
            &[("clans", ValueType::list(alliance_clan, 1, 16))],
            &[
                ("tabs", map(path(), path(), 16)),
                ("clan_tab", path()),
                ("count", path()),
                ("count_text", ValueType::StringId),
                ("notice_text", path()),
                ("notice", editor()),
                (
                    "remove_confirm",
                    record(
                        &[
                            ("group", path()),
                            ("text", path()),
                            ("message", ValueType::StringId),
                            ("ok", path()),
                            ("cancel", path()),
                        ],
                        &[],
                    ),
                ),
            ],
        )),
        ProfileValue::Unset,
        "The alliance window shown in place of the alliance pages: its tabs, clans with their officers, count, notice, \
         notice editor and remove confirmation.",
    ))?;
    schema.register(binding(
        "clans.points.fields",
        array(
            record(
                &[("control", ValueType::string(256)), ("text", ValueType::StringId)],
                &[],
            ),
            32,
        ),
        ProfileValue::List(vec![]),
        "Points fields.",
    ))?;
    schema.register(binding(
        "clans.points.confirms",
        array(ValueType::StringId, 2),
        ProfileValue::List(vec![]),
        "Points confirms.",
    ))?;
    schema.register(binding(
        "clans.war.checks",
        array(
            record(
                &[
                    ("kind", names(&["war", "battle", "surrender"])),
                    ("fail_when", ValueType::string(4096)),
                    ("text", ValueType::StringId),
                ],
                &[],
            ),
            256,
        ),
        ProfileValue::List(vec![]),
        "War checks.",
    ))?;
    schema.register(binding(
        "clans.war.states",
        array(
            record(
                &[
                    ("kind", names(&["war", "battle"])),
                    (
                        "state",
                        names(&["pending", "begun", "ended", "withdrawn", "declined", "record"]),
                    ),
                    ("text", ValueType::StringId),
                ],
                &[
                    ("result", names(&["won", "lost", "draw"])),
                    ("show", names(&["line", "box", "none"])),
                    ("colour", uint(4294967295)),
                    ("channel", symbol(32)),
                ],
            ),
            256,
        ),
        ProfileValue::List(vec![]),
        "War states.",
    ))?;
    schema.register(binding(
        "clans.symbol.sources",
        array(
            record(
                &[
                    ("button", ValueType::string(256)),
                    ("label_controls", array(ValueType::string(256), 16)),
                    ("file", ValueType::string(256)),
                ],
                &[],
            ),
            16,
        ),
        ProfileValue::List(vec![]),
        "Symbol sources.",
    ))?;
    schema.register(binding(
        "clans.symbol.nation_images",
        array(
            record(&[("nation", uint(255)), ("control", ValueType::string(256))], &[]),
            256,
        ),
        ProfileValue::List(vec![]),
        "Symbol nation images.",
    ))?;
    schema.register(binding(
        "rankings.windows",
        array(
            record(
                &[
                    ("window", ValueType::string(256)),
                    ("ranking", uint(255)),
                    ("open", names(&["hold", "toggle"])),
                    ("action", ValueType::string(256)),
                    ("rows", ValueType::int(1, 50)),
                    (
                        "ids",
                        record(
                            &[
                                ("place", ValueType::string(256)),
                                ("mark", ValueType::string(256)),
                                ("name", ValueType::string(256)),
                                ("clan", ValueType::string(256)),
                                ("score", ValueType::string(256)),
                            ],
                            &[],
                        ),
                    ),
                ],
                &[
                    ("zones", array(uint(65535), 256)),
                    (
                        "groups",
                        array(
                            record(
                                &[
                                    ("nation", uint(255)),
                                    ("group", ValueType::string(256)),
                                    ("prefix", ValueType::string(256)),
                                ],
                                &[],
                            ),
                            256,
                        ),
                    ),
                    ("own_row", uint(50)),
                    ("score_text", ValueType::StringId),
                ],
            ),
            8,
        ),
        ProfileValue::List(vec![]),
        "Windows.",
    ))?;
    // CSC-090A (Q-2432): one window for several rankings; unset leaves no such window.
    schema.register(binding(
        "rankings.board",
        optional(record(
            &[
                ("window", path()),
                (
                    "titles",
                    ValueType::list(
                        record(
                            &[("ranking", uint(255)), ("title", ValueType::StringId)],
                            &[("info", array(ValueType::StringId, 3))],
                        ),
                        1,
                        16,
                    ),
                ),
                ("top", ValueType::list(path(), 3, 3)),
                ("places", ValueType::list(path(), 1, 32)),
                ("rows", ValueType::list(path(), 1, 32)),
                (
                    "own",
                    record(&[("control", path()), ("text", ValueType::StringId)], &[]),
                ),
                ("own_none", ValueType::StringId),
                ("change", path()),
                ("arrows", ValueType::list(path(), 3, 3)),
                ("scroll", path()),
                (
                    "chooser",
                    record(
                        &[
                            ("button", path()),
                            ("group", path()),
                            ("list", path()),
                            ("current", path()),
                        ],
                        &[],
                    ),
                ),
            ],
            &[],
        )),
        ProfileValue::Unset,
        "The ranking board: its window, titles, top three, rows, own place, change, arrows, scroll bar and title \
         chooser.",
    ))?;
    schema.register(binding(
        "rankings.top_clans",
        optional(record(
            &[("ranking", uint(255))],
            &[(
                "emblems",
                array(
                    record(
                        &[
                            ("nation", uint(255)),
                            ("place", ValueType::int(1, 4294967295)),
                            ("slot", ValueType::int(1, 255)),
                        ],
                        &[],
                    ),
                    255,
                ),
            )],
        )),
        ProfileValue::Unset,
        "Top clans.",
    ))?;
    schema.register(binding(
        "rankings.top_refresh",
        ValueType::float(1.0, 86400.0),
        600.0.into(),
        "Top refresh.",
    ))?;
    schema.register(binding(
        "menu.open_when",
        ValueType::string(4096),
        "player_ally".into(),
        "Open when.",
    ))?;
    schema.register(binding(
        "menu.offset_x",
        ValueType::int(-16384, 16384),
        45_i64.into(),
        "Offset x.",
    ))?;
    schema.register(binding(
        "menu.print_colour",
        uint(4294967295),
        4294967040_i64.into(),
        "Print colour.",
    ))?;
    schema.register(binding(
        "menu.dynamic",
        array(
            record(
                &[("label", ValueType::StringId), ("action", ValueType::string(256))],
                &[
                    ("arg", ValueType::string(256)),
                    ("when", ValueType::string(4096)),
                    ("stop_when", ValueType::string(4096)),
                ],
            ),
            32,
        ),
        ProfileValue::List(vec![]),
        "Dynamic.",
    ))?;
    schema.register(binding(
        "menu.fixed",
        array(
            record(
                &[
                    ("control", ValueType::string(256)),
                    ("action", ValueType::string(256)),
                ],
                &[("arg", ValueType::string(256)), ("shown", ValueType::Bool)],
            ),
            16,
        ),
        ProfileValue::List(vec![]),
        "Fixed.",
    ))?;
    schema.register(binding(
        "menu.close_gaps",
        ValueType::Bool,
        false.into(),
        "Hidden fixed entries leave no gap (CSC-102, Q-2500).",
    ))?;
    schema.register(binding(
        "friends.colours",
        record(
            &[],
            &[
                ("party", uint(4294967295)),
                ("online", uint(4294967295)),
                ("offline", uint(4294967295)),
            ],
        ),
        ProfileValue::Record(
            [
                ("party".into(), 4294901760_i64.into()),
                ("online".into(), 4278255360_i64.into()),
                ("offline".into(), 4286611584_i64.into()),
            ]
            .into(),
        ),
        "Colours.",
    ))?;
    schema.register(binding(
        "whisper.own_colour",
        uint(4294967295),
        4286644223_i64.into(),
        "Own colour.",
    ))?;
    schema.register(binding(
        "whisper.lines",
        ValueType::int(1, 4096),
        255_i64.into(),
        "Lines.",
    ))?;
    schema.register(binding(
        "whisper.display_lines",
        ValueType::int(1, 4096),
        100_i64.into(),
        "Display lines.",
    ))?;
    schema.register(binding(
        "whisper.open_name_colour",
        uint(4294967295),
        4286644223_i64.into(),
        "Open name colour.",
    ))?;
    schema.register(binding(
        "whisper.open_name_friend",
        ValueType::Bool,
        true.into(),
        "Open name friend.",
    ))?;
    schema.register(binding(
        "whisper.flash_period",
        ValueType::float(f64::from(f32::from_bits(1)), 60.0),
        1.0.into(),
        "Flash period.",
    ))?;
    schema.register(binding(
        "whisper.clear_on_zone",
        ValueType::Bool,
        false.into(),
        "Clear on zone.",
    ))?;
    schema.register(binding(
        "whisper.boxes_take_keys",
        ValueType::Bool,
        true.into(),
        "Boxes take keys.",
    ))?;
    schema.register(binding(
        "mail.blocked_by",
        array(ValueType::string(256), 8),
        ProfileValue::List(vec![]),
        "Blocked by.",
    ))?;
    schema.register(binding(
        "mail.alarm_on_entry",
        ValueType::Bool,
        true.into(),
        "Alarm on entry.",
    ))?;
    schema.register(binding(
        "mail.alarm_above",
        ValueType::int(-16384, 16384),
        160_i64.into(),
        "Alarm above.",
    ))?;
    schema.register(binding(
        "mail.alarm_sound",
        uint(4294967295),
        0_i64.into(),
        "Alarm sound.",
    ))?;
    schema.register(binding(
        "mail.order",
        names(&["newest", "system_first"]),
        "newest".into(),
        "Order.",
    ))?;
    schema.register(binding(
        "mail.hide_days_for",
        array(names(&["player", "system", "notice", "returned"]), 4),
        ProfileValue::List(vec![]),
        "Hide days for.",
    ))?;
    schema.register(binding(
        "mail.page_size",
        optional(ValueType::int(1, 16)),
        ProfileValue::Unset,
        "Page size.",
    ))?;
    schema.register(binding(
        "mail.icon_money",
        optional(ValueType::AssetId),
        ProfileValue::Unset,
        "Icon money.",
    ))?;
    schema.register(binding(
        "mail.icon_letter",
        optional(ValueType::AssetId),
        ProfileValue::Unset,
        "Icon letter.",
    ))?;
    schema.register(binding(
        "rooms.blocked_by",
        array(ValueType::string(256), 8),
        ProfileValue::List(vec![]),
        "Blocked by.",
    ))?;
    schema.register(binding(
        "rooms.password_digits",
        ValueType::Bool,
        true.into(),
        "Password digits.",
    ))?;
    schema.register(binding(
        "rooms.window_y",
        ValueType::float(0.0, 1.0),
        0.3.into(),
        "Window y.",
    ))?;
    schema.register(binding(
        "rooms.own_colour",
        uint(4294967295),
        4294967040_i64.into(),
        "Own colour.",
    ))?;
    schema.register(binding(
        "rooms.event_colour",
        uint(4294967295),
        4294967040_i64.into(),
        "Event colour.",
    ))?;
    schema.register(binding(
        "rooms.line_colour",
        uint(4294967295),
        4294967295_i64.into(),
        "Line colour.",
    ))?;
    schema.register(binding(
        "rooms.join_sound",
        uint(4294967295),
        0_i64.into(),
        "Join sound.",
    ))?;
    schema.register(binding(
        "rooms.garble_enemy",
        ValueType::Bool,
        false.into(),
        "Garble enemy.",
    ))?;
    schema.register(binding(
        "rooms.title_raise",
        ValueType::int(-16384, 16384),
        70_i64.into(),
        "Title raise.",
    ))?;
    schema.register(binding(
        "rooms.title_centre",
        names(&["own", "enter_window", "screen"]),
        "own".into(),
        "Title centre.",
    ))?;
    schema.register(binding(
        "rooms.no_move_interval",
        ValueType::float(0.0, 3600.0),
        10.0.into(),
        "No move interval.",
    ))?;
    for name in [
        "clans.no_clan",
        "clans.member_count",
        "clans.remove_confirm",
        "clans.create.prompt",
        "clans.create.taken",
        "clans.create.confirm",
        "clans.create.in_clan",
        "clans.create.cost_line",
        "clans.symbol.cost_line",
        "clans.invite.question",
        "clans.leave.confirm",
        "clans.leave.chief_confirm",
        "clans.disband.confirm",
        "clans.event.online",
        "clans.event.offline",
        "clans.event.joined",
        "clans.event.left",
        "clans.event.removed",
        "clans.event.removed_self",
        "clans.event.duty",
        "clans.event.chief",
        "clans.event.disbanded",
        "clans.event.notice",
        "clans.event.tier",
        "clans.event.points_used",
        "clans.event.symbol",
        "clans.points.too_low_text",
        "clans.points.too_high_text",
        "clans.points.method_text.auto",
        "clans.points.method_text.free",
        "clans.transfer.info",
        "clans.transfer.none",
        "alliances.invite.question",
        "clans.war.war.question",
        "clans.war.battle.question",
        "clans.war.war.waiting",
        "clans.war.battle.waiting",
        "mail.count_text",
        "mail.page_text",
        "mail.sender_text",
        "mail.days_text",
        "mail.postage_text",
        "mail.alarm_text",
        "mail.alarm_name",
        "mail.sent_text",
        "mail.full_text",
        "mail.date_text",
        "mail.history_date_text",
        "mail.notice_subject",
        "mail.reply_subject",
        "names.character.start",
        "names.character.taken",
        "names.character.invalid",
        "names.character.confirm",
        "names.character.ok",
        "names.clan.start",
        "names.clan.taken",
        "names.clan.invalid",
        "names.clan.confirm",
        "names.clan.ok",
        "names.invalid",
        "names.too_long",
        "rooms.count_text",
        "rooms.event.joined",
        "rooms.event.left",
        "rooms.event.kicked",
        "rooms.event.password_set",
        "rooms.event.password_cleared",
        "rooms.spam_text",
        "rooms.owner_only",
        "rooms.too_far",
        "rooms.no_move",
        "rooms.no_zone",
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

#[cfg(test)]
mod tests {
    use crate::{MANIFEST_ID, MemorySource, Profile, ProfileValue, engine};

    #[test]
    fn t_csc_170_social_profile_loads_boundaries_and_rejects_invalid_values() {
        let schema = engine::profile_schema().unwrap();
        let tables = engine::engine_tables().unwrap();
        let load = |social: &str| {
            let source = MemorySource::new()
                .with(
                    MANIFEST_ID,
                    "name='social-bounds'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['social']",
                )
                .with("profile/social.toml", social);
            Profile::load(&source, &schema, &tables)
        };
        let profile = load(
            r#"
social.gates.ranking=60
social.windows.clan={ids={text_notice="notice"},search=["fields"]}
social.results=[{action="*",code="*",text="test.result"}]
clans.list_rows=256
clans.points.divisor=4294967295
clans.symbol.draw_size=[1,4096]
mail.page_size=16
rooms.window_y=0
rooms.no_move_interval=3600
whisper.flash_period=60
"#,
        )
        .unwrap();
        assert_eq!(profile.float("social.gates.ranking"), Some(60.0));
        assert_eq!(profile.int("clans.list_rows"), Some(256));
        assert_eq!(profile.int("clans.points.divisor"), Some(4_294_967_295));
        assert_eq!(
            profile.list("clans.symbol.draw_size"),
            Some([ProfileValue::Int(1), ProfileValue::Int(4096)].as_slice())
        );
        assert_eq!(profile.int("mail.page_size"), Some(16));
        assert_eq!(profile.float("rooms.no_move_interval"), Some(3600.0));
        assert_eq!(profile.float("whisper.flash_period"), Some(60.0));
        assert_eq!(profile.bool("clans.line_needs_symbol"), Some(true));
        for (key, value) in [
            ("social.gates.ranking", "61"),
            ("clans.list_rows", "257"),
            ("clans.points.divisor", "0"),
            ("clans.symbol.draw_size", "[1,4097]"),
            ("mail.page_size", "17"),
            ("rooms.window_y", "-0.1"),
            ("whisper.flash_period", "0"),
            ("menu.offset_x", "16385"),
            ("social.unknown_value", "1"),
        ] {
            let error = load(&format!("{key}={value}")).unwrap_err();
            assert!(
                error
                    .problems
                    .iter()
                    .any(|problem| problem.file == "profile/social.toml"
                        && problem.key.as_deref() == Some(key)),
                "{error:?}"
            );
        }
        let extra = std::iter::repeat_n(r#"{action="*",code="*",text="test.result"}"#, 513)
            .collect::<Vec<_>>()
            .join(",");
        assert!(load(&format!("social.results=[{extra}]")).is_err());
    }

    // CSC-102 (Q-2500): `menu.close_gaps` is off by default, read from the social file, and takes only a bool.
    #[test]
    fn t_csc_102_q2500_close_gaps_is_an_optional_bool() {
        let schema = engine::profile_schema().unwrap();
        let tables = engine::engine_tables().unwrap();
        let load = |social: &str| {
            let source = MemorySource::new()
                .with(
                    MANIFEST_ID,
                    "name='menu-gaps'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['social']",
                )
                .with("profile/social.toml", social);
            Profile::load(&source, &schema, &tables)
        };
        assert_eq!(load("").unwrap().bool("menu.close_gaps"), Some(false));
        assert_eq!(
            load("[menu]\nclose_gaps=true").unwrap().bool("menu.close_gaps"),
            Some(true)
        );
        let error = load("menu.close_gaps=1").unwrap_err();
        assert!(
            error
                .problems
                .iter()
                .any(|problem| problem.file == "profile/social.toml"
                    && problem.key.as_deref() == Some("menu.close_gaps")),
            "{error:?}"
        );
    }

    // CSC-012 (Q-1667): a `clans.title_symbols` row names `title` or `state_bit` (an MSG-010 bit), not both or
    // neither; other rows are refused like any bad profile value.
    #[test]
    fn t_csc_012_title_symbol_rows_name_a_title_or_a_state_bit() {
        let schema = engine::profile_schema().unwrap();
        let tables = engine::engine_tables().unwrap();
        let load = |rows: &str| {
            let source = MemorySource::new()
                .with(
                    MANIFEST_ID,
                    "name='title-symbols'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['social']",
                )
                .with("profile/social.toml", format!("clans.title_symbols=[{rows}]"));
            Profile::load(&source, &schema, &tables)
        };
        let profile =
            load(r#"{title=4,texture="ui/title.png"},{state_bit=31,texture="ui/bit.png"}"#).unwrap();
        let rows = profile.list("clans.title_symbols").unwrap();
        let field = |row: &ProfileValue, name: &str| match row {
            ProfileValue::Record(fields) => fields.get(name).cloned(),
            _ => None,
        };
        assert_eq!(field(&rows[0], "title"), Some(ProfileValue::Int(4)));
        assert_eq!(field(&rows[0], "state_bit"), None);
        assert_eq!(field(&rows[1], "state_bit"), Some(ProfileValue::Int(31)));
        assert_eq!(field(&rows[1], "title"), None);
        for row in [
            r#"{title=4,state_bit=16,texture="ui/both.png"}"#,
            r#"{texture="ui/neither.png"}"#,
            r#"{state_bit=32,texture="ui/wide.png"}"#,
            r#"{state_bit=16}"#,
        ] {
            let error = load(row).unwrap_err();
            assert!(
                error
                    .problems
                    .iter()
                    .any(|problem| problem.file == "profile/social.toml"
                        && problem.key.as_deref() == Some("clans.title_symbols")),
                "{row}: {error:?}"
            );
        }
    }
}
