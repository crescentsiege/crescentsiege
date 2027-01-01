use super::*;

fn popup_rows(source: &mut cs_profile::MemorySource, events: &[(&str, &str)]) {
    use std::fmt::Write;
    let mut rows = String::new();
    let mut strings = String::new();
    for (index, (event, message)) in events.iter().enumerate() {
        let id = index + 1;
        writeln!(rows, "[[row]]\nid={id}\nevent='{event}'\nspeaker='popup'\ntext='familiar_helper.{id}'\ntime=1.0\npriority=5").unwrap();
        writeln!(strings, "'familiar_helper.{id}'={message:?}").unwrap();
    }
    source.insert("strings/en/familiar_helper.toml", strings);
    add_tables(source, &[("helper_messages", &rows)]);
}

fn familiar_progress(change: i64, progress: u16, level: u16, levelled: bool) -> ServerMessage {
    ServerMessage::FamiliarProgress {
        id: PET,
        level,
        progress,
        change,
        levelled,
        attack: 13,
        defence: 11,
        resists: vec![18, 20],
    }
}

#[test]
fn t_fam_03_t_fam_10_summon_replacement_notices_loot_filters_and_dismissal() {
    let mut source = item_source(true);
    familiar_settings(
        &mut source,
        r#"
[fam.skills]
per_page = 1
[fam.state]
text_effects = [
    { controls = ["txt_progress", "txt_hp", "txt_mp", "txt_satiety"], effect = "drop" },
    { controls = ["txt_progress"], effect = "outline" },
]
[fam.bar]
count_effect = "drop"
"#,
    );
    add_tables(
        &mut source,
        &[(
            "skills",
            r#"
[[row]]
id=1
name='fixture.skill.focus'
caster='familiar'
familiar_kinds=[1]
icon='ui/fixture-first-skill.png'
[[row]]
id=2
name='fixture.skill.spark'
caster='familiar'
familiar_kinds=[1]
icon='ui/fixture-second-skill.png'
[[row]]
id=3
name='fixture.skill.burst'
caster='familiar'
familiar_kinds=[2]
icon='ui/fixture-replacement-skill.png'
"#,
        )],
    );
    familiar_settings(
        &mut source,
        "[fam.gone_lines]\ndismissed='familiar_lifecycle.dismissed'",
    );
    source.insert(
        "strings/en/familiar_lifecycle.toml",
        "'familiar_lifecycle.dismissed'='The familiar left.'",
    );
    source.insert(
        "profile/effects.toml",
        "[events.familiar_level_up]\nids=[70,71]\nchoice='nation'",
    );
    popup_rows(
        &mut source,
        &[
            ("familiar_summoned", "A familiar arrived."),
            ("familiar_replaced", "A familiar took its place."),
        ],
    );
    let dir = tempfile::tempdir().unwrap();
    let script = WorldScript::new(OWN)
        .at(0, inventory([(COMPANION_PLACE, item(42, 612, 1))]))
        .at(
            0,
            spawn_companion(PET, OWN, CompanionRole::Familiar, 1, "Tern", [0.0, 0.0, 8.0]),
        )
        .at(
            0,
            spawn_companion(PET + 1, OWN, CompanionRole::Familiar, 1, "Wren", [0.0, 0.0, 9.0]),
        )
        .at(
            0,
            spawn_companion(
                CAST_TARGET + 1,
                OWN + 1,
                CompanionRole::Guard,
                2,
                "Practice Target",
                [0.0, 0.0, 6.0],
            ),
        );
    let script = replies(script, 90, [info(PET, "Tern", Some(2345))]);
    let script = replies(script, 91, [vitals(PET, [45, 80], [23, 25], None)]);
    let script = replies(
        script,
        92,
        [
            vitals(PET, [40, 80], [20, 25], None),
            familiar_progress(1234, 3456, 5, true),
        ],
    );
    let script = replies(
        script,
        93,
        [
            vitals(PET, [47, 80], [24, 25], None),
            familiar_progress(-987, 2469, 5, false),
            ServerMessage::AttackResult {
                attacker: PET,
                target: CAST_TARGET + 1,
                result: AttackOutcome::Hit,
                damage: 1500,
                target_hp_pct: 80,
                kind: None,
            },
            ServerMessage::SkillEffect {
                cast: 1,
                skill: 1,
                caster: Some(PET),
                point: None,
                blocked: false,
                projectile: None,
                entries: [(CAST_TARGET + 1, -11), (CAST_TARGET + 1, 23), (PET, 4)]
                    .into_iter()
                    .map(|(target, hp)| SkillHit {
                        target,
                        result: SkillHitResult::Hit,
                        hp,
                        mp: 0,
                        hp_pct: 80,
                    })
                    .collect(),
            },
        ],
    );
    let mut replacement = info(PET + 1, "Wren", Some(4567));
    if let ServerMessage::CompanionInfo { kind, .. } = &mut replacement {
        *kind = 2;
    }
    let script = replies(script, 94, [replacement]);
    let script = replies(script, 95, [gone(PET + 1)]);
    let (mut front, mut clock, log) = prepare_movement_session(stub(script, ""), &source, "0.05", |_| {});
    let mut store =
        cs_client::settings::store::SettingsStore::open(dir.path(), &front.content.profile, true).unwrap();
    store.login_ok(1).unwrap();
    store.select_character(1, 42).unwrap();
    store.wait_for_worker().unwrap();
    let mut saved: toml::Table = "slots=[{slot=0,skill=1},{slot=7,skill=8}]".parse().unwrap();
    let saved = saved.remove("slots").unwrap();
    store.commit("state.familiar_bar", saved.clone()).unwrap();
    front.install_settings_store(store);
    enter_stub_world(&mut front, &mut clock);
    deliver(&mut front, &mut clock, 90);
    for name in ["familiar_bar", "familiar_vitals"] {
        assert!(window(&front, name).visible());
    }
    assert!(!window(&front, "familiar").visible());
    assert!(icon_at(
        &mut front,
        "familiar_bar",
        "group_layout_0/area_slot_0",
        "ui/fixture-first-skill.png"
    ));
    assert_eq!(text(&front, "familiar_state", "txt_progress"), "23.45");
    assert_eq!(text(&front, "familiar_state", "txt_name"), "Tern");
    let effect = |window, control| {
        let cs_ui::controls::ControlState::Text(state) = &node(&front, window, control).control else {
            panic!("expected a text control");
        };
        state.effect_offsets
    };
    assert_eq!(
        effect("familiar_state", "txt_progress"),
        Some(&[[1.0, 1.0], [2.0, 2.0]][..])
    );
    assert!(effect("familiar_state", "txt_name").is_none_or(|offsets| offsets.is_empty()));
    assert_eq!(
        effect("familiar_bar", "group_layout_0/txt_count_0"),
        Some(&[[1.0, 1.0], [2.0, 2.0]][..])
    );

    assert_eq!(text(&front, "quest_popup", "txt_talk"), "A familiar arrived.");
    front.close_quest_popup();
    let loot_filters = || {
        requests(&log)
            .into_iter()
            .filter_map(|request| match request {
                Request::FamiliarLootFilter {
                    stackable,
                    min_value,
                    enabled,
                } => Some((stackable, min_value, enabled)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(loot_filters(), [(true, 0, true)]);
    front
        .settings_store()
        .commit("familiar.loot_stackable", toml::Value::Boolean(false))
        .unwrap();
    clock.run(&mut front);
    assert_eq!(loot_filters(), [(true, 0, true), (false, 0, true)]);

    let before = front.hud().unwrap().chat_lines(true).count();
    deliver(&mut front, &mut clock, 91);
    assert_eq!(
        before,
        front.hud().unwrap().chat_lines(true).count(),
        "the first vitals packet is silent"
    );
    deliver(&mut front, &mut clock, 92);
    let nation = front.world_player().unwrap().character.summary.nation;
    let effect_id = if nation == 2 { 71 } else { 70 };
    assert!(front.take_hud_events().iter().any(|event| matches!(
        event, cs_client::hud::Event::Effect(request)
        if request.effect_id == effect_id && request.destination.entity() == Some(PET)
    )));
    deliver(&mut front, &mut clock, 93);
    for (line, colour) in [
        ("Your familiar lost 5 health.", 0xffff3b3b),
        ("Your familiar spent 3 mana.", 0xffff3b3b),
        ("Your familiar gained 7 health.", 0xff6565ff),
        ("Your familiar gained 4 mana.", 0xff6565ff),
        ("Your familiar gained 1234 experience.", 0xffffff00),
        ("Your familiar lost 987 experience.", 0xffffff00),
        ("Your familiar hit Practice Target for 1500.", 0xffffffff),
        ("Your familiar hit Practice Target for 11.", 0xffffffff),
        ("Your familiar healed Practice Target for 23.", 0xffffff00),
    ] {
        assert_eq!(chat_count(&front, line, colour), 1, "{line}");
    }
    assert_eq!(
        chat_count(&front, "Your familiar healed Tern for 4.", 0xffffff00),
        0
    );
    assert_eq!(text(&front, "familiar_state", "txt_progress"), "24.69");
    assert_eq!(text(&front, "familiar_state", "txt_attack"), "13");

    tap(&mut front, &mut clock, KeyCode::KeyF);
    click(&mut front, &mut clock, "familiar", "btn_items");
    assert!(icon_at(&mut front, ITEMS, "area_place_0", FOOD_ICON));
    click(&mut front, &mut clock, "familiar", "btn_skills");
    assert!(icon_at(
        &mut front,
        SKILLS,
        "area_skill_0",
        "ui/fixture-first-skill.png"
    ));
    click(&mut front, &mut clock, SKILLS, "btn_next");
    assert!(icon_at(
        &mut front,
        SKILLS,
        "area_skill_0",
        "ui/fixture-second-skill.png"
    ));
    deliver(&mut front, &mut clock, 94);
    assert_eq!(
        text(&front, "quest_popup", "txt_talk"),
        "A familiar took its place."
    );
    // T-FAM-10 (FAM-121): each `CompanionInfo` sends the filter, and so does a change of the minimum value.
    assert_eq!(loot_filters().len(), 3);
    assert_eq!(loot_filters().last(), Some(&(false, 0, true)));
    front
        .settings_store()
        .commit("familiar.loot_min_value", toml::Value::Integer(500))
        .unwrap();
    clock.run(&mut front);
    assert_eq!(loot_filters().last(), Some(&(false, 500, true)));
    assert_eq!(loot_filters().len(), 4);
    assert_eq!(text(&front, "familiar_state", "txt_name"), "Wren");
    assert_eq!(text(&front, "familiar_state", "txt_progress"), "45.67");
    assert!(window(&front, SKILLS).visible());
    assert!(node(&front, SKILLS, "btn_prev").disabled);
    assert!(icon_at(
        &mut front,
        SKILLS,
        "area_skill_0",
        "ui/fixture-replacement-skill.png"
    ));
    deliver(&mut front, &mut clock, 95);
    for name in [
        "familiar",
        STATE,
        ITEMS,
        SKILLS,
        "familiar_bar",
        "familiar_vitals",
    ] {
        assert!(!window(&front, name).visible(), "{name}");
    }
    assert_eq!(front.current_setting("state.familiar_bar").unwrap(), &saved);
    assert_eq!(chat_count(&front, "The familiar left.", 0xffffff00), 1);
    // T-FAM-10 (FAM-121): with no familiar summoned a loot setting change sends nothing.
    front
        .settings_store()
        .commit("familiar.loot_stackable", toml::Value::Boolean(true))
        .unwrap();
    clock.run(&mut front);
    assert_eq!(loot_filters().len(), 4);
}

const STATE: &str = "familiar_state";
const ITEMS: &str = "familiar_items";
const SKILLS: &str = "familiar_skills";
const FOOD_ICON: &str = "ui/fixture-food.png";
const CHARM_ICON: &str = "ui/fixture-charm.png";
const STONE_ICON: &str = "ui/fixture-stone.png";
const LOCKED_ICON: &str = "ui/fixture-locked.ktx2";
const COMPANION_PLACE: Pos = Pos { area: 5, index: 0 };
const SECOND_BAG: Pos = Pos { area: 1, index: 1 };
const WORN: Pos = Pos { area: 0, index: 1 };

pub(super) fn item(serial: u64, item: u32, count: u32) -> ItemInst {
    ItemInst {
        serial,
        item,
        count,
        durability: 0,
        state: 0,
        expires: None,
        props: vec![],
    }
}

pub(super) fn inventory(slots: impl IntoIterator<Item = (Pos, ItemInst)>) -> ServerMessage {
    ServerMessage::Inventory {
        money: 0,
        weight: 0,
        capacity: 0,
        areas: vec![
            AreaSize { area: 0, size: 2 },
            AreaSize { area: 1, size: 2 },
            AreaSize { area: 5, size: 1 },
        ],
        slots: slots
            .into_iter()
            .map(|(pos, inst)| ItemSlot { pos, inst })
            .collect(),
    }
}

fn worn_info(id: EntityId, serial_number: Option<u64>, value: Option<u16>) -> ServerMessage {
    let mut message = info(id, if id == PET { "Tern" } else { "Wren" }, value);
    if let ServerMessage::CompanionInfo { serial, .. } = &mut message {
        *serial = serial_number;
    }
    message
}

pub(super) fn item_source(feed_text: bool) -> cs_profile::MemorySource {
    let mut source = familiar_source(feed_text);
    source.insert(cs_profile::MANIFEST_ID, "name='familiar-items-test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','items','skills','companions','companions_ui']");
    source.insert("profile/companions.toml", "[familiars]\nslot=1");
    source.insert("profile/items.toml", "");
    source.insert("profile/skills.toml", "");
    source.insert("strings/en/items.toml", "'items.cannot_equip'='Cannot equip'\n'items.destroy_confirm'='Destroy this item?'\n'items.count.quantity'='Quantity'");
    source.insert("strings/en/item.toml", "'item.test_food'='Seed Cake'\n'item.test_stone'='Practice Stone'\n'item.test_charm'='Practice Charm'");
    source.insert("strings/en/skills.toml", "'skills.class.offer'='Offer'");
    source.insert(
        "strings/en/fixture.toml",
        r#"
'fixture.skill.focus'='Focus'
'fixture.skill.focus.description'='Restore focus'
'fixture.skill.spark'='Spark'
'fixture.skill.burst'='Burst'
'fixture.skill.other'='Excluded skill'
'fixture.item.refused'='The item was refused.'
"#,
    );
    let items = format!(
        "{FOOD}\nicon='{FOOD_ICON}'\n[[row]]\nid=613\nname='item.test_stone'\nicon='{STONE_ICON}'\n[[row]]\nid=614\nname='item.test_charm'\nicon='{CHARM_ICON}'\nfamiliar='familiar'"
    );
    add_tables(
        &mut source,
        &[("items", &items), ("inventory_areas", fixture::AREAS)],
    );
    source
}

pub(super) fn named_detail(id: &str) -> Detail {
    Some(ItemDetail {
        text: id.parse().unwrap(),
        args: Vec::new(),
    })
}

#[test]
fn t_fam_04_pages_item_moves_food_and_skills() {
    use cs_platform::input::{WheelSource, WheelSteps};
    let mut source = item_source(true);
    let path = "profile/ui/companions.toml";
    let settings = String::from_utf8(source.read(path, 16384).unwrap()).unwrap();
    source.insert(
        path,
        settings.replace(
            "page_offset = [0, 30]",
            "page_offset = [0, 30]\nblocked_by=['status']\nclose_only_by=['inventory']\ncloses=['npc_menu']",
        ),
    );
    familiar_settings(
        &mut source,
        &format!("[fam.skills]\nper_page=2\nlocked_icon='{LOCKED_ICON}'"),
    );
    source.insert(LOCKED_ICON, fixture::solid_texture());
    popup_rows(&mut source, &[("familiar_fed", "The familiar ate.")]);
    add_tables(
        &mut source,
        &[(
            "skills",
            r#"
[[row]]
id=3
name='fixture.skill.burst'
caster='familiar'
order=10
icon='ui/fixture-burst.png'
required=5
[[row]]
id=2
name='fixture.skill.spark'
caster='familiar'
order=10
icon='ui/fixture-spark.png'
[[row]]
id=8
name='fixture.skill.focus'
description='fixture.skill.focus.description'
caster='familiar'
order=1
icon='ui/fixture-focus.png'
mp_cost=12
required=4
familiar_auto=true
item=612
familiar_kinds=[1]
[[row]]
id=5
name='fixture.skill.other'
caster='familiar'
familiar_kinds=[2]
[[row]]
id=6
name='fixture.skill.other'
caster='self'
"#,
        )],
    );
    let food = item(42, 612, 3);
    let move_to_places = |seq| ClientMessage::ItemMove {
        seq,
        from: BAG,
        to: COMPANION_PLACE,
        serial: 42,
        count: 0,
    };
    let move_between = |from, to, food: ItemInst, seq| {
        [
            (
                2,
                ServerMessage::InventoryUpdate {
                    reason: InventoryReason::Move,
                    changes: vec![
                        SlotChange {
                            pos: from,
                            inst: None,
                        },
                        SlotChange {
                            pos: to,
                            inst: Some(food),
                        },
                    ],
                    money: None,
                    weight: None,
                    areas: None,
                    notice: None,
                },
            ),
            (
                2,
                ServerMessage::ItemResult {
                    seq,
                    code: ItemCode::Ok,
                    detail: None,
                },
            ),
        ]
    };
    let script = WorldScript::new(OWN)
        .at(
            0,
            inventory([
                (BAG, food.clone()),
                (SECOND_BAG, item(43, 613, 1)),
                (WORN, item(44, 614, 1)),
            ]),
        )
        .on_send(
            move_to_places(0),
            [(
                3,
                ServerMessage::ItemResult {
                    seq: 0,
                    code: ItemCode::NotAllowed,
                    detail: named_detail("fixture.item.refused"),
                },
            )],
        )
        .on_send(
            move_to_places(1),
            move_between(BAG, COMPANION_PLACE, food.clone(), 1),
        )
        .on_send(
            ClientMessage::ItemMove {
                seq: 2,
                from: COMPANION_PLACE,
                to: BAG,
                serial: 42,
                count: 0,
            },
            move_between(COMPANION_PLACE, BAG, food, 2),
        )
        .on_send(
            Request::FamiliarFeed {
                seq: 3,
                at: BAG,
                serial: 42,
            },
            [(
                0,
                ServerMessage::FamiliarFeedResult {
                    seq: 3,
                    code: ItemCode::NotAllowed,
                    gain: 0,
                    satiety: 1234,
                    detail: named_detail("fixture.item.refused"),
                },
            )],
        )
        .on_send(
            Request::FamiliarFeed {
                seq: 4,
                at: BAG,
                serial: 42,
            },
            [(
                0,
                ServerMessage::FamiliarFeedResult {
                    seq: 4,
                    code: ItemCode::Ok,
                    gain: 250,
                    satiety: 1484,
                    detail: None,
                },
            )],
        );
    let script = replies(script, 90, [worn_info(PET, Some(44), Some(1234))]);
    let script = replies(script, 91, [familiar_progress(0, 1234, 5, false)]);
    let trade = |state| ServerMessage::TradeState {
        state,
        partner: (state == TradePhase::Open).then(|| TradePartner {
            id: 19,
            name: "Practice Partner".into(),
        }),
        decided_self: false,
        decided_partner: false,
        reason: None,
        detail: None,
    };
    let script = replies(script, 92, [trade(TradePhase::Open)]);
    let script = replies(script, 93, [trade(TradePhase::None)]);
    let (mut front, mut clock, log) = movement_session_from(script, &source, |_| {});
    tap(&mut front, &mut clock, KeyCode::KeyF);
    assert_eq!(
        chat_count(&front, "You have no summoned familiar.", 0xffff0000),
        1
    );
    assert!(!window(&front, "familiar").visible());
    deliver(&mut front, &mut clock, 90);
    deliver(&mut front, &mut clock, 92);
    tap(&mut front, &mut clock, KeyCode::KeyF);
    assert!(
        !window(&front, "familiar").visible(),
        "the active trade blocks opening"
    );
    deliver(&mut front, &mut clock, 93);
    for blocker in ["status", "inventory"] {
        front.open_window(blocker, false, false).unwrap();
        tap(&mut front, &mut clock, KeyCode::KeyF);
        assert!(!window(&front, "familiar").visible(), "{blocker}");
        front.close_window(blocker);
    }
    front.open_window("npc_menu", false, false).unwrap();
    tap(&mut front, &mut clock, KeyCode::KeyF);
    assert!(!window(&front, "npc_menu").visible());
    for (id, expected) in [
        ("txt_name", "Tern"),
        ("txt_level", "4"),
        ("txt_progress", "12.34"),
        ("txt_hp", "40/80"),
        ("txt_mp", "20/25"),
        ("txt_satiety", "12.34"),
        ("txt_attack", "7"),
        ("txt_defence", "5"),
        ("txt_resist_0", "12"),
        ("txt_resist_1", ""),
    ] {
        assert_eq!(text(&front, STATE, id), expected, "{id}");
    }
    for (bar, value) in [
        ("bar_hp", 50.0),
        ("bar_mp", 80.0),
        ("bar_progress", 12.0),
        ("bar_satiety", 12.0),
    ] {
        assert_eq!(progress(&front, STATE, bar), value, "{bar}");
    }
    assert!(icon_at(&mut front, STATE, "img_familiar", CHARM_ICON));
    for tab in ["items", "skills", "state", "items"] {
        click(&mut front, &mut clock, "familiar", &format!("btn_{tab}"));
        for page in ["state", "items", "skills"] {
            assert_eq!(window(&front, &format!("familiar_{page}")).visible(), page == tab);
            assert_eq!(
                node(&front, "familiar", &format!("btn_{page}")).hidden,
                page == tab
            );
            assert_eq!(
                node(&front, "familiar", &format!("btn_{page}_active")).hidden,
                page != tab
            );
        }
    }
    drag_window(&mut front, &mut clock, "familiar", [550, 180]);
    assert_eq!(window(&front, ITEMS).rect()[..2], [550, 210]);
    front.open_window("status", false, false).unwrap();
    tap(&mut front, &mut clock, KeyCode::KeyF);
    assert!(window(&front, ITEMS).visible());
    front.close_window("status");
    front.open_window("inventory", false, false).unwrap();
    tap(&mut front, &mut clock, KeyCode::KeyF);
    assert!(!window(&front, "familiar").visible());
    front.close_window("inventory");
    tap(&mut front, &mut clock, KeyCode::KeyF);
    assert!(window(&front, ITEMS).visible(), "reopen on the last page");

    let moves = || {
        log.messages()
            .into_iter()
            .filter_map(|row| matches!(row.message, ClientMessage::ItemMove { .. }).then_some(row.message))
            .collect::<Vec<_>>()
    };
    let feed = || {
        requests(&log)
            .into_iter()
            .filter(|req| matches!(req, Request::FamiliarFeed { .. }))
            .collect::<Vec<_>>()
    };
    assert_eq!(text(&front, ITEMS, "txt_count_0"), "3");
    pointer(&mut front, &mut clock, ITEMS, "area_bag_1", "area_place_0");
    assert!(moves().is_empty(), "place_accept refuses the stone locally");
    assert!(icon_at(&mut front, ITEMS, "area_bag_1", STONE_ICON));
    pointer(&mut front, &mut clock, ITEMS, "area_bag_0", "area_place_0");
    assert_eq!(moves(), [move_to_places(0)]);
    assert!(
        icon_at(&mut front, ITEMS, "area_bag_0", FOOD_ICON),
        "waits for the server"
    );
    super::super::run_until(&mut front, &mut clock, |front| {
        front
            .hud()
            .unwrap()
            .chat_lines(true)
            .any(|line| line.text == "The item was refused.")
    });
    let at_bag = centre(node(&front, ITEMS, "area_bag_0").rect);
    let page = front.ui.windows.named_window(ITEMS).unwrap();
    assert!(front.ui.messages.focused().is_none(), "unexpected message box");
    assert!(
        !front.hud().unwrap().item_core().locked(page),
        "refusal must unlock the page"
    );
    let under_pointer = cs_client::items::core::window_at(&front.ui.windows, at_bag, |_| true);
    assert_eq!(
        under_pointer
            .and_then(|id| front.ui.windows.window(id))
            .map(|window| window.name()),
        Some(ITEMS),
        "{at_bag:?}"
    );
    hover(&mut front, &mut clock, at_bag);
    mouse(&mut front, &mut clock, MouseButton::Right, at_bag);
    assert_eq!(moves(), [move_to_places(0), move_to_places(1)]);
    for _ in 0..4 {
        clock.run(&mut front);
    }
    assert!(icon_at(&mut front, ITEMS, "area_place_0", FOOD_ICON));
    control_mouse(&mut front, &mut clock, MouseButton::Right, ITEMS, "area_place_0");
    assert!(matches!(
        moves().last(),
        Some(ClientMessage::ItemMove {
            from: COMPANION_PLACE,
            to: BAG,
            ..
        })
    ));
    for _ in 0..4 {
        clock.run(&mut front);
    }

    pointer(&mut front, &mut clock, ITEMS, "area_bag_1", "area_feed");
    assert!(node(&front, ITEMS, "group_feed_confirm").hidden);
    assert!(icon_at(&mut front, ITEMS, "area_bag_1", STONE_ICON));
    let stage = |front: &mut FrontRuntime, clock: &mut FrameLoop| {
        pointer(front, clock, ITEMS, "area_bag_0", "area_feed");
        assert!(!node(front, ITEMS, "group_feed_confirm").hidden);
        let prompt = node(front, ITEMS, "group_feed_confirm/text_msg");
        let cs_formats::layout::NodeKind::Text(style) = &prompt.kind else {
            unreachable!();
        };
        assert_eq!(
            prompt.text.as_deref().or(match &style.text {
                Some(cs_formats::layout::TextValue::Literal(literal)) => Some(literal.as_str()),
                _ => None,
            }),
            Some("Give food?")
        );
        let [l, t, r, b] = prompt.rect.map(|edge| edge as f32);
        assert!(draw(front).quads.iter().any(|quad| {
            matches!(quad.texture, cs_ui::draw::UiTexture::GlyphAtlas(_))
                && quad.rect[0] >= l
                && quad.rect[1] >= t
                && quad.rect[2] <= r
                && quad.rect[3] <= b
        }));
        assert!(icon_at(front, ITEMS, "area_feed", FOOD_ICON));
        assert!(!icon_at(front, ITEMS, "area_bag_0", FOOD_ICON));
    };
    stage(&mut front, &mut clock);
    assert!(feed().is_empty());
    click(&mut front, &mut clock, "familiar", "btn_skills");
    assert!(window(&front, ITEMS).visible(), "confirmation consumes tab input");
    click(&mut front, &mut clock, ITEMS, "group_feed_confirm/btn_cancel");
    assert!(icon_at(&mut front, ITEMS, "area_bag_0", FOOD_ICON));
    stage(&mut front, &mut clock);
    tap(&mut front, &mut clock, KeyCode::Escape);
    assert!(window(&front, ITEMS).visible());
    assert!(node(&front, ITEMS, "group_feed_confirm").hidden);
    assert!(feed().is_empty());
    for seq in 3..=4 {
        stage(&mut front, &mut clock);
        click(&mut front, &mut clock, ITEMS, "group_feed_confirm/btn_ok");
        clock.run(&mut front);
        assert_eq!(
            feed().last(),
            Some(&Request::FamiliarFeed {
                seq,
                at: BAG,
                serial: 42
            })
        );
        assert!(node(&front, ITEMS, "group_feed_confirm").hidden);
        assert!(icon_at(&mut front, ITEMS, "area_bag_0", FOOD_ICON));
    }
    assert_eq!(
        front
            .hud()
            .unwrap()
            .chat_lines(true)
            .filter(|line| line.text == "The item was refused.")
            .count(),
        2
    );
    assert_eq!(
        chat_count(&front, "Your familiar gained 2.50 satiety.", 0xffffffff),
        1
    );
    assert_eq!(text(&front, "quest_popup", "txt_talk"), "The familiar ate.");
    front.close_quest_popup();
    assert_eq!(text(&front, STATE, "txt_satiety"), "14.84");

    click(&mut front, &mut clock, "familiar", "btn_skills");
    assert!(node(&front, SKILLS, "btn_prev").disabled);
    assert!(icon_at(
        &mut front,
        SKILLS,
        "area_skill_0",
        "ui/fixture-focus.png"
    ));
    assert!(icon_at(
        &mut front,
        SKILLS,
        "area_skill_1",
        "ui/fixture-spark.png"
    ));
    let point = centre(node(&front, SKILLS, "area_skill_0").rect);
    hover(&mut front, &mut clock, point);
    for (control, expected) in [
        ("txt_name", "Focus"),
        ("txt_info", "Restore focus"),
        ("txt_mp", "Mana cost: 12"),
        ("txt_level", "Required level: 4"),
        ("txt_auto", "Supports automatic casts"),
        ("txt_item", "Seed Cake"),
    ] {
        assert_eq!(text(&front, SKILLS, control), expected, "{control}");
    }
    let point = centre(node(&front, SKILLS, "area_skill_1").rect);
    hover(&mut front, &mut clock, point);
    assert_eq!(text(&front, SKILLS, "txt_mp"), "No mana cost");
    assert_eq!(text(&front, SKILLS, "txt_auto"), "Manual casts only");
    assert_eq!(text(&front, SKILLS, "txt_info"), "");
    assert!(node(&front, SKILLS, "txt_item").hidden);
    click(&mut front, &mut clock, SKILLS, "btn_next");
    assert_eq!(text(&front, SKILLS, "txt_name"), "");
    assert!(node(&front, SKILLS, "btn_next").disabled);
    assert!(icon_at(&mut front, SKILLS, "area_skill_0", LOCKED_ICON));
    assert!(!icon_at(
        &mut front,
        SKILLS,
        "area_skill_1",
        "ui/fixture-spark.png"
    ));
    let right_skill = |front: &mut FrontRuntime, clock: &mut FrameLoop| {
        control_mouse(front, clock, MouseButton::Right, SKILLS, "area_skill_0");
    };
    right_skill(&mut front, &mut clock);
    assert!(!icon_at(
        &mut front,
        "familiar_bar",
        "group_layout_0/area_slot_0",
        "ui/fixture-burst.png"
    ));
    let wheel = |front: &mut FrontRuntime, clock: &mut FrameLoop, y| {
        front.queue_input(InputEvent::Wheel(WheelSteps {
            x: 0.0,
            y,
            source: WheelSource::Lines,
        }));
        clock.run(front);
    };
    wheel(&mut front, &mut clock, -1.0);
    assert!(icon_at(&mut front, SKILLS, "area_skill_0", LOCKED_ICON));
    wheel(&mut front, &mut clock, 1.0);
    assert!(icon_at(
        &mut front,
        SKILLS,
        "area_skill_0",
        "ui/fixture-focus.png"
    ));
    assert_eq!(
        text(&front, SKILLS, "txt_name"),
        "",
        "the wheel clears the previous page's hover"
    );
    right_skill(&mut front, &mut clock);
    assert!(icon_at(
        &mut front,
        "familiar_bar",
        "group_layout_0/area_slot_0",
        "ui/fixture-focus.png"
    ));
    click(&mut front, &mut clock, SKILLS, "btn_next");
    deliver(&mut front, &mut clock, 91);
    assert!(
        icon_at(&mut front, SKILLS, "area_skill_0", "ui/fixture-burst.png"),
        "level change unlocks the skill"
    );
    // FMS-130: a level set by command arrives as this `FamiliarProgress` (no change, not levelled) and shows too.
    for window_name in [STATE, "familiar_vitals"] {
        assert_eq!(text(&front, window_name, "txt_level"), "5", "{window_name}");
    }
    let origin = centre(node(&front, SKILLS, "area_skill_0").rect);
    let destination = centre(node(&front, "familiar_bar", "group_layout_0/area_slot_1").rect);
    mouse_event(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Pressed,
        origin,
    );
    mouse_event(
        &mut front,
        &mut clock,
        MouseButton::Left,
        ButtonState::Released,
        destination,
    );
    assert!(icon_at(
        &mut front,
        "familiar_bar",
        "group_layout_0/area_slot_1",
        "ui/fixture-burst.png"
    ));
    click(&mut front, &mut clock, SKILLS, "btn_prev");
    assert!(node(&front, SKILLS, "btn_prev").disabled);
    tap(&mut front, &mut clock, KeyCode::Escape);
    assert!(!window(&front, "familiar").visible());
    assert!(!window(&front, SKILLS).visible());
}

// FAM-120: `state.familiar_bar` is written per character. A bar built and saved for one character is not
// loaded for another, each keeps its own, and switching back finds the first one's bar.
#[test]
fn t_fam_10_familiar_bar_is_saved_per_character() {
    let dir = tempfile::tempdir().unwrap();
    let mut source = item_source(true);
    familiar_settings(&mut source, "[fam.skills]\nper_page=2");
    add_tables(
        &mut source,
        &[(
            "skills",
            "[[row]]\nid=1\nname='fixture.skill.focus'\ncaster='familiar'\nicon='ui/fixture-first.png'\n\
             [[row]]\nid=2\nname='fixture.skill.spark'\ncaster='familiar'\nicon='ui/fixture-second.png'\n",
        )],
    );
    let script = replies(WorldScript::new(OWN), 90, [info(PET, "Tern", Some(1234))]);
    let script = replies(script, 91, [gone(PET)]);
    let script = replies(script, 92, [info(PET, "Tern", Some(1234))]);
    let script = replies(script, 93, [gone(PET)]);
    let (mut front, mut clock, _) = prepare_movement_session(stub(script, ""), &source, "0.05", |_| {});
    let mut store =
        cs_client::settings::store::SettingsStore::open(dir.path(), &front.content.profile, true).unwrap();
    store.login_ok(1).unwrap();
    store.select_character(1, 42).unwrap();
    store.wait_for_worker().unwrap();
    front.install_settings_store(store);
    enter_stub_world(&mut front, &mut clock);
    let switch = |front: &mut FrontRuntime, clock: &mut FrameLoop, character| {
        let store = front.settings_store();
        store.select_character(1, character).unwrap();
        store.wait_for_worker().unwrap();
        clock.run(front);
    };
    let bar = |front: &FrontRuntime| front.current_setting("state.familiar_bar").cloned();
    let slots = |skill: i64| -> toml::Value {
        let mut table: toml::Table = format!("slots=[{{slot=0,skill={skill}}}]").parse().unwrap();
        table.remove("slots").unwrap()
    };
    let slot_icon =
        |front: &mut FrontRuntime, icon| icon_at(front, "familiar_bar", "group_layout_0/area_slot_0", icon);
    let empty =
        |value: Option<toml::Value>| value.is_none_or(|value| value.as_array().is_some_and(Vec::is_empty));

    // Character A builds a bar with skill 1; the dismissal saves it.
    deliver(&mut front, &mut clock, 90);
    assert!(!slot_icon(&mut front, "ui/fixture-first.png"));
    tap(&mut front, &mut clock, KeyCode::KeyF);
    click(&mut front, &mut clock, "familiar", "btn_skills");
    control_mouse(&mut front, &mut clock, MouseButton::Right, SKILLS, "area_skill_0");
    assert!(slot_icon(&mut front, "ui/fixture-first.png"));
    deliver(&mut front, &mut clock, 91);
    assert_eq!(bar(&front), Some(slots(1)));

    // Character B starts without a bar: summoning loads nothing, and its own bar (skill 2) is saved apart.
    switch(&mut front, &mut clock, 43);
    assert!(empty(bar(&front)), "{:?}", bar(&front));
    deliver(&mut front, &mut clock, 92);
    assert!(!slot_icon(&mut front, "ui/fixture-first.png"));
    if !window(&front, SKILLS).visible() {
        tap(&mut front, &mut clock, KeyCode::KeyF);
        click(&mut front, &mut clock, "familiar", "btn_skills");
    }
    control_mouse(&mut front, &mut clock, MouseButton::Right, SKILLS, "area_skill_1");
    assert!(slot_icon(&mut front, "ui/fixture-second.png"));
    deliver(&mut front, &mut clock, 93);
    assert_eq!(bar(&front), Some(slots(2)));

    // Each character reads back its own bar.
    switch(&mut front, &mut clock, 42);
    assert_eq!(bar(&front), Some(slots(1)));
    switch(&mut front, &mut clock, 43);
    assert_eq!(bar(&front), Some(slots(2)));
}

// FAM-001, FAM-002: the frame's `btn_close`, a zone change, and a frame tab the ID map points at a missing control.
#[test]
fn t_fam_01_frame_close_control_zone_change_and_missing_tab() {
    let mut source = item_source(true);
    familiar_settings(
        &mut source,
        "[fam.windows.familiar.ids]\nbtn_skills='fixture_absent_tab'",
    );
    let script = replies(WorldScript::new(OWN), 90, [info(PET, "Tern", Some(1234))]).on_send(
        ClientMessage::Emote { action: 91 },
        [
            (
                0,
                ServerMessage::ZoneChange {
                    zone: 15,
                    position: [0.0; 3],
                    heading: 0.0,
                },
            ),
            (4, ServerMessage::ZoneEntered { zone: 15 }),
        ],
    );
    let (mut front, mut clock, _) = movement_session_from(script, &source, |_| {});
    deliver(&mut front, &mut clock, 90);
    let shown =
        |front: &FrontRuntime| ["familiar", STATE, ITEMS, SKILLS].map(|name| window(front, name).visible());
    tap(&mut front, &mut clock, KeyCode::KeyF);
    assert_eq!(shown(&front), [true, true, false, false]);
    click(&mut front, &mut clock, "familiar", "btn_items");
    assert_eq!(shown(&front), [true, false, true, false]);
    // The layout still has a control named `btn_skills`, but the ID map sends the tab elsewhere: it is inert.
    click(&mut front, &mut clock, "familiar", "btn_skills");
    assert_eq!(
        shown(&front),
        [true, false, true, false],
        "a missing tab does nothing"
    );
    assert!(node(&front, "familiar", "btn_skills_active").hidden);
    assert!(node(&front, "familiar", "btn_items").hidden);

    click(&mut front, &mut clock, "familiar", "btn_close");
    assert_eq!(
        shown(&front),
        [false; 4],
        "btn_close closes the frame and its pages"
    );
    tap(&mut front, &mut clock, KeyCode::KeyF);
    assert_eq!(shown(&front), [true, false, true, false]);

    front.send_world(ClientMessage::Emote { action: 91 }).unwrap();
    super::super::run_until(&mut front, &mut clock, |front| {
        front.screen() == crate::Screen::World && front.world_player().is_some_and(|player| player.zone == 15)
    });
    assert_eq!(shown(&front), [false; 4], "a zone change closes the frame");
}

#[test]
fn t_fam_11_replacement_clears_values_and_missing_feed_prompt_returns_food() {
    let source = item_source(false);
    let script = WorldScript::new(OWN).at(0, inventory([(BAG, item(42, 612, 1)), (WORN, item(44, 614, 1))]));
    let script = replies(script, 90, [worn_info(PET, Some(44), Some(5678))]);
    let mut replacement = worn_info(PET + 1, Some(99), None);
    if let ServerMessage::CompanionInfo { hp_max, resists, .. } = &mut replacement {
        *hp_max = 0;
        resists.clear();
    }
    let script = replies(script, 91, [replacement]);
    let script = replies(script, 92, [vitals(PET + 1, [30, 60], [25, 25], Some(1234))]);
    let script = replies(script, 93, [vitals(PET + 1, [29, 60], [24, 25], None)]);
    let (mut front, mut clock, log) = movement_session_from(script, &source, |_| {});
    deliver(&mut front, &mut clock, 90);
    tap(&mut front, &mut clock, KeyCode::KeyF);
    assert!(icon_at(&mut front, STATE, "img_familiar", CHARM_ICON));
    assert_eq!(text(&front, STATE, "txt_progress"), "56.78");
    assert_eq!(text(&front, STATE, "txt_satiety"), "56.78");
    assert_eq!(text(&front, STATE, "txt_resist_0"), "12");
    assert_eq!(text(&front, "familiar_vitals", "txt_satiety"), "56/100");
    deliver(&mut front, &mut clock, 91);
    assert_eq!(text(&front, STATE, "txt_name"), "Wren");
    assert_eq!(text(&front, "familiar_vitals", "pet_label"), "Wren");
    for control in ["txt_progress", "txt_satiety", "txt_resist_0"] {
        assert_eq!(text(&front, STATE, control), "", "{control}");
    }
    assert_eq!(text(&front, "familiar_vitals", "txt_satiety"), "");
    for window in [STATE, "familiar_vitals"] {
        for bar in ["bar_progress", "bar_satiety", "bar_hp"] {
            assert_eq!(progress(&front, window, bar), 0.0, "{window}/{bar}");
        }
    }
    assert!(!icon_at(&mut front, STATE, "img_familiar", CHARM_ICON));
    deliver(&mut front, &mut clock, 92);
    assert_eq!(text(&front, STATE, "txt_satiety"), "12.34");
    assert_eq!(text(&front, "familiar_vitals", "txt_satiety"), "12/100");
    deliver(&mut front, &mut clock, 93);
    assert_eq!(text(&front, STATE, "txt_satiety"), "12.34");
    assert_eq!(text(&front, STATE, "txt_progress"), "");
    click(&mut front, &mut clock, "familiar", "btn_items");
    pointer(&mut front, &mut clock, ITEMS, "area_bag_0", "area_feed");
    assert!(node(&front, ITEMS, "group_feed_confirm").hidden);
    assert!(icon_at(&mut front, ITEMS, "area_bag_0", FOOD_ICON));
    assert!(!icon_at(&mut front, ITEMS, "area_feed", FOOD_ICON));
    assert!(
        !requests(&log)
            .iter()
            .any(|req| matches!(req, Request::FamiliarFeed { .. }))
    );
}

const PLACEHOLDER: &str = "ui/fixture-placeholder.ktx2";

/// `item_source` whose items page layout also has `img_familiar`, carrying a placeholder picture of its own.
fn placeholder_source() -> cs_profile::MemorySource {
    let mut source = item_source(false);
    source.insert(PLACEHOLDER, fixture::solid_texture());
    let path = "ui/test-familiar_items.cslayout";
    let layout = String::from_utf8(source.read(path, 65536).unwrap()).unwrap();
    source.insert(
        path,
        format!("{layout}[[root.children]]\nid='img_familiar'\nrect=[174,22,228,42]\nkind='image'\ntexture='{PLACEHOLDER}'\n"),
    );
    source
}

fn drawn(front: &mut FrontRuntime, asset: &str) -> bool {
    draw(front)
        .quads
        .iter()
        .any(|quad| quad.texture.asset_id() == Some(asset))
}

// FAM-033 (Q-2244): the items page's `img_familiar` shows the worn familiar item's icon by FAM-032's rule; the layout's
// own picture there is never drawn.
#[test]
fn q2244_items_page_img_familiar_shows_the_worn_familiar_item() {
    let source = placeholder_source();
    let script = WorldScript::new(OWN).at(0, inventory([(BAG, item(42, 612, 1)), (WORN, item(44, 614, 1))]));
    let script = replies(script, 90, [worn_info(PET, Some(44), Some(5678))]);
    let (mut front, mut clock, _log) = movement_session_from(script, &source, |_| {});
    deliver(&mut front, &mut clock, 90);
    tap(&mut front, &mut clock, KeyCode::KeyF);
    click(&mut front, &mut clock, "familiar", "btn_items");
    assert!(window(&front, ITEMS).visible());
    assert!(icon_at(&mut front, ITEMS, "img_familiar", CHARM_ICON));
    assert!(icon_at(&mut front, ITEMS, "area_bag_0", FOOD_ICON));
    assert!(
        !drawn(&mut front, PLACEHOLDER),
        "the layout's picture is only a placeholder"
    );
}

// FAM-033 (Q-2244): an unmatched serial clears `img_familiar`, and the placeholder picture still stays undrawn.
#[test]
fn q2244_items_page_img_familiar_clears_without_a_matching_worn_item() {
    let source = placeholder_source();
    let script = WorldScript::new(OWN).at(0, inventory([(BAG, item(42, 612, 1)), (WORN, item(44, 614, 1))]));
    let script = replies(script, 90, [worn_info(PET, Some(99), Some(5678))]);
    let script = replies(script, 91, [worn_info(PET + 1, Some(44), None)]);
    let script = replies(script, 92, [worn_info(PET + 1, None, None)]);
    let (mut front, mut clock, _log) = movement_session_from(script, &source, |_| {});
    deliver(&mut front, &mut clock, 90);
    tap(&mut front, &mut clock, KeyCode::KeyF);
    click(&mut front, &mut clock, "familiar", "btn_items");
    assert!(window(&front, ITEMS).visible());
    assert!(
        !icon_at(&mut front, ITEMS, "img_familiar", CHARM_ICON),
        "the worn serial differs"
    );
    assert!(!drawn(&mut front, PLACEHOLDER));
    deliver(&mut front, &mut clock, 91);
    assert!(
        icon_at(&mut front, ITEMS, "img_familiar", CHARM_ICON),
        "the replacement matches"
    );
    deliver(&mut front, &mut clock, 92);
    assert!(
        !icon_at(&mut front, ITEMS, "img_familiar", CHARM_ICON),
        "a familiar without a serial"
    );
    assert!(!drawn(&mut front, CHARM_ICON));
    assert!(!drawn(&mut front, PLACEHOLDER));
}

// FAM-033 (Q-2244): `img_familiar` is optional; an items page layout without it still draws its cells.
#[test]
fn q2244_items_page_without_img_familiar_still_draws_its_cells() {
    let source = item_source(false);
    let script = WorldScript::new(OWN).at(0, inventory([(BAG, item(42, 612, 1)), (WORN, item(44, 614, 1))]));
    let script = replies(script, 90, [worn_info(PET, Some(44), Some(5678))]);
    let (mut front, mut clock, _log) = movement_session_from(script, &source, |_| {});
    deliver(&mut front, &mut clock, 90);
    tap(&mut front, &mut clock, KeyCode::KeyF);
    click(&mut front, &mut clock, "familiar", "btn_items");
    assert!(window(&front, ITEMS).visible());
    assert!(window(&front, ITEMS).tree.find(["img_familiar"]).is_none());
    assert!(icon_at(&mut front, ITEMS, "area_bag_0", FOOD_ICON));
    assert!(!drawn(&mut front, CHARM_ICON), "nowhere to show the worn item");
}

#[test]
fn t_fam_06_vitals_animation_status_cancellation_and_health_crossings() {
    const VITALS: &str = "familiar_vitals";
    const FIRST: EntityStatus = EntityStatus {
        status: 1,
        skill: Some(8),
    };
    const SECOND: EntityStatus = EntityStatus {
        status: 2,
        skill: None,
    };
    let mut source = item_source(true);
    source.insert("strings/en/familiar_status.toml", "'familiar_status.skill'='Focus Ward'\n'familiar_status.first'='Unused status label'\n'familiar_status.second'='Rooted'");
    add_tables(
        &mut source,
        &[
            (
                "skills",
                "[[row]]\nid=8\nname='familiar_status.skill'\ncaster='familiar'",
            ),
            (
                "statuses",
                "[[row]]\nid=1\nkey='fixture_focus'\nname='familiar_status.first'\nicon='ui/fixture-focus-status.png'\n[[row]]\nid=2\nkey='fixture_rooted'\nname='familiar_status.second'\nicon='ui/fixture-root-status.png'",
            ),
        ],
    );
    popup_rows(&mut source, &[("familiar_hp_low", "The familiar is hurt.")]);
    let statuses = |statuses| ServerMessage::EntityStatuses { id: PET, statuses };
    let cancel = |seq, status| Request::CompanionCommand {
        seq,
        companion: PET,
        command: CompanionCommand::CancelStatus,
        stance: None,
        target: None,
        status: Some(status),
    };
    let result = |seq, code| ServerMessage::CompanionCommandResult {
        seq,
        companion: Some(PET),
        command: CompanionCommand::CancelStatus,
        code,
        stance: None,
        detail: None,
    };
    let script = WorldScript::new(OWN)
        .on_send(
            cancel(0, 1),
            [(0, result(0, CompanionCode::Ok)), (0, statuses(vec![SECOND]))],
        )
        .on_send(cancel(1, 2), [(0, result(1, CompanionCode::NotAllowed))]);
    let script = replies(
        script,
        90,
        [info(PET, "Tern", Some(1234)), statuses(vec![FIRST, SECOND])],
    );
    let script = replies(
        script,
        91,
        [
            vitals(PET, [24, 80], [10, 25], Some(5432)),
            familiar_progress(0, 3456, 5, false),
        ],
    );
    let script = replies(script, 92, [vitals(PET, [23, 80], [10, 25], None)]);
    let script = replies(script, 93, [vitals(PET, [20, 80], [12, 25], None)]);
    let script = replies(script, 94, [vitals(PET, [24, 80], [10, 25], None)]);
    let script = replies(script, 95, [vitals(PET, [21, 80], [10, 25], None)]);
    let script = replies(script, 96, [statuses(vec![])]);
    let (mut front, mut clock, log) = movement_session_from(script, &source, |_| {});
    deliver(&mut front, &mut clock, 90);
    let [_, top, right, _] = window(&front, "hp_bar").rect();
    assert_eq!(
        window(&front, VITALS).rect()[..2],
        [right, if top <= 10 { 0 } else { top }]
    );
    let win = front.ui.windows.named_window(VITALS).unwrap();
    let [width, _] = front.ui.windows.viewport();
    front.ui.windows.move_to(win, [width as i32 + 20, 6]);
    clock.run(&mut front);
    assert_eq!(window(&front, VITALS).rect()[2], width as i32);
    assert_eq!(window(&front, VITALS).rect()[1], 0);
    assert_eq!(progress(&front, VITALS, "bar_hp"), 50.0);
    assert_eq!(progress(&front, VITALS, "bar_mp"), 80.0);
    assert_eq!(progress(&front, VITALS, "bar_satiety"), 12.0);
    assert_eq!(progress(&front, VITALS, "bar_progress"), 12.0);
    deliver(&mut front, &mut clock, 91);
    for (control, value) in [
        ("pet_label", "Tern"),
        ("txt_level", "5"),
        ("txt_hp", "24/80"),
        ("txt_mp", "10/25"),
        ("txt_satiety", "54/100"),
    ] {
        assert_eq!(text(&front, VITALS, control), value);
    }
    assert!(!front.quest_popup_open(), "exactly at the threshold");
    let show_hp = |front: &FrontRuntime| progress(front, VITALS, "bar_hp");
    for _ in 0..5 {
        clock.run(&mut front);
    }
    assert!(
        (show_hp(&front) - 50.0).abs() < 0.01,
        "0.3 s delay, value={}",
        show_hp(&front)
    );
    clock.run(&mut front);
    assert!((show_hp(&front) - 45.0).abs() < 0.01, "100 points per second");
    for _ in 0..10 {
        clock.run(&mut front);
    }
    for (control, value) in [
        ("bar_hp", 30.0),
        ("bar_mp", 40.0),
        ("bar_satiety", 54.0),
        ("bar_progress", 34.0),
    ] {
        assert_eq!(progress(&front, VITALS, control), value);
    }
    deliver(&mut front, &mut clock, 92);
    assert_eq!(text(&front, "quest_popup", "txt_talk"), "The familiar is hurt.");
    assert!(front.quest_popup_open());
    front.close_quest_popup();
    deliver(&mut front, &mut clock, 93);
    assert!(!front.quest_popup_open(), "staying below the threshold");
    deliver(&mut front, &mut clock, 94);
    assert!(!front.quest_popup_open(), "recovering to the threshold");
    deliver(&mut front, &mut clock, 95);
    assert!(front.quest_popup_open(), "crossing below a second time");
    front.close_quest_popup();
    front.ui.windows.move_to(win, [300, 90]);
    let [x, y, _, _] = node(&front, VITALS, "area_statuses").rect;
    let first = centre([x, y, x + 16, y + 16]);
    let second = centre([x + 16, y, x + 32, y + 16]);
    let icons = |front: &mut FrontRuntime| {
        draw(front)
            .quads
            .into_iter()
            .filter_map(|quad| {
                let asset = quad.texture.asset_id()?;
                asset
                    .ends_with("-status.png")
                    .then(|| (asset.to_owned(), quad.rect))
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        icons(&mut front),
        [
            (
                "ui/fixture-focus-status.png".into(),
                [x, y, x + 16, y + 16].map(|v| v as f32)
            ),
            (
                "ui/fixture-root-status.png".into(),
                [x + 16, y, x + 32, y + 16].map(|v| v as f32)
            ),
        ]
    );
    for (position, label) in [(first, "Focus Ward"), (second, "Rooted")] {
        hover(&mut front, &mut clock, position);
        let actual = draw(&mut front);
        let mut expected = UiDrawList::default();
        front
            .controls
            .draw_pointer_tooltip(&front.ui.windows, &mut expected, position, label, None)
            .unwrap();
        assert!(!expected.quads.is_empty(), "fixture must render tooltip text");
        assert!(
            actual
                .quads
                .windows(expected.quads.len())
                .any(|quads| quads == expected.quads),
            "{label}"
        );
    }
    for _ in 0..2 {
        mouse(&mut front, &mut clock, MouseButton::Left, first);
    }
    clock.run(&mut front);
    assert!(requests(&log).contains(&cancel(0, 1)));
    assert_eq!(
        icons(&mut front),
        [(
            "ui/fixture-root-status.png".into(),
            [x, y, x + 16, y + 16].map(|v| v as f32)
        )]
    );
    for _ in 0..10 {
        clock.run(&mut front);
    }
    for _ in 0..2 {
        mouse(&mut front, &mut clock, MouseButton::Left, first);
    }
    clock.run(&mut front);
    assert!(requests(&log).contains(&cancel(1, 2)));
    assert_eq!(
        chat_count(&front, "That companion command is not allowed.", 0xffff0000),
        1
    );
    assert_eq!(icons(&mut front).len(), 1);
    deliver(&mut front, &mut clock, 96);
    assert!(icons(&mut front).is_empty());
    for _ in 0..10 {
        clock.run(&mut front);
    }
    for _ in 0..2 {
        mouse(&mut front, &mut clock, MouseButton::Left, first);
    }
    assert_eq!(
        requests(&log)
            .into_iter()
            .filter(|req| matches!(req, Request::CompanionCommand { .. }))
            .collect::<Vec<_>>(),
        [cancel(0, 1), cancel(1, 2)]
    );
}

const MODEL_TEXTURE: &str = "@familiar-preview";
/// FAM-032A (Q-2416): the model areas of the state and items pages, in their layouts.
const STATE_MODEL: [i32; 4] = [120, 90, 180, 140];
const ITEMS_MODEL: [i32; 4] = [60, 90, 120, 140];

/// `item_source` whose state and items pages have an `area_pet`, named in `fam.model_area` when `named`.
fn model_source(named: bool) -> cs_profile::MemorySource {
    let mut source = item_source(false);
    for (page, rect) in [(STATE, STATE_MODEL), (ITEMS, ITEMS_MODEL)] {
        let path = format!("ui/test-{page}.cslayout");
        let layout = String::from_utf8(source.read(&path, 65536).unwrap()).unwrap();
        source.insert(
            path,
            format!(
                "{layout}[[root.children]]\nid='area_pet'\nrect={rect:?}\nkind='area'\narea_kind='group'\n"
            ),
        );
    }
    if named {
        familiar_settings(
            &mut source,
            "[fam.model_area]\nfamiliar_state='area_pet'\nfamiliar_items='area_pet'",
        );
    }
    source
}

/// Companion kinds 1 and 2 on templates 7 and 8, and template 9 for a spawned entity, each with its own look and
/// scale.
fn model_tables(content: &mut cs_client::front::roles::FrontContent) {
    use cs_formats::table::RowInput;
    content.tables.insert(
        "companion_kinds".into(),
        super::super::fixture_entity_table(
            "column=[{name='id',type='u32',key=true},{name='template',type='u32'}]",
            vec![
                RowInput::new(()).with("id", 1_u32).with("template", 7_u32),
                RowInput::new(()).with("id", 2_u32).with("template", 8_u32),
            ],
        ),
    );
    content.tables.insert(
        "npc_templates".into(),
        super::super::fixture_entity_table(
            "column=[{name='id',type='u32',key=true},{name='look',type='u32'},{name='scale',type='f32'}]",
            [(7_u32, 31_u32, 1.0_f32), (8, 32, 1.5), (9, 33, 2.0)]
                .into_iter()
                .map(|(id, look, scale)| {
                    RowInput::new(())
                        .with("id", id)
                        .with("look", look)
                        .with("scale", scale)
                })
                .collect(),
        ),
    );
}

/// As [`model_tables`], the templates with hands: template 7 holds item 120 in its right hand, template 9 (the spawned
/// entity's) 130 in its right and 140 in its left, template 8 nothing.
fn armed_model_tables(content: &mut cs_client::front::roles::FrontContent) {
    use cs_formats::table::RowInput;
    model_tables(content);
    content.tables.insert(
        "npc_templates".into(),
        super::super::fixture_entity_table(
            "column=[{name='id',type='u32',key=true},{name='look',type='u32'},{name='scale',type='f32'},\
             {name='weapon_right',type='u32',nullable=true},{name='weapon_left',type='u32',nullable=true}]",
            [
                (7_u32, 31_u32, 1.0_f32, Some(120_u32), None),
                (8, 32, 1.5, None, None),
                (9, 33, 2.0, Some(130), Some(140)),
            ]
            .into_iter()
            .map(|(id, look, scale, right, left)| {
                let mut row = RowInput::new(())
                    .with("id", id)
                    .with("look", look)
                    .with("scale", scale);
                for (column, item) in [("weapon_right", right), ("weapon_left", left)] {
                    if let Some(item) = item {
                        row = row.with(column, item);
                    }
                }
                row
            })
            .collect(),
        ),
    );
}

fn familiar_look(front: &FrontRuntime) -> Option<cs_world::looks::LookSource> {
    front
        .familiar_character_preview()
        .map(|request| request.dressing.source)
}

fn npc(look: u32, scale: f32) -> Option<cs_world::looks::LookSource> {
    Some(cs_world::looks::LookSource::Npc {
        template_look: Some(look),
        scale,
    })
}

fn model_drawn_at(front: &mut FrontRuntime, rect: [i32; 4]) -> bool {
    let rect = rect.map(|n| n as f32);
    draw(front)
        .quads
        .iter()
        .any(|quad| quad.rect == rect && quad.texture.asset_id() == Some(MODEL_TEXTURE))
}

fn model_drawn(front: &mut FrontRuntime) -> bool {
    draw(front)
        .quads
        .iter()
        .any(|quad| quad.texture.asset_id() == Some(MODEL_TEXTURE))
}

// FAM-032A (Q-2416): the own familiar's model stands in the page's `fam.model_area` area, drawn there as IWN-023's other
// area models: its companion kind's template's look and scale, or the look and scale its entity has in the world once
// it is known. It follows the familiar that is out and is gone without one.
#[test]
fn fam_032a_q2416_model_stands_for_the_familiar_out_and_follows_it() {
    let source = model_source(true);
    let script = WorldScript::new(OWN).at(0, inventory([(BAG, item(42, 612, 1)), (WORN, item(44, 614, 1))]));
    let script = replies(script, 90, [worn_info(PET, Some(44), Some(5678))]);
    let mut replacement = worn_info(PET + 1, Some(44), None);
    if let ServerMessage::CompanionInfo { kind, .. } = &mut replacement {
        *kind = 2;
    }
    let script = replies(script, 91, [replacement]);
    let mut entity = spawn_companion(PET + 1, OWN, CompanionRole::Familiar, 2, "Wren", [0.0, 0.0, 2.0]);
    if let ServerMessage::EntitySpawn { template, .. } = &mut entity {
        *template = 9;
    }
    let script = replies(script, 93, [entity]);
    let script = replies(script, 92, [gone(PET + 1)]);
    let (mut front, mut clock, _log) = movement_session_from(script, &source, model_tables);
    assert_eq!(familiar_look(&front), None, "no familiar out");

    deliver(&mut front, &mut clock, 90);
    tap(&mut front, &mut clock, KeyCode::KeyF);
    assert!(window(&front, STATE).visible());
    let request = front.familiar_character_preview().expect("the familiar is out");
    let state_area = node(&front, STATE, "area_pet").rect;
    assert_eq!(request.rect, state_area);
    assert_eq!(request.dressing.source, npc(31, 1.0).unwrap());
    assert!(request.dressing.equipment.is_empty());
    assert!(request.portrait.is_none());
    // Without turning: the preview's own `turn` (IWN-023's default, -20 degrees).
    assert!(
        (request.angle.to_degrees() + 20.0).abs() < 1e-4,
        "{}",
        request.angle
    );
    assert!(model_drawn_at(&mut front, state_area));
    assert!(
        icon_at(&mut front, STATE, "img_familiar", CHARM_ICON),
        "the icon is unchanged"
    );

    click(&mut front, &mut clock, "familiar", "btn_items");
    assert!(window(&front, ITEMS).visible() && !window(&front, STATE).visible());
    let items_area = node(&front, ITEMS, "area_pet").rect;
    assert_ne!(items_area, state_area);
    assert_eq!(
        front.familiar_character_preview().map(|request| request.rect),
        Some(items_area)
    );
    assert!(model_drawn_at(&mut front, items_area));
    assert!(!model_drawn_at(&mut front, state_area));
    assert!(
        icon_at(&mut front, ITEMS, "area_bag_0", FOOD_ICON),
        "the page's cells still draw"
    );

    deliver(&mut front, &mut clock, 91);
    assert_eq!(familiar_look(&front), npc(32, 1.5), "the replacement's kind");
    assert!(model_drawn_at(&mut front, items_area));
    deliver(&mut front, &mut clock, 93);
    assert_eq!(familiar_look(&front), npc(33, 2.0), "its entity in the world");

    deliver(&mut front, &mut clock, 92);
    assert_eq!(familiar_look(&front), None, "gone");
    assert!(!model_drawn(&mut front));
}

// FAM-032A (Q-2416): the familiar's model is the one it has in the world, dressed as the world dresses an NPC: its
// template's `weapon_right` and `weapon_left` in the hand slots, its companion kind's template's before its entity is
// known and its entity's template's after, never the entity's own equipment.
#[test]
fn fam_032a_the_model_holds_its_template_s_weapons_as_in_the_world() {
    use cs_profile::engine::items::{DEFAULT_LEFT_HAND, DEFAULT_RIGHT_HAND};
    let source = model_source(true);
    let script = WorldScript::new(OWN).at(0, inventory([(BAG, item(42, 612, 1)), (WORN, item(44, 614, 1))]));
    let script = replies(script, 90, [worn_info(PET, Some(44), Some(5678))]);
    let mut entity = spawn_companion(PET, OWN, CompanionRole::Familiar, 1, "Wren", [0.0, 0.0, 2.0]);
    if let ServerMessage::EntitySpawn { template, .. } = &mut entity {
        *template = 9;
    }
    let script = replies(script, 93, [entity]);
    let (mut front, mut clock, _log) = movement_session_from(script, &source, armed_model_tables);
    let equipment = |front: &FrontRuntime| {
        front
            .familiar_character_preview()
            .expect("the familiar is out")
            .dressing
            .equipment
    };

    deliver(&mut front, &mut clock, 90);
    tap(&mut front, &mut clock, KeyCode::KeyF);
    assert!(window(&front, STATE).visible());
    assert_eq!(familiar_look(&front), npc(31, 1.0), "its kind's template");
    assert_eq!(
        equipment(&front),
        [(DEFAULT_RIGHT_HAND, 120)],
        "its kind's template's right hand"
    );
    deliver(&mut front, &mut clock, 93);
    assert_eq!(familiar_look(&front), npc(33, 2.0), "its entity in the world");
    assert_eq!(
        equipment(&front),
        [(DEFAULT_RIGHT_HAND, 130), (DEFAULT_LEFT_HAND, 140)],
        "its entity's template's hands, not the entity's own equipment"
    );
}

// FAM-032A (Q-2416): without a matching worn familiar item the area is empty, and without `fam.model_area` no page shows
// a model.
#[test]
fn fam_032a_q2416_model_area_is_empty_without_a_worn_match_or_the_key() {
    for (named, worn, what) in [(true, 99, "unmatched serial"), (false, 44, "no fam.model_area")] {
        let source = model_source(named);
        let script =
            WorldScript::new(OWN).at(0, inventory([(BAG, item(42, 612, 1)), (WORN, item(44, 614, 1))]));
        let script = replies(script, 90, [worn_info(PET, Some(worn), Some(5678))]);
        let (mut front, mut clock, _log) = movement_session_from(script, &source, model_tables);
        deliver(&mut front, &mut clock, 90);
        tap(&mut front, &mut clock, KeyCode::KeyF);
        assert!(window(&front, STATE).visible(), "{what}");
        assert_eq!(familiar_look(&front), None, "{what}");
        assert!(!model_drawn(&mut front), "{what}");
        click(&mut front, &mut clock, "familiar", "btn_items");
        assert!(window(&front, ITEMS).visible(), "{what}");
        assert_eq!(familiar_look(&front), None, "{what}");
        assert!(!model_drawn(&mut front), "{what}");
    }
}

const TEXEL_SKILL_ICON: &str = "ui/fixture-texel-skill.png";
const TEXEL_STATUS_ICON: &str = "ui/fixture-texel-status.png";
/// The size of the icon textures, for the texel rectangles their quads sample.
const ICON_SIZE: [f32; 2] = [32.0, 32.0];

/// The texel rectangle `quad` samples of an `ICON_SIZE` texture, as the renderer reads its uv: an `Asset` quad's uv
/// are texels, a `MappedAsset` quad's are fractions of the texture.
fn sampled_texels(quad: &cs_ui::draw::UiQuad) -> [f32; 4] {
    let [u, v, u1, v1] = quad.uv;
    let [w, h] = ICON_SIZE;
    match quad.texture {
        cs_ui::draw::UiTexture::MappedAsset { .. } => [u * w, v * h, u1 * w, v1 * h],
        _ => quad.uv,
    }
}

/// The texel rectangles of each quad drawing `asset`, only over `control`'s rectangle when one is given.
fn icon_texels(front: &mut FrontRuntime, asset: &str, over: Option<(&str, &str)>) -> Vec<[f32; 4]> {
    let rect = over.map(|(window, control)| node(front, window, control).rect.map(|v| v as f32));
    draw(front)
        .quads
        .iter()
        .filter(|quad| quad.texture.asset_id() == Some(asset) && rect.is_none_or(|rect| quad.rect == rect))
        .map(sampled_texels)
        .collect()
}

/// A summoned familiar with a status, food (3) in the first bag place and the familiar skill that uses the food on
/// the familiar bar's first slot, put there from the skills page, which shows.
fn icon_session() -> (FrontRuntime, FrameLoop) {
    let mut source = item_source(true);
    let skills = format!(
        "[[row]]\nid=8\nname='fixture.skill.focus'\ncaster='familiar'\nicon='{TEXEL_SKILL_ICON}'\nitem=612"
    );
    let statuses =
        format!("[[row]]\nid=1\nkey='fixture_focus'\nname='fixture.skill.focus'\nicon='{TEXEL_STATUS_ICON}'");
    add_tables(&mut source, &[("skills", &skills), ("statuses", &statuses)]);
    let script = WorldScript::new(OWN).at(0, inventory([(BAG, item(42, 612, 3))]));
    let status = ServerMessage::EntityStatuses {
        id: PET,
        statuses: vec![EntityStatus {
            status: 1,
            skill: None,
        }],
    };
    let script = replies(script, 90, [info(PET, "Tern", Some(1234)), status]);
    let (mut front, mut clock, _log) = movement_session_from(script, &source, |_| {});
    deliver(&mut front, &mut clock, 90);
    tap(&mut front, &mut clock, KeyCode::KeyF);
    click(&mut front, &mut clock, "familiar", "btn_skills");
    control_mouse(&mut front, &mut clock, MouseButton::Right, SKILLS, "area_skill_0");
    (front, clock)
}

/// FAM-035, FAM-052 and the vitals' status icons: each skill and status icon the familiar's windows draw samples
/// `skills.icon_uv` (default the whole texture) of its icon, here all 32 × 32 texels, not its first texel.
#[test]
fn fam_035_052_skill_and_status_icons_sample_the_whole_icon() {
    let (mut front, _clock) = icon_session();
    let whole = [[0.0, 0.0, ICON_SIZE[0], ICON_SIZE[1]]];
    for (what, asset, over) in [
        ("skills page", TEXEL_SKILL_ICON, Some((SKILLS, "area_skill_0"))),
        (
            "familiar bar",
            TEXEL_SKILL_ICON,
            Some(("familiar_bar", "group_layout_0/area_slot_0")),
        ),
        ("vitals statuses", TEXEL_STATUS_ICON, None),
    ] {
        assert_eq!(icon_texels(&mut front, asset, over), whole, "{what}");
    }
}

/// FAM-033 and FAM-052 (Q-2603): the count texts of the items page and the familiar bar draw after the icons they
/// count, over them.
#[test]
fn fam_033_052_q2603_counts_draw_over_the_icons() {
    const COUNT_COLOUR: u32 = 0xff34_12a6;
    let (mut front, mut clock) = icon_session();
    click(&mut front, &mut clock, "familiar", "btn_items");
    for (window_name, count, area, asset) in [
        (ITEMS, "txt_count_0", "area_bag_0", FOOD_ICON),
        (
            "familiar_bar",
            "group_layout_0/txt_count_0",
            "group_layout_0/area_slot_0",
            TEXEL_SKILL_ICON,
        ),
    ] {
        assert_eq!(text(&front, window_name, count), "3", "{window_name}");
        // The count's own glyphs carry a colour no other text has.
        let id = front.ui.windows.named_window(window_name).unwrap();
        let tree = &mut front.ui.windows.window_mut(id).unwrap().tree;
        let count_node = tree.find(count.split('/')).unwrap();
        let cs_formats::layout::NodeKind::Text(style) = &mut tree.node_mut(count_node).unwrap().kind else {
            panic!("{count} is not a text control");
        };
        style.colour = COUNT_COLOUR;
        let rect = node(&front, window_name, area).rect.map(|v| v as f32);
        let list = draw(&mut front);
        let icon = list
            .quads
            .iter()
            .position(|quad| quad.rect == rect && quad.texture.asset_id() == Some(asset))
            .unwrap_or_else(|| panic!("{window_name}: no icon"));
        let glyphs: Vec<_> = list
            .quads
            .iter()
            .enumerate()
            .filter(|(_, quad)| {
                matches!(quad.texture, cs_ui::draw::UiTexture::GlyphAtlas(_)) && quad.colour == COUNT_COLOUR
            })
            .map(|(index, _)| index)
            .collect();
        assert!(!glyphs.is_empty(), "{window_name}: no count glyphs");
        assert!(
            glyphs.iter().all(|&glyph| glyph > icon),
            "{window_name}: count glyphs {glyphs:?}, icon {icon}"
        );
    }
}

/// FAM-034 (Q-2604): the feeding question draws last on the items page, over the cells' icons, their counts and the
/// food staged on `area_feed`.
#[test]
fn fam_034_q2604_the_feeding_question_draws_over_the_page() {
    const COUNT_COLOUR: u32 = 0xff34_12a6;
    const PROMPT_COLOUR: u32 = 0xff56_34c8;
    let source = item_source(true);
    let script = WorldScript::new(OWN).at(
        0,
        inventory([(BAG, item(42, 612, 3)), (SECOND_BAG, item(43, 612, 2))]),
    );
    let script = replies(script, 90, [info(PET, "Tern", Some(1234))]);
    let (mut front, mut clock, _log) = movement_session_from(script, &source, |_| {});
    deliver(&mut front, &mut clock, 90);
    tap(&mut front, &mut clock, KeyCode::KeyF);
    click(&mut front, &mut clock, "familiar", "btn_items");
    pointer(&mut front, &mut clock, ITEMS, "area_bag_1", "area_feed");
    assert!(!node(&front, ITEMS, "group_feed_confirm").hidden);
    assert_eq!(text(&front, ITEMS, "txt_count_0"), "3");
    let id = front.ui.windows.named_window(ITEMS).unwrap();
    let tree = &mut front.ui.windows.window_mut(id).unwrap().tree;
    for (path, colour) in [
        ("txt_count_0", COUNT_COLOUR),
        ("group_feed_confirm/text_msg", PROMPT_COLOUR),
    ] {
        let found = tree.find(path.split('/')).unwrap();
        let cs_formats::layout::NodeKind::Text(style) = &mut tree.node_mut(found).unwrap().kind else {
            panic!("{path} is not a text control");
        };
        style.colour = colour;
    }
    let rect = |front: &FrontRuntime, control: &str| node(front, ITEMS, control).rect.map(|v| v as f32);
    let (bag, feed) = (rect(&front, "area_bag_0"), rect(&front, "area_feed"));
    let list = draw(&mut front);
    let at = |pick: &dyn Fn(&cs_ui::draw::UiQuad) -> bool| -> Vec<usize> {
        list.quads
            .iter()
            .enumerate()
            .filter(|(_, quad)| pick(quad))
            .map(|(index, _)| index)
            .collect()
    };
    let glyphs = |colour| {
        move |quad: &cs_ui::draw::UiQuad| {
            matches!(quad.texture, cs_ui::draw::UiTexture::GlyphAtlas(_)) && quad.colour == colour
        }
    };
    let icon = at(&|quad| quad.rect == bag && quad.texture.asset_id() == Some(FOOD_ICON));
    let staged = at(&|quad| quad.rect == feed && quad.texture.asset_id() == Some(FOOD_ICON));
    let count = at(&glyphs(COUNT_COLOUR));
    let prompt = at(&glyphs(PROMPT_COLOUR));
    for (what, quads) in [
        ("icon", &icon),
        ("staged food", &staged),
        ("count", &count),
        ("question", &prompt),
    ] {
        assert!(!quads.is_empty(), "no {what} quads");
    }
    let first_prompt = prompt[0];
    for (what, quads) in [("icon", &icon), ("staged food", &staged), ("count", &count)] {
        assert!(
            quads.iter().all(|&index| index < first_prompt),
            "{what} quads {quads:?} after the question's first, {first_prompt}"
        );
    }
}

/// FAM-022, FAM-002 and FAM-121: a zone change with the familiar out (its `CompanionGone`, then `ZoneChange`, and its
/// `CompanionInfo` while the zone loads) opens the bar, with the same saved slots, and the vitals again once the world
/// screen is back, though the vitals were saved hidden; the loot filter due at that `CompanionInfo` goes then.
#[test]
fn fam_022_zone_change_reopens_the_bar_and_vitals_with_the_saved_slots() {
    const FIRST_ICON: &str = "ui/fixture-first-skill.png";
    const LAST_ICON: &str = "ui/fixture-last-skill.png";
    let mut source = item_source(true);
    let registry = String::from_utf8(
        source
            .read(cs_formats::layout::registry::ASSET_ID, cs_profile::MAX_FILE_BYTES)
            .unwrap(),
    )
    .unwrap();
    let vitals_row = "[familiar_vitals]\nlayout='ui/test-familiar_vitals.cslayout'\n";
    assert!(registry.contains(vitals_row));
    source.insert(
        cs_formats::layout::registry::ASSET_ID,
        registry.replace(vitals_row, &format!("{vitals_row}save_position=true\n")),
    );
    add_tables(
        &mut source,
        &[(
            "skills",
            &format!(
                "[[row]]\nid=1\nname='fixture.skill.focus'\ncaster='familiar'\nicon='{FIRST_ICON}'\n\
                 [[row]]\nid=8\nname='fixture.skill.spark'\ncaster='familiar'\nicon='{LAST_ICON}'"
            ),
        )],
    );
    let spawn = || spawn_companion(PET, OWN, CompanionRole::Familiar, 1, "Tern", [0.0, 0.0, 8.0]);
    let script = WorldScript::new(OWN).at(0, spawn());
    let script = replies(script, 90, [info(PET, "Tern", Some(1234))]).on_send(
        ClientMessage::Emote { action: 91 },
        [
            (
                0,
                ServerMessage::CompanionGone {
                    id: PET,
                    serial: None,
                    reason: CompanionGoneReason::Zone,
                },
            ),
            (
                0,
                ServerMessage::ZoneChange {
                    zone: 15,
                    position: [0.0; 3],
                    heading: 0.0,
                },
            ),
            (4, spawn()),
            (4, info(PET, "Tern", Some(1234))),
            (4, ServerMessage::ZoneEntered { zone: 15 }),
        ],
    );
    let dir = tempfile::tempdir().unwrap();
    let (mut front, mut clock, log) = prepare_movement_session(stub(script, ""), &source, "0.05", |_| {});
    let mut store =
        cs_client::settings::store::SettingsStore::open(dir.path(), &front.content.profile, true).unwrap();
    store.login_ok(1).unwrap();
    store.select_character(1, 42).unwrap();
    store.wait_for_worker().unwrap();
    let mut saved: toml::Table = "slots=[{slot=0,skill=1},{slot=7,skill=8}]".parse().unwrap();
    let saved = saved.remove("slots").unwrap();
    store.commit("state.familiar_bar", saved.clone()).unwrap();
    store
        .commit(
            "state.windows",
            toml::Value::Table("familiar_vitals = { visible = false }".parse().unwrap()),
        )
        .unwrap();
    front.install_settings_store(store);
    enter_stub_world(&mut front, &mut clock);
    let loot_filters = || {
        requests(&log)
            .into_iter()
            .filter(|request| matches!(request, Request::FamiliarLootFilter { .. }))
            .count()
    };
    let slots_shown = |front: &mut FrontRuntime| {
        [(0, FIRST_ICON), (7, LAST_ICON)].map(|(slot, icon)| {
            icon_at(
                front,
                "familiar_bar",
                &format!("group_layout_0/area_slot_{slot}"),
                icon,
            )
        })
    };
    deliver(&mut front, &mut clock, 90);
    for name in ["familiar_bar", "familiar_vitals"] {
        assert!(window(&front, name).visible(), "{name} at the summon");
    }
    assert_eq!(slots_shown(&mut front), [true; 2]);
    assert_eq!(loot_filters(), 1);

    front.send_world(ClientMessage::Emote { action: 91 }).unwrap();
    let mut loading = false;
    for _ in 0..200 {
        loading |= front.screen() == super::super::Screen::Loading;
        if loading
            && front.screen() == super::super::Screen::World
            && front.world_player().is_some_and(|player| player.zone == 15)
        {
            break;
        }
        clock.run(&mut front);
    }
    assert!(loading, "the zone change goes through the loading screen");
    assert_eq!(front.screen(), super::super::Screen::World);
    for _ in 0..3 {
        clock.run(&mut front);
    }
    for name in ["familiar_bar", "familiar_vitals"] {
        assert!(window(&front, name).visible(), "{name} after the zone change");
    }
    assert!(!window(&front, "familiar").visible());
    assert_eq!(slots_shown(&mut front), [true; 2], "the same slots");
    assert_eq!(front.current_setting("state.familiar_bar").unwrap(), &saved);
    assert_eq!(text(&front, "familiar_vitals", "pet_label"), "Tern");
    assert_eq!(
        loot_filters(),
        2,
        "the arrival's filter goes once the world screen is back"
    );
}
