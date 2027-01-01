use cs_proto::*;
use proptest::prelude::*;

fn text(bound: usize) -> impl Strategy<Value = String> {
    prop::collection::vec(any::<char>(), 0..=bound / 4).prop_map(|chars| chars.into_iter().collect())
}

fn world() -> impl Strategy<Value = WorldSummary> {
    (
        any::<u16>(),
        text(32),
        prop_oneof![
            Just(WorldPopulation::Low),
            Just(WorldPopulation::Medium),
            Just(WorldPopulation::High),
            Just(WorldPopulation::Full)
        ],
        prop_oneof![
            Just(WorldStatus::Open),
            Just(WorldStatus::Locked),
            Just(WorldStatus::Maintenance)
        ],
        any::<u8>(),
    )
        .prop_map(|(id, name, population, status, characters)| WorldSummary {
            id,
            name,
            population,
            status,
            characters,
        })
}

fn ruler() -> impl Strategy<Value = RulerSummary> {
    (any::<u16>(), any::<u8>(), text(32), text(256)).prop_map(|(world, nation, name, introduction)| {
        RulerSummary {
            world,
            nation,
            name,
            introduction,
        }
    })
}

fn disconnect_reason() -> impl Strategy<Value = DisconnectReason> {
    prop_oneof![
        Just(DisconnectReason::Shutdown),
        Just(DisconnectReason::Kicked),
        Just(DisconnectReason::Banned),
        Just(DisconnectReason::DuplicateLogin),
        Just(DisconnectReason::ProtocolError),
        Just(DisconnectReason::Timeout),
        Just(DisconnectReason::Version),
        Just(DisconnectReason::Maintenance),
        Just(DisconnectReason::Other),
    ]
}

fn extensions() -> impl Strategy<Value = ExtensionList> {
    prop::collection::btree_map("[ -~]{0,32}", (any::<u16>(), any::<u16>()), 0..=32).prop_map(|entries| {
        entries
            .into_iter()
            .map(|(name, (major, minor))| Extension {
                name,
                version: ProtocolVersion { major, minor },
            })
            .collect()
    })
}

