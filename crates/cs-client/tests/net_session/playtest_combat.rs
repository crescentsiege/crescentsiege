use std::{collections::BTreeSet, env, path::Path, time::Duration};

use cs_bot::{Bot, BotTls, proto};
use cs_client::{
    session::messages::{AttackKind, ClientMessage, ServerMessage},
    world::pick::Selection,
};
use cs_engine::assets::ReleaseProfile;
use cs_formats::table::{KeyRef, Value};
use cs_platform::input::{ButtonState, KeyCode};
use cs_profile::{ProfileValue, engine::hud::HudSettings};
use cs_server::server::{CombatTestCommand, CombatTestReply, Server};
use cs_world::{
    entities::{Kind, Life},
    movement::Vec3,
};

use crate::{
    fixture::{PASSWORD, WORLD, server_config},
    harness::{LiveSession, Presentation, step_until},
    release::{configure_release, front_content, ground},
};

const PLAYER: &str = "Playtester";

async fn create(server: &Server, nation: u8, name: &str) -> u64 {
    let creation = &server.content().profile.front_data().creation;
    let race = creation
        .race_ids()
        .into_iter()
        .find(|&id| {
            creation.table("races").unwrap().get(id).unwrap().get("nation")
                == Some(Value::UInt(nation.into()))
        })
        .unwrap();
    let class = creation.default_class(race).unwrap();
    let row = creation.creation(race, class).unwrap();
    let mut stat_ids: Vec<_> = creation
        .table("creation_stats")
        .unwrap()
        .rows()
        .map(|row| {
            let (KeyRef::U32(id), Some(Value::UInt(order))) = (row.key(), row.get("order")) else {
                unreachable!()
            };
            (order, id as u16)
        })
        .collect();
    stat_ids.sort_unstable();
    let stats = stat_ids
        .into_iter()
        .enumerate()
        .map(|(index, (_, id))| proto::CreationStat {
            id,
            points: if index == 0 { row.points } else { 0 },
        })
        .collect();

    let mut world = world_bot(server, name).await;
    let result = world
        .create_character(proto::CreateCharacter {
            slot: 0,
            name: name.into(),
            nation,
            race: race as u16,
            class: class as u16,
            appearance: vec![0, 0],
            stats,
        })
        .await
        .unwrap();
    assert_eq!(result.result, proto::CreateCharacterReason::Ok);
    result.summary.unwrap().id
}

async fn world_bot(server: &Server, account: &str) -> Bot {
    let realm = server.content().release.identity().realm.to_string();
    let build = server.content().release.client().recommended.to_string();
    let mut login = Bot::connect(server.login_addr().unwrap(), "localhost", BotTls::dev_plaintext())
        .await
        .unwrap();
    login
        .hello(Bot::hello_request(
            &build,
            proto::Platform::Linux,
            &realm,
            proto::Role::Login,
        ))
        .await
        .unwrap()
        .unwrap();
    login.login(account, PASSWORD).await.unwrap().unwrap();
    let ticket = login.select_server(WORLD).await.unwrap();
    let mut world = Bot::connect(
        server.world_addr(WORLD).unwrap(),
        "localhost",
        BotTls::dev_plaintext(),
    )
    .await
    .unwrap();
    world
        .hello(Bot::hello_request(
            &build,
            proto::Platform::Linux,
            &realm,
            proto::Role::World,
        ))
        .await
        .unwrap()
        .unwrap();
    world.ticket(&ticket.ticket).await.unwrap();
    world
}

async fn gm(bot: &mut Bot, line: &str) {
    bot.gm_command(line).unwrap();
    let ok = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let proto::ServerMessage::GmResult(result) = bot.recv().await.unwrap() {
                break result.ok;
            }
        }
    })
    .await
    .unwrap();
    assert!(ok, "positioning command failed");
}

fn tap(client: &mut LiveSession<'_>, code: KeyCode) {
    for state in [ButtonState::Pressed, ButtonState::Released] {
        client.letter(code, state);
        client.step();
    }
}

