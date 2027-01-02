use cs_client::{
    front::FrontRuntime,
    hud::Event,
    session::messages::{
        AttackKind, AttackOutcome, ChatChannel, ClientMessage, DespawnReason, EntityId, LevelExperience,
        MoveMode, ServerMessage,
        state_bits::{DEAD, PROTECTED},
    },
    world::pick::Selection,
};
use cs_formats::table::{
    NoResolver,
    source::{SourceFormat, SourceOptions, compile_format},
};
use cs_platform::input::{
    ButtonState::{Pressed, Released},
    CursorPosition, InputEvent, KeyCode,
    KeyCode::{KeyR, KeyT, KeyW, KeyZ},
    LogicalKey, MouseButton, NamedKey, TextEvent,
};
use cs_profile::{
    MANIFEST_ID, MemorySource,
    engine::{
        controls::CONTROLS_FILE,
        engine_tables,
        npcs::{LEVELS, NPC_TEMPLATES},
    },
};
use cs_render::{hud::world_text::View, shading::Camera};
use cs_storage::GmLevel;
use cs_ui::{
    controls::ControlState,
    message_box::{BoxStyle, MessageBox},
    tree::{ButtonVisual, UiNode},
    windows::UiWindow,
};
use cs_world::{
    entities::{Kind, Life, strike::AttackKind as PresentedAttack},
    movement::{Mode, Vec3},
};
use tokio::time::timeout;

use super::{
    fixture::{
        FIRST_ZONE, M6_FIGHT_COMBAT, M6_NPC_TEMPLATES, RESPAWN_START, WAIT, add_exit_fight, seed_with_gm,
        server_with_files,
    },
    harness::{LiveSession, Presentation, VIEWPORT, client_source, step_until},
};

#[path = "external.rs"]
mod external;

fn window<'a>(front: &'a FrontRuntime, name: &str) -> &'a UiWindow {
    let windows = &front.ui.windows;
    windows.window(windows.named_window(name).unwrap()).unwrap()
}

fn control<'a>(front: &'a FrontRuntime, window_name: &str, path: &[&str]) -> &'a UiNode {
    let tree = &window(front, window_name).tree;
    tree.node(tree.find(path.iter().copied()).unwrap()).unwrap()
}

fn hud_text<'a>(front: &'a FrontRuntime, window_name: &str, path: &[&str]) -> &'a str {
    control(front, window_name, path)
        .text
        .as_deref()
        .unwrap_or_default()
}

fn progress(front: &FrontRuntime, window_name: &str, path: &[&str]) -> f64 {
    let ControlState::Progress(progress) = &control(front, window_name, path).control else {
        panic!("{window_name}/{path:?} must be a progress bar");
    };
    progress.value()
}

fn target_hp(front: &FrontRuntime) -> f64 {
    progress(front, "target_bar", &["pro_target"])
}

fn vitals(front: &FrontRuntime) -> [&str; 2] {
    [
        hud_text(front, "hp_bar", &["health_value"]),
        hud_text(front, "hp_bar", &["Text_MSP"]),
    ]
}

fn has_line(front: &FrontRuntime, text: &str, colour: u32) -> bool {
    front
        .hud()
        .unwrap()
        .lines()
        .iter()
        .any(|line| line.text == text && line.colour == colour)
}

fn key(session: &mut LiveSession<'_>, code: KeyCode, logical: LogicalKey) {
    for state in [Pressed, Released] {
        session.key(code, logical.clone(), state);
        session.step();
    }
}

fn death_box(front: &FrontRuntime) -> Option<&MessageBox> {
    front
        .ui
        .messages
        .focused()
        .filter(|message| message.request().role == "hud.death.respawn_prompt")
}