proptest! {
    #[test]
    fn t_msg_01_connection_round_trips(
        (major, minor, client_build, platform, realm, role) in (
            any::<u16>(),
            any::<u16>(),
            text(32),
            prop_oneof![Just(Platform::Windows), Just(Platform::Linux), Just(Platform::Macos), Just(Platform::Other)],
            text(40),
            prop_oneof![Just(Role::Login), Just(Role::World)],
        ),
        (realm_name, content_release, release_hash, motd) in (
            text(64),
            any::<u64>(),
            prop::collection::vec(any::<u8>(), 0..=32),
            prop::option::of(text(128)),
        ),
        (reason, min_client_build) in (
            prop_oneof![Just(HelloRejectReason::Version), Just(HelloRejectReason::Realm), Just(HelloRejectReason::Maintenance), Just(HelloRejectReason::Full)],
            prop::option::of(text(32)),
        ),
        (ping, pong, disconnect, detail) in (any::<u32>(), any::<u32>(), disconnect_reason(), prop::option::of(text(128))),
        (message_text, args, style) in (
            text(128),
            prop::collection::vec(text(64), 0..=8),
            prop_oneof![Just(SystemMessageStyle::Chat), Just(SystemMessageStyle::Box), Just(SystemMessageStyle::Banner)],
        ),
        offered in extensions(),
        selected in extensions(),
        registration in any::<bool>(),
    ) {
        let protocol = ProtocolVersion { major, minor };
        let disconnect = Disconnect { reason: disconnect, detail };
        let client = [
            ClientMessage::Hello(Hello { protocol, client_build, platform, realm, role, extensions: offered }),
            ClientMessage::Ping(Ping { value: ping }),
            ClientMessage::Pong(Pong { value: pong }),
            ClientMessage::Disconnect(disconnect.clone()),
        ];
        let server = [
            ServerMessage::HelloOk(HelloOk { protocol, realm_name, content_release, release_hash, motd, extensions: selected, registration }),
            ServerMessage::HelloReject(HelloReject { reason, min_client_build }),
            ServerMessage::Ping(Ping { value: ping }),
            ServerMessage::Pong(Pong { value: pong }),
            ServerMessage::Disconnect(disconnect),
            ServerMessage::SystemMessage(SystemMessage { text: message_text, args, style }),
        ];
        let all_states = [
            SessionState::Hello, SessionState::Login, SessionState::ServerSelect, SessionState::Ticket,
            SessionState::CharacterSelect, SessionState::Entering, SessionState::InWorld, SessionState::ZoneLoading,
        ];
        for message in client {
            let body = message.encode(0)?;
            prop_assert!(body.len() <= message.max_body_len());
            prop_assert!(message.reliable());
            prop_assert_eq!(message.class(), MessageClass::Other);
            prop_assert_eq!(message.states(), all_states.as_slice());
            prop_assert_eq!(ClientMessage::decode(message.id(), &body, 0)?, message);
        }
        for message in server {
            let body = message.encode(0)?;
            prop_assert!(body.len() <= message.max_body_len());
            prop_assert!(message.reliable());
            prop_assert_eq!(message.class(), MessageClass::Other);
            prop_assert_eq!(message.states(), all_states.as_slice());
            prop_assert_eq!(ServerMessage::decode(message.id(), &body, 0)?, message);
        }
    }

    #[test]
    fn t_msg_01_login_round_trips(
        (account, password, new_account, new_password) in (text(32), text(128), text(32), text(128)),
        (account_id, gm_level, reason, until, retry_after) in (
            any::<u64>(), any::<u8>(),
            prop_oneof![Just(LoginFailReason::BadCredentials), Just(LoginFailReason::Banned), Just(LoginFailReason::AlreadyOnline), Just(LoginFailReason::RateLimited), Just(LoginFailReason::Maintenance)],
            prop::option::of(any::<u64>()), prop::option::of(any::<u32>()),
        ),
        result in prop_oneof![Just(CreateAccountReason::Ok), Just(CreateAccountReason::NameTaken), Just(CreateAccountReason::NameInvalid), Just(CreateAccountReason::PasswordWeak), Just(CreateAccountReason::Disabled), Just(CreateAccountReason::RateLimited)],
        (worlds, rulers) in (
            prop::collection::btree_map(any::<u16>(), world(), 0..=8)
                .prop_map(|worlds| worlds.into_iter().map(|(id, world)| WorldSummary { id, ..world }).collect()),
            prop::option::of(prop::collection::btree_map((any::<u16>(), any::<u8>()), ruler(), 0..=8)
                .prop_map(|rulers| rulers.into_iter().map(|((world, nation), ruler)| RulerSummary { world, nation, ..ruler }).collect())),
        ),
        (world, ticket, host, port, expires_in) in (
            any::<u16>(), prop::collection::vec(any::<u8>(), 0..=32), text(253), any::<u16>(), any::<u16>(),
        ),
    ) {
        let client = [
            ClientMessage::Login(Login { account, password }),
            ClientMessage::CreateAccount(CreateAccount { account: new_account, password: new_password }),
            ClientMessage::ServerListRequest(ServerListRequest {}),
            ClientMessage::SelectServer(SelectServer { world }),
        ];
        let server = [
            ServerMessage::LoginOk(LoginOk { account_id, gm_level }),
            ServerMessage::LoginFail(LoginFail { reason, until, retry_after }),
            ServerMessage::CreateAccountResult(CreateAccountResult { result }),
            ServerMessage::ServerList(ServerList { worlds, rulers }),
            ServerMessage::WorldTicket(WorldTicket { ticket, host, port, expires_in }),
        ];
        let states = [SessionState::Login, SessionState::ServerSelect];
        for message in client {
            let body = message.encode(0)?;
            prop_assert!(body.len() <= message.max_body_len());
            prop_assert!(message.reliable());
            prop_assert_eq!(message.class(), MessageClass::Other);
            prop_assert_eq!(message.states(), states.as_slice());
            prop_assert_eq!(ClientMessage::decode(message.id(), &body, 0)?, message);
        }
        for message in server {
            let body = message.encode(0)?;
            prop_assert!(body.len() <= message.max_body_len());
            prop_assert!(message.reliable());
            prop_assert_eq!(message.class(), MessageClass::Other);
            prop_assert_eq!(message.states(), states.as_slice());
            prop_assert_eq!(ServerMessage::decode(message.id(), &body, 0)?, message);
        }
    }
}

