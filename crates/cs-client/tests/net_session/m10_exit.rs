//! T-NQS-18 client checks (TST-004) against a composed release.

use std::{env, path::Path, str::FromStr, time::Duration};

use cs_client::{
    front::FrontRuntime,
    session::{
        m10,
        messages::{ClientMessage, EntityId, InventoryReason, ServerMessage},
        npc::{DialogStyle, QuestCode, QuestStatus},
    },
};
use cs_engine::assets::ReleaseProfile;
use cs_formats::table::Value;
use cs_platform::input::{
    ButtonState::{Pressed, Released},
    CursorPosition, InputEvent, KeyCode, LogicalKey, MouseButton, NamedKey, TextEvent,
};
use cs_profile::{
    ProfileValue,
    engine::{hud::HudSettings, items},
};
use cs_server::{
    data::NpcKind,
    server::{CombatTestCommand as Command, CombatTestReply as Reply, Server},
};
use cs_storage::{AccountId, CharacterState, GmLevel, NewCharacter, StatValue};
use cs_ui::{
    controls::ControlState,
    draw::{UiDrawList, UiTexture},
    tree::UiNode,
    windows::UiWindow,
};
use cs_world::items::resolve_rows;
use tokio::time::timeout;

use super::{
    fixture::{WAIT, WORLD, seed_character, server_config},
    harness::{LiveSession, Presentation, step_until, step_until_within},
    release::{configure_release, front_content, ground},
};

const A: &str = "ExitAlpha";
const B: &str = "ExitBeta";
const GM: &str = "ExitGuide";
const MAP: &str = "world_map";
const NOTE: &str = "T-NQS-18 survey";

fn var<T: FromStr>(suffix: &str) -> Option<T> {
    let name = format!("CS_M10_EXIT_{suffix}");
    match env::var(&name) {
        Ok(value) => Some(value.parse().unwrap_or_else(|_| panic!("invalid {name}"))),
        Err(env::VarError::NotPresent) => None,
        Err(error) => panic!("{name}: {error}"),
    }
}

fn required<T: FromStr>(suffix: &str) -> T {
    var(suffix).unwrap_or_else(|| panic!("CS_M10_EXIT_{suffix} is required"))
}

#[derive(Clone, Copy)]
struct Npc {
    id: EntityId,
    at: [f32; 3],
}

async fn locate(server: &Server, zone: u16, key: &str, template: u32) -> Npc {
    let Some(Reply::NpcSpawn {
        id,
        kind: NpcKind::Npc,
        position: at,
        ..
    }) = server
        .test_combat(WORLD, zone, Command::SpawnedNpc(template))
        .await
    else {
        panic!("expected a spawn for CS_M10_EXIT_{key}={template}");
    };
    if let Some(xyz) = var::<String>(&format!("{key}_XYZ")) {
        let expected: Vec<f32> = xyz.split(',').map(|part| part.trim().parse().unwrap()).collect();
        assert_eq!(expected.len(), 3, "CS_M10_EXIT_{key}_XYZ requires x,y,z");
        assert!(
            at.iter()
                .zip(expected)
                .map(|(actual, expected)| (actual - expected).powi(2))
                .sum::<f32>()
                .sqrt()
                < 3.0,
            "CS_M10_EXIT_{key}_XYZ does not match NPC {template}'s spawn"
        );
    }
    Npc { id, at }
}