fn accept_death_box(walker: &mut LiveSession<'_>) {
    let tree = &death_box(&walker.front).unwrap().tree;
    let path = cs_profile::engine::front::screen_path(&walker.front.content.profile, "message_box", "ok")
        .expect("the message box needs an OK binding");
    let [left, top, right, bottom] = tree
        .node(
            tree.find(path.split('/'))
                .expect("the message box needs an OK button"),
        )
        .unwrap()
        .rect;
    let position = CursorPosition {
        x: f64::from(left + right) / 2.0,
        y: f64::from(top + bottom) / 2.0,
    };
    for state in [Pressed, Released] {
        walker.front.queue_input(InputEvent::MouseButton {
            button: MouseButton::Left,
            state,
            position,
            synthetic: false,
        });
        walker.step();
    }
}

fn hit(attacker: EntityId, target: EntityId, damage: u32, hp: u8, kind: AttackKind) -> ServerMessage {
    ServerMessage::AttackResult {
        attacker,
        target,
        damage,
        target_hp_pct: hp,
        kind: Some(kind),
        result: AttackOutcome::Hit,
    }
}

fn fight_client_source() -> MemorySource {
    let tables = engine_tables().unwrap();
    let table = compile_format(
        tables.get(NPC_TEMPLATES).unwrap(),
        "tables/npc_templates.toml",
        M6_NPC_TEMPLATES.as_bytes(),
        SourceFormat::Toml,
        &NoResolver,
        &SourceOptions::default(),
    )
    .unwrap();
    // The server package's level part and rows (fixture::add_exit_fight), as a release gives both programs: HUD-181
    // reads `level.experience_mode` and the `levels` rows.
    let levels = compile_format(
        tables.get(LEVELS).unwrap(),
        "tables/levels.toml",
        b"[[row]]\nlevel = 1\nexperience = 100\n[[row]]\nlevel = 2\nexperience = 200\n",
        SourceFormat::Toml,
        &NoResolver,
        &SourceOptions::default(),
    )
    .unwrap();
    client_source(
        &format!(
            "target.hp_poll = 0.5
target.rate = 500
floating.mode = 'text'
balloon.range = 12.0
{}",
            cs_testdata::hud::HUD
        ),
        r#"
"hud.target.damaged" = "{name}: -{amount} HP"
"hud.death.killed_by" = "Killed by {name} ({id})"
"#,
    )
    .with(
        MANIFEST_ID,
        "name = 'test-hud'
version = '1.0.0'
profile_api = '3.0'
[parts]
values = ['hud', 'effects', 'entities', 'combat', 'level']",
    )
    .with("tables/npc_templates.cstbl", table.bytes)
    .with("tables/levels.cstbl", levels.bytes)
    .with("profile/level.toml", "experience_mode = 'per_level'\n")
    .with("profile/combat.toml", M6_FIGHT_COMBAT)
    .with(
        CONTROLS_FILE,
        "[targeting]
radius_share = 1.0",
    )
    .with(
        "profile/effects.toml",
        r#"
damage_numbers = true
[events.level_up]
ids = [70, 71]
choice = "nation"
[events.respawn]
ids = [72, 71]
choice = "nation"
"#,
    )
    .with(
        "profile/entities/entities.toml",
        r#"
actions = [
    { id = 41, kinds = ["monster"], action = "npc_special", strike = true },
    { id = 42, kinds = ["monster"], action = "npc_cast", strike = true },
]
"#,
    )
}