#[test]
fn t_msg_02_undefined_or_wrong_direction_ids_are_refused() {
    const CLIENT: &[u16] = &[
        1, 4, 5, 6, 0x0101, 0x0104, 0x0106, 0x0108, 0x0201, 0x0203, 0x0205, 0x0207, 0x0209, 0x020a, 0x020b,
        0x0301, 0x030b, 0x030c, 0x030f, 0x0401, 0x0405, 0x0501, 0x0502, 0x0503, 0x0506, 0x0508, 0x0601,
        0x0703, 0x0704, 0x0705, 0x0706, 0x0708, 0x0709, 0x0711, 0x0713, 0x0721, 0x0723, 0x0724, 0x0726,
        0x0727, 0x0740, 0x0742, 0x0744, 0x0746, 0x0747, 0x0751, 0x0760, 0x0801, 0x0802, 0x0803, 0x0804,
        0x0805, 0x0806, 0x0807, 0x0808, 0x0a02, 0x0a04, 0x0a05, 0x0a07, 0x0a14, 0x0a19, 0x0a1b, 0x0a23,
        0x0a30, 0x0a32, 0x0a37, 0x0a38, 0x0a39, 0x0a3a, 0x0a40, 0x0a50, 0x0a52, 0x0a53, 0x0a55, 0x0a57,
        0x0b01, 0x0b03, 0x0b05, 0x0b06, 0x0b07, 0x0b08, 0x0b09, 0x0b0a, 0x0b0b, 0x0b10, 0x0b12, 0x0b13,
        0x0b20, 0x0b22, 0x0b23, 0x0b24, 0x0b30, 0x0b32, 0x0b33, 0x0b34, 0x0b35, 0x0b37, 0x0b40, 0x0b42,
        0x0b43, 0x0b50, 0x0b52, 0x0b53, 0x0b54, 0x0c10, 0x0c12, 0x0c13, 0x0c15, 0x0c16, 0x0c21, 0x0c23,
        0x0c25, 0x0c26, 0x0c27, 0x0c30, 0x0c31, 0x0c32, 0x0c33, 0x0c34, 0x0c35, 0x0c41, 0x0c50, 0x0e01,
        0x0e03, 0x0906, 0x090a, 0x090c, 0x090e, 0x0f01, 0x0f02, 0x0f03, 0x0f04, 0x0f05, 0x0f08, 0x0f0a,
        0x0f0b, 0x0f20, 0x0f22, 0x0f24, 0x1002, 0x1003, 0x1011, 0x1013, 0x1014, 0x1040, 0x1042, 0x1043,
        0x1044, 0x1101, 0x1103, 0x1104, 0x1105, 0x0d05, 0x0d23, 0x0d28, 0x0d30, 0x0d32, 0x0d33, 0x0d35,
        0x0d36, 0x0d3a, 0x0d3c, 0x0d3d, 0x0d40, 0x0d43, 0x0d45, 0x0d47, 0x0d51, 0x0d53, 0x0d55, 0x0d57,
        0x0d59, 0x0d71, 0x0d75,
    ];
    const SERVER: &[u16] = &[
        2, 3, 4, 5, 6, 7, 0x0102, 0x0103, 0x0105, 0x0107, 0x0109, 0x0202, 0x0204, 0x0206, 0x0208, 0x020c,
        0x020d, 0x0302, 0x0303, 0x0304, 0x0305, 0x0306, 0x0307, 0x0308, 0x0309, 0x030a, 0x030d, 0x030e,
        0x0310, 0x0311, 0x0312, 0x0402, 0x0403, 0x0404, 0x0504, 0x0505, 0x0507, 0x0509, 0x0602, 0x0701,
        0x0702, 0x0707, 0x0710, 0x0712, 0x0714, 0x0715, 0x0720, 0x0722, 0x0725, 0x0727, 0x0730, 0x0741,
        0x0743, 0x0745, 0x0750, 0x0752, 0x0753, 0x0810, 0x0811, 0x0812, 0x0813, 0x0814, 0x0815, 0x0816,
        0x0817, 0x0818, 0x0819, 0x081a, 0x081b, 0x081c, 0x0a01, 0x0a03, 0x0a05, 0x0a06, 0x0a15, 0x0a18,
        0x0a1a, 0x0a1c, 0x0a20, 0x0a21, 0x0a22, 0x0a24, 0x0a25, 0x0a26, 0x0a31, 0x0a33, 0x0a34, 0x0a35,
        0x0a36, 0x0a3b, 0x0a3c, 0x0a3d, 0x0a3e, 0x0a3f, 0x0a41, 0x0a42, 0x0a51, 0x0a54, 0x0a56, 0x0a58,
        0x0b02, 0x0b04, 0x0b0c, 0x0b0d, 0x0b0e, 0x0b0f, 0x0b11, 0x0b21, 0x0b25, 0x0b31, 0x0b36, 0x0b41,
        0x0b44, 0x0b51, 0x0b55, 0x0b60, 0x0c01, 0x0c02, 0x0c11, 0x0c14, 0x0c17, 0x0c20, 0x0c22, 0x0c24,
        0x0c36, 0x0c37, 0x0c38, 0x0c40, 0x0c51, 0x0e02, 0x0e04, 0x0901, 0x0902, 0x0903, 0x0904, 0x0905,
        0x0907, 0x0908, 0x0909, 0x090b, 0x090d, 0x0f06, 0x0f07, 0x0f09, 0x0f0c, 0x0f21, 0x0f23, 0x0f25,
        0x1001, 0x1003, 0x1010, 0x1012, 0x1014, 0x1020, 0x1041, 0x1045, 0x1046, 0x1102, 0x1120, 0x0d01,
        0x0d02, 0x0d03, 0x0d04, 0x0d06, 0x0d07, 0x0d08, 0x0d0a, 0x0d0b, 0x0d10, 0x0d20, 0x0d21, 0x0d22,
        0x0d24, 0x0d29, 0x0d31, 0x0d34, 0x0d37, 0x0d38, 0x0d39, 0x0d3b, 0x0d3c, 0x0d3e, 0x0d41, 0x0d42,
        0x0d44, 0x0d46, 0x0d47, 0x0d50, 0x0d52, 0x0d54, 0x0d56, 0x0d58, 0x0d5a, 0x0d70, 0x0d72, 0x0d73,
        0x0d74, 0x0d76, 0x1030,
    ];
    assert_eq!(ClientMessage::IDS, CLIENT);
    assert_eq!(ServerMessage::IDS, SERVER);
    for id in 0..=u16::MAX {
        let refused = DecodeError {
            id,
            reason: WireError::UnknownMessage,
        };
        assert_eq!(client_message_info(id).is_some(), CLIENT.contains(&id));
        assert_eq!(server_message_info(id).is_some(), SERVER.contains(&id));
        if !CLIENT.contains(&id) {
            assert_eq!(ClientMessage::decode(id, &[], 0).unwrap_err(), refused);
        }
        if !SERVER.contains(&id) {
            assert_eq!(ServerMessage::decode(id, &[], 0).unwrap_err(), refused);
        }
    }
}

