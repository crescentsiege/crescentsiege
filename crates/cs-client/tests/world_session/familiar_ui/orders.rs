use super::*;

use cs_platform::input::{KeyEvent, LogicalKey, NamedKey, PhysicalKey};

const COMMANDS: &str = "companion_commands";
const GUARD: EntityId = 81;
const NEWEST_GUARD: EntityId = 82;

fn named(front: &mut FrontRuntime, clock: &mut FrameLoop, code: KeyCode, key: NamedKey) {
    for state in [ButtonState::Pressed, ButtonState::Released] {
        front.queue_input(InputEvent::Key(KeyEvent {
            physical: PhysicalKey::Code(code),
            location: Default::default(),
            logical: LogicalKey::Named(key),
            state,
            repeat: false,
            synthetic: false,
        }));
        clock.run(front);
    }
}

fn chat(front: &mut FrontRuntime, clock: &mut FrameLoop, message: &str) {
    named(front, clock, KeyCode::Enter, NamedKey::Enter);
    front.queue_input(InputEvent::Text(TextEvent::Chars(message.into())));
    clock.run(front);
    named(front, clock, KeyCode::Enter, NamedKey::Enter);
}

fn select(front: &mut FrontRuntime, clock: &mut FrameLoop, id: EntityId, button: MouseButton) {
    let mut picks = super::super::PickFixture::default();
    picks.body(id, true, id != CAST_TARGET);
    front.queue_input(InputEvent::CursorMoved(CursorPosition { x: 730.0, y: 400.0 }));
    super::super::target_step(front, clock, &mut picks);
    super::super::click_target(front, clock, &mut picks, button, 730.0);
    if button == MouseButton::Left {
        assert_eq!(
            front.world_target(),
            Some(cs_client::front::pick::Selection::Entity(id))
        );
    }
}

fn command(
    seq: u16,
    companion: EntityId,
    command: CompanionCommand,
    stance: Option<Stance>,
    target: Option<EntityId>,
) -> Request {
    Request::CompanionCommand {
        seq,
        companion,
        command,
        stance,
        target,
        status: None,
    }
}

fn commands(log: &super::super::Recording) -> Vec<Request> {
    requests(log)
        .into_iter()
        .filter(|request| matches!(request, Request::CompanionCommand { .. }))
        .collect()
}

fn answer(
    seq: u16,
    companion: Option<EntityId>,
    command: CompanionCommand,
    code: CompanionCode,
    stance: Option<Stance>,
) -> ServerMessage {
    ServerMessage::CompanionCommandResult {
        seq,
        companion,
        command,
        code,
        stance,
        detail: None,
    }
}

fn guard_info(id: EntityId, name: &str) -> ServerMessage {
    let mut guard = info(id, name, Some(2468));
    if let ServerMessage::CompanionInfo {
        role,
        stance,
        stances,
        ..
    } = &mut guard
    {
        *role = CompanionRole::Guard;
        *stance = Stance::Guard;
        *stances = vec![Stance::Guard, Stance::Hold];
    }
    guard
}