// T-HUD-20 / HUD-195 and the fight portion of T-ENT-16 / ENT-150.
#[tokio::test]
async fn t_hud_20_t_ent_16_live_fight_death_and_respawn() {
    let (_dir, server) = timeout(WAIT, server_with_files(add_exit_fight)).await.unwrap();
    seed_with_gm(
        &server,
        "Walker",
        "WalkerHero",
        [18.5, 0.0, 11.8],
        [100, 50],
        GmLevel::Player,
    )
    .await;
    seed_with_gm(
        &server,
        "Watcher",
        "WatcherHero",
        [21.5, 0.0, 12.0],
        [100, 50],
        GmLevel::GameMaster,
    )
    .await;
    let source = fight_client_source();
    let presentation = Presentation::new();
    let mut walker = LiveSession::enter(&server, &source, &presentation, "Walker").await;
    let mut watcher = LiveSession::enter(&server, &source, &presentation, "Watcher").await;
    let walker_id = walker.own();
    let guard = walker
        .front
        .world_entities()
        .unwrap()
        .remote()
        .find(|entity| entity.kind == Kind::Monster && entity.template == 1)
        .expect("the regular monster arrives before ZoneEntered")
        .id;
    assert!(window(&walker.front, "hp_bar").visible());
    assert!(window(&walker.front, "task_bar").visible());
    assert!(!window(&walker.front, "target_bar").visible());
    assert_eq!(hud_text(&walker.front, "hp_bar", &["text_id"]), "WalkerHero");
    assert_eq!(hud_text(&walker.front, "hp_bar", &["text_level"]), "1");
    assert_eq!(vitals(&walker.front), ["100/100", "50/50"]);
    assert_eq!(
        hud_text(&walker.front, "hp_bar", &["nearby", "text_position"]),
        "18, 11"
    );

    walk_and_target(&mut walker, &mut watcher, guard).await;

    fight_guard(&mut walker, &mut watcher, guard).await;
    die_and_respawn(&mut walker, &mut watcher).await;
    say_after_respawn(&mut walker, &mut watcher).await;

    step_until(
        &mut [&mut walker, &mut watcher],
        "respawn protection expires",
        |clients| {
            clients
                .iter()
                .all(|viewer| viewer.entity(walker_id).state & (DEAD | PROTECTED) == 0)
        },
    )
    .await;
    assert_eq!(progress(&walker.front, "hp_bar", &["progress_hp"]), 47.0);
    assert_eq!(progress(&walker.front, "hp_bar", &["Progress_MSP"]), 46.0);
    assert_eq!(
        progress(&walker.front, "task_bar", &["base_task01", "xp_fill"]),
        2000.0
    );
    drop(walker);
    drop(watcher);
    timeout(WAIT, server.shutdown()).await.unwrap().unwrap();
}

async fn walk_and_target<'a>(walker: &mut LiveSession<'a>, watcher: &mut LiveSession<'a>, guard: EntityId) {
    let walker_id = walker.own();
    walker.letter(KeyT, Pressed);
    walker.letter(KeyW, Pressed);
    step_until(
        &mut [walker, watcher],
        "walk into strike range",
        |[_, watcher]| {
            watcher.received.iter().any(|message| {
                matches!(message,
            ServerMessage::EntityMove { id, mode: MoveMode::Walk, position, .. }
                if *id == walker_id && position[2] >= 12.0)
            })
        },
    )
    .await;
    walker.letter(KeyW, Released);
    walker.letter(KeyT, Released);
    // The watcher draws the walker's last bit after its stop at the walking pace (ENT-031, Q-2683); it stands before
    // the fight, so its swing there is the standing one.
    step_until(&mut [walker, watcher], "stop before targeting", |[_, watcher]| {
        watcher.received.iter().any(|message| {
            matches!(message,
            ServerMessage::EntityMove { id, mode: MoveMode::Stop, .. } if *id == walker_id)
        }) && watcher.entity(walker_id).motion.displayed.movement == Mode::Stopped
    })
    .await;
    assert_eq!(
        hud_text(&walker.front, "hp_bar", &["nearby", "text_position"]),
        "18, 12"
    );
    assert_eq!(vitals(&walker.front), ["100/100", "50/50"]);
    assert!(!window(&walker.front, "target_bar").visible());

    key(walker, KeyZ, LogicalKey::Unidentified);
    step_until(
        &mut [walker, watcher],
        "target HP reply fills the bar",
        |[walker, _]| {
            walker.received.contains(&ServerMessage::TargetHp {
                id: guard,
                hp: 300,
                hp_max: 300,
                change: 0,
            }) && target_hp(&walker.front) == 100.0
        },
    )
    .await;
    assert_eq!(walker.front.world_target(), Some(Selection::Entity(guard)));
    assert!(window(&walker.front, "target_bar").visible());
    assert_eq!(
        hud_text(&walker.front, "target_bar", &["text_target"]),
        // MSG-009A: the server sends no name for a template NPC; the client shows the template's string ID,
        // which this fixture's catalog doesn't define, so it appears with the missing-string marker.
        "[npc.field_guard]"
    );
    assert_eq!(hud_text(&walker.front, "target_bar", &["text_level"]), "1");
}