#[test]
fn t_ver_01_extensions_negotiate_same_major_and_lower_minor() {
    let extension = |name: &str, major, minor| Extension {
        name: name.into(),
        version: ProtocolVersion { major, minor },
    };
    let server = [
        extension("higher-client", 2, 3),
        extension("lower-client", 8, 10),
        extension("Major", 2, 0),
        extension("CASE", 2, 0),
        extension("server-only", 1, 0),
    ];
    let client = [
        extension("lower-client", 8, 4),
        extension("higher-client", 2, 7),
        extension("Major", 3, 0),
        extension("case", 2, 0),
        extension("client-only", 1, 0),
    ];
    assert_eq!(
        shared_extensions(&server, &client).unwrap(),
        [extension("higher-client", 2, 3), extension("lower-client", 8, 4)],
    );
    assert!(shared_extensions(&[], &client).unwrap().is_empty());
    let duplicate = [extension("repeat", 2, 3), extension("repeat", 4, 5)];
    assert!(shared_extensions(&duplicate, &client).is_err());
    assert!(shared_extensions(&[], &duplicate).is_err());
}

/// Q-1666: `registration` is `HelloOk`'s last field, one `bool` byte after the extensions.
#[test]
fn msg_001_hello_ok_carries_extensions_after_motd_then_registration() {
    let hello = ServerMessage::HelloOk(HelloOk {
        protocol: PROTOCOL_VERSION,
        realm_name: "R".into(),
        content_release: 0x1234,
        release_hash: vec![0xFE, 0xDC],
        motd: None,
        extensions: vec![Extension {
            name: "x".into(),
            version: ProtocolVersion {
                major: 0x1234,
                minor: 0x5678,
            },
        }],
        registration: true,
    });
    let base = [
        1, 0, 0, 0, 1, 0, b'R', 0x34, 0x12, 0, 0, 0, 0, 0, 0, 2, 0, 0xfe, 0xdc, 0, 1, 0, 1, 0, b'x', 0x34,
        0x12, 0x78, 0x56, 1,
    ];
    let minor = PROTOCOL_VERSION.minor;
    assert_eq!(hello.encode(minor).unwrap(), base);
    assert_eq!(ServerMessage::decode(hello.id(), &base, minor).unwrap(), hello);
    let extra = [base.as_slice(), &[0]].concat();
    assert_eq!(
        ServerMessage::decode(hello.id(), &extra, minor).unwrap_err(),
        DecodeError {
            id: hello.id(),
            reason: WireError::TrailingBytes { remaining: 1 }
        },
    );
}