#[tokio::test]
async fn t_nqs_18_client_live_release() {
    let Some(root) = env::var_os("CS_M10_EXIT_RELEASE") else {
        eprintln!("SKIPPED: set CS_M10_EXIT_RELEASE to run the T-NQS-18 client session");
        return;
    };
    assert_eq!(var::<u8>("PLAYER_COUNT").unwrap_or(2), 2);
    assert_eq!(var::<u8>("HELPER_GM").unwrap_or(3), 3);
    let zone = required("ZONE");
    let nation = var("NATION").unwrap_or(1);
    let level = var("LEVEL").unwrap_or(6);
    let tip = var("TIP");
    let story = var("STORY_NPC").zip(var("SCENE"));

    let (_dir, mut config) = server_config();
    configure_release(&mut config.content, Path::new(&root));
    if config.content.realm_file.is_some() {
        config.content.release_dir = Some(config.content.path.clone());
    }
    config.worlds[0].simulation_seed = Some(var("SEED").unwrap_or(104018));
    config.limits.rate_gm_burst = 128;
    let server = timeout(Duration::from_secs(120), Server::start(config))
        .await
        .expect("T-NQS-18 server startup timed out")
        .unwrap_or_else(|error| panic!("T-NQS-18 server could not load the composed release: {error}"));
    let source = ReleaseProfile(&server.content().resolver);
    let content = front_content(&source);
    let terrain = ground(&source, &content, zone);
    let presentation = Presentation::new();

    let giver = if tip.is_some() {
        Some(locate(&server, zone, "GIVER", required("GIVER")).await)
    } else {
        None
    };
    let storyteller = if let Some((npc, scene)) = story {
        Some((locate(&server, zone, "STORY_NPC", npc).await, scene))
    } else {
        None
    };
    let start = giver.or(storyteller.map(|(npc, _)| npc)).map_or_else(
        || server.content().hosted_zones[&zone].data.start.position,
        |npc| npc.at,
    );
    if tip.is_some() {
        clear_ambient_monsters(&server, zone).await;
    }

    let [x, y, z] = start;
    let character = character(&server, nation, level);
    for (name, gm, at) in [
        (A, GmLevel::Player, [x - 1.0, y, z]),
        (B, GmLevel::Player, [x - 1.0, y, z + 0.6]),
        (GM, GmLevel::Administrator, [x - 1.5, y, z + 0.3]),
    ] {
        let Some(Reply::GroundPoint(position)) =
            server.test_combat(WORLD, zone, Command::GroundPoint(at)).await
        else {
            panic!("no walkable ground for {name} in zone {zone}");
        };
        let mut character = character.clone();
        character.name = name.into();
        character.state.zone = zone;
        character.state.position = position;
        seed_character(&server, name, gm, character).await;
    }

    let settings_a = tempfile::tempdir().unwrap();
    let settings_b = tempfile::tempdir().unwrap();
    let enter = |content, account, settings| {
        LiveSession::enter_with_settings(&server, content, &presentation, Some(&terrain), account, settings)
    };
    let mut a = enter(content, A, Some(settings_a.path())).await;
    let mut b = enter(front_content(&source), B, Some(settings_b.path())).await;
    let mut helper = enter(front_content(&source), GM, None).await;
    for client in [&mut a, &mut b] {
        wait_for_settings(client);
        dismiss_arrival_story(client).await;
    }
    eprintln!("T-NQS-18 login: A and B entered the packaged realm with the level-3 GM helper");

    let mut clients = [&mut a, &mut b, &mut helper];
    if let (Some(tip), Some(giver)) = (tip, giver) {
        check_tip(&server, zone, &mut clients, tip, giver).await;
    } else {
        eprintln!("SKIPPED: set CS_M10_EXIT_TIP to check the quest completion tip");
    }
    if let Some((npc, scene)) = storyteller {
        check_scene(&mut clients, zone, npc, scene).await;
    } else {
        eprintln!("SKIPPED: set CS_M10_EXIT_STORY_NPC and CS_M10_EXIT_SCENE to check the story scene");
    }

    let note = place_note(&mut a).await;
    a.front.quit();
    assert_eq!(a.front.state().exit_code, Some(0));
    assert!(a.front.settings_store().quit_and_wait());
    drop(a);

    let mut restarted = enter(front_content(&source), A, Some(settings_a.path())).await;
    wait_for_settings(&mut restarted);
    dismiss_arrival_story(&mut restarted).await;
    select_map_page(&mut restarted, Some(note.page)).await;
    assert_eq!(draw_note(&mut restarted, &note.image, note.point), [note.rect]);
    if let Some(tip) = tip {
        assert_eq!(seen(&mut restarted.front, tip), 1);
        assert!(!restarted.front.queued_tip_ids().any(|id| id == tip));
    }
    eprintln!(
        "T-NQS-18 note: A's note was drawn on page {} after quit, restart and login",
        note.page
    );

    drop((restarted, b, helper));
    timeout(WAIT, server.shutdown()).await.unwrap().unwrap();
}

// Keep authored NPCs and isolate the helper's quest spawns from ambient combat.
async fn clear_ambient_monsters(server: &Server, zone: u16) {
    let templates: std::collections::BTreeSet<_> = server
        .content()
        .server_data
        .spawns(zone)
        .filter(|spawn| spawn.npc.template.kind == NpcKind::Monster)
        .map(|spawn| spawn.npc.template.id)
        .collect();
    for template in templates {
        while let Some(Reply::NpcSpawn { id, .. }) = server
            .test_combat(WORLD, zone, Command::SpawnedNpc(template))
            .await
        {
            assert!(matches!(
                server.test_combat(WORLD, zone, Command::DespawnNpc(id)).await,
                Some(Reply::Applied)
            ));
        }
    }
}

fn wait_for_settings(client: &mut LiveSession<'_>) {
    let store = client.front.settings_store();
    store.wait_for_worker().unwrap();
    assert!(store.character_ready());
}

