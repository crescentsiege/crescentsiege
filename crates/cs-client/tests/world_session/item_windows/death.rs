use super::*;
use cs_client::session::messages::AttackKind;
use cs_profile::MemorySource;

const SCROLL: u32 = 100;
const SKILL: u32 = 200;
const WINDOW: &str = "resurrection";
const PLAIN: &str = "hud.death.respawn_prompt";
const REFUSED: &str = "hud.death.res_refused";

fn source(settings: &str, rule: Option<bool>) -> MemorySource {
    let mut source = cs_testdata::hud::source_with_strings(
        settings,
        false,
        r#"
"hud.death.killed_by" = "Defeated by {name} ({id})"
"hud.death.res_town" = "Return to the field"
"hud.death.res_item" = "Use {item}"
"hud.death.res_refused" = "Return to the field if the scroll fails"
"#,
    )
    .unwrap();
    source.insert(
        "profile/effects.toml",
        "[events.respawn]\nids=[70, 71]\nchoice='nation'",
    );
    source.insert(
        "ui/hud/resurrection.cslayout",
        layout::write(&layout_source(
            "[0,0,200,150]",
            &format!(
                "{}{}",
                node(
                    "root.children",
                    "List_item",
                    "[10,10,190,110]",
                    "kind='list'\nfont={role='default',size=12}"
                ),
                node("root.children", "btn_ok", "[75,115,125,140]", "kind='button'"),
            ),
        ))
        .unwrap(),
    );
    companion_table(
        &mut source,
        "inventory_areas",
        r#"
[[row]]
id = 0
key = "worn"
kind = "worn"

[[row]]
id = 1
key = "bag"
kind = "bag"
size = 4

[[row]]
id = 3
key = "extra_a"
kind = "extra"

[[row]]
id = 4
key = "extra_b"
kind = "extra"
"#,
    );
    if let Some(accepts) = rule {
        source.insert(cs_profile::MANIFEST_ID, "name='test-hud'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects']\nrules=['respawn_scroll']");
        source.insert("profile/rules/respawn.luau", format!(
            "return {{ respawn_scroll = function(player, skill) return {accepts} and player.zone == 14 and skill.id == {SKILL} end }}"
        ));
    }
    source
}

fn configure(content: &mut FrontContent) {
    let schemas = engine_tables().unwrap();
    for (name, row) in [
        (
            "skills",
            RowInput::new(())
                .with("id", SKILL)
                .with("name", "skill.fixture")
                .with("flags", vec!["usable_dead"]),
        ),
        (
            "items",
            RowInput::new(())
                .with("id", SCROLL)
                .with("name", "item.fixture")
                .with("category", "other")
                .with("use_dead", true)
                .with("use_skill", SKILL),
        ),
    ] {
        let mut builder = cs_formats::table::TableBuilder::new(schemas.get(name).unwrap());
        assert!(builder.push_row(row));
        let compiled = builder.finish(&cs_formats::table::NoResolver).unwrap();
        content.tables.insert(
            name.into(),
            cs_formats::table::Table::from_bytes(compiled.bytes()).unwrap(),
        );
    }
}

fn shown(front: &FrontRuntime, role: &str) -> bool {
    front
        .ui
        .messages
        .visible()
        .any(|message| message.request().role == role)
}

fn respond(front: &mut FrontRuntime, clock: &mut FrameLoop, role: &str) {
    front.queue_action(ScreenAction::BoxAnswer {
        role: role.into(),
        answer: cs_ui::BoxAnswer::Ok,
        text: None,
    });
    clock.run(front);
}

fn scroll_use() -> ClientMessage {
    ClientMessage::ItemUse {
        seq: 0,
        at: at(BAG, 0),
        serial: u64::from(SCROLL),
        target: Some(OWN),
        point: None,
        status: None,
    }
}

fn respawn() -> ServerMessage {
    ServerMessage::Respawn {
        zone: 14,
        position: [1.0, 0.0, 0.0],
        heading: 0.0,
        hp: 100,
        mp: 0,
    }
}

fn death() -> ServerMessage {
    ServerMessage::Death {
        id: OWN,
        killer: Some(OTHER),
    }
}