async fn fight_guard<'a>(walker: &mut LiveSession<'a>, watcher: &mut LiveSession<'a>, guard: EntityId) {
    let walker_id = walker.own();
    key(walker, KeyR, LogicalKey::Unidentified);
    let strike = hit(walker_id, guard, 150, 50, AttackKind::Strike);
    step_until(
        &mut [walker, watcher],
        "player strike starts the swing",
        |[walker, watcher]| {
            walker.received.contains(&strike)
                && watcher.received.contains(&strike)
                && walker.clip(walker_id) == Some("attack")
                && watcher.clip(walker_id) == Some("attack")
        },
    )
    .await;
    assert!(walker.front.world_auto_attack());
    assert!(
        walker
            .sent
            .borrow()
            .contains(&ClientMessage::AttackStart { target: guard })
    );
    assert_eq!(walker.entity(guard).hp_pct, 50);
    assert!(
        walker
            .front
            .hud()
            .unwrap()
            .lines()
            .iter()
            .any(|line| line.text == "[npc.field_guard]: -150 HP")
    );

    let special = hit(guard, walker_id, 1, 99, AttackKind::Special);
    let special_action = ServerMessage::EntityAction {
        id: guard,
        action: 41,
        target: Some(walker_id),
    };
    step_until(
        &mut [walker, watcher],
        "NPC retaliates with the mapped special",
        |[walker, watcher]| {
            [walker, watcher].into_iter().all(|viewer| {
                viewer.received.contains(&special_action)
                    && viewer.received.contains(&special)
                    && viewer.clip(guard) == Some("npc_special")
            })
        },
    )
    .await;
    assert_eq!(vitals(&walker.front), ["99/100", "48/50"]);
    let view = View::new(
        Camera::perspective(
            Vec3::new(18.5, 2.0, 7.0),
            Vec3::new(18.5, 1.0, 12.0),
            Vec3::Y,
            1.0,
            4.0 / 3.0,
            0.1,
            100.0,
        )
        .unwrap(),
        VIEWPORT,
    );
    let labels = walker.front.world_labels(view, |_| None);
    for (subject, amount) in [(guard, "150"), (walker_id, "1")] {
        assert!(
            labels
                .iter()
                .any(|label| label.entity == subject && label.lines.iter().any(|line| line.text == amount)),
            "{labels:?}"
        );
    }

    step_until(
        &mut [walker, watcher],
        "HP and MP bars settle and damaged target answers the poll",
        |[walker, _]| {
            walker.received.contains(&ServerMessage::TargetHp {
                id: guard,
                hp: 150,
                hp_max: 300,
                change: -150,
            }) && target_hp(&walker.front) == 50.0
                && progress(&walker.front, "hp_bar", &["progress_hp"]) == 99.0
                && progress(&walker.front, "hp_bar", &["Progress_MSP"]) == 96.0
        },
    )
    .await;
    assert!(
        walker
            .sent
            .borrow()
            .iter()
            .filter(|message| **message == ClientMessage::TargetHpRequest { target: guard })
            .count()
            >= 2
    );
    step_until(
        &mut [walker, watcher],
        "both mapped hit frames resolve",
        |clients| {
            clients.iter().all(|viewer| {
                [
                    (walker_id, guard, PresentedAttack::Strike),
                    (guard, walker_id, PresentedAttack::Special),
                ]
                .into_iter()
                .all(|(attacker, target, kind)| {
                    viewer.impacts.iter().any(|impact| {
                        let attack = impact.attack;
                        attack.attacker == attacker && attack.target == target && attack.kind == kind
                    })
                })
            })
        },
    )
    .await;

    // Auto-attack delivers the killing blow. The HUD clears selection and applies the XP award.
    let guard_death = ServerMessage::Death {
        id: guard,
        killer: Some(walker_id),
    };
    step_until(
        &mut [walker, watcher],
        "lethal second strike plays the guard's death",
        |[walker, watcher]| {
            [walker, watcher].into_iter().all(|viewer| {
                viewer.received.contains(&guard_death)
                    && viewer.entity(guard).life == Life::Dying
                    && viewer.clip(guard) == Some("die")
            })
        },
    )
    .await;
    assert!(
        walker
            .received
            .contains(&hit(walker_id, guard, 150, 0, AttackKind::Strike))
    );
    assert!(!walker.front.world_auto_attack());
    assert!(walker.front.world_target().is_none());
    assert!(!window(&walker.front, "target_bar").visible());
    assert!(death_box(&walker.front).is_none());

    step_until(
        &mut [walker, watcher],
        "NPC corpse holds the last frame",
        |[walker, watcher]| {
            [walker, watcher]
                .into_iter()
                .all(|viewer| viewer.entity(guard).life == Life::Corpse && viewer.holds_death_pose(guard))
        },
    )
    .await;
    assert!(walker.received.contains(&ServerMessage::LevelChange {
        id: walker_id,
        level: 2,
        own: Some(LevelExperience {
            experience: 50,
            experience_next: 200
        }),
    }));
    assert_eq!(hud_text(&walker.front, "hp_bar", &["text_level"]), "2");
    assert_eq!(
        progress(&walker.front, "task_bar", &["base_task01", "xp_fill"]),
        2500.0
    );
    assert!(has_line(&walker.front, "+150 XP", 0xffffff00));
    assert_eq!(
        control(
            &walker.front,
            "task_bar",
            &["base_task01", "base_right", "btn_00"]
        )
        .button_visual,
        ButtonVisual::Blinking
    );
    assert!(walker.front.take_hud_events().iter().any(|event| matches!(
        event, Event::Effect(effect) if effect.effect_id == 70 && effect.destination.entity() == Some(walker_id)
    )));

    step_until(
        &mut [walker, watcher],
        "NPC corpse despawns and leaves presentation",
        |clients| {
            clients.iter().all(|viewer| {
                viewer.front.world_entities().unwrap().get(guard).is_none() && viewer.clip(guard).is_none()
            })
        },
    )
    .await;
    assert!(walker.received.contains(&ServerMessage::EntityDespawn {
        id: guard,
        reason: DespawnReason::Died
    }));
}

