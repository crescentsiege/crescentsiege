#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use cs_client::front::{
    SessionPort,
    messages::*,
    session::SessionEvent,
    stub::{StubConfig, StubPort},
};

fn port(answer: &str) -> StubPort {
    let stub = format!(
        "account = {{ name='test', password='fixture' }}\nworlds = [{{ id=1, name='Test' }}]\n{answer}"
    );
    StubConfig::parse(stub.as_bytes())
        .unwrap()
        .into_port(3, ":")
        .unwrap()
}

fn request(port: &mut StubPort, role: SessionRole, message: ClientMessage) -> ServerMessage {
    port.connect(role, "fixture", 1).unwrap();
    assert_eq!(port.poll(), Some(SessionEvent::Connected(role)));
    port.send(role, message).unwrap();
    let Some(SessionEvent::Message { role: from, message }) = port.poll() else {
        panic!("expected server message")
    };
    assert_eq!(from, role);
    message
}

fn hello(role: SessionRole) -> ClientMessage {
    ClientMessage::Hello {
        protocol: [1, 0],
        client_build: "fixture".into(),
        platform: ClientPlatform::Other,
        realm: "fixture".into(),
        role,
    }
}

fn login() -> ClientMessage {
    ClientMessage::Login {
        account: Credential("test".into()),
        password: Credential("fixture".into()),
    }
}

fn register() -> ClientMessage {
    ClientMessage::CreateAccount {
        account: Credential("new".into()),
        password: Credential("fixture".into()),
    }
}

fn create() -> ClientMessage {
    ClientMessage::CreateCharacter {
        slot: 0,
        name: "Tester".into(),
        nation: 1,
        race: 1,
        class: 1,
        appearance: vec![0, 0],
        stats: vec![],
    }
}

fn delete() -> ClientMessage {
    ClientMessage::DeleteCharacter {
        id: 1,
        confirm_name: "Tester".into(),
    }
}