#[test]
fn t_fam_01_t_fam_07_guard_window_entries_and_chat_command_routing() {
    use cs_client::session::m13::CompanionStanceReason;
    let mut source = familiar_source(true);
    let hud_path = "profile/hud.toml";
    let hud = String::from_utf8(source.read(hud_path, 16384).unwrap()).unwrap();
    source.insert(
        hud_path,
        hud.replace(
            "cmd.list = [",
            r#"
cmd.list = [
    {word='familiar_orders.guard',action='companion',arg='stance:hold'},
    {word='familiar_orders.familiar',action='companion',arg='stance:protect'},
    {word='familiar_orders.attack',action='companion',arg='attack'},
    {word='familiar_orders.stop',action='companion',arg='stop'},
    {word='familiar_orders.dismiss',action='companion',arg='dismiss'},
"#,
        ),
    );
    source.insert(
        "strings/en/familiar_orders.toml",
        r#"
'familiar_orders.guard'='guard here'
'familiar_orders.familiar'='protect'
'familiar_orders.attack'='attack'
'familiar_orders.stop'='recall'
'familiar_orders.dismiss'='dismiss'
"#,
    );
    source.insert("strings/en/fam.toml", "'fam.stance_names.hold'='Stay here'");
    let script = WorldScript::new(OWN)
        .at(
            0,
            spawn_companion(
                GUARD,
                OWN,
                CompanionRole::Guard,
                1,
                "Practice Guard",
                [0.0, 0.0, 4.0],
            ),
        )
        .at(
            0,
            spawn_companion(
                NEWEST_GUARD,
                OWN,
                CompanionRole::Guard,
                1,
                "Second Guard",
                [0.0, 0.0, 5.0],
            ),
        )
        .at(
            0,
            spawn_companion(PET, OWN, CompanionRole::Familiar, 1, "Tern", [0.0, 0.0, 6.0]),
        )
        .at(
            0,
            super::super::entity_spawn(CAST_TARGET, EntityKind::Monster, [0.0, 0.0, 7.0]),
        )
        .on_send(
            command(1, GUARD, CompanionCommand::Stance, Some(Stance::Hold), None),
            [(
                0,
                answer(
                    1,
                    Some(GUARD),
                    CompanionCommand::Stance,
                    CompanionCode::Ok,
                    Some(Stance::Hold),
                ),
            )],
        )
        .on_send(
            command(2, GUARD, CompanionCommand::Dismiss, None, None),
            [(
                0,
                answer(2, Some(GUARD), CompanionCommand::Dismiss, CompanionCode::Ok, None),
            )],
        );
    let script = replies(
        script,
        90,
        [
            guard_info(GUARD, "Practice Guard"),
            guard_info(NEWEST_GUARD, "Second Guard"),
            info(PET, "Tern", None),
        ],
    );
    let script = replies(
        script,
        91,
        [
            vitals(GUARD, [17, 90], [8, 30], None),
            ServerMessage::CompanionStanceChanged {
                id: GUARD,
                stance: Stance::Watch,
                reason: CompanionStanceReason::Rule,
            },
        ],
    );
    let script = replies(script, 92, [gone(GUARD), gone(NEWEST_GUARD), gone(PET)]).on_send(
        ClientMessage::Emote { action: 93 },
        [
            (
                0,
                ServerMessage::ZoneChange {
                    zone: 15,
                    position: [0.0; 3],
                    heading: 0.0,
                },
            ),
            (
                4,
                spawn_companion(
                    GUARD,
                    OWN,
                    CompanionRole::Guard,
                    1,
                    "Practice Guard",
                    [0.0, 0.0, 4.0],
                ),
            ),
            (4, ServerMessage::ZoneEntered { zone: 15 }),
            (5, guard_info(GUARD, "Practice Guard")),
        ],
    );
    let (mut front, mut clock, log) = movement_session_from(script, &source, |_| {});
    chat(&mut front, &mut clock, "/dismiss");
    assert!(commands(&log).is_empty());
    assert_eq!(
        chat_count(&front, "You have no companion to command.", 0xffff0000),
        1
    );
    deliver(&mut front, &mut clock, 90);
    select(&mut front, &mut clock, PET, MouseButton::Left);
    select(&mut front, &mut clock, PET, MouseButton::Right);
    assert!(
        !window(&front, COMMANDS).visible(),
        "familiar role is disabled by default"
    );
    select(&mut front, &mut clock, GUARD, MouseButton::Left);
    let toggle =
        |front: &mut FrontRuntime, clock: &mut FrameLoop| select(front, clock, GUARD, MouseButton::Right);
    toggle(&mut front, &mut clock);
    assert!(window(&front, COMMANDS).visible());
    toggle(&mut front, &mut clock);
    assert!(!window(&front, COMMANDS).visible());
    toggle(&mut front, &mut clock);
    for (control, expected) in [
        ("txt_name", "Practice Guard"),
        ("txt_level", "4"),
        ("txt_hp", "40/80"),
        ("txt_mp", "20/25"),
        ("txt_progress", "24.68"),
        ("txt_message", "Mode: Guard"),
    ] {
        assert_eq!(text(&front, COMMANDS, control), expected, "{control}");
    }
    assert!(node(&front, COMMANDS, "img_nation_0").hidden);
    assert!(!node(&front, COMMANDS, "img_nation_1").hidden);
    let ControlState::List(list) = &node(&front, COMMANDS, "list_commands").control else {
        panic!("command list")
    };
    assert_eq!(
        list.rows()
            .iter()
            .map(|row| row.text.as_str())
            .collect::<Vec<_>>(),
        ["Guard", "Stay here", "Dismiss"]
    );
    assert_eq!(list.selected(), None);
    named(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    assert!(commands(&log).is_empty());
    assert!(!front.ui.chat_entry_focused);
    deliver(&mut front, &mut clock, 91);
    assert_eq!(text(&front, COMMANDS, "txt_hp"), "17/90");
    assert_eq!(text(&front, COMMANDS, "txt_mp"), "8/30");
    assert_eq!(text(&front, COMMANDS, "txt_progress"), "24.68");
    assert_eq!(text(&front, COMMANDS, "txt_message"), "Mode: Watch");

    let [left, top, _, _] = node(&front, COMMANDS, "list_commands").rect;
    let row0 = CursorPosition {
        x: f64::from(left + 12),
        y: f64::from(top + 4),
    };
    for _ in 0..2 {
        mouse(&mut front, &mut clock, MouseButton::Left, row0);
    }
    assert_eq!(
        commands(&log),
        [command(
            0,
            GUARD,
            CompanionCommand::Stance,
            Some(Stance::Guard),
            None
        )]
    );
    for (code, key, expected) in [
        (KeyCode::PageDown, NamedKey::PageDown, 2),
        (KeyCode::PageUp, NamedKey::PageUp, 0),
        (KeyCode::ArrowDown, NamedKey::ArrowDown, 1),
    ] {
        named(&mut front, &mut clock, code, key);
        let ControlState::List(list) = &node(&front, COMMANDS, "list_commands").control else {
            unreachable!();
        };
        assert_eq!(list.selected(), Some(expected));
    }
    named(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    clock.run(&mut front);
    assert_eq!(
        commands(&log).last(),
        Some(&command(
            1,
            GUARD,
            CompanionCommand::Stance,
            Some(Stance::Hold),
            None
        ))
    );
    assert_eq!(text(&front, COMMANDS, "txt_message"), "Mode: Stay here");
    named(&mut front, &mut clock, KeyCode::ArrowDown, NamedKey::ArrowDown);
    named(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
    clock.run(&mut front);
    assert_eq!(
        commands(&log).last(),
        Some(&command(2, GUARD, CompanionCommand::Dismiss, None, None))
    );
    assert!(!window(&front, COMMANDS).visible());

    toggle(&mut front, &mut clock);
    tap(&mut front, &mut clock, KeyCode::Escape);
    assert!(!window(&front, COMMANDS).visible());
    toggle(&mut front, &mut clock);
    click(&mut front, &mut clock, COMMANDS, "btn_close");
    assert!(!window(&front, COMMANDS).visible());
    toggle(&mut front, &mut clock);
    tap(&mut front, &mut clock, KeyCode::KeyV);
    assert!(!window(&front, COMMANDS).visible());
    assert_eq!(
        commands(&log).last(),
        Some(&command(
            3,
            PET,
            CompanionCommand::Stance,
            Some(Stance::Protect),
            None
        ))
    );

    chat(&mut front, &mut clock, "/guard here");
    assert_eq!(
        commands(&log).last(),
        Some(&command(
            4,
            GUARD,
            CompanionCommand::Stance,
            Some(Stance::Hold),
            None
        ))
    );
    select(&mut front, &mut clock, CAST_TARGET, MouseButton::Left);
    for (offset, (input, companion, action, stance, target)) in [
        (
            "/guard here",
            NEWEST_GUARD,
            CompanionCommand::Stance,
            Some(Stance::Hold),
            None,
        ),
        (
            "/protect",
            PET,
            CompanionCommand::Stance,
            Some(Stance::Protect),
            None,
        ),
        ("/attack", PET, CompanionCommand::Attack, None, Some(CAST_TARGET)),
        ("/recall", PET, CompanionCommand::Stop, None, None),
        ("/dismiss", NEWEST_GUARD, CompanionCommand::Dismiss, None, None),
    ]
    .into_iter()
    .enumerate()
    {
        chat(&mut front, &mut clock, input);
        assert_eq!(
            commands(&log).last(),
            Some(&command(5 + offset as u16, companion, action, stance, target)),
            "{input}"
        );
    }
    select(&mut front, &mut clock, GUARD, MouseButton::Left);
    toggle(&mut front, &mut clock);
    assert!(window(&front, COMMANDS).visible());
    // FAM-002: a zone change closes the command window.
    front.send_world(ClientMessage::Emote { action: 93 }).unwrap();
    super::super::run_until(&mut front, &mut clock, |front| {
        front.screen() == crate::Screen::World && front.world_player().is_some_and(|player| player.zone == 15)
    });
    assert!(
        !window(&front, COMMANDS).visible(),
        "a zone change closes the command window"
    );
    select(&mut front, &mut clock, GUARD, MouseButton::Left);
    toggle(&mut front, &mut clock);
    assert!(window(&front, COMMANDS).visible());
    deliver(&mut front, &mut clock, 92);
    assert!(!window(&front, COMMANDS).visible());
}

#[test]
fn t_fam_05_bar_slots_docking_keys_automatic_casts_and_answers() {
    exercise_familiar_bar_docking();
    use cs_client::session::m13::CompanionStanceReason;
    use cs_ui::draw::UiTexture;
    use std::fmt::Write;

    const BAR: &str = "familiar_bar";
    const GROUP: &str = "group_layout_0";
    const SLOT_KEYS: [KeyCode; 8] = [
        KeyCode::F3,
        KeyCode::F4,
        KeyCode::F5,
        KeyCode::F6,
        KeyCode::F7,
        KeyCode::F8,
        KeyCode::F9,
        KeyCode::F10,
    ];
    let mut source = lifecycle::item_source(true);
    source.insert(
        "profile/companions.toml",
        "[familiars]\nslot=1\nloot_supply='number = 613'",
    );
    familiar_settings(
        &mut source,
        "[fam.bar]\nflash=0\nstance_cycle=['assist','protect','loot']",
    );
    let companions_path = "profile/ui/companions.toml";
    let companions = String::from_utf8(source.read(companions_path, 16384).unwrap()).unwrap();
    source.insert(companions_path, format!("fam.box_codes=['busy']\n{companions}"));
    let mut bindings = String::from_utf8(
        source
            .read(cs_profile::engine::controls::BINDINGS_FILE, 16384)
            .unwrap(),
    )
    .unwrap();
    let mut skills = String::new();
    for index in 1..=8 {
        let required_item = if index == 3 { "\nitem=612" } else { "" };
        writeln!(skills, "[[row]]\nid={index}\nname='familiar_bar.skill'\ncaster='familiar'\naim='{}'\nrange=20.0\nfamiliar_auto={}\nicon='ui/fixture-bar-{index}.png'{required_item}",
            if index <= 2 { "target" } else { "self" }, index <= 2).unwrap();
    }
    for index in 2..=11 {
        writeln!(
            bindings,
            "[[bind]]\naction='familiar_bar:{index}'\nkeys=['F{index}']"
        )
        .unwrap();
    }
    source.insert(cs_profile::engine::controls::BINDINGS_FILE, bindings);
    source.insert(
        "strings/en/familiar_bar.toml",
        "'familiar_bar.skill'='Practice cast'\n'familiar_bar.detail'='Order refused: {where}'",
    );
    let items = format!(
        "{FOOD}\nicon='ui/fixture-food.png'\n[[row]]\nid=613\nname='item.test_stone'\nicon='ui/fixture-stone.png'\nuse_skill=8"
    );
    add_tables(&mut source, &[("skills", &skills), ("items", &items)]);

    let mut summoned = info(PET, "Tern", None);
    if let ServerMessage::CompanionInfo { stance, .. } = &mut summoned {
        *stance = Stance::Protect;
    }
    let attack_target = |target| ServerMessage::CompanionTarget { id: PET, target };
    let stance_change = |stance, reason| ServerMessage::CompanionStanceChanged {
        id: PET,
        stance,
        reason,
    };
    let cast_request = |seq, skill| ClientMessage::SkillCast {
        seq,
        skill,
        target: (skill <= 2).then_some(CAST_TARGET),
        point: None,
        power: None,
        status: None,
        familiar: Some(true),
    };
    let cast_reply = |seq, skill| ServerMessage::SkillFire {
        caster: PET,
        cast: u32::from(seq) + 1,
        skill,
        target: (skill <= 2).then_some(CAST_TARGET),
        point: None,
        item: None,
        landing: 0.0,
        seq: Some(seq),
        cooldown: None,
    };
    let mut script = WorldScript::new(OWN)
        .at(
            0,
            spawn_companion(PET, OWN, CompanionRole::Familiar, 1, "Tern", [4.0, 0.0, 0.0]),
        )
        .at(
            0,
            super::super::entity_spawn(CAST_TARGET, EntityKind::Monster, [0.0, 0.0, 5.0]),
        )
        .at(
            0,
            lifecycle::inventory([
                (BAG, lifecycle::item(42, 612, 2)),
                (Pos { area: 1, index: 1 }, lifecycle::item(43, 613, 1)),
                (Pos { area: 5, index: 0 }, lifecycle::item(44, 612, 3)),
            ]),
        )
        .on_send(
            command(0, PET, CompanionCommand::Stance, Some(Stance::Assist), None),
            [(
                0,
                answer(
                    0,
                    Some(PET),
                    CompanionCommand::Stance,
                    CompanionCode::Ok,
                    Some(Stance::Assist),
                ),
            )],
        )
        .on_send(
            command(1, PET, CompanionCommand::Stance, Some(Stance::Protect), None),
            [(
                0,
                answer(1, None, CompanionCommand::Stance, CompanionCode::NoSupply, None),
            )],
        )
        .on_send(
            command(2, PET, CompanionCommand::Attack, None, Some(CAST_TARGET)),
            [(
                0,
                ServerMessage::CompanionCommandResult {
                    seq: 2,
                    companion: None,
                    command: CompanionCommand::Attack,
                    code: CompanionCode::NotAllowed,
                    stance: None,
                    detail: Some(ItemDetail {
                        text: "familiar_bar.detail".parse().unwrap(),
                        args: vec!["here".into()],
                    }),
                },
            )],
        )
        .on_send(
            command(3, PET, CompanionCommand::Attack, None, Some(CAST_TARGET)),
            [(
                0,
                answer(3, Some(PET), CompanionCommand::Attack, CompanionCode::Busy, None),
            )],
        );
    for (seq, skill) in (1..).zip([1, 2, 3, 4, 5, 6, 7, 8, 8, 2, 2, 1]) {
        script = script.on_send(cast_request(seq, skill), [(0, cast_reply(seq, skill))]);
    }
    let script = replies(script, 90, [summoned.clone()]);
    let script = replies(
        script,
        91,
        [stance_change(Stance::Protect, CompanionStanceReason::Rule)],
    );
    let script = replies(
        script,
        92,
        [stance_change(Stance::Loot, CompanionStanceReason::Owner)],
    );
    let script = replies(
        script,
        93,
        [
            ServerMessage::Cooldowns {
                full: true,
                entries: vec![CooldownEntry {
                    key: CooldownKey::Skill,
                    id: 1,
                    remaining: 1.0,
                    total: 1.0,
                }],
            },
            attack_target(Some(CAST_TARGET)),
        ],
    );
    let script = replies(script, 94, [attack_target(None)]);
    let script = replies(
        script,
        95,
        [
            ServerMessage::Cooldowns {
                full: true,
                entries: vec![],
            },
            attack_target(Some(CAST_TARGET)),
        ],
    );
    let script = replies(script, 96, [gone(PET)]);
    let script = replies(script, 97, [summoned, attack_target(Some(CAST_TARGET))]);
    let dir = tempfile::tempdir().unwrap();
    let (mut front, mut clock, log) = prepare_movement_session(stub(script, ""), &source, "0.05", |_| {});
    let mut store =
        cs_client::settings::store::SettingsStore::open(dir.path(), &front.content.profile, true).unwrap();
    store.login_ok(1).unwrap();
    store.select_character(1, 42).unwrap();
    store.wait_for_worker().unwrap();
    let mut bar: toml::Table = format!(
        "slots=[{}]",
        (0..8)
            .map(|i| format!("{{slot={i},skill={}}}", i + 1))
            .collect::<Vec<_>>()
            .join(",")
    )
    .parse()
    .unwrap();
    let saved = bar.remove("slots").unwrap();
    store.commit("state.familiar_bar", saved.clone()).unwrap();
    front.install_settings_store(store);
    enter_stub_world(&mut front, &mut clock);
    deliver(&mut front, &mut clock, 90);
    let slot = |index| format!("{GROUP}/area_slot_{index}");
    let icon = |skill| format!("ui/fixture-bar-{skill}.png");
    for i in 0..8 {
        assert!(icon_at(&mut front, BAR, &slot(i), &icon(i + 1)));
    }
    assert_eq!(text(&front, BAR, "group_layout_0/txt_count_2"), "5");
    assert_eq!(text(&front, BAR, "group_layout_0/txt_count_0"), "");
    click(&mut front, &mut clock, BAR, "group_layout_0/btn_layout");
    for i in 0..8 {
        assert!(icon_at(
            &mut front,
            BAR,
            &format!("group_layout_1/area_slot_{i}"),
            &icon(i + 1)
        ));
    }
    click(&mut front, &mut clock, BAR, "group_layout_1/btn_layout");

    tap(&mut front, &mut clock, KeyCode::KeyV);
    clock.run(&mut front);
    assert_eq!(
        commands(&log),
        [command(
            0,
            PET,
            CompanionCommand::Stance,
            Some(Stance::Assist),
            None
        )]
    );
    assert_eq!(chat_count(&front, "Your companion is assisting.", 0xffff00ff), 1);
    assert!(!node(&front, BAR, "group_layout_0/btn_stance_assist").hidden);
    assert!(node(&front, BAR, "group_layout_0/btn_stance_protect").hidden);
    click(&mut front, &mut clock, BAR, "group_layout_0/btn_stance_assist");
    clock.run(&mut front);
    assert_eq!(
        commands(&log).last(),
        Some(&command(
            1,
            PET,
            CompanionCommand::Stance,
            Some(Stance::Protect),
            None
        ))
    );
    assert_eq!(
        chat_count(
            &front,
            "Your companion needs supplies to collect loot.",
            0xffff0000
        ),
        1
    );
    assert!(!node(&front, BAR, "group_layout_0/btn_stance_assist").hidden);
    deliver(&mut front, &mut clock, 91);
    assert_eq!(
        chat_count(&front, "Your companion is protecting you.", 0xffff00ff),
        0
    );
    assert!(!node(&front, BAR, "group_layout_0/btn_stance_protect").hidden);
    deliver(&mut front, &mut clock, 92);
    assert_eq!(chat_count(&front, "Your companion is guarding.", 0xff123456), 1);
    assert!(!node(&front, BAR, "group_layout_0/btn_stance_loot").hidden);
    tap(&mut front, &mut clock, KeyCode::F2);
    assert_eq!(commands(&log).len(), 2, "attack requires a selection");
    select(&mut front, &mut clock, CAST_TARGET, MouseButton::Left);
    tap(&mut front, &mut clock, KeyCode::F2);
    clock.run(&mut front);
    assert_eq!(
        commands(&log).last(),
        Some(&command(
            2,
            PET,
            CompanionCommand::Attack,
            None,
            Some(CAST_TARGET)
        ))
    );
    assert_eq!(chat_count(&front, "Order refused: here", 0xffff0000), 1);
    click(&mut front, &mut clock, BAR, "group_layout_0/btn_attack");
    assert_eq!(
        commands(&log).last(),
        Some(&command(
            3,
            PET,
            CompanionCommand::Attack,
            None,
            Some(CAST_TARGET)
        ))
    );

    clock.run(&mut front);
    let request = front.ui.messages.focused().unwrap().request();
    assert_eq!(request.role, "fam.command_refusal");
    assert_eq!(request.text, "Your companion is busy.");
    assert!(front.dispatch(cs_client::front::ScreenAction::BoxAnswer {
        role: "fam.command_refusal".into(),
        answer: cs_ui::BoxAnswer::Ok,
        text: None,
    }));
    clock.run(&mut front);

    let world = CastGeometry::default();
    for (index, key) in SLOT_KEYS.into_iter().enumerate() {
        tap(&mut front, &mut clock, key);
        front.step_world(&world, super::super::VIEWPORT);
        clock.run(&mut front);
        assert_eq!(
            skill_casts(&log).last(),
            Some(&cast_request(index as u16 + 1, index as u32 + 1))
        );
    }
    tap(&mut front, &mut clock, KeyCode::F11);
    front.step_world(&world, super::super::VIEWPORT);
    clock.run(&mut front);
    assert_eq!(skill_casts(&log).len(), 8);
    click_familiar_slot(&mut front, &mut clock, 7, &world);
    clock.run(&mut front);
    assert_eq!(skill_casts(&log).last(), Some(&cast_request(9, 8)));

    front.open_window("familiar", false, false).unwrap();
    click(&mut front, &mut clock, "familiar", "btn_items");
    let drag = |front: &mut FrontRuntime,
                clock: &mut FrameLoop,
                from_window: &str,
                from: &str,
                to: CursorPosition| {
        let start = centre(node(front, from_window, from).rect);
        mouse_event(front, clock, MouseButton::Left, ButtonState::Pressed, start);
        mouse_event(front, clock, MouseButton::Left, ButtonState::Released, to);
    };
    drag(
        &mut front,
        &mut clock,
        BAR,
        &slot(7),
        CursorPosition { x: 730.0, y: 460.0 },
    );
    assert!(!icon_at(&mut front, BAR, &slot(7), &icon(8)));
    let to = centre(node(&front, BAR, &slot(7)).rect);
    drag(&mut front, &mut clock, "familiar_items", "area_bag_0", to);
    assert_eq!(
        chat_count(&front, "This skill cannot be used by a familiar.", 0xffff0000),
        1
    );
    assert!(!icon_at(&mut front, BAR, &slot(7), &icon(8)));
    drag(&mut front, &mut clock, "familiar_items", "area_bag_1", to);
    assert!(icon_at(&mut front, BAR, &slot(7), &icon(8)));
    clock.run(&mut front);
    assert_eq!(front.current_setting("state.familiar_bar"), Some(&saved));
    tap(&mut front, &mut clock, KeyCode::KeyF);

    let mark = |front: &mut FrontRuntime, index| {
        let [_, top, right, _] = node(front, BAR, &slot(index)).rect.map(|v| v as f32);
        draw(front).quads.iter().any(|quad| {
            quad.texture == UiTexture::Solid
                && quad.rect == [right - 5.0, top, right, top + 5.0]
                && quad.colour == 0xffffffff
        })
    };
    for index in 0..3 {
        control_mouse(&mut front, &mut clock, MouseButton::Right, BAR, &slot(index));
        assert_eq!(mark(&mut front, index), index < 2);
        front.step_world(&world, super::super::VIEWPORT);
        clock.run(&mut front);
    }
    assert_eq!(skill_casts(&log).len(), 9, "marks alone do not start casting");
    let step = |front: &mut FrontRuntime, clock: &mut FrameLoop| {
        front.step_world(&world, super::super::VIEWPORT);
        clock.run(front);
    };
    deliver(&mut front, &mut clock, 93);
    let slot_on_cooldown = |front: &mut FrontRuntime| {
        let [l, t, r, b] = node(front, BAR, &slot(0)).rect.map(|edge| edge as f32);
        draw(front).quads.iter().any(|quad| {
            quad.texture == UiTexture::SolidTriangle && quad.rect[..2] == [(l + r) / 2.0, (t + b) / 2.0]
        })
    };
    assert!(slot_on_cooldown(&mut front), "cooldown overlay");
    let first_time = front.front_time().now;
    step(&mut front, &mut clock);
    assert_eq!(
        skill_casts(&log).last(),
        Some(&cast_request(10, 2)),
        "cooldown skips the first mark"
    );
    step(&mut front, &mut clock);
    assert_eq!(skill_casts(&log).len(), 10, "no cast at 0.05 s");
    assert!(front.front_time().now - first_time >= 0.1);
    step(&mut front, &mut clock);
    assert_eq!(skill_casts(&log).last(), Some(&cast_request(11, 2)));
    deliver(&mut front, &mut clock, 94);
    for _ in 0..5 {
        step(&mut front, &mut clock);
    }
    assert_eq!(
        skill_casts(&log).len(),
        11,
        "clearing the target stops automatic casts"
    );
    deliver(&mut front, &mut clock, 95);
    assert!(!slot_on_cooldown(&mut front));
    step(&mut front, &mut clock);
    assert_eq!(
        skill_casts(&log).last(),
        Some(&cast_request(12, 1)),
        "first usable marked slot wins"
    );
    deliver(&mut front, &mut clock, 96);
    for _ in 0..5 {
        step(&mut front, &mut clock);
    }
    assert!(!window(&front, BAR).visible());
    assert_eq!(skill_casts(&log).len(), 12);
    assert_eq!(front.current_setting("state.familiar_bar"), Some(&saved));
    deliver(&mut front, &mut clock, 97);
    for i in 0..8 {
        assert!(icon_at(&mut front, BAR, &slot(i), &icon(i + 1)));
    }
    for index in 0..3 {
        assert!(!mark(&mut front, index));
    }
    for _ in 0..5 {
        step(&mut front, &mut clock);
    }
    assert_eq!(skill_casts(&log).len(), 12, "automatic marks are not saved");
}
