use std::collections::BTreeMap;

use cs_client::session::{
    messages::ServerMessage,
    social::{ClanWarKind, ClanWarPhase},
};
use cs_formats::layout;
use cs_platform::input::{
    ButtonState::{Pressed, Released},
    CursorPosition, InputEvent, KeyCode, LogicalKey, MouseButton, NamedKey, TextEvent,
};
use cs_profile::{MANIFEST_ID, ProfileSource, engine};
use cs_server::server::Server;
use cs_storage::{
    CharacterState, NewCharacter, PasswordHashConfig, SqliteStorage, Storage, clans, password,
    world::{WorldRequest, WorldResponse},
};
use cs_ui::message_box::BoxStyle;

use super::{
    fixture::{FIRST_ZONE, PASSWORD, WAIT, WORLD, release_with_roles, server_config},
    harness::{LiveSession, Presentation, client_source, step_until, step_until_with_dialogs},
};

const CHALLENGE: &str = "clans.war.challenge";
const STATE: &str = "clans.war.state";
const WAITING: &str = "clans.war.waiting";

fn seed_chief(storage: &SqliteStorage, name: &str, clan_name: &str, x: f32) {
    let hash = password::hash(
        PASSWORD,
        &PasswordHashConfig {
            memory_kib: 19_456,
            iterations: 1,
            ..Default::default()
        },
    )
    .unwrap();
    let account = storage.create_account(name, &hash).unwrap();
    let character = storage
        .create_character(&NewCharacter {
            account_id: account.id,
            world: WORLD,
            slot: 0,
            name: name.into(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: vec![0, 0],
            state: CharacterState {
                level: 3,
                zone: FIRST_ZONE,
                position: [x, 0.0, 48.0],
                hp: 100,
                ..Default::default()
            },
        })
        .unwrap();
    let reply = storage
        .world_request(&WorldRequest::Clan(Box::new(clans::Request::Create {
            world: WORLD,
            clan: clans::Clan::new(1, clan_name.into(), character.id, 1, 5, 1),
            chief: clans::Member {
                clan: 0,
                character: character.id,
                name: name.into(),
                level: 3,
                class: 1,
                duty: 1,
                joined: 1,
                donated: 0,
                last_online: 1,
            },
            payment: None,
        })))
        .unwrap();
    assert!(matches!(reply, WorldResponse::Clan(clans::Response::Created(_))));
}

fn command(client: &mut LiveSession<'_>, text: &str) {
    let enter = |client: &mut LiveSession<'_>| {
        for state in [Pressed, Released] {
            client.key(KeyCode::Enter, LogicalKey::Named(NamedKey::Enter), state);
            client.step();
        }
    };
    enter(client);
    client
        .front
        .queue_input(InputEvent::Text(TextEvent::Chars(text.into())));
    client.step();
    enter(client);
}