#[tokio::test]
async fn playtest_starter_combat() {
    let Some(root) = env::var_os("CS_PLAYTEST_COMBAT_RELEASE") else {
        eprintln!("SKIPPED: set CS_PLAYTEST_COMBAT_RELEASE to replay fresh-character combat");
        return;
    };
    let (_dir, mut config) = server_config();
    configure_release(&mut config.content, Path::new(&root));
    config.login.open_registration = false;
    config.login.auto_register = true;
    config.worlds[0].simulation_seed = Some(637_019);
    config.manual_zone_ticks_for_test = true;
    let server = Server::start(config)
        .await
        .unwrap_or_else(|_| panic!("playtest server failed to start"));
    let content = &server.content();
    let nation = u8::try_from(content.profile.front_data().creation.nation_ids()[0]).unwrap();
    let zone = content
        .profile
        .list("characters.start")
        .unwrap()
        .iter()
        .find_map(|row| {
            let ProfileValue::Record(row) = row else {
                return None;
            };
            if row.get("nation") != Some(&ProfileValue::Int(nation.into())) {
                return None;
            }
            let ProfileValue::Int(zone) = row.get("zone")? else {
                return None;
            };
            u16::try_from(*zone).ok()
        })
        .unwrap();
    create(&server, nation, PLAYER).await;
    let gm_id = create(&server, nation, "PlaytestGM").await;
    let gm_account = server
        .storage()
        .load_character(cs_storage::CharId(gm_id))
        .unwrap()
        .await
        .unwrap()
        .unwrap()
        .account_id
        .unwrap();
    server
        .storage()
        .set_gm_level(gm_account, cs_storage::GmLevel::GameMaster)
        .unwrap()
        .await
        .unwrap();
    let mut helper = world_bot(&server, "PlaytestGM").await;
    helper.select_character(gm_id).await.unwrap();
    helper.zone_ready(zone).await.unwrap();
    let source = ReleaseProfile(&content.resolver);
    let front = front_content(&source);
    let terrain = ground(&source, &front, zone);
    let presentation = Presentation::new();
    let mut client =
        LiveSession::enter_with_content(&server, front, &presentation, Some(&terrain), PLAYER).await;
    let own = client.own();
    assert_eq!(client.entity(own).level, 1);
    assert!(!client.entity(own).outfit.equipment.is_empty());
    assert!(client.received.iter().any(|message| matches!(message,
        ServerMessage::EnterWorld { zone: entered, .. } if *entered == zone)));
    let start = client.entity(own).motion.displayed.position;
    let mut spawns = Vec::new();
    let templates: BTreeSet<_> = content
        .server_data
        .spawns(zone)
        .filter(|spawn| spawn.npc.template.kind == cs_server::data::NpcKind::Monster)
        .map(|spawn| spawn.npc.template.id)
        .collect();
    for template in templates {
        if let Some(CombatTestReply::NpcSpawn { id, position, .. }) = server
            .test_combat(WORLD, zone, CombatTestCommand::SpawnedNpc(template))
            .await
        {
            spawns.push((id, Vec3::from_array(position)));
        }
    }
    let (camp_monster, point) = spawns
        .into_iter()
        .min_by(|(_, a), (_, b)| a.distance_squared(start).total_cmp(&b.distance_squared(start)))
        .expect("start zone needs a regular monster spawn");

    // Use the camp's ground point to isolate the combat input from navigation.
    // The ordinary character keeps its generated equipment, faction and level.
    let Some(CombatTestReply::GroundPoint([x, _, z])) = server
        .test_combat(WORLD, zone, CombatTestCommand::GroundPoint(point.to_array()))
        .await
    else {
        panic!("closest sampled camp has no ground point");
    };
    let settings = HudSettings::from_profile(&client.front.content.profile);
    let displayed_z = z * f32::from(settings.coords_z_sign);
    gm(&mut helper, &format!("goto {zone} {x} {displayed_z}")).await;
    gm(&mut helper, &format!("summon {PLAYER}")).await;
    step_until(&mut [&mut client], "arrive at the monster camp", |[client]| {
        let position = client.front.world_controls().unwrap().mover.position;
        (position.x - x).hypot(position.z - z) < 1.0
            && client.front.world_entities().unwrap().get(camp_monster).is_some()
    })
    .await;
    let position = client.front.world_controls().unwrap().mover.position;
    let target = client
        .front
        .world_entities()
        .unwrap()
        .remote()
        .filter(|e| e.kind == Kind::Monster && e.life == Life::Alive && client.front.world_hostile(e.id))
        .min_by(|a, b| {
            a.motion
                .displayed
                .position
                .distance_squared(position)
                .total_cmp(&b.motion.displayed.position.distance_squared(position))
        })
        .expect("expected a hostile monster in interest range")
        .id;
    let template = client.entity(target).template;

    // Deliberately select through the session so the overlay is the only
    // changing condition in this comparison of the same attack input.
    client
        .front
        .send_world(ClientMessage::Target { target: Some(target) })
        .unwrap();
    step_until(&mut [&mut client], "selected monster HP", |[client]| {
        client.received.iter().any(
            |message| matches!(message, ServerMessage::TargetHp { id, hp, .. } if *id == target && *hp > 0),
        )
    })
    .await;
    assert!(client.front.story_overlay_skippable());
    let story = client.front.ui.windows.named_window("story_bottom").unwrap();
    step_until(&mut [&mut client], "arrival story is visible", |[client]| {
        client.front.ui.windows.window(story).unwrap().visible()
    })
    .await;
    let attack = ClientMessage::AttackStart { target };
    tap(&mut client, KeyCode::KeyR);
    assert!(!client.sent.borrow().contains(&attack));
    assert!(
        matches!(server.test_combat(WORLD, zone, CombatTestCommand::Inspect(own)).await,
        Some(CombatTestReply::Player { selected: Some(selected), attacking: false, last_swing: None }) if selected == target)
    );

    client.front.skip_story_overlay();
    step_until(&mut [&mut client], "arrival story fade completes", |[client]| {
        !client.front.ui.windows.window(story).unwrap().visible()
    })
    .await;
    assert_eq!(client.front.world_target(), Some(Selection::Entity(target)));
    client
        .front
        .send_world(ClientMessage::Target { target: None })
        .unwrap();
    tap(&mut client, KeyCode::KeyZ);
    if client.front.world_target().is_none() {
        tap(&mut client, KeyCode::KeyZ);
    }
    assert_eq!(client.front.world_target(), Some(Selection::Entity(target)));
    assert!(matches!(
        server
            .test_combat(
                WORLD,
                zone,
                CombatTestCommand::WatchRuleInputs(
                    ["npc_strike_allowed", "hit_chance", "damage"]
                        .map(str::to_owned)
                        .to_vec()
                )
            )
            .await,
        Some(CombatTestReply::Applied)
    ));
    tap(&mut client, KeyCode::KeyR);
    step_until(
        &mut [&mut client],
        "HUD sends basic attack after the intro",
        |[client]| client.sent.borrow().contains(&attack),
    )
    .await;
    let mut hit = false;
    for _ in 0..30 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        server
            .test_combat(WORLD, zone, CombatTestCommand::AdvanceTicks(5))
            .await
            .unwrap();
        client.step();
        hit = client.received.iter().any(|message| {
            matches!(message, ServerMessage::AttackResult {
            attacker, target: victim, damage, kind: Some(AttackKind::Strike), ..
        } if *attacker == own && *victim == target && *damage > 0)
        });
        if hit {
            break;
        }
    }
    assert!(hit, "no damaging basic strike after dismissing the story");

    let Some(CombatTestReply::RuleInputs(inputs)) = server
        .test_combat(WORLD, zone, CombatTestCommand::TakeRuleInputs)
        .await
    else {
        panic!("combat rule inputs were not captured");
    };
    assert!(!inputs["npc_strike_allowed"].is_empty());
    for rule in ["hit_chance", "damage"] {
        assert!(
            inputs[rule].iter().any(|args| {
                args.first()
                    .and_then(|attacker| attacker.field("kind"))
                    .is_some_and(|kind| kind.as_str() == Some("player"))
                    && args
                        .get(2)
                        .and_then(|action| action.field("kind"))
                        .is_some_and(|kind| kind.as_str() == Some("strike"))
            }),
            "{rule} did not receive a player basic strike"
        );
    }
    eprintln!(
        "zone {zone}, template {template}: arrival story held the HUD attack, then the same input dealt basic-strike damage"
    );
    drop((client, helper));
    server.shutdown().await.unwrap();
}