#[test]
fn ver_007_extension_wire_bounds_and_duplicate_names() {
    let requests = |extensions: ExtensionList| {
        let hello = ClientMessage::Hello(Hello {
            protocol: PROTOCOL_VERSION,
            client_build: String::new(),
            platform: Platform::Linux,
            realm: String::new(),
            role: Role::Login,
            extensions: extensions.clone(),
        });
        let ok = ServerMessage::HelloOk(HelloOk {
            protocol: PROTOCOL_VERSION,
            realm_name: String::new(),
            content_release: 0,
            release_hash: Vec::new(),
            motd: None,
            extensions,
            registration: false,
        });
        (hello, ok)
    };
    let full: ExtensionList = (0..32)
        .map(|index| Extension {
            name: format!("{index:032}"),
            version: ProtocolVersion {
                major: 2,
                minor: index,
            },
        })
        .collect();
    let (hello, ok) = requests(full.clone());
    assert_eq!(
        ClientMessage::decode(hello.id(), &hello.encode(7).unwrap(), 8).unwrap(),
        hello
    );
    assert_eq!(
        ServerMessage::decode(ok.id(), &ok.encode(7).unwrap(), 8).unwrap(),
        ok
    );
    let (hello, ok) = requests(vec![full[0].clone(); 33]);
    for error in [hello.encode(0).unwrap_err(), ok.encode(0).unwrap_err()] {
        assert_eq!(error.reason, WireError::Bound { actual: 33, max: 32 });
    }
    let (hello, ok) = requests(vec![Extension {
        name: "z".repeat(33),
        ..full[0].clone()
    }]);
    for error in [hello.encode(0).unwrap_err(), ok.encode(0).unwrap_err()] {
        assert_eq!(error.reason, WireError::Bound { actual: 33, max: 32 });
    }

    let (hello, ok) = requests(Vec::new());
    for (id, mut body) in [
        (hello.id(), hello.encode(0).unwrap()),
        (ok.id(), ok.encode(0).unwrap()),
    ] {
        let decode = |body: &[u8]| {
            if id == hello.id() {
                ClientMessage::decode(id, body, 0).map(drop)
            } else {
                ServerMessage::decode(id, body, 0).map(drop)
            }
        };
        // `HelloOk` ends with its `registration` byte after the extensions (Q-1666); keep it
        // aside and put it back after each crafted list.
        let tail = body.split_off(body.len() - if id == ok.id() { 1 } else { 0 });
        let start = body.len() - 2;
        body.truncate(start);
        assert!(matches!(
            decode(&body).unwrap_err().reason,
            WireError::Truncated { .. }
        ));
        let with = |list: &[u8]| [body.as_slice(), list, tail.as_slice()].concat();
        let too_many = with(&[33, 0]);
        assert_eq!(
            decode(&too_many).unwrap_err().reason,
            WireError::Bound { actual: 33, max: 32 }
        );
        let long_name = with(&[1, 0, 33, 0, b'x', 0, 0, 0, 0]);
        assert_eq!(
            decode(&long_name).unwrap_err().reason,
            WireError::Bound { actual: 33, max: 32 }
        );
        let different_case = with(&[2, 0, 1, 0, b'x', 1, 0, 2, 0, 1, 0, b'X', 3, 0, 4, 0]);
        assert!(decode(&different_case).is_ok());
        let non_ascii = with(&[1, 0, 2, 0, 0xc3, 0xa9, 1, 0, 2, 0]);
        assert!(matches!(
            decode(&non_ascii).unwrap_err().reason,
            WireError::InvalidField {
                field: "extensions",
                ..
            }
        ));
        let duplicate = with(&[2, 0, 1, 0, b'x', 1, 0, 2, 0, 1, 0, b'x', 3, 0, 4, 0]);
        let allocations = allocation_counter::measure(|| {
            assert_eq!(
                decode(&duplicate).unwrap_err().reason,
                WireError::InvalidField {
                    field: "extensions",
                    reason: "duplicate extension name"
                },
            );
        });
        assert_eq!(allocations.count_total, 0);
    }
}