async fn die_and_respawn<'a>(walker: &mut LiveSession<'a>, watcher: &mut LiveSession<'a>) {
    let walker_id = walker.own();
    watcher
        .front
        .send_world(ClientMessage::GmCommand {
            line: "heal WalkerHero".into(),
        })
        .unwrap();
    step_until(
        &mut [walker, watcher],
        "GM heal restores vitals before the caster arrives",
        |[walker, watcher]| {
            watcher
                .received
                .iter()
                .any(|message| matches!(message, ServerMessage::GmResult { ok: true, .. }))
                && vitals(&walker.front) == ["100/100", "50/50"]
        },
    )
    .await;
    // A stationary high-level caster spawns in range and kills the healed player.
    let before_spawn = watcher.received.len();
    watcher
        .front
        .send_world(ClientMessage::GmCommand {
            line: "spawn 2".into(),
        })
        .unwrap();
    let strong = |front: &FrontRuntime| {
        front
            .world_entities()
            .unwrap()
            .remote()
            .find(|entity| entity.kind == Kind::Monster && entity.template == 2)
            .map(|entity| entity.id)
    };
    step_until(
        &mut [walker, watcher],
        "GM spawns the strong stationary caster",
        |[walker, watcher]| {
            watcher
                .received
                .iter()
                .skip(before_spawn)
                .any(|message| matches!(message, ServerMessage::GmResult { ok: true, .. }))
                && strong(&walker.front).is_some()
                && strong(&watcher.front).is_some()
        },
    )
    .await;
    let caster = strong(&walker.front).unwrap();
    let cast = ServerMessage::EntityAction {
        id: caster,
        action: 42,
        target: Some(walker_id),
    };
    let lethal = hit(caster, walker_id, 100, 0, AttackKind::Ranged);
    step_until(
        &mut [walker, watcher],
        "ranged cast starts before its damage",
        |[walker, watcher]| {
            [walker, watcher]
                .into_iter()
                .all(|viewer| viewer.received.contains(&cast) && viewer.clip(caster) == Some("npc_cast"))
        },
    )
    .await;
    assert!(!walker.received.contains(&lethal));

    let player_death = ServerMessage::Death {
        id: walker_id,
        killer: Some(caster),
    };
    step_until(
        &mut [walker, watcher],
        "ranged result, death and its experience loss arrive before the cast's hit frame",
        |[walker, watcher]| {
            // The experience loss is its own message after the death; under load it can arrive a read later.
            has_line(&walker.front, "-10 XP", 0xffffff00)
                && [walker, watcher].into_iter().all(|viewer| {
                    viewer.received.contains(&player_death) && viewer.clip(caster) == Some("npc_cast")
                })
        },
    )
    .await;
    assert!(walker.received.contains(&lethal));
    // `Death` arrived while the lethal strike still waits for the cast's hit frame: doomed until it resolves
    // (ENT-003, ENT-070).
    assert_eq!(walker.entity(walker_id).life, Life::Doomed);
    assert!(!walker.entity(walker_id).death_playing());
    assert_eq!(vitals(&walker.front), ["0/100", "50/50"]);
    assert!(has_line(
        &walker.front,
        "Killed by [npc.field_caster] (2)",
        0xffff8080
    ));
    assert!(has_line(&walker.front, "-10 XP", 0xffffff00));

    step_until(
        &mut [walker, watcher],
        "player dies after the cast resolves",
        |clients| {
            clients.iter().all(|viewer| {
                viewer.entity(walker_id).life == Life::Dying && viewer.clip(walker_id) == Some("die")
            })
        },
    )
    .await;
    step_until(
        &mut [walker, watcher],
        "both clients hold the player's corpse and the HP bar settles at zero",
        |[walker, watcher]| {
            [walker, watcher].into_iter().all(|viewer| {
                viewer.entity(walker_id).life == Life::Corpse && viewer.holds_death_pose(walker_id)
            }) && progress(&walker.front, "hp_bar", &["progress_hp"]) == 0.0
        },
    )
    .await;
    let corpse_generation = watcher.entity(walker_id).generation;
    assert_eq!(walker.entity(walker_id).state & (DEAD | PROTECTED), DEAD);
    // With no usable resurrection item the plain OK box is the only choice.
    let prompt = death_box(&walker.front).unwrap().request();
    assert_eq!(prompt.text, "Return to the field?");
    assert_eq!(prompt.style, BoxStyle::Ok);
    assert!(prompt.ignore_keys);
    assert!(!window(&walker.front, "resurrection").visible());
    for (code, logical) in [
        (KeyCode::Enter, NamedKey::Enter),
        (KeyCode::Escape, NamedKey::Escape),
    ] {
        key(walker, code, LogicalKey::Named(logical));
        assert!(death_box(&walker.front).is_some());
        assert!(!walker.sent.borrow().contains(&ClientMessage::RespawnRequest));
    }

    accept_death_box(walker);
    step_until(
        &mut [walker, watcher],
        "respawn restores both presentations with protection",
        |[walker, watcher]| {
            [walker, watcher].into_iter().all(|viewer| {
                let player = viewer.entity(walker_id);
                player.life == Life::Alive
                    && player.state & (DEAD | PROTECTED) == PROTECTED
                    && player.motion.displayed.position == Vec3::from_array(RESPAWN_START)
                    && viewer.clip(walker_id) == Some("idle")
            })
        },
    )
    .await;
    assert_ne!(watcher.entity(walker_id).generation, corpse_generation);
    assert!(walker.received.contains(&ServerMessage::Respawn {
        zone: FIRST_ZONE,
        position: RESPAWN_START,
        heading: 0.75,
        hp: 47,
        mp: 23
    }));
    assert_eq!(
        walker
            .sent
            .borrow()
            .iter()
            .filter(|message| **message == ClientMessage::RespawnRequest)
            .count(),
        1
    );
    assert!(death_box(&walker.front).is_none());
    assert!(!window(&walker.front, "resurrection").visible());
    assert!(!window(&walker.front, "target_bar").visible());
    assert!(walker.front.world_target().is_none());
    assert_eq!(vitals(&walker.front), ["47/100", "23/50"]);
    assert_eq!(
        hud_text(&walker.front, "hp_bar", &["nearby", "text_position"]),
        "12, 12"
    );
    assert!(walker.front.take_hud_events().iter().any(|event| matches!(
        event, Event::Effect(effect) if effect.effect_id == 72 && effect.destination.entity() == Some(walker_id)
    )));
}