fn character(server: &Server, nation: u8, level: u16) -> NewCharacter {
    let creation = &server.content().profile.front_data().creation;
    let (race, class, base) = creation.race_ids().into_iter().find_map(|race| {
        let row = creation.table("races")?.get(race)?;
        if matches!(row.get("nation"), Some(Value::UInt(value)) if value != 0 && value != u64::from(nation)) {
            return None;
        }
        let class = creation.default_class(race)?;
        Some((race, class, creation.creation(race, class)?.base))
    }).unwrap_or((1, 1, Vec::new()));
    let mut stats: Vec<_> = creation
        .table("creation_stats")
        .into_iter()
        .flat_map(|table| table.rows())
        .map(|row| (number(row.get("order")), number(row.get("id"))))
        .collect();
    stats.sort_unstable();
    NewCharacter {
        account_id: AccountId(0),
        world: WORLD,
        slot: 0,
        name: String::new(),
        nation,
        race: race.try_into().unwrap(),
        class: class.try_into().unwrap(),
        appearance: vec![],
        state: CharacterState {
            level,
            hp: u32::MAX,
            mp: u32::MAX,
            stats: stats
                .into_iter()
                .zip(base)
                .map(|((_, id), value)| StatValue {
                    id: id.try_into().unwrap(),
                    value,
                })
                .collect(),
            ..Default::default()
        },
    }
}

type Seats<'a, 'b> = [&'a mut LiveSession<'b>; 3];

async fn gm(clients: &mut Seats<'_, '_>, line: String) {
    let cursor = clients[2].received.len();
    clients[2]
        .front
        .send_world(ClientMessage::GmCommand { line: line.clone() })
        .unwrap();
    step_until(clients, &line, |[_, _, helper]| {
        helper.received.iter().skip(cursor).any(|message| match message {
            ServerMessage::GmResult { ok, text, .. } => {
                assert!(ok, "{line}: {text}");
                true
            }
            _ => false,
        })
    })
    .await;
}

async fn visit(clients: &mut Seats<'_, '_>, zone: u16, npc: Npc) {
    let [x, _, z] = npc.at;
    let range = clients[0]
        .front
        .content
        .profile
        .float("npc.window_range")
        .unwrap_or(5.0);
    let nearby = |client: &LiveSession<'_>| {
        let Some(store) = client.front.world_entities() else {
            return false;
        };
        let Some(player) = store.own_entity() else {
            return false;
        };
        let Some(target) = store.get(npc.id) else {
            return false;
        };
        player
            .motion
            .displayed
            .position
            .distance(target.motion.displayed.position)
            < range as f32
    };
    if !(nearby(clients[0]) && nearby(clients[1])) {
        let x = x - 1.0_f32.min(range as f32 / 3.0);
        let settings = HudSettings::from_profile(&clients[2].front.content.profile);
        let displayed_z = z * f32::from(settings.coords_z_sign);
        gm(clients, format!("goto {zone} {x} {displayed_z}")).await;
        gm(clients, format!("summon {A}")).await;
        gm(clients, format!("summon {B}")).await;
        step_until(clients, "both clients beside the NPC", |[a, b, _]| {
            nearby(a) && nearby(b)
        })
        .await;
    }
}

fn talk(a: &mut LiveSession<'_>, npc: Npc) -> usize {
    let cursor = a.received.len();
    let sent = a.sent.borrow().len();
    assert!(a.front.world_entities().unwrap().get(npc.id).is_some());
    a.click_entity(npc.id, MouseButton::Left);
    a.click_entity(npc.id, MouseButton::Right);
    assert!(
        a.sent
            .borrow()
            .iter()
            .skip(sent)
            .any(|request| { matches!(request, ClientMessage::Interact { target } if *target == npc.id) }),
        "the normal NPC click did not send Interact"
    );
    cursor
}

async fn reply(
    clients: &mut Seats<'_, '_>,
    from: usize,
    stage: &str,
    matches: impl Fn(&ServerMessage) -> bool,
) -> ServerMessage {
    step_until(clients, stage, |[a, _, _]| {
        a.received.iter().skip(from).any(&matches)
    })
    .await;
    clients[0]
        .received
        .iter()
        .skip(from)
        .find(|message| matches(message))
        .unwrap()
        .clone()
}

async fn dialogue(clients: &mut Seats<'_, '_>, from: usize, npc: Npc) -> ServerMessage {
    reply(clients, from, "NPC response", |message| match message {
        ServerMessage::NpcQuestList { npc: target, .. } | ServerMessage::NpcMenu { npc: target, .. } => {
            *target == npc.id
        }
        ServerMessage::NpcDialog {
            npc: Some(target), ..
        } => *target == npc.id,
        ServerMessage::StoryScene { .. } => true,
        _ => false,
    })
    .await
}