fn wait_for_choice(front: &mut FrontRuntime, clock: &mut FrameLoop, with_scroll: bool) {
    run_until(front, clock, |front| {
        if with_scroll {
            let id = front.ui.windows.named_window(WINDOW).unwrap();
            front.ui.windows.window(id).unwrap().visible()
        } else {
            shown(front, PLAIN)
        }
    });
}

#[test]
fn t_ent_08_q_1474_dead_entry_holds_the_corpse_pose_and_locks_controls() {
    use std::sync::Arc;

    use cs_formats::character::{ClipTable, Skeleton, Timeline, clips, descriptor};
    use cs_world::{
        animation::{Animation, SpeedLimits},
        entities::{Life, anim::Model},
    };

    let script = WorldScript::new(OWN)
        .with_dead_entry()
        .at(
            0,
            ServerMessage::Death {
                id: OWN,
                killer: None,
            },
        )
        .on_send(ClientMessage::RespawnRequest, [(0, respawn())]);
    let (mut front, mut clock, log) = movement_session_from(script, &source("", None), |_| {});
    wait_for_choice(&mut front, &mut clock, false);
    assert_eq!(front.world_player().unwrap().character.hp, 0);
    assert_eq!(
        front.world_entities().unwrap().own_entity().unwrap().life,
        Life::Corpse
    );
    assert!(front.world_controls().unwrap().mover.locks.dead);

    let files = cs_testdata::build_files().unwrap();
    let asset = |suffix: &str| {
        files
            .iter()
            .find(|(id, _)| id.ends_with(suffix))
            .unwrap()
            .1
            .as_slice()
    };
    let character = descriptor::parse(asset("/hero.cschr")).unwrap();
    let skeleton = Skeleton::from_slice(asset("/hero.skel.glb")).unwrap();
    let timeline = Timeline::from_slice(asset("/hero.timeline.glb")).unwrap();
    let mut clips = clips::parse(asset("/hero.csclips")).unwrap().clips().to_vec();
    clips[1].name = "die".into();
    let death_end = clips[1].end;
    let clips = Arc::new(ClipTable::new(clips).unwrap());
    let mut animation = Animation::new(
        &skeleton,
        &timeline,
        &clips,
        0,
        &character.layers,
        SpeedLimits::default(),
    )
    .unwrap();
    let now = front.front_time().now;
    let store = front.world_entities_mut().unwrap();
    store.attach_model(
        OWN,
        Model {
            asset: "synthetic character".into(),
            clips: clips.clone(),
            look: None,
            weapon: "none".into(),
            upper: false,
            placeholder: false,
            turns: true,
            scale: 1.0,
            remove_on_death: false,
        },
        None,
        false,
        now,
    );
    store.animate(OWN, &mut animation, now, 0.0).unwrap();
    assert_eq!(animation.main().clip, 1);
    assert_eq!(animation.main().frame, death_end);
    store.animate(OWN, &mut animation, now + 0.1, 0.1).unwrap();
    assert_eq!(animation.main().frame, death_end);

    let position = front.world_player().unwrap().position;
    let heading = front.world_player().unwrap().heading;
    super::super::key(&mut front, KeyCode::KeyW, true);
    super::super::key(&mut front, KeyCode::KeyA, true);
    for _ in 0..4 {
        super::super::step_player(&mut front, &mut clock);
    }
    assert_eq!(front.world_player().unwrap().position, position);
    assert_eq!(front.world_player().unwrap().heading, heading);
    assert!(log.messages().iter().all(|entry| !matches!(
        entry.message,
        ClientMessage::MoveInput {
            mode: MoveMode::Walk | MoveMode::Run | MoveMode::Back,
            ..
        }
    )));
    respond(&mut front, &mut clock, PLAIN);
    run_until(&mut front, &mut clock, |front| {
        !front.world_controls().unwrap().mover.locks.dead
    });
    assert_eq!(
        front.world_entities().unwrap().own_entity().unwrap().life,
        Life::Alive
    );
}

