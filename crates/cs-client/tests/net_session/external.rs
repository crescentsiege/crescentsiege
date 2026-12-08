use std::{env, path::Path, str::FromStr, time::Duration};

use cs_engine::assets::ReleaseProfile;
use cs_profile::engine::{
    fonts::default_language,
    hud::{HudString, WindowRole},
};
use cs_server::{
    content::ContentError,
    data::NpcKind,
    server::{CombatTestCommand, CombatTestReply, Server, ServerError},
};
use cs_storage::{AccountId, CharacterState, NewCharacter};
use cs_world::movement::MovementSettings;

use super::{
    AttackOutcome, BoxStyle, ChatChannel, ClientMessage, ControlState, DEAD, FrontRuntime, GmLevel, KeyR,
    KeyT, KeyW, LiveSession, LogicalKey, MoveMode, Presentation, Pressed, Released, Selection, ServerMessage,
    UiNode, accept_death_box, death_box, key, say, step_until, timeout, window,
};
use crate::{
    fixture::{WAIT, WORLD, seed_character, server_config},
    harness::step_until_within,
    release::{configure_release, front_content, ground},
};

const STARTUP: Duration = Duration::from_secs(120);
const COMBAT: Duration = Duration::from_secs(120);
const WALKER: &str = "HudWalker";
const HELPER: &str = "HudHelper";
const SAY: &str = "Back on my feet.";

fn scenario_value<T: FromStr>(name: &str) -> T {
    env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or_else(|| panic!("{name} must be a number"))
}

fn hud_control<'a>(front: &'a FrontRuntime, role: WindowRole, canonical: &str) -> &'a UiNode {
    let tree = &window(front, role.name()).tree;
    let id = role.control_id(&front.content.profile, canonical);
    tree.visible_nodes()
        .find_map(|(_, node)| node.control_id.eq_ignore_ascii_case(id).then_some(node))
        .unwrap_or_else(|| panic!("missing visible HUD control for {canonical}"))
}

fn hp(front: &FrontRuntime, role: WindowRole, canonical: &str) -> f64 {
    let ControlState::Progress(progress) = &hud_control(front, role, canonical).control else {
        panic!("expected an HP progress bar");
    };
    progress.value()
}