#[test]
fn lim_011_ses_030_metadata_available_by_id() {
    let login = client_message_info(0x0101).unwrap();
    assert_eq!(
        login,
        MessageInfo {
            id: 0x0101,
            name: "Login",
            states: &[SessionState::Login, SessionState::ServerSelect],
            reliable: true,
            class: MessageClass::Other,
            since: 0,
            max_body_len: 164,
        }
    );
    assert!(server_message_info(login.id).is_none());
    assert_eq!(client_message_info(4), server_message_info(4));
    let id = 0x0105;
    let info = server_message_info(id).unwrap();
    assert_eq!(info.name, "CreateAccountResult");
    let message = ServerMessage::decode(id, &[1], info.since).unwrap();
    assert_eq!(
        message,
        ServerMessage::CreateAccountResult(CreateAccountResult {
            result: CreateAccountReason::NameTaken,
        })
    );
    assert_eq!(info.id, message.id());
    assert_eq!(info.states, message.states());
    assert_eq!(info.reliable, message.reliable());
    assert_eq!(info.class, message.class());
    assert_eq!(info.since, message.since());
    assert_eq!(info.max_body_len, message.max_body_len());
}

#[test]
fn net_020_encode_into_appends_and_rolls_back_on_error() {
    let minor: u16 = PROTOCOL_VERSION.negotiate(PROTOCOL_VERSION).unwrap().minor;
    let mut out = vec![0xaa, 0xbb];
    let message = ClientMessage::Login(Login {
        account: "user".into(),
        password: "fixture".into(),
    });
    message.encode_into(&mut out, minor).unwrap();
    assert_eq!(&out[..2], [0xaa, 0xbb]);
    assert_eq!(&out[2..], message.encode(minor).unwrap());
    assert_eq!(
        ClientMessage::decode(message.id(), &out[2..], minor).unwrap(),
        message
    );
    let before = out.clone();
    let invalid = ClientMessage::Login(Login {
        account: "user".into(),
        password: "x".repeat(129),
    });
    let error = invalid.encode_into(&mut out, minor).unwrap_err();
    assert_eq!(
        error,
        EncodeError {
            id: invalid.id(),
            reason: WireError::Bound {
                actual: 129,
                max: 128
            }
        }
    );
    assert_eq!(out, before);

    let reply = ServerMessage::SystemMessage(SystemMessage {
        text: "announcement".into(),
        args: vec!["value".into()],
        style: SystemMessageStyle::Banner,
    });
    reply.encode_into(&mut out, minor).unwrap();
    assert_eq!(
        ServerMessage::decode(reply.id(), &out[before.len()..], minor).unwrap(),
        reply
    );
}