fn choose_quest(a: &mut LiveSession<'_>, list: &ServerMessage, quest: u32) {
    let ServerMessage::NpcQuestList { quests, more, .. } = list else {
        panic!("expected the NPC to advertise its quests");
    };
    let index = if quest == 0 {
        assert!(*more, "expected the storyteller's More choice");
        quests.len()
    } else {
        quests
            .iter()
            .position(|entry| entry.quest == quest)
            .expect("quest missing from NPC offers")
    };
    if quests.len() != 1 || *more || a.front.content.profile.bool("nqp.quests.skip_single") == Some(false) {
        menu_choice(a, "npc_dialogue_menu", index);
    }
}

fn answer(a: &mut LiveSession<'_>, dialogue: &ServerMessage, label: &str) {
    let ServerMessage::NpcDialog {
        style,
        choices,
        window,
        ..
    } = dialogue
    else {
        panic!("expected a dialogue offering {label}");
    };
    let index = choices
        .iter()
        .position(|choice| choice.label.as_str() == label)
        .unwrap_or_else(|| panic!("NPC dialogue did not offer {label}"));
    match style {
        DialogStyle::Viewer | DialogStyle::ViewerPick => click_control(
            a,
            window.as_deref().unwrap_or("quest_viewer"),
            &format!("group_bottom/btn_menu_{index}"),
        ),
        DialogStyle::Talk if choices.len() <= 2 => click_control(
            a,
            window.as_deref().unwrap_or("npc_dialogue"),
            &format!("btn_normal_{index}"),
        ),
        DialogStyle::Talk | DialogStyle::Menu => {
            menu_choice(a, window.as_deref().unwrap_or("npc_dialogue_menu"), index)
        }
        _ => panic!("unexpected {style:?} dialogue for {label}"),
    }
}

fn menu_choice(a: &mut LiveSession<'_>, name: &str, index: usize) {
    let size = a
        .front
        .content
        .profile
        .int("nqp.menu.page_size")
        .unwrap_or(10)
        .clamp(1, 12) as usize;
    let page = index / size;
    for previous in 0..page {
        click_control(a, name, &format!("btn_{}", size + usize::from(previous > 0)));
    }
    click_control(a, name, &format!("btn_{}", index % size + usize::from(page > 0)));
}