async fn say_after_respawn<'a>(walker: &mut LiveSession<'a>, watcher: &mut LiveSession<'a>) {
    let walker_id = walker.own();
    // Say. Drive the chat entry and check both the receiving list and world-space balloon.
    let text = "Back on my feet.";
    say(walker, text);
    let line = "WalkerHero: Back on my feet.";
    step_until(
        &mut [walker, watcher],
        "say line in the peer chat window",
        |[_, watcher]| {
            watcher
                .front
                .hud()
                .unwrap()
                .chat_lines(false)
                .any(|entry| entry.text == line)
        },
    )
    .await;
    assert!(
        watcher
            .received
            .iter()
            .any(|message| matches!(message, ServerMessage::ChatReceive {
        channel: ChatChannel::Say, from_id: Some(id), text: received, ..
    } if *id == walker_id && received == text))
    );
    assert!(window(&watcher.front, "chat").visible());
    let ControlState::List(chat) = &control(&watcher.front, "chat", &["text0"]).control else {
        panic!("the chat output control must be a list");
    };
    assert!(
        chat.rows().iter().any(|row| row.text == line),
        "{:?}",
        chat.rows()
    );
    let camera = Camera::perspective(
        Vec3::new(12.0, 2.0, 7.0),
        Vec3::new(12.0, 1.0, 12.0),
        Vec3::Y,
        1.0,
        4.0 / 3.0,
        0.1,
        100.0,
    )
    .unwrap();
    let labels = watcher.front.world_labels(View::new(camera, VIEWPORT), |_| None);
    assert!(labels.iter().any(|label| {
        label.entity == walker_id
            && label
                .lines
                .iter()
                .any(|balloon| balloon.wrap.is_some() && balloon.text == line)
    }));
}

fn say(walker: &mut LiveSession<'_>, text: &str) {
    key(walker, KeyCode::Enter, LogicalKey::Named(NamedKey::Enter));
    walker
        .front
        .queue_input(InputEvent::Text(TextEvent::Chars(text.into())));
    walker.step();
    key(walker, KeyCode::Enter, LogicalKey::Named(NamedKey::Enter));
}