#[test]
fn t_hud_16_scroll_choice_checks_zone_and_rule_and_plain_box_ignores_keys() {
    for (setting, rule, offers_scroll) in [
        ("respawn.scroll_zones_excluded=[14]", None, false),
        ("respawn.scroll_rule='respawn_scroll'", Some(false), false),
        ("respawn.scroll_rule='respawn_scroll'", Some(true), true),
    ] {
        let script = WorldScript::new(OWN)
            .at(0, snapshot(0, 0, 100, vec![(at(BAG, 0), stack(SCROLL, 1))]))
            .at(30, death());
        let (mut front, mut clock, log) = movement_session_from(script, &source(setting, rule), configure);
        wait_for_choice(&mut front, &mut clock, offers_scroll);
        let window = front.ui.windows.named_window(WINDOW).unwrap();
        assert_eq!(front.ui.windows.window(window).unwrap().visible(), offers_scroll);
        if !offers_scroll {
            named_key(&mut front, &mut clock, KeyCode::Enter, NamedKey::Enter);
            named_key(&mut front, &mut clock, KeyCode::Escape, NamedKey::Escape);
            assert!(shown(&front, PLAIN));
            assert!(
                !log.messages()
                    .iter()
                    .any(|event| event.message == ClientMessage::RespawnRequest)
            );
            respond(&mut front, &mut clock, PLAIN);
            respond(&mut front, &mut clock, PLAIN);
            assert_eq!(
                log.messages()
                    .iter()
                    .filter(|event| event.message == ClientMessage::RespawnRequest)
                    .count(),
                1
            );
        }
    }
}

#[test]
fn t_hud_16_refused_scroll_ok_works_before_or_after_the_item_answer() {
    for (delay, resurrected) in [(20, false), (0, false), (0, true)] {
        let answer = if resurrected {
            respawn()
        } else {
            ServerMessage::ItemResult {
                seq: 0,
                code: ItemCode::Failed,
                detail: None,
            }
        };
        let script = WorldScript::new(OWN)
            .at(0, snapshot(0, 0, 100, vec![(at(BAG, 0), stack(SCROLL, 1))]))
            .at(30, death())
            .on_send(scroll_use(), [(delay, answer)])
            .on_send(ClientMessage::RespawnRequest, [(0, respawn())]);
        let (mut front, mut clock, log) = movement_session_from(script, &source("", None), configure);
        wait_for_choice(&mut front, &mut clock, true);
        let list = control(&front, WINDOW, "List_item");
        let id = front.ui.windows.named_window(WINDOW).unwrap();
        let node = front
            .ui
            .windows
            .window_mut(id)
            .unwrap()
            .tree
            .node_mut(list)
            .unwrap();
        let cs_ui::controls::ControlState::List(list) = &mut node.control else {
            panic!("fixture list")
        };
        assert_eq!(list.rows().len(), 2);
        list.set_selected(Some(1));
        front.ui.windows.move_to(id, [450, 280]);
        let button = point(&front, WINDOW, "btn_ok");
        mouse(
            &mut front,
            &mut clock,
            MouseButton::Left,
            ButtonState::Pressed,
            button,
        );
        mouse(
            &mut front,
            &mut clock,
            MouseButton::Left,
            ButtonState::Released,
            button,
        );
        assert!(
            log.messages().iter().any(|event| event.message == scroll_use()),
            "scroll button at {button:?} in {:?} sent {:?}",
            front.ui.windows.window(id).unwrap().rect(),
            log.messages()
        );
        if !resurrected {
            clock.run(&mut front);
            assert!(shown(&front, REFUSED));
            respond(&mut front, &mut clock, REFUSED);
            respond(&mut front, &mut clock, REFUSED);
        }
        run_until(&mut front, &mut clock, |front| {
            store(front).own_entity().unwrap().life == cs_world::entities::Life::Alive
        });
        assert!(!shown(&front, REFUSED));
        assert!(!shown(&front, PLAIN));
        assert!(!front.ui.windows.window(id).unwrap().visible());
        assert_eq!(
            log.messages()
                .iter()
                .filter(|event| event.message == ClientMessage::RespawnRequest)
                .count(),
            usize::from(!resurrected)
        );
    }
}