async fn check_tip(server: &Server, zone: u16, clients: &mut Seats<'_, '_>, tip: u32, giver: Npc) {
    let quest: u32 = required("KILL_QUEST");
    let monster: u32 = required("KILL_TEMPLATE");
    let kills: u32 = required("KILL_COUNT");
    assert!(kills > 0);
    let handin = locate(server, zone, "KILL_HANDIN", required("KILL_HANDIN")).await;
    if let Some(weapon) = var::<std::num::NonZeroU32>("WEAPON") {
        equip(server, clients, weapon.get()).await;
    }

    let cursor = talk(clients[0], giver);
    let list = dialogue(clients, cursor, giver).await;
    choose_quest(clients[0], &list, quest);
    let viewer = reply(clients, cursor, "kill quest viewer", |message| {
        viewer_for(message, quest)
    })
    .await;
    let accept = quest_label(&clients[0].front, "quests.label_accept", "quests.accept");
    let cursor = clients[0].received.len();
    answer(clients[0], &viewer, &accept);
    quest_result(clients, cursor, quest, QuestStatus::Active).await;

    for count in 1..=kills {
        let cursor = clients[0].received.len();
        gm(clients, format!("spawn {monster}")).await;
        let ServerMessage::EntitySpawn { id, .. } = reply(
            clients,
            cursor,
            "GM-spawned quest monster",
            |message| matches!(message, ServerMessage::EntitySpawn { template, .. } if *template == monster),
        )
        .await
        else {
            unreachable!()
        };
        // The release controls combat damage and cadence. Start a normal
        // attack request and wait for the durable quest credit before the next spawn.
        clients[0]
            .front
            .send_world(ClientMessage::AttackStart { target: id })
            .unwrap();
        let a = clients[0].own();
        step_until_within(clients, "A kills a quest monster", Duration::from_secs(120), |[a_client, _, _]| {
            a_client.received.iter().skip(cursor).any(|message| {
                matches!(message, ServerMessage::Death { id: target, killer: Some(killer), .. } if *target == id && *killer == a)
            }) && a_client.received.iter().skip(cursor).any(|message| {
                matches!(message, ServerMessage::QuestCounter { quest: id, value, .. } if *id == quest && *value == count)
            })
        }).await;
        clients[0].front.send_world(ClientMessage::AttackStop).unwrap();
    }
    reply(clients, 0, "kill quest is ready", |message| {
        quest_is(message, quest, QuestStatus::Ready)
    })
    .await;

    visit(clients, zone, handin).await;
    let mut cursor = talk(clients[0], handin);
    let mut response = dialogue(clients, cursor, handin).await;
    if matches!(
        response,
        ServerMessage::NpcDialog { quest: None, .. } | ServerMessage::NpcMenu { .. }
    ) {
        cursor = clients[0].received.len();
        if let ServerMessage::NpcMenu { menu, .. } = response {
            select_contracts(clients[0], menu);
        } else {
            let label = var::<String>("CONTRACTS_LABEL").unwrap_or_else(|| "exit.contracts".into());
            answer(clients[0], &response, &label);
        }
        response = dialogue(clients, cursor, handin).await;
    }
    let viewer = if matches!(response, ServerMessage::NpcQuestList { .. }) {
        choose_quest(clients[0], &response, quest);
        reply(clients, cursor, "kill quest hand-in viewer", |message| {
            viewer_for(message, quest)
        })
        .await
    } else {
        assert!(viewer_for(&response, quest));
        response
    };
    for client in clients.iter_mut().take(2) {
        assert_eq!(
            seen(&mut client.front, tip),
            0,
            "tip was marked before the done QuestUpdate"
        );
        assert!(!client.front.queued_tip_ids().any(|id| id == tip));
    }
    let complete = quest_label(&clients[0].front, "quests.label_complete", "quests.complete");
    let cursor = clients[0].received.len();
    answer(clients[0], &viewer, &complete);
    step_until(clients, "tip is queued on the done QuestUpdate", |[a, b, _]| {
        let done = a
            .received
            .iter()
            .skip(cursor)
            .any(|message| quest_is(message, quest, QuestStatus::Done));
        assert_eq!(
            a.front.queued_tip_ids().filter(|id| *id == tip).count(),
            usize::from(done),
            "tip {tip} queue on quest {quest} done={done}"
        );
        assert!(!b.front.queued_tip_ids().any(|id| id == tip));
        done
    })
    .await;
    assert_eq!(seen(&mut clients[0].front, tip), 1);
    quest_result(clients, cursor, quest, QuestStatus::Done).await;
    step_until(clients, "configured tip is drawn", |[a, _, _]| {
        a.front.visible_tip() == Some(tip)
    })
    .await;
    let mut draw = UiDrawList::default();
    clients[0].front.draw_ui(&mut draw);
    let colour = clients[0]
        .front
        .content
        .profile
        .int("blc.tips.colour")
        .unwrap_or(0xffff_ff00) as u32;
    assert!(
        draw.quads.first().is_some_and(|quad| {
            matches!(quad.texture, UiTexture::GlyphAtlas(_))
                && quad.colour >> 24 > 0
                && quad.colour & 0xff_ffff == colour & 0xff_ffff
        }),
        "the tip must contribute glyphs to the HUD draw list"
    );
    step_until(clients, "the single tip leaves the queue", |[a, b, _]| {
        assert!(!b.front.queued_tip_ids().any(|id| id == tip));
        !a.front.queued_tip_ids().any(|id| id == tip)
    })
    .await;
    assert_eq!(seen(&mut clients[1].front, tip), 0);
    eprintln!(
        "T-NQS-18 tip: A killed {kills} monsters, quest {quest} went done, tip {tip} drew once and was seen only by A"
    );
}

fn quest_label(front: &FrontRuntime, key: &str, fallback: &str) -> String {
    front.content.profile.str(key).unwrap_or(fallback).into()
}

fn quest_is(message: &ServerMessage, quest: u32, status: QuestStatus) -> bool {
    matches!(message, ServerMessage::QuestUpdate { record, deleted: false, .. } if record.quest == quest && record.status == status)
}

fn viewer_for(message: &ServerMessage, quest: u32) -> bool {
    matches!(message, ServerMessage::NpcDialog { quest: Some(row), style: DialogStyle::Viewer, .. } if row.quest == quest)
}

async fn quest_result(clients: &mut Seats<'_, '_>, from: usize, quest: u32, status: QuestStatus) {
    reply(
        clients,
        from,
        "quest transaction result",
        |message| match message {
            ServerMessage::QuestResult { quest: id, code, .. } if *id == quest => {
                assert_eq!(*code, QuestCode::Ok);
                true
            }
            _ => false,
        },
    )
    .await;
    assert!(
        clients[0]
            .received
            .iter()
            .skip(from)
            .any(|message| quest_is(message, quest, status))
    );
}

fn select_contracts(a: &mut LiveSession<'_>, menu: u16) {
    let table = a
        .front
        .content
        .tables
        .get("npc_menus")
        .expect("NPC menu table missing");
    let row = table.get(u32::from(menu)).unwrap();
    let Some(Value::List(choices)) = row.get("choices") else {
        panic!("expected native NPC menu choices")
    };
    let choice = choices
        .iter()
        .find(|choice| matches!(field(choice, "action"), Value::Enum { name: "quests", .. }))
        .expect("native NPC menu does not offer quests");
    let Some(Value::Str(window)) = row.get("window") else {
        panic!("missing native NPC menu window")
    };
    let Value::Str(control) = field(choice, "control") else {
        panic!("missing native NPC menu control")
    };
    let point = centre(
        window_ref(&a.front, window)
            .tree
            .visible_nodes()
            .find_map(|(_, node)| (node.control_id == *control).then_some(node.rect))
            .unwrap(),
    );
    click(a, point, MouseButton::Left);
}