#[test]
fn t_gst_17_every_typed_answer_and_disconnect_reason_is_reachable() {
    use SessionRole::{Login, World};
    assert!(matches!(
        request(
            &mut port("[answers.hello_login]\nresult='ok'"),
            Login,
            hello(Login)
        ),
        ServerMessage::HelloOk { .. }
    ));
    for role in [Login, World] {
        let key = if role == Login {
            "hello_login"
        } else {
            "hello_world"
        };
        for (value, reason) in [
            ("version", HelloRejectReason::Version),
            ("realm", HelloRejectReason::Realm),
            ("maintenance", HelloRejectReason::Maintenance),
            ("full", HelloRejectReason::Full),
        ] {
            assert_eq!(
                request(
                    &mut port(&format!("[answers.{key}]\nresult='{value}'")),
                    role,
                    hello(role)
                ),
                ServerMessage::HelloReject {
                    reason,
                    min_client_build: None
                }
            );
        }
    }
    assert!(matches!(
        request(&mut port("[answers.login]\nresult='ok'"), Login, login()),
        ServerMessage::LoginOk { .. }
    ));
    for (value, reason) in [
        ("bad_credentials", LoginFailReason::BadCredentials),
        ("banned", LoginFailReason::Banned),
        ("already_online", LoginFailReason::AlreadyOnline),
        ("rate_limited", LoginFailReason::RateLimited),
        ("maintenance", LoginFailReason::Maintenance),
    ] {
        assert_eq!(
            request(
                &mut port(&format!("[answers.login]\nresult='{value}'")),
                Login,
                login()
            ),
            ServerMessage::LoginFail {
                reason,
                until: None,
                retry_after: None
            }
        );
    }
    for (value, result) in [
        ("ok", RegistrationResult::Ok),
        ("name_taken", RegistrationResult::NameTaken),
        ("name_invalid", RegistrationResult::NameInvalid),
        ("password_weak", RegistrationResult::PasswordWeak),
        ("disabled", RegistrationResult::Disabled),
        ("rate_limited", RegistrationResult::RateLimited),
    ] {
        assert_eq!(
            request(
                &mut port(&format!("[answers.register]\nresult='{value}'")),
                Login,
                register()
            ),
            ServerMessage::CreateAccountResult { result }
        );
    }
    for (value, expected) in [
        ("ok", CreateResult::Ok),
        ("name_taken", CreateResult::NameTaken),
        ("name_invalid", CreateResult::NameInvalid),
        ("slot_used", CreateResult::SlotUsed),
        ("not_allowed", CreateResult::NotAllowed),
        ("other", CreateResult::Other),
    ] {
        match request(
            &mut port(&format!("[answers.create]\nresult='{value}'")),
            World,
            create(),
        ) {
            ServerMessage::CreateCharacterResult { result, summary } => {
                assert_eq!(result, expected);
                assert_eq!(summary.is_some(), expected == CreateResult::Ok);
            }
            other => panic!("unexpected message {other:?}"),
        }
    }
    for (value, result) in [
        ("ok", DeleteResult::Ok),
        ("name_mismatch", DeleteResult::NameMismatch),
        ("not_found", DeleteResult::NotFound),
        ("level_too_high", DeleteResult::LevelTooHigh),
        ("not_allowed", DeleteResult::NotAllowed),
    ] {
        assert_eq!(
            request(
                &mut port(&format!("[answers.delete]\nresult='{value}'")),
                World,
                delete()
            ),
            ServerMessage::DeleteCharacterResult { result }
        );
    }
    for (value, reason) in [
        ("shutdown", DisconnectReason::Shutdown),
        ("kicked", DisconnectReason::Kicked),
        ("banned", DisconnectReason::Banned),
        ("duplicate_login", DisconnectReason::DuplicateLogin),
        ("protocol_error", DisconnectReason::ProtocolError),
        ("timeout", DisconnectReason::Timeout),
        ("version", DisconnectReason::Version),
        ("maintenance", DisconnectReason::Maintenance),
        ("other", DisconnectReason::Other),
    ] {
        let mut port = port(&format!("[answers.select]\ndisconnect='{value}'"));
        assert_eq!(
            request(&mut port, World, ClientMessage::SelectCharacter { id: 1 }),
            ServerMessage::Disconnect { reason, detail: None }
        );
        assert_eq!(port.poll(), Some(SessionEvent::Closed(World)));
    }
    for role in [Login, World] {
        let key = if role == Login {
            "connect_login"
        } else {
            "connect_world"
        };
        let mut port = port(&format!("[answers.{key}]\nresult='failed'"));
        port.connect(role, "fixture", 1).unwrap();
        assert!(
            matches!(port.poll(), Some(SessionEvent::ConnectionFailed { role: from, .. }) if from == role)
        );
    }
    assert_eq!(
        request(
            &mut port("[answers.logout]\nresult='countdown'\nseconds=3"),
            World,
            ClientMessage::Logout
        ),
        ServerMessage::LogoutCountdown { seconds: 3 }
    );
}

