use std::{collections::BTreeMap, fs};

use cs_client::session::{
    messages::ServerMessage,
    social::{ClanWarKind, ClanWarPhase, SocialAction, SocialCode},
};
use cs_formats::layout::{self, registry};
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

fn seed_chief(storage: &SqliteStorage, name: &str, clan_name: &str, x: f32, money: u64) {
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
                money,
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
                note: String::new(),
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
    seed_chief(&storage, "Aster", "Cobalt", 48.0, 0);
    seed_chief(&storage, "Basil", "Amber", 49.0, 0);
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
        "name='live-clans'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','social']",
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

const SYMBOL_CONFIRM: &str = "clans.symbol.confirm";
const SYMBOL_RESULT: &str = "clans.result";
const SYMBOL_FEE: u64 = 5_000_000;

/// An uncompressed 24-bit BMP of one colour (CSC-083), stored bottom-up in BGR order.
fn bmp24(size: u32, [r, g, b]: [u8; 3]) -> Vec<u8> {
    let pixels = size * size * 3;
    let mut bmp = b"BM".to_vec();
    for field in [54 + pixels, 0, 54, 40, size, size] {
        bmp.extend_from_slice(&field.to_le_bytes());
    }
    bmp.extend_from_slice(&1u16.to_le_bytes());
    bmp.extend_from_slice(&24u16.to_le_bytes());
    bmp.extend_from_slice(&[0; 24]);
    bmp.extend([b, g, r].repeat((size * size) as usize));
    bmp
}

/// A window of one column of controls, each `(id, kind lines)`.
fn column_layout(controls: &[(&str, &str)]) -> Vec<u8> {
    let mut text = "format=1\ndesign_size=[1024,768]\n[root]\nkind='window'\nrect=[0,0,200,160]\n".to_owned();
    for (index, (id, kind)) in controls.iter().enumerate() {
        let top = 5 + 30 * index;
        text += &format!(
            "[[root.children]]\nid='{id}'\nrect=[10,{top},190,{}]\n{kind}\n",
            top + 25
        );
    }
    layout::write(&layout::read(text.as_bytes()).unwrap())
        .unwrap()
        .into_bytes()
}

fn visible_window<'a>(client: &'a LiveSession<'_>, name: &str) -> Option<&'a cs_ui::windows::UiWindow> {
    client
        .front
        .ui
        .windows
        .visible()
        .find_map(|(_, window)| (window.name() == name).then_some(window))
}

fn press_at(client: &mut LiveSession<'_>, [l, t, r, b]: [i32; 4]) {
    let position = CursorPosition {
        x: f64::from(l + r) / 2.0,
        y: f64::from(t + b) / 2.0,
    };
    client.front.queue_input(InputEvent::CursorMoved(position));
    for state in [Pressed, Released] {
        client.front.queue_input(InputEvent::MouseButton {
            button: MouseButton::Left,
            state,
            position,
            synthetic: false,
        });
        client.step();
    }
}

fn click_control(client: &mut LiveSession<'_>, window: &str, id: &str) {
    let tree = &visible_window(client, window)
        .unwrap_or_else(|| panic!("{window} is hidden"))
        .tree;
    let rect = tree.node(tree.find(id.split('/')).unwrap()).unwrap().rect;
    press_at(client, rect);
}

/// T-CSC-07 (CSC-083, CSC-084, CSC-002) against the server: the chief registers a 24-bit BMP from the source chooser
/// with a registration fee configured. The server's answer shows the `symbol_upload` `ok` result row as an OK box,
/// prints `clans.symbol.cost_line` with the fee it reports (Q-2176), and the uploaded pixels are cached as the new
/// version without asking for them.
#[tokio::test]
async fn t_csc_084_symbol_fee_registration_shows_its_box_money_line_and_cache() {
    let (dir, mut config) = server_config();
    // MSG-051 (Q-2175): `SymbolUpload` costs 5 tokens of the social bucket (burst 10), so it can follow its
    // `SymbolCheck` at once.
    config
        .limits
        .message_costs
        .insert(cs_net::limits::SYMBOL_UPLOAD_ID, 5);
    release_with_roles(
        &dir.path().join("content"),
        |files| {
            let manifest = files.get_mut(MANIFEST_ID).unwrap();
            *manifest = std::str::from_utf8(manifest)
                .unwrap()
                .replace("\"logout\"", "\"logout\", \"social\"")
                .into_bytes();
            files.insert(
                "profile/social.toml".into(),
                format!("[clans]\nsymbol.cost = {SYMBOL_FEE}\n").into_bytes(),
            );
        },
        &BTreeMap::new(),
    );
    let storage = SqliteStorage::open_default(&config.storage.path).unwrap();
    seed_chief(&storage, "Aster", "Cobalt", 48.0, SYMBOL_FEE + 1_234);
    drop(storage);
    let server = Server::start(config).await.unwrap();

    let mut source = client_source(
        "cmd.list = [{word='hud.fixture.crest',action='social',arg='symbol'}]",
        "\"hud.fixture.crest\" = \"crest\"\n",
    )
    .with(
        "strings/en/clans.toml",
        r#"
"clans.symbol.confirm" = "Register this symbol?"
"clans.fixture.symbol_ok" = "Successfully registered the symbol."
"clans.fixture.symbol_failed" = "The symbol was refused."
"clans.fixture.symbol_fee" = "Lost {amount} Coins."
"#,
    )
    .with(
        MANIFEST_ID,
        "name='live-clans'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['hud','effects','social']",
    )
    .with(
        "profile/social.toml",
        r#"
[clans]
symbol.cost_line = "clans.fixture.symbol_fee"
symbol.sources = [
  { button = "btn_bmp", label_controls = [], file = "symbol.bmp" },
  { button = "btn_tga", label_controls = [], file = "symbol.tga" },
]
[social]
results = [
  { action = "symbol_upload", code = "ok", text = "clans.fixture.symbol_ok", show = "box" },
  { action = "symbol_upload", code = "*", text = "clans.fixture.symbol_failed", show = "box" },
  { action = "symbol_check", code = "*", text = "clans.fixture.symbol_failed", show = "box" },
]
"#,
    );
    let mut windows = String::from_utf8(
        source
            .read(registry::ASSET_ID, cs_profile::MAX_FILE_BYTES)
            .unwrap(),
    )
    .unwrap();
    let button = "kind='button'";
    let area = "kind='area'\narea_kind=0";
    for (name, controls) in [
        (
            "symbol_source",
            vec![("btn_bmp", button), ("btn_tga", button), ("btn_cancel", button)],
        ),
        (
            "symbol_preview",
            vec![("area_crest", area), ("btn_ok", button), ("btn_cancel", button)],
        ),
        (
            "symbol_preview_char",
            vec![("area_chr", area), ("btn_ok", button), ("btn_cancel", button)],
        ),
    ] {
        let path = format!("ui/clans/{name}.cslayout");
        windows += &format!("\n[{name}]\nlayout = {path:?}\nplace = 'centre'\n");
        source.insert(&path, column_layout(&controls));
    }
    source.insert(registry::ASSET_ID, windows.into_bytes());

    let folders = tempfile::tempdir().unwrap();
    let settings = folders.path().join("settings");
    let cache = folders.path().join("cache");
    fs::create_dir_all(settings.join("symbols")).unwrap();
    fs::write(settings.join("symbols/symbol.bmp"), bmp24(32, [90, 60, 30])).unwrap();
    let presentation = Presentation::new();
    let mut chief =
        LiveSession::enter_with_symbols(&server, &source, &presentation, "Aster", [&settings, &cache]).await;
    let clan_of = |client: &LiveSession<'_>| {
        client.received.iter().rev().find_map(|message| match message {
            ServerMessage::ClanInfo { clan: Some(clan), .. } => Some((clan.id, clan.symbol)),
            _ => None,
        })
    };
    step_until(&mut [&mut chief], "the chief's clan record", |[client]| {
        clan_of(client).is_some()
    })
    .await;
    let (clan, version) = clan_of(&chief).unwrap();
    assert_eq!(version, 0);

    command(&mut chief, "/crest");
    step_until(&mut [&mut chief], "the symbol source chooser", |[client]| {
        visible_window(client, "symbol_source").is_some()
    })
    .await;
    click_control(&mut chief, "symbol_source", "btn_bmp");
    step_until(&mut [&mut chief], "the symbol preview", |[client]| {
        client.front.wait_symbol_jobs();
        visible_window(client, "symbol_preview").is_some()
    })
    .await;
    click_control(&mut chief, "symbol_preview", "btn_ok");
    step_until(&mut [&mut chief], "the character preview", |[client]| {
        visible_window(client, "symbol_preview_char").is_some()
    })
    .await;
    click_control(&mut chief, "symbol_preview_char", "btn_ok");
    step_until_with_dialogs(
        &mut [&mut chief],
        "the registration question",
        WAIT,
        &[SYMBOL_CONFIRM],
        |[client]| {
            client
                .front
                .ui
                .messages
                .focused()
                .is_some_and(|dialog| dialog.request().role == SYMBOL_CONFIRM)
        },
    )
    .await;
    let dialog = chief.front.ui.messages.focused().unwrap();
    assert_eq!(dialog.request().text, "Register this symbol?");
    let yes = engine::front::screen_path(&chief.front.content.profile, "message_box", "yes").unwrap();
    let rect = dialog
        .tree
        .node(dialog.tree.find(yes.split('/')).unwrap())
        .unwrap()
        .rect;
    press_at(&mut chief, rect);
    step_until_with_dialogs(
        &mut [&mut chief],
        "the registration's answer",
        WAIT,
        &[SYMBOL_CONFIRM, SYMBOL_RESULT],
        |[client]| {
            client.received.iter().any(|message| {
                matches!(
                    message,
                    ServerMessage::SocialResult {
                        action: SocialAction::SymbolUpload,
                        ..
                    }
                )
            })
        },
    )
    .await;
    let answer = chief
        .received
        .iter()
        .find_map(|message| match message {
            ServerMessage::SocialResult {
                action: SocialAction::SymbolUpload,
                code,
                amount,
                ..
            } => Some((*code, *amount)),
            _ => None,
        })
        .unwrap();
    assert_eq!(answer, (SocialCode::Ok, Some(SYMBOL_FEE)));
    // CSS-086: the fee, the new version and the event come before the result.
    assert_eq!(clan_of(&chief), Some((clan, 1)));

    // CSC-002: the `symbol_upload` `ok` row's text in an OK box.
    let boxes = &chief.front.state().boxes;
    assert!(
        boxes.iter().any(|posted| posted.role == SYMBOL_RESULT),
        "no result box: {boxes:?}"
    );
    let dialog = chief.front.ui.messages.focused().unwrap();
    assert_eq!(dialog.request().role, SYMBOL_RESULT);
    assert_eq!(dialog.request().style, BoxStyle::Ok);
    assert_eq!(dialog.request().text, "Successfully registered the symbol.");
    // Q-2176: the fee the result reports, in `social.fail_colour`.
    let lines: Vec<_> = chief
        .front
        .hud()
        .unwrap()
        .lines()
        .iter()
        .map(|line| (line.text.clone(), line.colour))
        .collect();
    assert!(
        lines.contains(&("Lost 5000000 Coins.".to_owned(), 0xffff_3b3b)),
        "{lines:?}"
    );
    // CSC-084: the uploaded pixels are the new version's cache entry.
    chief.front.wait_symbol_jobs();
    let cached = cache.join(format!("symbols/{WORLD}/{clan}_1.png"));
    assert_eq!(
        image::load_from_memory_with_format(&fs::read(&cached).unwrap(), image::ImageFormat::Png)
            .unwrap()
            .into_rgba8()
            .into_raw(),
        [90, 60, 30, 255].repeat(32 * 32),
        "{}",
        cached.display()
    );
    server.shutdown().await.unwrap();
}