async fn equip(server: &Server, clients: &mut Seats<'_, '_>, weapon: u32) {
    let content = server.content();
    let tables = &content.tables;
    let rows = resolve_rows(
        tables.get(items::ITEMS).expect("item table missing"),
        tables.get(items::ITEM_VARIANTS).map(AsRef::as_ref),
        content
            .profile
            .int(items::VARIANT_DIVISOR)
            .unwrap_or(0)
            .try_into()
            .unwrap(),
        content.profile.str(items::MISSING_VARIANT) == Some("base"),
        weapon,
    )
    .expect("CS_M10_EXIT_WEAPON must resolve to an item");
    let Some(Value::List(slots)) = rows.base.get("slots") else {
        panic!("weapon has no equipment slots")
    };
    let hands = tables.get(items::EQUIPMENT_SLOTS).map_or_else(
        || {
            vec![
                u64::from(items::DEFAULT_RIGHT_HAND),
                u64::from(items::DEFAULT_LEFT_HAND),
            ]
        },
        |table| {
            ["right_hand", "left_hand"]
                .iter()
                .filter_map(|role| {
                    table
                        .rows()
                        .find(
                            |row| matches!(row.get("role"), Some(Value::Enum { name, .. }) if name == *role),
                        )
                        .map(|row| number(row.get("id")))
                })
                .collect()
        },
    );
    let slot = hands
        .into_iter()
        .find(|id| slots.contains(&Value::UInt(*id)))
        .expect("weapon needs a hand slot");
    let cursor = clients[0].received.len();
    gm(clients, format!("equip {slot} {weapon} {A}")).await;
    reply(clients, cursor, "A equips the configured weapon", |message| {
        matches!(message, ServerMessage::InventoryUpdate { reason: InventoryReason::Gm, changes, .. }
            if changes.iter().any(|change| u64::from(change.pos.index) == slot
                && change.inst.as_ref().is_some_and(|item| item.item == weapon)))
    })
    .await;
}

fn seen(front: &mut FrontRuntime, tip: u32) -> usize {
    front
        .settings_store()
        .effective("state.tips_seen")
        .and_then(|setting| setting.value.as_array())
        .into_iter()
        .flatten()
        .filter(|value| value.as_integer() == Some(i64::from(tip)))
        .count()
}

async fn check_scene(clients: &mut Seats<'_, '_>, zone: u16, npc: Npc, scene: u32) {
    assert!(
        clients[0]
            .front
            .content
            .tables
            .get("story_scenes")
            .and_then(|table| table.get(scene))
            .is_some(),
        "missing story_scenes row {scene}"
    );
    visit(clients, zone, npc).await;
    let b_start = clients[1].received.len();
    let a_start = talk(clients[0], npc);
    let mut response = dialogue(clients, a_start, npc).await;
    if matches!(response, ServerMessage::NpcQuestList { .. }) {
        let cursor = clients[0].received.len();
        choose_quest(clients[0], &response, 0);
        response = dialogue(clients, cursor, npc).await;
    }
    if !matches!(response, ServerMessage::StoryScene { .. }) {
        let label = var::<String>("SCENE_LABEL").unwrap_or_else(|| "exit.scene".into());
        answer(clients[0], &response, &label);
    }
    step_until(clients, "A opens the story scene", |[a, b, _]| {
        assert!(!b.front.scene_active(), "B started A's scene");
        a.front.scene_open()
    })
    .await;
    let scene_ids = |messages: &[ServerMessage]| {
        messages
            .iter()
            .filter_map(|message| match message {
                ServerMessage::StoryScene { scene } => Some(*scene),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(scene_ids(clients[0].received.get(a_start..).unwrap()), [scene]);
    for window in ["story_top", "story_bottom"] {
        assert!(window_ref(&clients[0].front, window).visible());
        assert!(!window_ref(&clients[1].front, window).visible());
    }
    tap(clients[0], KeyCode::Escape, NamedKey::Escape);
    step_until(clients, "A closes the story scene", |[a, b, _]| {
        assert!(!b.front.scene_active());
        !a.front.scene_active()
    })
    .await;
    assert!(scene_ids(clients[1].received.get(b_start..).unwrap()).is_empty());
    eprintln!("T-NQS-18 scene: A opened scene {scene} through NPC interaction and B received no scene");
}

fn field<'a>(value: &'a Value<'a>, name: &str) -> &'a Value<'a> {
    value
        .record_fields()
        .unwrap()
        .find_map(|(key, value)| (key == name).then_some(value))
        .unwrap()
}

fn number(value: Option<Value<'_>>) -> u64 {
    let Some(Value::UInt(value)) = value else {
        panic!("expected a numeric profile column")
    };
    value
}

fn window_ref<'a>(front: &'a FrontRuntime, name: &str) -> &'a UiWindow {
    let windows = &front.ui.windows;
    windows
        .window(
            windows
                .named_window(name)
                .unwrap_or_else(|| panic!("missing window {name}")),
        )
        .unwrap()
}