// T-HUD-22 (HUD-172): row 0 is `hud.death.res_town`, one `hud.death.res_item` row per usable item follows,
// sorted by item, and `btn_ok` on row 0 sends `RespawnRequest`.
#[test]
fn t_hud_22_resurrection_rows_sort_by_item_and_row_0_returns_to_the_field() {
    const SECOND: u32 = SCROLL - 1;
    let mut source = source("", None);
    source.insert(
        "strings/en/items.toml",
        "\"items.scroll_a\" = \"Scroll A\"\n\"items.scroll_b\" = \"Scroll B\"\n",
    );
    let script = WorldScript::new(OWN)
        .at(
            0,
            snapshot(
                0,
                0,
                100,
                vec![(at(BAG, 0), stack(SCROLL, 1)), (at(BAG, 1), stack(SECOND, 1))],
            ),
        )
        .at(30, death())
        .on_send(ClientMessage::RespawnRequest, [(0, respawn())]);
    let (mut front, mut clock, log) = movement_session_from(script, &source, |content| {
        configure(content);
        let schemas = engine_tables().unwrap();
        let mut builder = cs_formats::table::TableBuilder::new(schemas.get("items").unwrap());
        for (id, name) in [(SCROLL, "items.scroll_a"), (SECOND, "items.scroll_b")] {
            assert!(
                builder.push_row(
                    RowInput::new(())
                        .with("id", id)
                        .with("name", name)
                        .with("category", "other")
                        .with("use_dead", true)
                        .with("use_skill", SKILL)
                )
            );
        }
        let compiled = builder.finish(&cs_formats::table::NoResolver).unwrap();
        content.tables.insert(
            "items".into(),
            cs_formats::table::Table::from_bytes(compiled.bytes()).unwrap(),
        );
    });
    wait_for_choice(&mut front, &mut clock, true);
    let list = control(&front, WINDOW, "List_item");
    let id = front.ui.windows.named_window(WINDOW).unwrap();
    let node = front.ui.windows.window(id).unwrap().tree.node(list).unwrap();
    let cs_ui::controls::ControlState::List(rows) = &node.control else {
        panic!("fixture list")
    };
    assert_eq!(
        rows.rows()
            .iter()
            .map(|row| row.text.as_str())
            .collect::<Vec<_>>(),
        ["Return to the field", "Use Scroll B", "Use Scroll A"]
    );
    assert_eq!(rows.selected(), Some(0));
    front.ui.windows.move_to(id, [450, 280]);
    let button = point(&front, WINDOW, "btn_ok");
    for state in [ButtonState::Pressed, ButtonState::Released] {
        mouse(&mut front, &mut clock, MouseButton::Left, state, button);
    }
    let sent: Vec<_> = log
        .messages()
        .iter()
        .map(|entry| entry.message.clone())
        .filter(|message| {
            matches!(
                message,
                ClientMessage::RespawnRequest | ClientMessage::ItemUse { .. }
            )
        })
        .collect();
    assert_eq!(sent, [ClientMessage::RespawnRequest]);
    assert!(!shown(&front, REFUSED));
}

/// [`source`] whose resurrection window lists its choices in two ready rows (UIS-035A, Q-2408): groups `row_0` and
/// `row_1`, each a button `btn_N` under a text `text_N` (placed from the group's corner), and the selection image
/// `img_select`.
fn rows_source() -> MemorySource {
    let mut source = source(
        "windows.resurrection.rows.List_item={rows=[{label='row_0/text_0',button='row_0/btn_0',group='row_0'},\
         {label='row_1/text_1',button='row_1/btn_1',group='row_1'}],select='img_select'}",
        None,
    );
    let text = "kind='text'\nfont={role='default',size=12}";
    let mut children = String::new();
    for row in 0..2 {
        let [top, bottom] = [10 + 30 * row, 40 + 30 * row];
        children.push_str(&node(
            "root.children",
            &format!("row_{row}"),
            &format!("[10,{top},190,{bottom}]"),
            "kind='window'",
        ));
        children.push_str(&node(
            "root.children.children",
            &format!("btn_{row}"),
            "[0,0,180,30]",
            "kind='button'",
        ));
        children.push_str(&node(
            "root.children.children",
            &format!("text_{row}"),
            "[10,0,170,30]",
            text,
        ));
    }
    children.push_str(&node(
        "root.children",
        "img_select",
        "[10,10,190,40]",
        "kind='image'\ntexture='ui/select.ktx2'",
    ));
    children.push_str(&node(
        "root.children",
        "btn_ok",
        "[75,115,125,140]",
        "kind='button'",
    ));
    source.insert(
        "ui/hud/resurrection.cslayout",
        layout::write(&layout_source("[0,0,200,150]", &children)).unwrap(),
    );
    source
}