// T-HUD-20 / HUD-195 (client), on the server exit test's release and scenario.
#[tokio::test]
async fn t_hud_20_live_external_release() {
    let Some(root) = env::var_os("CS_M6_EXIT_RELEASE") else {
        eprintln!("SKIPPED: set CS_M6_EXIT_RELEASE to run the external client session");
        return;
    };
    let zone = scenario_value::<u16>("CS_M6_EXIT_ZONE");
    let monster = scenario_value::<u32>("CS_M6_EXIT_MONSTER");
    let strong = scenario_value::<u32>("CS_M6_EXIT_STRONG_MONSTER");

    let (_dir, mut config) = server_config();
    configure_release(&mut config.content, Path::new(&root));
    let server = timeout(STARTUP, Server::start(config))
        .await
        .expect("external release server start timed out")
        .unwrap_or_else(|error| match error {
            ServerError::Content(ContentError::Validation(problems)) => {
                panic!(
                    "external release failed server validation ({} problems)",
                    problems.lines().count()
                );
            }
            _ => panic!("external release server start failed"),
        });
    eprintln!("external client session: server release validated and started");
    let source = ReleaseProfile(&server.content().resolver);
    let content = front_content(&source);
    let ground = ground(&source, &content, zone);
    let helper_content = front_content(&source);
    eprintln!("external client session: client profile, HUD assets and terrain loaded");
    let Some(CombatTestReply::NpcSpawn {
        kind: NpcKind::Monster,
        nation: enemy_nation,
        position: [x, y, z],
        ..
    }) = server
        .test_combat(WORLD, zone, CombatTestCommand::SpawnedNpc(monster))
        .await
    else {
        panic!("expected a regular spawn of the configured monster");
    };
    let boss = server
        .content()
        .server_data
        .npc(strong)
        .expect("missing strong monster template");
    assert_eq!(boss.template.kind, NpcKind::Monster);
    let nation = (1..=3)
        .find(|nation| *nation != enemy_nation && *nation != boss.template.nation)
        .unwrap();
    let mut approach = None;
    for (dx, dz) in [(0.0_f32, 3.0_f32), (3.0, 0.0), (0.0, -3.0), (-3.0, 0.0)] {
        let at = [x - dx, y, z - dz];
        if let Some(CombatTestReply::GroundPoint(start)) = server
            .test_combat(WORLD, zone, CombatTestCommand::GroundPoint(at))
            .await
        {
            approach = Some((start, dx.atan2(dz)));
            break;
        }
    }
    let (start, heading) = approach.expect("expected clear ground near the configured spawn");
    for (name, gm) in [(WALKER, GmLevel::Player), (HELPER, GmLevel::GameMaster)] {
        seed_character(
            &server,
            name,
            gm,
            NewCharacter {
                account_id: AccountId(0),
                world: WORLD,
                slot: 0,
                name: name.into(),
                nation,
                race: 1,
                class: 1,
                appearance: vec![],
                state: CharacterState {
                    zone,
                    position: start,
                    heading,
                    hp: u32::MAX,
                    mp: u32::MAX,
                    ..Default::default()
                },
            },
        )
        .await;
    }
    let presentation = Presentation::new();
    let mut walker =
        LiveSession::enter_with_content(&server, content, &presentation, Some(&ground), WALKER).await;
    let mut helper =
        LiveSession::enter_with_content(&server, helper_content, &presentation, Some(&ground), HELPER).await;
    let walker_id = walker.own();
    let player_hp = |front: &FrontRuntime| hp(front, WindowRole::HpBar, "Progress_HP");
    let target_hp = |front: &FrontRuntime| hp(front, WindowRole::TargetBar, "pro_target");
    assert!(player_hp(&walker.front) > 0.0);
    assert!(!window(&walker.front, WindowRole::TargetBar.name()).visible());
    eprintln!("external client session: login and initial HUD passed");

    let starts_running = MovementSettings::from_profile(&walker.front.content.profile).run_on_enter;
    if starts_running {
        key(&mut walker, KeyT, LogicalKey::Unidentified);
    }
    let walk_started = helper.received.len();
    walker.letter(KeyW, Pressed);
    step_until(&mut [&mut walker, &mut helper], "external walk", |[_, helper]| {
        helper.received.iter().any(|message| {
            matches!(
                message, ServerMessage::EntityMove { id, mode: MoveMode::Walk, position, .. }
            if *id == walker_id && (position[0] - x).hypot(position[2] - z) < 2.6
            )
        })
    })
    .await;
    walker.letter(KeyW, Released);
    let stopped_at = |helper: &LiveSession<'_>| {
        let (mode, position) = helper
            .received
            .iter()
            .skip(walk_started)
            .rev()
            .find_map(|message| match message {
                ServerMessage::EntityMove {
                    id, mode, position, ..
                } if *id == walker_id => Some((*mode, *position)),
                _ => None,
            })?;
        (mode == MoveMode::Stop).then_some(position)
    };
    step_until(
        &mut [&mut walker, &mut helper],
        "external walk stops",
        |[_, helper]| stopped_at(helper).is_some(),
    )
    .await;
    assert!(player_hp(&walker.front) > 0.0);
    assert!(!window(&walker.front, WindowRole::TargetBar.name()).visible());
    eprintln!("external client session: walk passed");

    // A copy of the release monster stands in place while idle. Start it within
    // unarmed reach of the stopped walker so R can initiate real combat.
    let [stopped_x, stopped_y, stopped_z] = stopped_at(&helper).unwrap();
    let (dx, dz) = heading.sin_cos();
    let near_walker = [stopped_x + 0.5 * dx, stopped_y, stopped_z + 0.5 * dz];
    let Some(CombatTestReply::GroundPoint(at)) = server
        .test_combat(WORLD, zone, CombatTestCommand::GroundPoint(near_walker))
        .await
    else {
        panic!("expected clear ground within reach of the stopped walker");
    };
    let Some(CombatTestReply::Spawned(enemy)) = server
        .test_combat(
            WORLD,
            zone,
            CombatTestCommand::SpawnCopy {
                template: monster,
                at,
            },
        )
        .await
    else {
        panic!("expected a stationary copy of the configured monster");
    };
    step_until(
        &mut [&mut walker, &mut helper],
        "external combat spawn arrives",
        |[walker, _]| {
            walker
                .front
                .world_entities()
                .is_some_and(|store| store.get(enemy).is_some())
        },
    )
    .await;

    walker
        .front
        .send_world(ClientMessage::Target { target: Some(enemy) })
        .unwrap();
    step_until(
        &mut [&mut walker, &mut helper],
        "external target HUD",
        |[walker, _]| {
            walker.front.world_target() == Some(Selection::Entity(enemy))
                && walker.received.iter().any(|message| {
                    matches!(
                        message, ServerMessage::TargetHp { id, hp, hp_max, .. }
                        if *id == enemy && *hp > 0 && hp <= hp_max
                    )
                })
                && window(&walker.front, WindowRole::TargetBar.name()).visible()
                && target_hp(&walker.front) > 0.0
        },
    )
    .await;
    assert!(
        !hud_control(&walker.front, WindowRole::TargetBar, "text_target")
            .text
            .as_deref()
            .unwrap_or_default()
            .trim()
            .is_empty()
    );
    let before_target_hp = target_hp(&walker.front);
    let before_player_hp = player_hp(&walker.front);
    eprintln!("external client session: target HUD passed");

    key(&mut walker, KeyR, LogicalKey::Unidentified);
    step_until_within(
        &mut [&mut walker, &mut helper],
        "external combat lowers target and player HP",
        COMBAT,
        |[walker, _]| {
            let hit = |from, to| {
                walker.received.iter().any(|message| matches!(
            message, ServerMessage::AttackResult { attacker, target, damage, result: AttackOutcome::Hit, .. }
            if *attacker == from && *target == to && *damage > 0
        ))
            };
            hit(walker_id, enemy)
                && hit(enemy, walker_id)
                && window(&walker.front, WindowRole::TargetBar.name()).visible()
                && target_hp(&walker.front) < before_target_hp
                && player_hp(&walker.front) < before_player_hp
        },
    )
    .await;
    key(&mut walker, KeyR, LogicalKey::Unidentified);
    eprintln!("external client session: combat and HUD HP passed");

    gm(&mut walker, &mut helper, format!("goto {WALKER}")).await;
    let previous = walker.received.len();
    gm(&mut walker, &mut helper, format!("spawn {strong}")).await;
    step_until(
        &mut [&mut walker, &mut helper],
        "external strong monster spawn",
        |[walker, _]| {
            walker.received.iter().skip(previous).any(|message| {
                matches!(
                    message, ServerMessage::EntitySpawn { template, .. } if *template == strong
                )
            })
        },
    )
    .await;
    step_until_within(
        &mut [&mut walker, &mut helper],
        "external death prompt",
        COMBAT,
        |[walker, _]| {
            walker
                .received
                .iter()
                .any(|message| matches!(message, ServerMessage::Death { id, .. } if *id == walker_id))
                && death_box(&walker.front).is_some_and(|prompt| prompt.request().style == BoxStyle::Ok)
                && player_hp(&walker.front) == 0.0
        },
    )
    .await;
    eprintln!("external client session: death and HUD prompt passed");

    accept_death_box(&mut walker);
    step_until(
        &mut [&mut walker, &mut helper],
        "external respawn restores HUD",
        |[walker, _]| {
            walker
                .received
                .iter()
                .any(|message| matches!(message, ServerMessage::Respawn { hp, .. } if *hp > 0))
                && walker
                    .front
                    .world_entities()
                    .and_then(|store| store.own_entity())
                    .is_some_and(|entity| entity.state & DEAD == 0)
                && death_box(&walker.front).is_none()
                && walker.front.world_target().is_none()
                && !window(&walker.front, WindowRole::TargetBar.name()).visible()
                && player_hp(&walker.front) > 0.0
        },
    )
    .await;
    eprintln!("external client session: respawn and HUD restoration passed");

    let before = walker.sent.borrow().len();
    say(&mut walker, SAY);
    assert!(
        walker.sent.borrow().iter().skip(before).any(|request| {
            matches!(request, ClientMessage::ChatSend { channel: ChatChannel::Say, text, .. } if text == SAY)
        }),
        "client chat input did not send the expected Say request"
    );
    step_until(&mut [&mut walker], "external Say reply", |[walker]| {
        walker.received.iter().any(|message| {
            matches!(message, ServerMessage::ChatReceive {
            channel: ChatChannel::Say, text, ..
        } if text == SAY)
        })
    })
    .await;
    eprintln!("external client session: Say input and server echo passed");
    let content = &walker.front.content;
    let format = HudString::ChatLine.id();
    assert!(
        content
            .strings
            .get(&default_language(&content.profile).to_ascii_lowercase(), format)
            .is_some(),
        "external client string catalog is missing `{format}`"
    );
    step_until(&mut [&mut walker], "external chat line in HUD", |[walker]| {
        walker
            .front
            .hud()
            .unwrap()
            .chat_lines(false)
            .any(|line| line.text.contains(SAY))
            && window(&walker.front, WindowRole::Chat.name()).visible()
    })
    .await;
    let output = &hud_control(&walker.front, WindowRole::Chat, "text0").control;
    assert!(match output {
        ControlState::Text(text) => text.rows.iter().flatten().any(|(line, _)| line.contains(SAY)),
        ControlState::List(list) => list.rows().iter().any(|row| row.text.contains(SAY)),
        _ => false,
    });
    eprintln!("external client session: chat and HUD line passed");
    drop((walker, helper));
    timeout(WAIT, server.shutdown())
        .await
        .unwrap()
        .unwrap_or_else(|_| panic!("server shutdown failed"));
}

async fn gm<'a>(walker: &mut LiveSession<'a>, helper: &mut LiveSession<'a>, line: String) {
    let previous = helper.received.len();
    helper
        .front
        .send_world(ClientMessage::GmCommand { line })
        .unwrap();
    step_until(
        &mut [walker, helper],
        "external GM command reply",
        |[_, helper]| {
            helper
                .received
                .iter()
                .skip(previous)
                .any(|message| matches!(message, ServerMessage::GmResult { .. }))
        },
    )
    .await;
    assert!(
        helper
            .received
            .iter()
            .skip(previous)
            .any(|message| matches!(message, ServerMessage::GmResult { ok: true, .. }))
    );
}