fn control<'a>(front: &'a FrontRuntime, name: &str, role: &str) -> &'a UiNode {
    let window = window_ref(front, name);
    let id = front
        .hud()
        .unwrap()
        .m10_control(name, role)
        .unwrap_or_else(|| panic!("missing {name}/{role}"));
    assert!(
        window.visible() && window.tree.is_visible(id),
        "{name}/{role} is hidden"
    );
    window.tree.node(id).unwrap()
}

fn centre([l, t, r, b]: [i32; 4]) -> [f64; 2] {
    [f64::from(l + r) * 0.5, f64::from(t + b) * 0.5]
}

fn click(a: &mut LiveSession<'_>, [x, y]: [f64; 2], button: MouseButton) {
    let position = CursorPosition { x, y };
    a.front.queue_input(InputEvent::CursorMoved(position));
    for state in [Pressed, Released] {
        a.front.queue_input(InputEvent::MouseButton {
            button,
            state,
            position,
            synthetic: false,
        });
        a.step();
    }
}

fn click_control(a: &mut LiveSession<'_>, name: &str, role: &str) {
    click(a, centre(control(&a.front, name, role).rect), MouseButton::Left);
}

async fn dismiss_arrival_story(client: &mut LiveSession<'_>) {
    let windows = &client.front.ui.windows;
    let Some(story) = windows.named_window("story_bottom") else {
        return;
    };
    let window = windows.window(story).unwrap();
    if client.front.story_overlay_skippable() {
        let point = centre(window.rect());
        click(client, point, MouseButton::Left);
    } else if !window.visible() {
        return;
    }
    // NQP-051 keeps the other windows hidden through the closing fade.
    step_until(&mut [client], "arrival story fade completes", |[client]| {
        !client.front.ui.windows.window(story).unwrap().visible()
    })
    .await;
}

fn tap(a: &mut LiveSession<'_>, code: KeyCode, key: NamedKey) {
    for state in [Pressed, Released] {
        a.key(code, LogicalKey::Named(key), state);
        a.step();
    }
}

async fn select_map_page(a: &mut LiveSession<'_>, requested: Option<u16>) -> u16 {
    let window = a
        .front
        .ui
        .windows
        .named_window(MAP)
        .expect("release must provide a world map");
    let sent = a.sent_m10.borrow().len();
    let received = a.received.len();
    a.front.ui.windows.show(window, false);
    a.step();
    wait_for_map_overlay(a, sent, received).await;
    let rows = a
        .front
        .content
        .tables
        .get("world_map_pages")
        .expect("world map page table missing");
    let mut pages: Vec<_> = rows
        .rows()
        .map(|row| {
            let world = matches!(row.get("kind"), Some(Value::Enum { name: "world", .. }));
            (
                !world,
                number(row.get("list_order")),
                number(row.get("id")) as u16,
            )
        })
        .filter(|(regional, order, _)| !regional || *order != 0)
        .collect();
    pages.sort_unstable();
    let page = requested.unwrap_or_else(|| {
        pages
            .iter()
            .find(|(regional, _, _)| *regional)
            .expect("no regional map page")
            .2
    });
    let index = pages
        .iter()
        .position(|&(regional, _, id)| regional && id == page)
        .expect("world map page must be a listed regional page");
    click_control(a, MAP, "btn_page_list");
    let selected = |front: &FrontRuntime| {
        let ControlState::List(list) = &control(front, MAP, "grp_page_list/list_pages").control else {
            panic!("expected the world map page list");
        };
        list.selected()
            .expect("the page list must select the current page")
    };
    let current = selected(&a.front);
    if current == index {
        click_control(a, MAP, "btn_page_list");
    } else {
        for _ in 0..(index + pages.len() - current) % pages.len() {
            tap(a, KeyCode::ArrowDown, NamedKey::ArrowDown);
        }
        assert_eq!(selected(&a.front), index, "map page {page} was not selected");
        let point = selected_page_point(a);
        let sent = a.sent_m10.borrow().len();
        let received = a.received.len();
        for _ in 0..2 {
            click(a, point, MouseButton::Left);
        }
        wait_for_map_overlay(a, sent, received).await;
    }
    let map = window_ref(&a.front, MAP);
    let popup = a.front.hud().unwrap().m10_control(MAP, "grp_page_list").unwrap();
    assert!(!map.tree.is_visible(popup), "world map page list stayed open");
    page
}

