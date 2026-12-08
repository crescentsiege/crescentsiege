use super::*;
use cs_client::session::{
    m13::{self, ClientMessage as Local, SaleKind, SealMode},
    messages::{ItemCode as LocalItemCode, Pos as LocalPos},
};

#[tokio::test]
async fn m13_net_session_maps_live_market_refusals() {
    let (_dir, server) = super::super::fixture::server_with_files(|files| {
        let manifest = files.get_mut("profile/profile.toml").unwrap();
        *manifest = std::str::from_utf8(manifest)
            .unwrap()
            .replace("\"logout\"", "\"logout\", \"stalls\", \"boards\"")
            .into_bytes();
        files.insert("profile/stalls.toml".into(), b"[mall]\nenabled = true\n".to_vec());
        files.insert(
            "profile/boards.toml".into(),
            b"[sale_board]\nenabled = true\nfees.sell = 1\n".to_vec(),
        );
        // BLS-050 (Q-1532): the server-marked keys live in profile/world/boards.toml.
        files.insert(
            "profile/world/boards.toml".into(),
            b"[sale_board]\nanywhere = true\n".to_vec(),
        );
    })
    .await;
    register(&server, &["Player"]).await;
    let mut port = NetSessionPort::new(ClientTls::dev_plaintext()).unwrap();
    world(&mut port, &server, "Player").await;
    let entry = enter(&mut port, "MarketHero").await;
    zone_entered(&mut port, entry.zone).await;

    // The character has no stall setup, mall session, or money for the board fee.
    for (seq, request, code) in [
        (
            1,
            Local::StallStart {
                seq: 1,
                title: "Items".into(),
            },
            LocalItemCode::WrongState,
        ),
        (
            2,
            Local::MallBuy {
                seq: 2,
                offer: 1,
                price: 1,
            },
            LocalItemCode::WrongState,
        ),
        (
            3,
            Local::SaleBoardRegister {
                seq: 3,
                kind: SaleKind::Sell,
                title: "Items".into(),
                memo: "For sale".into(),
                price: 1,
            },
            LocalItemCode::NotEnoughMoney,
        ),
    ] {
        port.send_m13(request).unwrap();
        assert_eq!(
            wait_for_world_message(&mut port, |msg| matches!(msg, WorldMessage::ItemResult { .. })).await,
            WorldMessage::ItemResult {
                seq,
                code,
                detail: None,
            },
        );
    }
    port.send_world(WorldRequest::ChatSend {
        channel: cs_client::session::messages::ChatChannel::Stall,
        to: None,
        text: "Items".into(),
    })
    .unwrap();
    // An advert without an open stall is dropped silently (MCS-040).
    port.send_world(WorldRequest::InventoryRequest).unwrap();
    let reply = wait_for_world_message(&mut port, |msg| {
        matches!(
            msg,
            WorldMessage::Inventory { .. } | WorldMessage::ChatReceive { .. } | WorldMessage::ChatFail { .. }
        )
    })
    .await;
    assert!(matches!(reply, WorldMessage::Inventory { .. }), "{reply:?}");
    port.close(WORLD_ROLE);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn m13_net_session_maps_live_item_extra_refusals() {
    let (_dir, server) = super::super::fixture::server_with_files(|files| {
        let manifest = files.get_mut("profile/profile.toml").unwrap();
        *manifest = std::str::from_utf8(manifest)
            .unwrap()
            .replace("\"logout\"", "\"logout\", \"item_extras\"")
            .into_bytes();
        files.insert(
            "profile/item_extras.toml".into(),
            b"[char_seal]\nenabled = true\n".to_vec(),
        );
    })
    .await;
    register(&server, &["Player"]).await;
    let mut port = NetSessionPort::new(ClientTls::dev_plaintext()).unwrap();
    world(&mut port, &server, "Player").await;
    let entry = enter(&mut port, "ItemHero").await;
    zone_entered(&mut port, entry.zone).await;

    // There is no form or fortune session, and the bag does not hold the requested seal serial.
    for (seq, request) in [
        (
            1,
            Local::FormChoose {
                seq: 1,
                token: 1,
                row: 1,
            },
        ),
        (
            2,
            Local::FortuneDraw {
                seq: 2,
                token: 1,
                pick: 0,
            },
        ),
        (
            3,
            Local::SealList {
                seq: 3,
                mode: SealMode::Seal,
                at: LocalPos { area: 1, index: 0 },
                serial: 1,
            },
        ),
    ] {
        port.send_m13(request).unwrap();
        assert_eq!(
            wait_for_world_message(&mut port, |msg| matches!(msg, WorldMessage::ItemResult { .. })).await,
            WorldMessage::ItemResult {
                seq,
                code: LocalItemCode::Stale,
                detail: None,
            },
        );
    }
    port.close(WORLD_ROLE);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn m13_live_companion_request_refusals() {
    let (_dir, server, mut viewer, mut port, entry) = two_clients().await;
    for (seq, command, stance) in [
        (1, m13::CompanionCommand::Stance, Some(m13::Stance::Rest)),
        (2, m13::CompanionCommand::Dismiss, None),
    ] {
        port.send_m13(Local::CompanionCommand {
            seq,
            companion: entry.entity,
            command,
            stance,
            target: None,
            status: None,
        })
        .unwrap();
        assert_eq!(
            wait_for_world_message(&mut port, |msg| matches!(
                msg,
                WorldMessage::CompanionCommandResult { .. }
            ))
            .await,
            WorldMessage::CompanionCommandResult {
                seq,
                companion: None,
                command,
                code: m13::CompanionCode::None,
                stance: None,
                detail: None,
            },
        );
    }
    port.send_m13(Local::FamiliarFeed {
        seq: 3,
        at: LocalPos {
            area: u8::MAX,
            index: u16::MAX,
        },
        serial: u64::MAX,
    })
    .unwrap();
    assert_eq!(
        wait_for_world_message(&mut port, |msg| matches!(
            msg,
            WorldMessage::FamiliarFeedResult { .. }
        ))
        .await,
        WorldMessage::FamiliarFeedResult {
            seq: 3,
            code: LocalItemCode::Stale,
            gain: 0,
            satiety: 0,
            detail: None,
        },
    );
    port.send_world(WorldRequest::InventoryRequest).unwrap();
    let next = wait_for_world_message(&mut port, |msg| {
        matches!(
            msg,
            WorldMessage::Inventory { .. }
                | WorldMessage::CompanionCommandResult { .. }
                | WorldMessage::FamiliarFeedResult { .. }
        )
    })
    .await;
    assert!(matches!(next, WorldMessage::Inventory { .. }), "{next:?}");
    viewer.close(WORLD_ROLE);
    port.close(WORLD_ROLE);
    server.shutdown().await.unwrap();
}

async fn m13_entering_bot(server: &Server, account: &str, name: &str, hp: u32) -> (Bot, u16) {
    let character = super::super::fixture::seed(server, account, name, [48.0, 0.0, 48.0], hp).await;
    let mut login = Bot::connect(server.login_addr().unwrap(), "localhost", BotTls::dev_plaintext())
        .await
        .unwrap();
    let hello = |role| Bot::hello_request("fixture", proto::Platform::Other, REALM, role);
    login.hello(hello(proto::Role::Login)).await.unwrap().unwrap();
    login.login(account, PASSWORD).await.unwrap().unwrap();
    let ticket = login.select_server(WORLD).await.unwrap();

    let mut bot = Bot::connect(
        server.world_addr(WORLD).unwrap(),
        "localhost",
        BotTls::dev_plaintext(),
    )
    .await
    .unwrap();
    bot.hello(hello(proto::Role::World)).await.unwrap().unwrap();
    bot.ticket(&ticket.ticket).await.unwrap();
    let entry = bot.select_character(character).await.unwrap();
    assert_eq!(entry.self_state.hp, hp);
    (bot, entry.zone)
}

// Shared by the bot and NetSessionPort tests. M13 now has live handlers for every request.
fn m13_stub_cases(
    _dead: bool,
) -> impl IntoIterator<Item = (proto::ClientMessage, Option<proto::ServerMessage>)> {
    []
}

fn send_stub_through_port(
    _port: &mut NetSessionPort,
    request: proto::ClientMessage,
) -> Result<(), cs_client::front::session::SessionError> {
    panic!("unexpected request in stub table: {request:?}")
}

// Construct the expected client message independently of the port's wire mapping.
fn expected_stub_world_message(reply: proto::ServerMessage) -> WorldMessage {
    panic!("unexpected reply in stub table: {reply:?}")
}

async fn next_stub_world_message(port: &mut NetSessionPort) -> WorldMessage {
    wait_for_world_message(port, |msg| {
        !matches!(
            msg,
            WorldMessage::FriendStatus { .. }
                | WorldMessage::BlockList { .. }
                | WorldMessage::MailNotify { .. }
        )
    })
    .await
}

#[tokio::test]
async fn m13_net_session_maps_stub_requests_and_replies_for_live_and_dead_players() {
    let (_dir, server) = server().await;
    for (account, name, hp) in [("Live", "LiveHero", 50), ("Dead", "DeadHero", 0)] {
        let id = super::super::fixture::seed(&server, account, name, [48.0, 0.0, 48.0], hp).await;
        let mut port = NetSessionPort::new(ClientTls::dev_plaintext()).unwrap();
        login_hello(&mut port, server.login_addr().unwrap()).await;
        port.send(LOGIN, credentials(account, PASSWORD)).unwrap();
        assert!(matches!(
            front(&mut port, LOGIN).await,
            ServerMessage::LoginOk { .. }
        ));
        port.send(LOGIN, ClientMessage::SelectServer { world: WORLD })
            .unwrap();
        let ServerMessage::WorldTicket {
            ticket,
            host,
            port: number,
            ..
        } = front(&mut port, LOGIN).await
        else {
            panic!("expected the world ticket for {account}");
        };
        port.close(LOGIN);
        connect(&mut port, WORLD_ROLE, &host, number).await;
        port.send(WORLD_ROLE, hello(WORLD_ROLE, REALM, [1, 0])).unwrap();
        assert!(matches!(
            front(&mut port, WORLD_ROLE).await,
            ServerMessage::HelloOk { .. }
        ));
        port.send(WORLD_ROLE, ClientMessage::Ticket { ticket }).unwrap();
        assert!(matches!(
            front(&mut port, WORLD_ROLE).await,
            ServerMessage::CharacterList { .. }
        ));
        port.send(WORLD_ROLE, ClientMessage::SelectCharacter { id })
            .unwrap();
        let SessionEvent::WorldMessage(WorldMessage::EnterWorld { zone, character, .. }) =
            next(&mut port).await
        else {
            panic!("expected EnterWorld for {name}");
        };
        assert_eq!((character.id, character.hp), (id, hp), "{name}");
        port.send(WORLD_ROLE, ClientMessage::ZoneReady { zone }).unwrap();
        zone_entered(&mut port, zone).await;
        if hp == 0 {
            // WLD-096 (Q-1474): a character saved dead enters dead and is told so once in the zone.
            let death = next_stub_world_message(&mut port).await;
            assert!(
                matches!(death, WorldMessage::Death { killer: None, .. }),
                "{account}: expected Death after zone entry, received {death:?}"
            );
        }

        for (request, reply) in m13_stub_cases(hp == 0) {
            let id = request.id();
            send_stub_through_port(&mut port, request)
                .unwrap_or_else(|error| panic!("{account} request {id:#06x}: {error:?}"));
            if let Some(reply) = reply {
                assert_eq!(
                    next_stub_world_message(&mut port).await,
                    expected_stub_world_message(reply),
                    "{account} request {id:#06x}"
                );
            }
        }

        // A duplicate result or a reply to a silent request would precede this inventory marker.
        port.send_world(WorldRequest::InventoryRequest).unwrap();
        let reply = next_stub_world_message(&mut port).await;
        assert!(
            matches!(reply, WorldMessage::Inventory { .. }),
            "{account}: expected inventory marker, received {reply:?}"
        );
        assert_eq!(port.wrong_state_requests(), 0, "{account}");
        port.close(WORLD_ROLE);
    }
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_msg_64_75_76_m13_stub_replies_once_for_live_and_dead_players() {
    let (_dir, server) = server().await;
    timeout(WAIT, async {
        for (account, name, hp) in [("Live", "LiveHero", 50), ("Dead", "DeadHero", 0)] {
            let (mut bot, zone) = m13_entering_bot(&server, account, name, hp).await;
            bot.zone_ready(zone).await.unwrap();
            if hp == 0 {
                // WLD-096 (Q-1474): a character saved dead enters dead and is told so once in the zone.
                let death = bot.recv_without_social_notices().await.unwrap();
                assert!(
                    matches!(&death, proto::ServerMessage::Death(death) if death.killer.is_none()),
                    "expected Death after zone entry, received {death:?}"
                );
            }
            for (request, reply) in m13_stub_cases(hp == 0) {
                let id = request.id();
                bot.send(request).unwrap();
                if let Some(reply) = reply {
                    assert_eq!(
                        bot.recv_without_social_notices().await.unwrap(),
                        reply,
                        "request {id:#06x}"
                    );
                }
            }

            // A duplicate result or a reply to a silent request would precede this inventory marker.
            bot.request_inventory().unwrap();
            bot.inventory().await.unwrap();
            bot.close(proto::DisconnectReason::Other);
        }
    })
    .await
    .unwrap();
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_msg_68_73_77_m13_wrong_state_and_malformed_requests_close_the_connection() {
    let encoder = proto::FrameWriter::new(proto::Direction::ClientToServer, 4096);
    let (_dir, server) = server().await;
    for request in [
        proto::ClientMessage::FamiliarSpeak(proto::FamiliarSpeak { message: 1 }),
        proto::ClientMessage::StallClose(proto::StallClose {}),
        proto::ClientMessage::SealInfoRequest(proto::SealInfoRequest { seq: 1, serial: 1 }),
        proto::ClientMessage::SaleBoardQuery(proto::SaleBoardQuery {
            seq: 1,
            kind: proto::SaleKind::Buy,
            page: 0,
            open: true,
        }),
    ] {
        let mut stream = TcpStream::connect(server.world_addr(WORLD).unwrap())
            .await
            .unwrap();
        stream
            .write_all(&encoder.write(request.id(), &request.encode(0).unwrap()).unwrap())
            .await
            .unwrap();
        assert_wire_protocol_error(stream).await;
    }
    let (mut entering, zone) = m13_entering_bot(&server, "Entering", "EnteringHero", 50).await;
    // SES-030 and MSG-003 (Q-1559): an in-world request that arrives in `entering` is dropped and
    // counted, not a protocol error; the session then enters the world.
    let before = server.stale_world_requests();
    entering.stall_open(proto::StallOpen { seq: 1 }).unwrap();
    timeout(WAIT, async {
        while server.stale_world_requests() == before {
            sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(server.stale_world_requests() - before, 1);
        entering.zone_ready(zone).await.unwrap();
    })
    .await
    .unwrap();
    server.shutdown().await.unwrap();

    let listener = wire_listener().await;
    for (id, body) in [
        (0x0f03, [0, 0, 32].as_slice()),
        (0x1003, &[0, 0, 0, 0, 1]),
        (0x1011, &[0, 0, 0, 0, 0, 0, 32]),
        (0x1101, &[0, 0, 2, 0, 0, 0]),
    ] {
        let mut stream = TcpStream::connect(listener.local_addr().unwrap()).await.unwrap();
        let (_outbound, mut inbound) = timeout(WAIT, listener.accept()).await.unwrap().unwrap().split();
        stream.write_all(&encoder.write(id, body).unwrap()).await.unwrap();
        assert_wire_protocol_error(stream).await;
        assert!(matches!(
            inbound.recv().await,
            Some(Event::Closed {
                reason: proto::DisconnectReason::ProtocolError
            }),
        ));
    }
}

const EXTRA_NPC: u32 = 81;
const BLANK_SEAL: u32 = 811;
const BOUND_SEAL: u32 = 812;

async fn extras_server() -> (tempfile::TempDir, Server) {
    super::super::fixture::server_with_files(|files| {
        let manifest = files.get_mut("profile/profile.toml").unwrap();
        *manifest = std::str::from_utf8(manifest)
            .unwrap()
            .replace(
                "\"logout\"",
                "\"logout\", \"boards\", \"item_extras\", \"item_extras_world\", \"characters\", \"quests_party\"",
            )
            .into_bytes();
        for (path, text) in [
            ("profile/boards.toml", "[sale_board]\nenabled=true"),
            ("profile/world/boards.toml", "[sale_board]\nanywhere=true"),
            ("profile/characters.toml", "slots=3"),
            ("profile/item_extras.toml", "[fortune]\nenabled=true\ncards=3\n[char_seal]\nenabled=true\nseal_items=[811]\nsealed_items=[812]\nresult=812"),
            ("profile/world/item_extras.toml", "[fortune]\nper_day=1\n[char_seal]\nmin_level=1"),
            ("tables/fortunes.toml", "[[row]]\nid=5\ncard=1\nstars=2\ntitle='test.draw_title'\ntext='test.draw_body'"),
            ("tables/fortune_weights.toml", "[[row]]\nfortune=5\nweight=1"),
            ("tables/npc_templates.toml", "[[row]]\nid=81\nkind='npc'\nnation=1\nname='test.host'\nattackable=false"),
            ("tables/npc_combat.toml", "[[row]]\nid=81\naggression='peaceful'\ntalk='auto'\nmenu=1"),
            ("tables/npc_menus.toml", "[[row]]\nid=1\nchoices=[{control='board',action='sale_board',arg=1},{control='draw',action='fortune'}]"),
            ("tables/items.toml", "[[row]]\nid=811\nname='test.blank'\n[[row]]\nid=812\nname='test.bound'\nflags=['no_destroy']"),
            ("zones/synthetic.cszsrv", "format=1\nstart={position=[48.0,0.0,48.0],heading=0.0}\n[[spawn]]\ntemplate=81\nposition=[49.0,0.0,48.0]\nmove='stand'\nrespawn_mode='never'"),
        ] {
            files.insert(path.into(), text.as_bytes().to_vec());
        }
    })
    .await
}

async fn choose_extra(port: &mut NetSessionPort, npc: u32, choice: u8) {
    port.send_world(WorldRequest::Interact { target: npc }).unwrap();
    let WorldMessage::NpcMenu {
        menu, npc: actual, ..
    } = wait_for_world_message(port, |message| matches!(message, WorldMessage::NpcMenu { .. })).await
    else {
        unreachable!()
    };
    assert_eq!(npc, actual);
    port.send_world(WorldRequest::NpcMenuChoice { npc, menu, choice })
        .unwrap();
}

async fn extras_enter(port: &mut NetSessionPort, server: &Server, account: &str, name: &str) -> (Entry, u32) {
    world(port, server, account).await;
    let entry = enter(port, name).await;
    let replies = zone_entered(port, entry.zone).await;
    let npc = replies.iter().find_map(|message| match message {
        WorldMessage::EntitySpawn {
            id,
            template: EXTRA_NPC,
            ..
        } => Some(*id),
        _ => None,
    });
    let npc = match npc {
        Some(npc) => npc,
        None => match wait_for_world_message(port, |message| {
            matches!(
                message,
                WorldMessage::EntitySpawn {
                    template: EXTRA_NPC,
                    ..
                }
            )
        })
        .await
        {
            WorldMessage::EntitySpawn { id, .. } => id,
            _ => unreachable!(),
        },
    };
    (entry, npc)
}

async fn extra_ok(port: &mut NetSessionPort, seq: u16) {
    assert_eq!(
        wait_for_world_message(
            port,
            |message| matches!(message, WorldMessage::ItemResult { seq: actual, .. } if *actual == seq)
        )
        .await,
        WorldMessage::ItemResult {
            seq,
            code: LocalItemCode::Ok,
            detail: None
        }
    );
}

#[tokio::test]
async fn m13_live_sale_board_npc_opens_with_posted_rows() {
    let (_dir, server) = extras_server().await;
    register(&server, &["BoardWriter", "BoardReader"]).await;
    let mut writer = NetSessionPort::new(ClientTls::dev_plaintext()).unwrap();
    world(&mut writer, &server, "BoardWriter").await;
    let entry = enter(&mut writer, "Poster").await;
    zone_entered(&mut writer, entry.zone).await;
    writer
        .send_m13(Local::SaleBoardRegister {
            seq: 10,
            kind: SaleKind::Sell,
            title: "Sample Offer".into(),
            memo: "Single lot".into(),
            price: 42,
        })
        .unwrap();
    extra_ok(&mut writer, 10).await;

    let mut reader = NetSessionPort::new(ClientTls::dev_plaintext()).unwrap();
    let (_, npc) = extras_enter(&mut reader, &server, "BoardReader", "Reader").await;
    choose_extra(&mut reader, npc, 0).await;
    let reply = wait_for_world_message(&mut reader, |message| {
        matches!(message, WorldMessage::SaleBoardList { .. })
    })
    .await;
    let WorldMessage::SaleBoardList {
        kind: SaleKind::Sell,
        page: 0,
        pages: 1,
        total: 1,
        posts,
        open: true,
        npc: Some(source),
    } = reply
    else {
        panic!("{reply:?}")
    };
    assert_eq!(source, npc);
    assert_eq!(posts.len(), 1);
    let post = &posts[0];
    assert_eq!(
        (
            post.owner,
            post.name.as_str(),
            post.title.as_str(),
            post.memo.as_str(),
            post.price
        ),
        (entry.character, "Poster", "Sample Offer", "Single lot", 42)
    );
    reader.close(WORLD_ROLE);
    writer.close(WORLD_ROLE);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn m13_live_fortune_draw_accept_and_daily_refusal() {
    let (_dir, server) = extras_server().await;
    server.set_fortune_time_for_test(25 * cs_storage::SECS_PER_DAY);
    register(&server, &["DrawPlayer"]).await;
    let mut port = NetSessionPort::new(ClientTls::dev_plaintext()).unwrap();
    let (_, npc) = extras_enter(&mut port, &server, "DrawPlayer", "Picker").await;
    choose_extra(&mut port, npc, 1).await;
    let WorldMessage::FortuneOpen {
        token,
        cards: 3,
        npc: Some(source),
    } = wait_for_world_message(&mut port, |message| {
        matches!(message, WorldMessage::FortuneOpen { .. })
    })
    .await
    else {
        panic!("expected a three-card offer")
    };
    assert_eq!(npc, source);
    port.send_m13(Local::FortuneDraw {
        seq: 10,
        token,
        pick: 2,
    })
    .unwrap();
    assert_eq!(
        wait_for_world_message(&mut port, |message| matches!(
            message,
            WorldMessage::FortuneCard { .. }
        ))
        .await,
        WorldMessage::FortuneCard { token, fortune: 5 }
    );
    extra_ok(&mut port, 10).await;
    port.send_m13(Local::FortuneAccept { seq: 11, token }).unwrap();
    extra_ok(&mut port, 11).await;
    choose_extra(&mut port, npc, 1).await;
    let WorldMessage::NpcWindowClose {
        code: Some(LocalItemCode::NotAllowed),
        detail: Some(detail),
        ..
    } = wait_for_world_message(&mut port, |message| {
        matches!(message, WorldMessage::NpcWindowClose { code: Some(_), .. })
    })
    .await
    else {
        panic!("expected a daily refusal")
    };
    assert_eq!(detail.text.as_str(), "items.fortune.used");
    port.close(WORLD_ROLE);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn m13_live_seal_bind_trade_inspect_and_release() {
    use cs_client::session::messages::{InventoryReason, TradePhase, TradeSide};
    use cs_storage::{CharId, CharacterState, InventorySlot, ItemInstance, ItemPlace, NewCharacter};
    const SERIAL: u64 = (1 << 48) + 8000;
    let (_dir, server) = extras_server().await;
    let own = super::super::fixture::seed(&server, "SealSender", "Binder", [48.0, 0.0, 48.0], 50).await;
    let peer = super::super::fixture::seed(&server, "SealReceiver", "Releaser", [48.0, 0.0, 48.0], 50).await;
    let storage = server.storage();
    let mut owner = storage
        .load_character(CharId(own))
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    let at = LocalPos { area: 1, index: 0 };
    owner.state.inventory = vec![InventorySlot {
        place: ItemPlace {
            area: at.area,
            index: at.index,
        },
        item: ItemInstance {
            serial: SERIAL,
            item: BLANK_SEAL,
            count: 1,
            durability: 0,
            state: 0,
            expires: None,
            props: vec![],
        },
    }]
    .into();
    storage
        .save_character_state(CharId(own), owner.state.clone())
        .unwrap()
        .await
        .unwrap();
    let target = storage
        .create_character(NewCharacter {
            account_id: owner.account_id.unwrap(),
            world: WORLD,
            slot: 1,
            name: "OfflineSample".into(),
            nation: owner.nation,
            race: owner.race,
            class: owner.class,
            appearance: owner.appearance,
            state: CharacterState {
                zone: super::super::fixture::FIRST_ZONE,
                position: owner.state.position,
                level: 3,
                hp: 50,
                ..Default::default()
            },
        })
        .unwrap()
        .await
        .unwrap()
        .id
        .0;
    let mut a = NetSessionPort::new(ClientTls::dev_plaintext()).unwrap();
    let mut b = NetSessionPort::new(ClientTls::dev_plaintext()).unwrap();
    world_slots(&mut a, &server, "SealSender").await;
    let a_entry = enter_existing(&mut a, own).await;
    zone_entered(&mut a, a_entry.zone).await;
    world_slots(&mut b, &server, "SealReceiver").await;
    let b_entry = enter_existing(&mut b, peer).await;
    zone_entered(&mut b, b_entry.zone).await;

    a.send_m13(Local::SealList {
        seq: 10,
        mode: SealMode::Seal,
        at,
        serial: SERIAL,
    })
    .unwrap();
    let WorldMessage::SealCandidates {
        mode: SealMode::Seal,
        serial: SERIAL,
        slots,
    } = wait_for_world_message(&mut a, |message| {
        matches!(message, WorldMessage::SealCandidates { .. })
    })
    .await
    else {
        panic!("expected seal candidates")
    };
    assert!(slots.iter().any(|slot| {
        slot.selectable
            && slot
                .character
                .as_ref()
                .is_some_and(|character| character.id == target)
    }));
    extra_ok(&mut a, 10).await;
    a.send_m13(Local::SealCharacter {
        seq: 11,
        at,
        serial: SERIAL,
        character: target,
        name: "OfflineSample".into(),
        code: "test-code".into(),
    })
    .unwrap();
    let WorldMessage::InventoryUpdate { changes, .. } = wait_for_world_message(&mut a, |message| {
        matches!(
            message,
            WorldMessage::InventoryUpdate {
                reason: InventoryReason::Seal,
                ..
            }
        )
    })
    .await
    else {
        unreachable!()
    };
    let (at, serial) = changes
        .iter()
        .find_map(|change| {
            let item = change.inst.as_ref().filter(|item| item.item == BOUND_SEAL)?;
            Some((change.pos, item.serial))
        })
        .unwrap();
    assert!(matches!(
        wait_for_world_message(&mut a, |message| matches!(message, WorldMessage::SealRecords { full: false, .. })).await,
        WorldMessage::SealRecords { records, .. } if records.iter().any(|record| record.serial == serial && record.name == "OfflineSample")
    ));
    extra_ok(&mut a, 11).await;
    a.send_world(WorldRequest::SealInfoRequest { seq: 12, serial })
        .unwrap();
    assert!(
        matches!(wait_for_world_message(&mut a, |message| matches!(message, WorldMessage::SealInfo { .. })).await,
        WorldMessage::SealInfo { character, serial: actual, .. } if character.id == target && actual == serial)
    );
    extra_ok(&mut a, 12).await;

    a.send_world(WorldRequest::TradeAsk {
        target: b_entry.entity,
    })
    .unwrap();
    wait_for_world_message(&mut b, |message| {
        matches!(message, WorldMessage::TradeAsked { .. })
    })
    .await;
    b.send_world(WorldRequest::TradeAnswer { accept: true }).unwrap();
    for port in [&mut a, &mut b] {
        wait_for_world_message(port, |message| {
            matches!(
                message,
                WorldMessage::TradeState {
                    state: TradePhase::Open,
                    ..
                }
            )
        })
        .await;
    }
    a.send_world(WorldRequest::TradeOffer {
        seq: 13,
        at,
        serial,
        count: 1,
    })
    .unwrap();
    wait_for_world_message(&mut b, |message| matches!(message, WorldMessage::TradeOffers { side: TradeSide::Partner, items, .. } if !items.is_empty())).await;
    extra_ok(&mut a, 13).await;
    a.send_world(WorldRequest::TradeDecide).unwrap();
    b.send_world(WorldRequest::TradeDecide).unwrap();
    let WorldMessage::InventoryUpdate { changes, .. } = wait_for_world_message(&mut b, |message| {
        matches!(
            message,
            WorldMessage::InventoryUpdate {
                reason: InventoryReason::Trade,
                ..
            }
        )
    })
    .await
    else {
        unreachable!()
    };
    let at = changes
        .iter()
        .find(|change| change.inst.as_ref().is_some_and(|item| item.serial == serial))
        .unwrap()
        .pos;
    wait_for_world_message(&mut b, |message| {
        matches!(
            message,
            WorldMessage::TradeState {
                state: TradePhase::None,
                ..
            }
        )
    })
    .await;

    b.send_m13(Local::SealList {
        seq: 14,
        mode: SealMode::Unseal,
        at,
        serial,
    })
    .unwrap();
    let WorldMessage::SealCandidates { slots, .. } = wait_for_world_message(&mut b, |message| {
        matches!(
            message,
            WorldMessage::SealCandidates {
                mode: SealMode::Unseal,
                ..
            }
        )
    })
    .await
    else {
        unreachable!()
    };
    let slot = slots
        .iter()
        .find(|slot| slot.selectable && slot.character.is_none())
        .unwrap()
        .slot;
    extra_ok(&mut b, 14).await;
    b.send_m13(Local::UnsealCharacter {
        seq: 15,
        at,
        serial,
        slot,
    })
    .unwrap();
    assert!(matches!(
        wait_for_world_message(&mut b, |message| matches!(message, WorldMessage::SealRecords { removed, .. } if !removed.is_empty())).await,
        WorldMessage::SealRecords { removed, .. } if removed == [serial]
    ));
    extra_ok(&mut b, 15).await;
    let relogin = storage
        .load_character(CharId(target))
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    let receiver = storage
        .load_character(CharId(peer))
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (relogin.account_id, relogin.slot, relogin.state.level),
        (receiver.account_id, Some(slot), 3)
    );
    a.close(WORLD_ROLE);
    b.close(WORLD_ROLE);
    server.shutdown().await.unwrap();
}