/// The centre of the resurrection control at `path`.
fn row_point(front: &FrontRuntime, path: &str) -> CursorPosition {
    let tree = window_tree(front, WINDOW);
    let [l, t, r, b] = tree.node(tree.find(path.split('/')).unwrap()).unwrap().rect;
    CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    }
}

fn row_text(front: &FrontRuntime, path: &str) -> String {
    let tree = window_tree(front, WINDOW);
    tree.node(tree.find(path.split('/')).unwrap())
        .unwrap()
        .text
        .clone()
        .unwrap_or_default()
}

// UIS-035A (Q-2408), HUD-172: with `hud.windows.resurrection.rows` the choices fill the ready rows; a press on a
// row's button selects it for `btn_ok`, and a double-click on one chooses it.
#[test]
fn uis_035a_q2408_resurrection_rows_select_by_button_and_choose_by_double_click() {
    for double in [false, true] {
        let script = WorldScript::new(OWN)
            .at(0, snapshot(0, 0, 100, vec![(at(BAG, 0), stack(SCROLL, 1))]))
            .at(30, death())
            .on_send(scroll_use(), [(0, respawn())])
            .on_send(ClientMessage::RespawnRequest, [(0, respawn())]);
        let (mut front, mut clock, log) = movement_session_from(script, &rows_source(), configure);
        wait_for_choice(&mut front, &mut clock, true);
        assert_eq!(row_text(&front, "row_0/text_0"), "Return to the field");
        assert!(
            row_text(&front, "row_1/text_1").starts_with("Use "),
            "{}",
            row_text(&front, "row_1/text_1")
        );
        let id = front.ui.windows.named_window(WINDOW).unwrap();
        front.ui.windows.move_to(id, [450, 280]);
        clock.run(&mut front);
        let select = |front: &FrontRuntime| {
            let tree = window_tree(front, WINDOW);
            tree.node(tree.find(["img_select"]).unwrap()).unwrap().rect[1]
                - front.ui.windows.window(id).unwrap().rect()[1]
        };
        assert_eq!(select(&front), 10, "row 0 starts selected");
        let row = row_point(&front, "row_1/btn_1");
        for _ in 0..if double { 2 } else { 1 } {
            for state in [ButtonState::Pressed, ButtonState::Released] {
                mouse(&mut front, &mut clock, MouseButton::Left, state, row);
            }
        }
        if !double {
            assert_eq!(select(&front), 40, "the press selects row 1");
            assert!(!log.messages().iter().any(|event| event.message == scroll_use()));
            let button = point(&front, WINDOW, "btn_ok");
            for state in [ButtonState::Pressed, ButtonState::Released] {
                mouse(&mut front, &mut clock, MouseButton::Left, state, button);
            }
        }
        let sent: Vec<_> = log
            .messages()
            .iter()
            .map(|entry| entry.message.clone())
            .filter(|message| {
                matches!(
                    message,
                    ClientMessage::RespawnRequest | ClientMessage::ItemUse { .. }
                )
            })
            .collect();
        assert_eq!(sent, [scroll_use()], "double = {double}");
    }
}