#[test]
fn t_gst_17_all_requests_can_drop_and_delay_connections() {
    use SessionRole::{Login, World};
    let requests = [
        ("hello_login", Login, hello(Login)),
        ("hello_world", World, hello(World)),
        ("login", Login, login()),
        ("register", Login, register()),
        ("server_list", Login, ClientMessage::ServerListRequest),
        ("select_server", Login, ClientMessage::SelectServer { world: 1 }),
        (
            "ticket",
            World,
            ClientMessage::Ticket {
                ticket: Ticket([0; 32]),
            },
        ),
        ("create", World, create()),
        ("delete", World, delete()),
        ("select", World, ClientMessage::SelectCharacter { id: 1 }),
        ("zone_ready", World, ClientMessage::ZoneReady { zone: 1 }),
        (
            "return_to_character_select",
            World,
            ClientMessage::ReturnToCharacterSelect,
        ),
        ("logout", World, ClientMessage::Logout),
        (
            "disconnect",
            World,
            ClientMessage::Disconnect {
                reason: DisconnectReason::Other,
                detail: None,
            },
        ),
    ];
    for (key, role, message) in requests {
        let mut port = port(&format!("[answers.{key}]\ndrop=true\ndelay=2"));
        port.connect(role, "fixture", 1).unwrap();
        assert_eq!(port.poll(), Some(SessionEvent::Connected(role)));
        port.send(role, message).unwrap();
        assert_eq!(port.poll(), None, "{key}");
        port.advance(1.99);
        assert_eq!(port.poll(), None, "{key}");
        port.advance(2.0);
        assert_eq!(port.poll(), Some(SessionEvent::Closed(role)), "{key}");
        assert!(port.send(role, hello(role)).is_err(), "{key}");
    }
    let mut port = port("[answers.connect_login]\ndrop=true\ndelay=1\n[answers.connect_world]\ndelay=0.5");
    port.connect(Login, "fixture", 1).unwrap();
    port.connect(World, "fixture", 1).unwrap();
    assert_eq!(port.poll(), None);
    port.advance(1.0);
    assert_eq!(port.poll(), Some(SessionEvent::Connected(World)));
    assert_eq!(port.poll(), Some(SessionEvent::Closed(Login)));
}

#[test]
fn t_gst_17_parses_ref_018_character_and_refuses_unknown_answers() {
    let valid = r#"
account = { name = "tester", password = "fixture", nation = 1 }
notices = [{ title = "Test", text = "A synthetic notice" }]
last_winner = 1
[[groups]]
name = "A"
worlds = [{ id = 1, name = "World", band = "medium", status = "open" }]
[[characters]]
slot = 0
name = "Tester"
nation = 1
race = 1
class = 1
level = 3
zone = 12
appearance = [2, 3]
equipment = [[0, 101], 102]
"#;
    let mut stub = StubConfig::parse(valid.as_bytes())
        .unwrap()
        .into_port_with_item_slots(3, ":", |item| {
            assert_eq!(item, 102);
            vec![0, 1, 2]
        })
        .unwrap();
    assert_eq!(stub.notices(), &[("Test".into(), "A synthetic notice".into())]);
    let ServerMessage::ServerList { worlds, .. } =
        request(&mut stub, SessionRole::Login, ClientMessage::ServerListRequest)
    else {
        panic!()
    };
    assert_eq!(worlds[0].name, "A:World");
    assert_eq!(worlds[0].population, Population::Medium);
    let ServerMessage::CharacterList { slots } = request(
        &mut stub,
        SessionRole::World,
        ClientMessage::ReturnToCharacterSelect,
    ) else {
        panic!()
    };
    let character = slots[0].as_ref().unwrap();
    assert_eq!(character.level, 3);
    assert_eq!(character.zone, 12);
    assert_eq!(character.appearance, [2, 3]);
    assert_eq!(
        character.equipment,
        [
            EquippedItem { slot: 0, item: 101 },
            EquippedItem { slot: 1, item: 102 }
        ]
    );

    for key in [
        "connect_login",
        "connect_world",
        "hello_login",
        "hello_world",
        "login",
        "register",
        "server_list",
        "select_server",
        "ticket",
        "create",
        "delete",
        "select",
        "zone_ready",
        "return_to_character_select",
        "logout",
        "disconnect",
    ] {
        let invalid = format!("[answers.{key}]\nresult = 'unknown'");
        assert!(StubConfig::parse(invalid.as_bytes()).is_err(), "{key}");
    }
    for invalid in [
        "[answers.bogus]\nresult='ok'",
        "[answers.login]\ndisconnect='bogus'",
        "[answers.login]\nresult='ok'\ndrop=true",
        "[answers.login]\ndelay=nan",
        "[answers.select]\nlevel=1",
    ] {
        assert!(StubConfig::parse(invalid.as_bytes()).is_err(), "{invalid}");
    }
}