fn selected_page_point(a: &mut LiveSession<'_>) -> [f64; 2] {
    let node = control(&a.front, MAP, "grp_page_list/list_pages");
    let ControlState::List(list) = &node.control else {
        panic!("expected the world map page list")
    };
    let [left, top, right, bottom] = node.rect.map(|coordinate| coordinate as f32);
    let colour = list.selection_colour.unwrap_or(0xff00_ff00);
    let mut draw = UiDrawList::default();
    a.front.draw_ui(&mut draw);
    // The list draws the selected row's outline at its actual font size and scale.
    let [_, row_top, _, row_bottom] = draw
        .quads
        .iter()
        .find_map(|quad| {
            let [l, t, r, b] = quad.rect;
            (quad.texture == UiTexture::Solid
                && quad.colour == colour
                && l == left
                && r == left + 1.0
                && t >= top
                && b <= bottom)
                .then_some(quad.rect)
        })
        .expect("selected map page must be visible in the list");
    [
        f64::from(left + right) * 0.5,
        f64::from(row_top + row_bottom) * 0.5,
    ]
}

async fn wait_for_map_overlay(a: &mut LiveSession<'_>, sent: usize, received: usize) {
    // A map with a war overlay blocks input until the server supplies its snapshot.
    let war = a
        .sent_m10
        .borrow()
        .iter()
        .skip(sent)
        .find_map(|request| match request {
            m10::ClientMessage::WarInfoRequest { war } => Some(*war),
            _ => None,
        });
    if let Some(war) = war {
        step_until(&mut [a], "world map overlay is ready for input", |[a]| {
            a.received
                .iter()
                .skip(received)
                .any(|message| matches!(message, ServerMessage::WarObjectives { war: id, .. } if *id == war))
        })
        .await;
    }
}

struct Note {
    page: u16,
    image: String,
    point: [f64; 2],
    rect: [f32; 4],
}

fn draw_note(a: &mut LiveSession<'_>, image: &str, [x, y]: [f64; 2]) -> Vec<[f32; 4]> {
    let mut draw = UiDrawList::default();
    a.front.draw_ui(&mut draw);
    draw.quads
        .into_iter()
        .filter_map(|quad| {
            let [l, t, r, b] = quad.rect.map(f64::from);
            (matches!(&quad.texture, UiTexture::Asset(id) | UiTexture::MappedAsset { id, .. } if id == image)
                && ((l + r) * 0.5 - x).abs() < 1.0
                && ((t + b) * 0.5 - y).abs() < 1.0)
                .then_some(quad.rect)
        })
        .collect()
}

async fn place_note(a: &mut LiveSession<'_>) -> Note {
    let page = select_map_page(a, var("MAP_PAGE")).await;
    let kind: u8 = var("NOTE_KIND").unwrap_or(0);
    let (image, button) = a
        .front
        .content
        .profile
        .list("hlp.world_map.note_kinds")
        .unwrap_or_default()
        .iter()
        .find_map(|row| {
            let ProfileValue::Record(fields) = row else {
                return None;
            };
            if fields.get("kind") != Some(&ProfileValue::Int(kind.into())) {
                return None;
            }
            let ProfileValue::Str(image) = fields.get("image")? else {
                return None;
            };
            let ProfileValue::Str(button) = fields.get("button")? else {
                return None;
            };
            Some((image.clone(), button.clone()))
        })
        .expect("expected the configured map note kind");
    let point = centre(control(&a.front, MAP, "area_notes").rect);
    assert!(draw_note(a, &image, point).is_empty());
    click(a, point, MouseButton::Left);
    a.front
        .queue_input(InputEvent::Text(TextEvent::Chars(NOTE.into())));
    a.step();
    assert_eq!(
        control(&a.front, MAP, "grp_note_edit/edit_note").text.as_deref(),
        Some(NOTE)
    );
    if kind != 0 {
        click_control(a, MAP, "grp_note_edit/btn_kind");
        let role = if button.contains('/') {
            button
        } else {
            format!("grp_kind/{button}")
        };
        click_control(a, MAP, &role);
    }
    click_control(a, MAP, "grp_note_edit/btn_save");
    let [rect]: [[f32; 4]; 1] = draw_note(a, &image, point)
        .try_into()
        .expect("exactly one note marker at the input point");
    let notes = a
        .front
        .settings_store()
        .effective("state.map_notes")
        .and_then(|setting| setting.value.as_array())
        .unwrap();
    assert!(
        notes.iter().any(
            |note| note.get("page").and_then(toml::Value::as_integer) == Some(i64::from(page))
                && note.get("text").and_then(toml::Value::as_str) == Some(NOTE)
        )
    );
    Note {
        page,
        image,
        point,
        rect,
    }
}