// UIS-035A (Q-2408), HUD-172: with three choices in two rows, the wheel over the rows scrolls them by one while the
// resurrection window has the focus.
#[test]
fn uis_035a_q2408_resurrection_rows_follow_the_wheel_while_the_window_has_the_focus() {
    const SECOND: u32 = SCROLL - 1;
    let mut source = rows_source();
    source.insert(
        "strings/en/items.toml",
        "\"items.scroll_a\" = \"Scroll A\"\n\"items.scroll_b\" = \"Scroll B\"\n",
    );
    let script = WorldScript::new(OWN)
        .at(
            0,
            snapshot(
                0,
                0,
                100,
                vec![(at(BAG, 0), stack(SCROLL, 1)), (at(BAG, 1), stack(SECOND, 1))],
            ),
        )
        .at(30, death());
    let (mut front, mut clock, _log) = movement_session_from(script, &source, |content| {
        configure(content);
        let schemas = engine_tables().unwrap();
        let mut builder = cs_formats::table::TableBuilder::new(schemas.get("items").unwrap());
        for (id, name) in [(SCROLL, "items.scroll_a"), (SECOND, "items.scroll_b")] {
            assert!(
                builder.push_row(
                    RowInput::new(())
                        .with("id", id)
                        .with("name", name)
                        .with("category", "other")
                        .with("use_dead", true)
                        .with("use_skill", SKILL)
                )
            );
        }
        let compiled = builder.finish(&cs_formats::table::NoResolver).unwrap();
        content.tables.insert(
            "items".into(),
            cs_formats::table::Table::from_bytes(compiled.bytes()).unwrap(),
        );
    });
    wait_for_choice(&mut front, &mut clock, true);
    let id = front.ui.windows.named_window(WINDOW).unwrap();
    front.ui.windows.move_to(id, [450, 280]);
    front.ui.windows.focus(id);
    clock.run(&mut front);
    assert_eq!(front.ui.windows.focused(), Some(id));
    let rows = |front: &FrontRuntime| [row_text(front, "row_0/text_0"), row_text(front, "row_1/text_1")];
    assert_eq!(rows(&front), ["Return to the field", "Use Scroll B"]);
    front.queue_input(InputEvent::CursorMoved(row_point(&front, "row_1/text_1")));
    front.queue_input(InputEvent::Wheel(cs_platform::input::WheelSteps {
        x: 0.0,
        y: -1.0,
        source: cs_platform::input::WheelSource::Lines,
    }));
    clock.run(&mut front);
    assert_eq!(front.ui.windows.focused(), Some(id));
    assert_eq!(rows(&front), ["Use Scroll B", "Use Scroll A"]);
}

#[test]
fn t_hud_16_killer_line_uses_the_last_killing_strike_and_the_interval() {
    let hit = |kind| ServerMessage::AttackResult {
        attacker: OTHER,
        target: OWN,
        result: AttackOutcome::Hit,
        damage: 100,
        target_hp_pct: 0,
        kind,
    };
    let script = WorldScript::new(OWN)
        .at(0, target_spawn(OTHER, EntityKind::Monster, 0.0, 2.0, 2, 0))
        .at(30, hit(Some(AttackKind::Special)))
        .at(30, death())
        .at(35, respawn())
        .at(40, hit(None))
        .at(40, death())
        .at(45, respawn())
        .at(50, hit(None))
        .at(50, death())
        .at(55, respawn())
        .at(
            55,
            ServerMessage::EntityName {
                id: OTHER,
                name: "Second attacker".into(),
            },
        )
        .at(
            200,
            ServerMessage::EntityName {
                id: OTHER,
                name: "Final attacker".into(),
            },
        )
        .at(200, hit(None))
        .at(200, death());
    let (mut front, mut clock, _) = movement_session_from(
        script,
        &source("death.killed_by_strikes_only=true", None),
        configure,
    );
    let lines = |front: &FrontRuntime| {
        front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .filter(|line| line.text.starts_with("Defeated by"))
            .count()
    };
    wait_for_choice(&mut front, &mut clock, false);
    assert_eq!(lines(&front), 0);
    run_until(&mut front, &mut clock, |front| {
        store(front).get(OTHER).unwrap().name == "Second attacker"
    });
    assert_eq!(lines(&front), 1);
    run_until(&mut front, &mut clock, |front| {
        store(front).get(OTHER).unwrap().name == "Final attacker"
    });
    assert_eq!(lines(&front), 2);
}