/// A synthetic item catalog with variant divisor 1000 under the given missing-variant policy.
fn item_content(policy: &str) -> cs_client::front::roles::FrontContent {
    use cs_formats::table::{NoResolver, SourceFormat, source};
    use cs_profile::engine::items::{ITEM_VARIANTS, ITEMS, ITEMS_PROFILE};
    use cs_profile::engine::{engine_tables, profile_schema};
    use cs_profile::{MemorySource, Profile, ProfileSource, compiled_table_id};

    let mut assets = MemorySource::new()
        .with(
            "profile/profile.toml",
            "name = 'synthetic-items'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = ['items']\n",
        )
        .with(
            ITEMS_PROFILE,
            format!("variant_divisor = 1000\nmissing_variant = '{policy}'"),
        );
    let profile = Profile::load(&assets, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
    for (name, rows) in [
        (
            ITEMS,
            "[[row]]\nid = 5000\nname = 'item.a'\nvariant_set = 3\nslots = [4, 6]\n[[row]]\nid = 6000\nname = 'item.b'\nslots = [2]\n",
        ),
        (ITEM_VARIANTS, "[[row]]\nid = 3007\n"),
    ] {
        let bytes = source::compile_format(
            profile.tables().schema(name).unwrap(),
            &format!("tables/{name}.toml"),
            rows.as_bytes(),
            SourceFormat::Toml,
            &NoResolver,
            &source::SourceOptions {
                table_name: Some(name.to_owned()),
                ..Default::default()
            },
        )
        .unwrap_or_else(|errors| panic!("{errors:?}"))
        .bytes;
        assets.insert(compiled_table_id(name), bytes);
    }
    let mut content = cs_client::front::roles::FrontContent::empty(profile.clone()).unwrap();
    for name in [ITEMS, ITEM_VARIANTS] {
        let source: &dyn ProfileSource = &assets;
        content
            .tables
            .insert(name.to_owned(), profile.tables().open_from(source, name).unwrap());
    }
    content
}

#[test]
fn t_gst_17_bare_equipment_resolves_full_item_numbers_through_variants() {
    // REF-018: a bare item number is a full number (ITM-001); its slots come from the base row.
    let content = item_content("base");
    assert_eq!(content.item_slots(5007), [4, 6]);
    assert_eq!(content.item_slots(5000), [4, 6]);
    // A missing variant row resolves to the base row under `missing_variant = base` (ITM-002).
    assert_eq!(content.item_slots(5123), [4, 6]);
    assert_eq!(content.item_slots(6000), [2]);
    // No variant set: only variant 0 is known; unknown bases and 0 have no slots.
    assert!(content.item_slots(6001).is_empty());
    assert!(content.item_slots(7000).is_empty());
    assert!(content.item_slots(0).is_empty());

    let strict = item_content("unknown");
    assert_eq!(strict.item_slots(5007), [4, 6]);
    assert!(strict.item_slots(5123).is_empty());

    let stub = r#"
[[characters]]
slot = 0
name = "Tester"
nation = 1
race = 1
class = 1
level = 3
zone = 12
appearance = [0, 0]
equipment = [[4, 9000], 5123, 6000]
"#;
    let full = stub.replace("6000]", "6000, 5007]");
    assert!(
        StubConfig::parse(full.as_bytes())
            .unwrap()
            .into_port_with_item_slots(3, ":", |item| content.item_slots(item))
            .is_err(),
        "no free slot is left for the second item"
    );
    let mut port = StubConfig::parse(stub.as_bytes())
        .unwrap()
        .into_port_with_item_slots(3, ":", |item| content.item_slots(item))
        .unwrap();
    let ServerMessage::CharacterList { slots } = request(
        &mut port,
        SessionRole::World,
        ClientMessage::ReturnToCharacterSelect,
    ) else {
        panic!()
    };
    assert_eq!(
        slots[0].as_ref().unwrap().equipment,
        [
            EquippedItem { slot: 4, item: 9000 },
            EquippedItem { slot: 6, item: 5123 },
            EquippedItem { slot: 2, item: 6000 },
        ]
    );
}