/// T-MSG-33 (`ServerList.rulers`): the list round-trips absent, empty and with its 512 entries
/// (one per world and nation, each introduction at its 256-byte bound); 513 is refused on encode.
#[test]
fn t_msg_33_server_list_rulers_absent_empty_and_full_round_trip() {
    let worlds = vec![WorldSummary {
        id: 1,
        name: "w".repeat(32),
        population: WorldPopulation::Full,
        status: WorldStatus::Open,
        characters: u8::MAX,
    }];
    let full: Vec<RulerSummary> = (0..512_u16)
        .map(|index| RulerSummary {
            world: index / 2,
            nation: (index % 2) as u8 + 1,
            name: format!("Ruler{index}"),
            introduction: "x".repeat(256),
        })
        .collect();
    for rulers in [None, Some(Vec::new()), Some(full.clone())] {
        let message = ServerMessage::ServerList(ServerList {
            worlds: worlds.clone(),
            rulers,
        });
        let body = message.encode(0).unwrap();
        assert!(body.len() <= message.max_body_len());
        assert_eq!(ServerMessage::decode(message.id(), &body, 0).unwrap(), message);
    }
    let mut over = full;
    over.push(RulerSummary {
        world: 999,
        nation: 1,
        name: "Ruler".to_owned(),
        introduction: String::new(),
    });
    assert!(
        ServerMessage::ServerList(ServerList {
            worlds,
            rulers: Some(over),
        })
        .encode(0)
        .is_err()
    );
}

/// TST-003: the `prelogin_decode` fuzz target's named seeds are real encoded pre-world client
/// messages (`id: u16`, minor, body) that decode and re-encode unchanged, and together they cover
/// every client message a stranger may send before entering a world.
#[test]
fn tst_003_prelogin_fuzz_seeds_are_encoded_pre_world_messages() {
    let pre_world = [
        SessionState::Hello,
        SessionState::Login,
        SessionState::ServerSelect,
        SessionState::Ticket,
    ];
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fuzz/corpus/prelogin_decode");
    let mut ids = Vec::new();
    for file in std::fs::read_dir(corpus).unwrap() {
        let file = file.unwrap();
        if !file.file_name().to_string_lossy().starts_with("prelogin_") {
            continue;
        }
        let bytes = std::fs::read(file.path()).unwrap();
        let [id_lo, id_hi, 0, body @ ..] = bytes.as_slice() else {
            panic!("invalid seed header: {:?}", file.file_name());
        };
        let id = u16::from_le_bytes([*id_lo, *id_hi]);
        assert_eq!(
            ClientMessage::decode(id, body, 0).unwrap().encode(0).unwrap(),
            body,
            "{:?}",
            file.file_name()
        );
        ids.push(id);
    }
    ids.sort_unstable();
    ids.dedup();
    let mut expected: Vec<u16> = ClientMessage::IDS
        .iter()
        .copied()
        .filter(|&id| {
            client_message_info(id)
                .is_some_and(|info| info.states.iter().any(|state| pre_world.contains(state)))
        })
        .collect();
    expected.sort_unstable();
    assert_eq!(ids, expected);
}