#[tokio::test]
async fn clan_chiefs_declare_answer_and_see_war_begin() {
    let (dir, config) = server_config();
    release_with_roles(&dir.path().join("content"), |_| {}, &BTreeMap::new());
    let storage = SqliteStorage::open_default(&config.storage.path).unwrap();
    seed_chief(&storage, "Aster", "Cobalt", 48.0);
    seed_chief(&storage, "Basil", "Amber", 49.0);
    drop(storage);
    let server = Server::start(config).await.unwrap();

    let mut source = client_source(
        "cmd.list = [{word='hud.fixture.declare',action='social',arg='clan_war'}]",
        r#"
"hud.fixture.declare" = "declare"
"hud.fixture.begun" = "War with {clan} has begun ({wins}/{losses})"
"hud.fixture.chief_required" = "Choose a chief"
"#,
    )
    .with(
        "strings/en/clans.toml",
        r#"
"clans.war.war.question" = "Accept a challenge from {name} of {clan}?"
"clans.war.war.waiting" = "Waiting for {clan}"
"#,
    )
    .with(
        MANIFEST_ID,
        "name='live-clans'\nversion='1.0.0'\nprofile_api='1.18'\n[parts]\nvalues=['hud','effects','social']",
    )
    .with(
        "profile/social.toml",
        r#"
[clans.war]
checks = [{kind='war',fail_when='!clan_chief | !me:in_clan',text='hud.fixture.chief_required'}]
states = [{kind='war',state='begun',text='hud.fixture.begun',show='box'}]
"#,
    );
    let mut message = layout::read(&source.read("ui/message.cslayout", 32768).unwrap()).unwrap();
    let mut cancel = message
        .root
        .children
        .iter()
        .find(|node| node.id == "no")
        .unwrap()
        .clone();
    cancel.id = "cancel".into();
    message.root.children.push(cancel);
    source.insert("ui/message.cslayout", layout::write(&message).unwrap());
    let presentation = Presentation::new();
    let mut aster = LiveSession::enter(&server, &source, &presentation, "Aster").await;
    let mut basil = LiveSession::enter(&server, &source, &presentation, "Basil").await;
    step_until(
        &mut [&mut aster, &mut basil],
        "both chiefs are visible",
        |[a, b]| {
            a.front.world_entities().unwrap().get(b.own()).is_some()
                && b.front.world_entities().unwrap().get(a.own()).is_some()
        },
    )
    .await;
    command(&mut aster, "/declare Basil");
    step_until_with_dialogs(
        &mut [&mut aster, &mut basil],
        "pending war and challenge prompt",
        WAIT,
        &[CHALLENGE, WAITING],
        |[a, b]| {
            a.received.iter().any(|message| {
                matches!(
                    message,
                    ServerMessage::ClanWarState {
                        kind: ClanWarKind::War,
                        state: ClanWarPhase::Pending,
                        ..
                    }
                )
            }) && b
                .front
                .ui
                .messages
                .focused()
                .is_some_and(|dialog| dialog.request().role == CHALLENGE)
        },
    )
    .await;

    let waiting = aster.front.ui.messages.focused().unwrap();
    assert_eq!(waiting.request().role, WAITING);
    assert_eq!(waiting.request().style, BoxStyle::Cancel);
    assert_eq!(waiting.request().text, "Waiting for Amber");
    let dialog = basil.front.ui.messages.focused().unwrap();
    assert_eq!(dialog.request().style, BoxStyle::YesNo);
    assert_eq!(dialog.request().text, "Accept a challenge from Aster of Cobalt?");
    let yes = engine::front::screen_path(&basil.front.content.profile, "message_box", "yes").unwrap();
    let [l, t, r, b] = dialog
        .tree
        .node(dialog.tree.find(yes.split('/')).unwrap())
        .unwrap()
        .rect;
    let position = CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    };
    basil.front.queue_input(InputEvent::CursorMoved(position));
    for state in [Pressed, Released] {
        basil.front.queue_input(InputEvent::MouseButton {
            button: MouseButton::Left,
            state,
            position,
            synthetic: false,
        });
        basil.step();
    }

    step_until_with_dialogs(
        &mut [&mut aster, &mut basil],
        "war begun for both chiefs",
        WAIT,
        &[STATE, WAITING],
        |clients| {
            clients.iter().all(|client| {
                client.received.iter().any(|message| {
                    matches!(
                        message,
                        ServerMessage::ClanWarState {
                            kind: ClanWarKind::War,
                            state: ClanWarPhase::Begun,
                            ..
                        }
                    )
                })
            })
        },
    )
    .await;
    for (client, opponent) in [(&aster, "Amber"), (&basil, "Cobalt")] {
        assert!(
            client
                .front
                .state()
                .boxes
                .iter()
                .all(|dialog| dialog.role == STATE)
        );
        let dialog = client.front.ui.messages.focused().unwrap();
        assert_eq!(dialog.request().role, STATE);
        assert_eq!(dialog.request().style, BoxStyle::Ok);
        assert_eq!(
            dialog.request().text,
            format!("War with {opponent} has begun (0/0)")
        );
    }
    server.shutdown().await.unwrap();
}
