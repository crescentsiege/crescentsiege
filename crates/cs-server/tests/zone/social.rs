use cs_bot::proto::{
    BlockAdd, ChatChannel, ChatFailReason, ChatSend, FriendAdd, FriendStatus, LetterKind, MailAttachment,
    MailDelete, MailRead, MailSend, MailTake, Pos, RoomCreate, RoomEnter, RoomEventKind, RoomKick, RoomSay,
    RoomSetPassword, SocialAction as Action, SocialCode as Code,
};
use cs_server::clans::api::{SystemLetter, SystemLetterKind};
use cs_storage::{GmLevel, InventorySlot, ItemInstance, ItemPlace};

use super::{
    clans::{Fixture, result},
    ground::receive,
    *,
};

async fn friend_status(bot: &mut Bot, name: &str) -> FriendStatus {
    receive(bot, |msg| match msg {
        ServerMessage::FriendStatus(status) if status.name == name => Some(status),
        _ => None,
    })
    .await
}

async fn ready_social(bot: &mut Bot) {
    receive(bot, |msg| match msg {
        ServerMessage::MailNotify(mail) => Some(mail),
        _ => None,
    })
    .await;
}

fn whisper(bot: &Bot, to: &str, text: &str) {
    bot.send_chat(ChatSend {
        channel: ChatChannel::Whisper,
        to: Some(to.into()),
        text: text.into(),
    })
    .unwrap();
}

async fn whisper_failure(bot: &mut Bot) -> ChatFailReason {
    receive(bot, |message| match message {
        ServerMessage::ChatFail(fail) => Some(fail.reason),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn t_css_13_friends_blocks_and_world_whispers() {
    let f = Fixture::launch(
        "[friends]\nmax=1\ncross_nation=false\ninterval=1.0\n[whisper]\nblock_persist=true",
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carla", 2, 1), ("David", 1, 1)],
        |db, ids, _| {
            let alice = db.get_account_by_name("Alice").unwrap().unwrap();
            db.set_gm_level(alice.id, GmLevel::GameMaster).unwrap();
            let mut character = db.load_character(ids[0]).unwrap().unwrap();
            character.state.level = 1;
            db.save_character_state(character.id, &character.state).unwrap();
        },
    )
    .await;
    let (mut a, _) = f.enter("Alice", 0).await;
    ready_social(&mut a).await;
    let add = |bot: &Bot, name: &str| bot.friend_add(FriendAdd { name: name.into() }).unwrap();
    add(&a, "bObBy");
    let status = friend_status(&mut a, "Bobby").await;
    assert!(!status.online && !status.party && !status.removed);
    result(&mut a, Action::FriendAdd, Code::Ok).await;
    add(&a, "David");
    result(&mut a, Action::FriendAdd, Code::TooSoon).await;
    sleep(Duration::from_millis(1_100)).await;
    add(&a, "Carla");
    result(&mut a, Action::FriendAdd, Code::OtherNation).await;
    sleep(Duration::from_millis(1_100)).await;
    add(&a, "David");
    result(&mut a, Action::FriendAdd, Code::Limit).await;

    let (mut b, _) = f.enter("Bobby", 1).await;
    ready_social(&mut b).await;
    assert!(friend_status(&mut a, "Bobby").await.online);
    a.gm_command("level 1 Bobby").unwrap();
    assert!(friend_status(&mut a, "Bobby").await.online);
    a.friend_list_request().unwrap();
    let list = receive(&mut a, |message| match message {
        ServerMessage::FriendList(list) => Some(list.friends),
        _ => None,
    })
    .await;
    assert_eq!(list.len(), 1);
    assert!(list[0].online && !list[0].party);

    a.party_invite(cs_bot::proto::PartyInvite { name: "Bobby".into() })
        .unwrap();
    let invitation = receive(&mut b, |message| match message {
        ServerMessage::PartyInvited(invitation) => Some(invitation),
        _ => None,
    })
    .await;
    b.party_answer(cs_bot::proto::PartyAnswer {
        from: invitation.from,
        accept: true,
        blocked: false,
    })
    .unwrap();
    assert!(friend_status(&mut a, "Bobby").await.party);
    b.party_leave().unwrap();
    assert!(!friend_status(&mut a, "Bobby").await.party);

    a.block_add(BlockAdd { name: "Bobby".into() }).unwrap();
    let blocks = receive(&mut a, |message| match message {
        ServerMessage::BlockList(list) => Some(list.names),
        _ => None,
    })
    .await;
    assert_eq!(blocks, ["Bobby"]);
    result(&mut a, Action::BlockAdd, Code::Ok).await;
    whisper(&b, "Alice", "blocked");
    assert_eq!(whisper_failure(&mut b).await, ChatFailReason::Blocked);
    b.party_invite(cs_bot::proto::PartyInvite { name: "Alice".into() })
        .unwrap();
    let refusal = receive(&mut b, |message| match message {
        ServerMessage::PartyRefused(refused) => Some(refused),
        _ => None,
    })
    .await;
    assert_eq!(refusal.code, cs_bot::proto::PartyCode::Declined);
    b.mail_send(letter("Alice", "Blocked letter", 0, 0)).unwrap();
    result(&mut b, Action::MailSend, Code::NotAllowed).await;
    b.block_add(BlockAdd { name: "Alice".into() }).unwrap();
    result(&mut b, Action::BlockAdd, Code::Ok).await;

    a.gm_command("zone 2").unwrap();
    let destination = receive(&mut a, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change.zone),
        _ => None,
    })
    .await;
    assert_eq!(destination, 2);
    a.zone_ready(destination).await.unwrap();
    ready_social(&mut a).await;
    whisper(&a, "Bobby", "staff");
    let cross_zone = receive(&mut b, |message| match message {
        ServerMessage::ChatReceive(line) if line.text == "staff" => Some(line),
        _ => None,
    })
    .await;
    assert!(cross_zone.from_id.is_none());

    a.gm_command("summon Bobby").unwrap();
    let summon = receive(&mut a, |message| match message {
        ServerMessage::GmResult(reply) => Some(reply),
        _ => None,
    })
    .await;
    assert!(summon.ok, "{summon:?}");
    let destination = receive(&mut b, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change.zone),
        _ => None,
    })
    .await;
    assert_eq!(destination, 2);
    b.zone_ready(destination).await.unwrap();
    assert!(friend_status(&mut a, "Bobby").await.online);

    a.gm_command("invisible on").unwrap();
    receive(&mut a, |message| match message {
        ServerMessage::GmResult(reply) => Some(reply),
        _ => None,
    })
    .await;
    whisper(&b, "Alice", "hidden");
    assert_eq!(whisper_failure(&mut b).await, ChatFailReason::NoSuchPlayer);

    a.whisper_block(true).unwrap();
    timeout(WAIT, async {
        loop {
            let preference = f
                .sql()
                .query_row(
                    "SELECT whisper_block FROM characters WHERE id = ?",
                    [f.ids[0].0 as i64],
                    |row| row.get::<_, bool>(0),
                )
                .unwrap();
            if preference {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    b.send(ClientMessage::ReturnToCharacterSelect(
        cs_bot::proto::ReturnToCharacterSelect {},
    ))
    .unwrap();
    receive(&mut b, |message| match message {
        ServerMessage::CharacterList(list) => Some(list),
        _ => None,
    })
    .await;
    assert!(!friend_status(&mut a, "Bobby").await.online);
    let removed = b.delete_character(f.ids[1].0, "Bobby").await.unwrap();
    assert_eq!(removed.result, cs_bot::proto::DeleteCharacterReason::Ok);
    let status = friend_status(&mut a, "Bobby").await;
    assert!(status.removed && !status.online && !status.party);
    f.server.shutdown().await.unwrap();
}

/// CSS-101: one block policy for every path that asks the blocker (T-CSS-13 "block list effects on whispers,
/// invitations and letters; GM exemption"). Each path is refused for a blocked player and for a level-1 helper,
/// and reaches the blocker when the sender is a game master of level 2.
#[tokio::test]
async fn css_101_block_policy_declines_every_path_and_exempts_game_masters() {
    use cs_bot::proto::{
        AllianceAnswer, AllianceInvite, BoardJoinAnswer, BoardJoinAsk, BoardKind, BoardRegister, ClanInvite,
        ClanInviteAnswer, ClanWarAnswer, ClanWarDeclare, ClanWarKind, PartyAnswer, PartyCode, PartyInvite,
        TradeAnswer, TradeAsk, TradePhase, TradeReason,
    };
    let f = Fixture::launch(
        "",
        &[
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Carla", 1, 1),
            ("Dana", 1, 1),
            ("Gary", 1, 1),
            ("Hank", 1, 1),
        ],
        |db, ids, path| {
            for (name, level) in [("Gary", GmLevel::GameMaster), ("Hank", GmLevel::Helper)] {
                let account = db.get_account_by_name(name).unwrap().unwrap();
                db.set_gm_level(account.id, level).unwrap();
            }
            // The synthetic party level band admits level 1 only.
            for index in [0, 3, 4] {
                let mut character = db.load_character(ids[index]).unwrap().unwrap();
                character.state.level = 1;
                db.save_character_state(character.id, &character.state).unwrap();
            }
            super::clans::seed_clan(db, &ids[1..2], "Gold");
            super::clans::seed_clan(db, &ids[2..3], "Blue");
            super::clans::seed_clan(db, &ids[4..5], "Grey");
            let sql = rusqlite::Connection::open(path).unwrap();
            for (owner, other) in [(0, 1), (0, 4), (0, 5), (2, 1), (2, 4), (2, 5)] {
                sql.execute(
                    "INSERT INTO blocks (character, other, added) VALUES (?1, ?2, ?3)",
                    [ids[owner].0 as i64, ids[other].0 as i64, other as i64],
                )
                .unwrap();
            }
        },
    )
    .await;
    let (mut a, alice) = f.enter("Alice", 0).await;
    let (mut b, _) = f.enter("Bobby", 1).await;
    let (mut c, carla) = f.enter("Carla", 2).await;
    let (mut d, _) = f.enter("Dana", 3).await;
    let (mut g, _) = f.enter("Gary", 4).await;
    let (mut h, _) = f.enter("Hank", 5).await;
    for bot in [&mut a, &mut b, &mut c, &mut d, &mut g, &mut h] {
        ready_social(bot).await;
    }

    // Whispers: refused `blocked` below level 2; say lines are still delivered.
    for sender in [&mut b, &mut h] {
        whisper(sender, "Alice", "blocked whisper");
        assert_eq!(whisper_failure(sender).await, ChatFailReason::Blocked);
    }
    whisper(&g, "Alice", "staff whisper");
    receive(&mut a, |message| match message {
        ServerMessage::ChatReceive(line) if line.text == "staff whisper" => Some(()),
        _ => None,
    })
    .await;
    b.send_chat(ChatSend {
        channel: ChatChannel::Say,
        to: None,
        text: "said aloud".into(),
    })
    .unwrap();
    receive(&mut a, |message| match message {
        ServerMessage::ChatReceive(line) if line.text == "said aloud" => Some(()),
        _ => None,
    })
    .await;

    // Clan invitations.
    b.clan_invite(ClanInvite { target: alice.entity }).unwrap();
    result(&mut b, Action::ClanInvite, Code::Declined).await;
    g.clan_invite(ClanInvite { target: alice.entity }).unwrap();
    let invite = receive(&mut a, |message| match message {
        ServerMessage::ClanInvited(invite) => Some(invite),
        _ => None,
    })
    .await;
    assert_eq!(invite.inviter, "Gary");
    a.clan_invite_answer(ClanInviteAnswer {
        invite: invite.invite,
        accept: false,
    })
    .unwrap();
    result(&mut g, Action::ClanInvite, Code::Declined).await;

    // Alliance invitations to a chief who blocks the inviting chief.
    b.alliance_invite(AllianceInvite { target: carla.entity })
        .unwrap();
    result(&mut b, Action::AllianceInvite, Code::Declined).await;
    g.alliance_invite(AllianceInvite { target: carla.entity })
        .unwrap();
    let invite = receive(&mut c, |message| match message {
        ServerMessage::AllianceInvited(invite) => Some(invite),
        _ => None,
    })
    .await;
    assert_eq!(invite.chief, "Gary");
    c.alliance_answer(AllianceAnswer {
        invite: invite.invite,
        accept: false,
    })
    .unwrap();
    result(&mut g, Action::AllianceInvite, Code::Declined).await;

    // Clan war challenges to a chief who blocks the challenger.
    let declare = ClanWarDeclare {
        kind: ClanWarKind::War,
        target: Some(carla.entity),
        name: None,
    };
    b.clan_war_declare(declare.clone()).unwrap();
    result(&mut b, Action::ClanWar, Code::Declined).await;
    g.clan_war_declare(declare).unwrap();
    let challenge = receive(&mut c, |message| match message {
        ServerMessage::ClanWarChallenged(challenge) => Some(challenge),
        _ => None,
    })
    .await;
    assert_eq!(challenge.chief, "Gary");
    c.clan_war_answer(ClanWarAnswer {
        challenge: challenge.challenge,
        accept: false,
    })
    .unwrap();

    // Party invitations.
    b.party_invite(PartyInvite { name: "Alice".into() }).unwrap();
    let refusal = receive(&mut b, |message| match message {
        ServerMessage::PartyRefused(refused) => Some(refused.code),
        _ => None,
    })
    .await;
    assert_eq!(refusal, PartyCode::Declined);
    g.party_invite(PartyInvite { name: "Alice".into() }).unwrap();
    let invite = receive(&mut a, |message| match message {
        ServerMessage::PartyInvited(invite) => Some(invite),
        _ => None,
    })
    .await;
    assert_eq!(invite.from, f.ids[4].0);
    a.party_answer(PartyAnswer {
        from: invite.from,
        accept: false,
        blocked: false,
    })
    .unwrap();

    // Trade asks.
    b.send(ClientMessage::TradeAsk(TradeAsk { target: alice.entity }))
        .unwrap();
    let refusal = receive(&mut b, |message| match message {
        ServerMessage::TradeState(state) => Some(state),
        _ => None,
    })
    .await;
    assert_eq!(
        (refusal.state, refusal.reason),
        (TradePhase::None, Some(TradeReason::Declined))
    );
    g.send(ClientMessage::TradeAsk(TradeAsk { target: alice.entity }))
        .unwrap();
    receive(&mut a, |message| match message {
        ServerMessage::TradeAsked(asked) if asked.name == "Gary" => Some(()),
        _ => None,
    })
    .await;
    a.send(ClientMessage::TradeAnswer(TradeAnswer { accept: false }))
        .unwrap();

    // Letters: refused `not_allowed` below level 2.
    for sender in [&mut b, &mut h] {
        sender.mail_send(letter("Alice", "Blocked", 0, 0)).unwrap();
        result(sender, Action::MailSend, Code::NotAllowed).await;
    }
    g.mail_send(letter("Alice", "Staff", 0, 0)).unwrap();
    result(&mut g, Action::MailSend, Code::Ok).await;

    // Party board join asks to a leader who blocks the seeker.
    a.party_invite(PartyInvite { name: "Dana".into() }).unwrap();
    let invite = receive(&mut d, |message| match message {
        ServerMessage::PartyInvited(invite) => Some(invite),
        _ => None,
    })
    .await;
    d.party_answer(PartyAnswer {
        from: invite.from,
        accept: true,
        blocked: false,
    })
    .unwrap();
    receive(&mut a, |message| match message {
        ServerMessage::PartyMember(member) if member.member.id == f.ids[3].0 => Some(()),
        _ => None,
    })
    .await;
    a.board_register(BoardRegister {
        kind: BoardKind::Party,
        wanted: u32::MAX,
        message: "Recruiting".into(),
    })
    .unwrap();
    let registered = receive(&mut a, |message| match message {
        ServerMessage::BoardResult(reply) => Some(reply.code),
        _ => None,
    })
    .await;
    assert_eq!(registered, PartyCode::Ok);
    b.board_join_ask(BoardJoinAsk {
        leader: "Alice".into(),
    })
    .unwrap();
    let declined = receive(&mut b, |message| match message {
        ServerMessage::BoardJoinDeclined(declined) => Some(declined),
        _ => None,
    })
    .await;
    assert_eq!(
        (declined.leader.as_str(), declined.code),
        ("Alice", PartyCode::Declined)
    );
    g.board_join_ask(BoardJoinAsk {
        leader: "Alice".into(),
    })
    .unwrap();
    let asked = receive(&mut a, |message| match message {
        ServerMessage::BoardJoinAsked(asked) => Some(asked),
        _ => None,
    })
    .await;
    assert_eq!(asked.from, f.ids[4].0);
    a.board_join_answer(BoardJoinAnswer {
        seeker: asked.from,
        accept: false,
    })
    .unwrap();

    // Chat rooms of an owner who blocks the requester.
    c.room_create(RoomCreate {
        name: "Den".into(),
        limit: 4,
        password: String::new(),
    })
    .unwrap();
    result(&mut c, Action::RoomCreate, Code::Ok).await;
    let enter = RoomEnter {
        owner: carla.entity,
        password: String::new(),
    };
    for sender in [&mut b, &mut h] {
        sender.room_enter(enter.clone()).unwrap();
        result(sender, Action::RoomEnter, Code::NotAllowed).await;
    }
    g.room_enter(enter).unwrap();
    result(&mut g, Action::RoomEnter, Code::Ok).await;

    // The GM's letter is the only one Alice holds.
    let list = mailbox(&mut a).await;
    assert_eq!(list.letters.len(), 1);
    assert_eq!(list.letters[0].from, "Gary");
    f.server.shutdown().await.unwrap();
}

async fn hears(bot: &mut Bot, text: &str) {
    receive(bot, |message| match message {
        ServerMessage::ChatReceive(line) if line.text == text => Some(()),
        _ => None,
    })
    .await;
}

/// CSS-105 (T-CSS-13 "`block_persist` on and off"): with `whisper.block_persist` false (the default) the
/// `WhisperBlock` state is never stored and resets at the next world entry; a block added in the middle of a
/// conversation refuses the very next line, and removing it lets the following line through.
#[tokio::test]
async fn css_105_whisper_block_resets_without_persistence_and_blocks_apply_per_line() {
    use cs_bot::proto::BlockRemove;
    let f = Fixture::launch(
        "[friends]\ninterval=0",
        &[("Alice", 1, 1), ("Bobby", 1, 1)],
        |_, _, _| {},
    )
    .await;
    let (mut a, _) = f.enter("Alice", 0).await;
    let (mut b, _) = f.enter("Bobby", 1).await;
    ready_social(&mut a).await;
    ready_social(&mut b).await;
    // A refused BlockAdd travels behind any earlier social request of the same character.
    let settle = |bot: &Bot| {
        bot.block_add(BlockAdd {
            name: "Nobody".into(),
        })
        .unwrap()
    };

    whisper(&b, "Alice", "line one");
    hears(&mut a, "line one").await;
    a.block_add(BlockAdd { name: "Bobby".into() }).unwrap();
    result(&mut a, Action::BlockAdd, Code::Ok).await;
    whisper(&b, "Alice", "line two");
    assert_eq!(whisper_failure(&mut b).await, ChatFailReason::Blocked);
    a.block_remove(BlockRemove { name: "Bobby".into() }).unwrap();
    result(&mut a, Action::BlockRemove, Code::Ok).await;
    whisper(&b, "Alice", "line three");
    hears(&mut a, "line three").await;

    a.whisper_block(true).unwrap();
    settle(&a);
    result(&mut a, Action::BlockAdd, Code::NotFound).await;
    whisper(&b, "Alice", "line four");
    assert_eq!(whisper_failure(&mut b).await, ChatFailReason::Blocked);
    let stored = |f: &Fixture| {
        f.sql()
            .query_row(
                "SELECT whisper_block FROM characters WHERE id = ?",
                [f.ids[0].0 as i64],
                |row| row.get::<_, bool>(0),
            )
            .unwrap()
    };
    assert!(!stored(&f));

    a.send(ClientMessage::ReturnToCharacterSelect(
        cs_bot::proto::ReturnToCharacterSelect {},
    ))
    .unwrap();
    receive(&mut a, |message| match message {
        ServerMessage::CharacterList(list) => Some(list),
        _ => None,
    })
    .await;
    let entry = a.select_character(f.ids[0].0).await.unwrap();
    a.zone_ready(entry.zone).await.unwrap();
    ready_social(&mut a).await;
    whisper(&b, "Alice", "line five");
    hears(&mut a, "line five").await;
    assert!(!stored(&f));
    f.server.shutdown().await.unwrap();
}

fn letter(to: &str, subject: &str, money: u64, postage: u64) -> MailSend {
    MailSend {
        to: to.into(),
        subject: subject.into(),
        text: "Message\r\nSecond line".into(),
        money,
        item: None,
        postage,
    }
}

async fn mailbox(bot: &mut Bot) -> cs_bot::proto::MailList {
    bot.mail_list_request().unwrap();
    receive(bot, |message| match message {
        ServerMessage::MailList(list) => Some(list),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn t_css_14_mail_postage_transfers_read_and_ordered_delete() {
    let release = build_synthetic_release(ReleaseOverrides {
        asset_roles: BTreeMap::from([("profile/rules/mail.luau", cs_pack_core::Role::Both)]),
        profile_values: Some(("social", "[mail]\ninterval=0\nread_extends=true\nread_days=17")),
        extra_files: BTreeMap::from([
            (
                "profile/rules/mail.luau",
                r#"return {
                    mail_postage = function(_, money, item) return if item then 7 elseif money > 0 then 3 else 2 end,
                    mail_capacity = function(character) return if character.zone == 2 then 1 else 20 end,
                    mail_allowed = function(_, receiver) return if receiver.zone == 2 then "ok" else "not_allowed" end,
                }"#,
            ),
            (
                "tables/items.toml",
                "[[row]]\nid=501\nname='test.letter'\nweight=1\nstack_max=20",
            ),
        ]),
        ..Default::default()
    });
    let f = Fixture::launch_release(
        &release,
        &[("Alice", 1, 1), ("Bobby", 1, 2)],
        |db, ids, _| {
            let mut a = db.load_character(ids[0]).unwrap().unwrap();
            a.state.inventory = Arc::from(vec![InventorySlot {
                place: ItemPlace { area: 1, index: 0 },
                item: ItemInstance {
                    serial: 17,
                    item: 501,
                    count: 4,
                    durability: 0,
                    state: 0,
                    expires: None,
                    props: Vec::new(),
                },
            }]);
            db.save_character_state(a.id, &a.state).unwrap();
        },
        |_| {},
        None,
    )
    .await;
    let (mut a, _) = f.enter("Alice", 0).await;
    let (mut b, _) = f.enter("Bobby", 1).await;
    ready_social(&mut a).await;
    ready_social(&mut b).await;

    for (request, code) in [
        (letter("Unknown", "Missing", 0, 2), Code::NotFound),
        (letter("Alice", "Self", 0, 2), Code::SelfTarget),
        (letter("Bobby", &"a".repeat(33), 0, 2), Code::TooLong),
        (letter("Bobby", "Too much", 100_000_001, 3), Code::AmountTooHigh),
        (letter("Bobby", "Too expensive", 100, 3), Code::NotEnoughMoney),
    ] {
        a.mail_send(request).unwrap();
        result(&mut a, Action::MailSend, code).await;
    }

    let mut send = letter("Bobby", "Parcel", 15, 0);
    send.item = Some(MailAttachment {
        pos: Pos { area: 1, index: 0 },
        count: 2,
    });
    let mut stale = send.clone();
    stale.item.as_mut().unwrap().count = 5;
    a.mail_send(stale).unwrap();
    result(&mut a, Action::MailSend, Code::Stale).await;
    a.mail_send(send.clone()).unwrap();
    result(&mut a, Action::MailSend, Code::PriceChanged).await;
    send.postage = 7;
    f.sql()
        .execute_batch(
            "CREATE TRIGGER fail_attachment BEFORE INSERT ON letters
        BEGIN SELECT RAISE(ABORT, 'test attachment rollback'); END;",
        )
        .unwrap();
    a.mail_send(send.clone()).unwrap();
    result(&mut a, Action::MailSend, Code::Other).await;
    let db = f.sql();
    assert_eq!(
        db.query_row(
            "SELECT count FROM inventory WHERE character = ?",
            [f.ids[0].0 as i64],
            |r| r.get::<_, u32>(0)
        )
        .unwrap(),
        4
    );
    assert_eq!(
        db.query_row(
            "SELECT money FROM characters WHERE id = ?",
            [f.ids[0].0 as i64],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        100
    );
    db.execute_batch("DROP TRIGGER fail_attachment").unwrap();
    a.mail_send(send).unwrap();
    let paid = receive(&mut a, |message| match message {
        ServerMessage::InventoryUpdate(update) if update.reason == cs_bot::proto::InventoryReason::Mail => {
            Some(update)
        }
        ServerMessage::SocialResult(reply) if reply.action == Action::MailSend => {
            panic!("send answered before inventory: {reply:?}")
        }
        _ => None,
    })
    .await;
    assert_eq!(paid.money, Some(78));
    assert_eq!(paid.changes[0].inst.as_ref().unwrap().count, 2);
    result(&mut a, Action::MailSend, Code::Ok).await;
    receive(&mut b, |message| match message {
        ServerMessage::MailNotify(notify) if notify.arrived => Some(notify),
        _ => None,
    })
    .await;

    a.mail_send(letter("Bobby", "Overflow", 0, 2)).unwrap();
    result(&mut a, Action::MailSend, Code::MailboxFull).await;
    let api = f.server.clans(WORLD).unwrap();
    let note = api
        .send_system_letter(SystemLetter {
            receiver: f.ids[1],
            sender_name: "Town".into(),
            subject: "Notice".into(),
            text: String::new(),
            kind: SystemLetterKind::Notice,
            money: 0,
            item: None,
        })
        .await
        .unwrap();
    let list = mailbox(&mut b).await;
    assert_eq!(list.capacity, 1);
    assert_eq!(list.letters.len(), 2);
    let parcel = list
        .letters
        .iter()
        .find(|head| head.kind == LetterKind::Player)
        .unwrap();
    let id = parcel.id;
    assert_eq!((parcel.money, parcel.item.as_ref().unwrap().count), (15, 2));

    b.mail_delete(MailDelete { ids: vec![note, id] }).unwrap();
    assert!(
        result(&mut b, Action::MailDelete, Code::NotAllowed)
            .await
            .ids
            .is_empty()
    );
    b.mail_read(MailRead { id: note }).unwrap();
    receive(&mut b, |message| match message {
        ServerMessage::MailBody(body) if body.id == note => Some(()),
        _ => None,
    })
    .await;
    let mut first_expiry = None;
    for _ in 0..2 {
        b.mail_read(MailRead { id }).unwrap();
        let body = receive(&mut b, |message| match message {
            ServerMessage::MailBody(body) if body.id == id => Some(body),
            _ => None,
        })
        .await;
        assert_eq!(body.text, "Message\nSecond line");
        let expiry = db
            .query_row("SELECT expires FROM letters WHERE id = ?", [id as i64], |r| {
                r.get::<_, i64>(0)
            })
            .unwrap();
        if let Some(first) = first_expiry {
            assert_eq!(expiry, first);
        } else {
            first_expiry = Some(expiry);
            sleep(Duration::from_secs(1)).await;
        }
    }
    let expiry: (i64, i64) = db
        .query_row(
            "SELECT sent, expires FROM letters WHERE id = ?",
            [id as i64],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(expiry.1 - expiry.0 >= 17 * 86_400);
    b.mail_take(MailTake { id }).unwrap();
    let taken = receive(&mut b, |message| match message {
        ServerMessage::InventoryUpdate(update) if update.reason == cs_bot::proto::InventoryReason::Mail => {
            Some(update)
        }
        _ => None,
    })
    .await;
    assert_eq!(taken.money, Some(115));
    assert_eq!(taken.changes[0].inst.as_ref().unwrap().count, 2);
    assert_eq!(result(&mut b, Action::MailTake, Code::Ok).await.ids, [id]);
    assert!(
        db.query_row(
            "SELECT serial IS NULL FROM letters WHERE id = ?",
            [note as i64],
            |r| r.get::<_, bool>(0)
        )
        .unwrap()
    );
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_css_15_rooms_passwords_spam_and_leaving() {
    let f = Fixture::launch_with(
        "[rooms]\nmax_members=2\nmax_per_zone=1\nrepeat_interval=0\nspam_lines=2\nspam_window=10\nspam_mute=20",
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carla", 1, 1)],
        |_, _, _| {},
        |config| { config.limits.rate_chat_burst = 16; },
        None,
    ).await;
    let (mut a, entry) = f.enter("Alice", 0).await;
    let (mut b, _) = f.enter("Bobby", 1).await;
    let (mut c, _) = f.enter("Carla", 2).await;
    let create = |bot: &Bot, limit| {
        bot.room_create(RoomCreate {
            name: "Room".into(),
            limit,
            password: "pass".into(),
        })
        .unwrap()
    };
    create(&a, 3);
    result(&mut a, Action::RoomCreate, Code::AmountTooHigh).await;
    create(&a, 2);
    let state = receive(&mut a, |message| match message {
        ServerMessage::RoomState(state) => Some(state),
        _ => None,
    })
    .await;
    assert!(state.locked && state.members == ["Alice"]);
    result(&mut a, Action::RoomCreate, Code::Ok).await;
    create(&b, 2);
    result(&mut b, Action::RoomCreate, Code::Limit).await;

    let enter = |bot: &Bot, password: &str| {
        bot.room_enter(RoomEnter {
            owner: entry.entity,
            password: password.into(),
        })
        .unwrap()
    };
    for _ in 0..5 {
        enter(&c, "bad");
        result(&mut c, Action::RoomEnter, Code::Password).await;
    }
    enter(&c, "pass");
    result(&mut c, Action::RoomEnter, Code::TooSoon).await;
    enter(&b, "pass");
    result(&mut b, Action::RoomEnter, Code::Ok).await;
    enter(&c, "pass");
    result(&mut c, Action::RoomEnter, Code::Full).await;

    let say = |bot: &Bot, text: &str| bot.room_say(RoomSay { text: text.into() }).unwrap();
    for text in ["first", "second"] {
        say(&b, text);
        receive(&mut a, |message| match message {
            ServerMessage::RoomLine(line) if line.text == text => Some(()),
            _ => None,
        })
        .await;
        result(&mut b, Action::RoomSay, Code::Ok).await;
    }
    say(&b, "spam");
    result(&mut b, Action::RoomSay, Code::TooSoon).await;
    // WLD-010 (Q-1592): only moves applied more than `move.speed_grace` (1 s) after joining are
    // refused.
    sleep(Duration::from_millis(1_100)).await;
    b.move_input(input([5.0, 0.0, 4.0], 1, MoveMode::Run, None))
        .unwrap();
    let correction = receive(&mut b, |message| match message {
        ServerMessage::MoveCorrection(correction) if correction.seq == 1 => Some(correction),
        _ => None,
    })
    .await;
    assert_eq!(correction.position, [4.0, 0.0, 4.0]);
    a.room_set_password(RoomSetPassword {
        password: String::new(),
    })
    .unwrap();
    result(&mut a, Action::RoomPassword, Code::Ok).await;
    a.room_kick(RoomKick { name: "Bobby".into() }).unwrap();
    result(&mut a, Action::RoomKick, Code::Ok).await;
    receive(&mut b, |message| match message {
        ServerMessage::RoomEvent(event) if event.kind == RoomEventKind::Kicked => Some(event),
        _ => None,
    })
    .await;
    enter(&b, "");
    result(&mut b, Action::RoomEnter, Code::Ok).await;
    a.send(ClientMessage::Posture(Posture { sitting: false }))
        .unwrap();
    receive(&mut b, |message| match message {
        ServerMessage::RoomEvent(event) if event.kind == RoomEventKind::Closed => Some(event),
        _ => None,
    })
    .await;
    say(&b, "closed");
    result(&mut b, Action::RoomSay, Code::NotMember).await;
    f.server.shutdown().await.unwrap();
}

async fn gm_ok(bot: &mut Bot, line: &str) {
    bot.gm_command(line).unwrap();
    let reply = receive(bot, |message| match message {
        ServerMessage::GmResult(reply) => Some(reply),
        _ => None,
    })
    .await;
    assert!(reply.ok, "{line}: {reply:?}");
}

async fn room_event(bot: &mut Bot, kind: RoomEventKind, name: Option<&str>) {
    receive(bot, |message| match message {
        ServerMessage::RoomEvent(event) if event.kind == kind && event.name.as_deref() == name => Some(()),
        _ => None,
    })
    .await;
}

fn leave_world(bot: &Bot) {
    bot.send(ClientMessage::ReturnToCharacterSelect(
        cs_bot::proto::ReturnToCharacterSelect {},
    ))
    .unwrap();
}

/// CSS-133 and CSS-134 (T-CSS-15 "each leaving cause"): standing up, dying, a server-made move inside the zone
/// (a summon), starting a stall, leaving the world, `RoomLeave` and a server-made zone change each remove a member
/// with `RoomEvent { left }` to the others; the owner leaving the world closes the room for the rest.
#[tokio::test]
async fn css_133_each_leaving_cause_removes_a_room_member() {
    let names = [
        "Alice", "Bobby", "Carla", "Dana", "Erin", "Finn", "Gina", "Hank", "Ivan", "Gary",
    ];
    let roster: Vec<_> = names.iter().map(|name| (*name, 1, 1)).collect();
    let f = Fixture::launch_with(
        "",
        &roster,
        |db, _, _| {
            let gary = db.get_account_by_name("Gary").unwrap().unwrap();
            db.set_gm_level(gary.id, GmLevel::GameMaster).unwrap();
        },
        |config| config.limits.rate_gm_burst = 16,
        None,
    )
    .await;
    let mut bots = Vec::new();
    let mut owner = None;
    for (index, name) in names.iter().enumerate() {
        let (bot, entry) = f.enter(name, index).await;
        owner.get_or_insert(entry.entity);
        bots.push(bot);
    }
    let owner = owner.unwrap();
    let [a, b, c, d, e, fi, g, h, i, gm] = bots.as_mut_slice() else {
        unreachable!()
    };
    a.room_create(RoomCreate {
        name: "Den".into(),
        limit: 15,
        password: String::new(),
    })
    .unwrap();
    result(a, Action::RoomCreate, Code::Ok).await;
    for member in [
        &mut *b, &mut *c, &mut *d, &mut *e, &mut *fi, &mut *g, &mut *h, &mut *i,
    ] {
        member
            .room_enter(RoomEnter {
                owner,
                password: String::new(),
            })
            .unwrap();
        result(member, Action::RoomEnter, Code::Ok).await;
    }

    b.send(ClientMessage::Posture(Posture { sitting: false }))
        .unwrap();
    room_event(a, RoomEventKind::Left, Some("Bobby")).await;

    gm_ok(gm, "kill Carla").await;
    room_event(a, RoomEventKind::Left, Some("Carla")).await;

    gm_ok(gm, "summon Dana").await;
    receive(d, |message| match message {
        ServerMessage::Teleport(teleport) => Some(teleport),
        _ => None,
    })
    .await;
    room_event(a, RoomEventKind::Left, Some("Dana")).await;

    g.stall_open(cs_bot::proto::StallOpen { seq: 1 }).unwrap();
    let opened = receive(g, |message| match message {
        ServerMessage::ItemResult(reply) if reply.seq == 1 => Some(reply.code),
        _ => None,
    })
    .await;
    assert_eq!(opened, cs_bot::proto::ItemCode::Ok);
    room_event(a, RoomEventKind::Left, Some("Gina")).await;

    leave_world(fi);
    room_event(a, RoomEventKind::Left, Some("Finn")).await;

    i.room_leave().unwrap();
    result(i, Action::RoomLeave, Code::Ok).await;
    room_event(a, RoomEventKind::Left, Some("Ivan")).await;

    gm_ok(gm, "zone 2").await;
    let destination = receive(gm, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change.zone),
        _ => None,
    })
    .await;
    gm.zone_ready(destination).await.unwrap();
    gm_ok(gm, "summon Erin").await;
    let destination = receive(e, |message| match message {
        ServerMessage::ZoneChange(change) => Some(change.zone),
        _ => None,
    })
    .await;
    assert_eq!(destination, 2);
    room_event(a, RoomEventKind::Left, Some("Erin")).await;

    leave_world(a);
    room_event(h, RoomEventKind::Closed, None).await;
    h.room_say(RoomSay {
        text: "anyone?".into(),
    })
    .unwrap();
    result(h, Action::RoomSay, Code::NotMember).await;
    f.server.shutdown().await.unwrap();
}

/// CSS-144: a dead character may send every clan and social request and is answered as a living one, except the
/// checks that need a living requester (`RoomCreate`, `RoomEnter`, and `MailSend` unless `mail.dead_can_send`);
/// requests naming a dead target are refused `dead` where CSS-030 and CSS-075 say so.
#[tokio::test]
async fn css_144_dead_characters_requests_and_dead_targets() {
    use cs_bot::proto::{ClanInvite, ClanWarDeclare, ClanWarKind};
    for dead_can_send in [false, true] {
        let f = Fixture::launch_with(
            &format!("[friends]\ninterval=0\n[mail]\ninterval=0\ndead_can_send={dead_can_send}"),
            &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carla", 1, 1), ("Gary", 1, 1)],
            |db, ids, _| {
                let gary = db.get_account_by_name("Gary").unwrap().unwrap();
                db.set_gm_level(gary.id, GmLevel::GameMaster).unwrap();
                super::clans::seed_clan(db, &ids[1..2], "Gold");
                super::clans::seed_clan(db, &ids[2..3], "Blue");
            },
            |config| config.limits.rate_gm_burst = 16,
            None,
        )
        .await;
        let (mut a, alice) = f.enter("Alice", 0).await;
        let (mut b, bobby) = f.enter("Bobby", 1).await;
        let (mut c, carla) = f.enter("Carla", 2).await;
        let (mut g, _) = f.enter("Gary", 3).await;
        ready_social(&mut a).await;
        ready_social(&mut c).await;
        b.room_create(RoomCreate {
            name: "Den".into(),
            limit: 4,
            password: String::new(),
        })
        .unwrap();
        result(&mut b, Action::RoomCreate, Code::Ok).await;
        gm_ok(&mut g, "kill Alice").await;
        gm_ok(&mut g, "kill Carla").await;
        receive(&mut a, |message| match message {
            ServerMessage::Death(death) if death.id == alice.entity => Some(()),
            _ => None,
        })
        .await;

        // Requests answered as for a living character.
        a.friend_add(FriendAdd { name: "Bobby".into() }).unwrap();
        result(&mut a, Action::FriendAdd, Code::Ok).await;
        a.block_add(BlockAdd { name: "Gary".into() }).unwrap();
        result(&mut a, Action::BlockAdd, Code::Ok).await;
        a.mail_list_request().unwrap();
        receive(&mut a, |message| match message {
            ServerMessage::MailList(list) => Some(list),
            _ => None,
        })
        .await;

        // Checks that need a living requester.
        a.room_create(RoomCreate {
            name: "Wake".into(),
            limit: 4,
            password: String::new(),
        })
        .unwrap();
        result(&mut a, Action::RoomCreate, Code::Dead).await;
        a.room_enter(RoomEnter {
            owner: bobby.entity,
            password: String::new(),
        })
        .unwrap();
        result(&mut a, Action::RoomEnter, Code::Dead).await;
        a.mail_send(letter("Bobby", "From beyond", 0, 0)).unwrap();
        let expected = if dead_can_send { Code::Ok } else { Code::Dead };
        result(&mut a, Action::MailSend, expected).await;

        // Requests naming a dead target.
        b.clan_invite(ClanInvite { target: alice.entity }).unwrap();
        result(&mut b, Action::ClanInvite, Code::Dead).await;
        b.clan_war_declare(ClanWarDeclare {
            kind: ClanWarKind::War,
            target: Some(carla.entity),
            name: None,
        })
        .unwrap();
        result(&mut b, Action::ClanWar, Code::Dead).await;
        drop(c);
        f.server.shutdown().await.unwrap();
    }
}

/// CSS-176 (T-CSS-19 "a client flooding ... leaves the server's memory for it bounded"): a character holding an
/// entry in every per-character collection (friend index, clan invite, alliance invite, war challenge, symbol
/// queue, request intervals, a chat room) floods a social request until the server disconnects it; afterwards no
/// clan or social collection holds it, its room is closed, and the other side of each pending ask is released.
#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn css_176_flood_disconnect_clears_every_per_character_collection() {
    use cs_bot::proto::{
        AllianceInvite, ClanInvite, ClanWarDeclare, ClanWarKind, DisconnectReason, SymbolRequest,
    };
    let mut clans = Vec::new();
    let f = Fixture::launch(
        "[friends]\ninterval=0",
        &[
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Carla", 1, 1),
            ("Dana", 1, 1),
            ("Erin", 1, 1),
        ],
        |db, ids, _| {
            for (index, name) in [(0, "Blue"), (1, "Gold"), (4, "Grey")] {
                clans.push(super::clans::seed_clan(db, &ids[index..=index], name));
            }
        },
    )
    .await;
    let (mut a, alice) = f.enter("Alice", 0).await;
    let (mut b, _) = f.enter("Bobby", 1).await;
    let (mut c, carla) = f.enter("Carla", 2).await;
    let (mut d, _) = f.enter("Dana", 3).await;
    let (mut e, erin) = f.enter("Erin", 4).await;
    ready_social(&mut a).await;
    let api = f.server.clans(WORLD).unwrap();

    a.friend_add(FriendAdd { name: "Bobby".into() }).unwrap();
    result(&mut a, Action::FriendAdd, Code::Ok).await;
    a.clan_invite(ClanInvite { target: carla.entity }).unwrap();
    receive(&mut c, |message| match message {
        ServerMessage::ClanInvited(invite) => Some(invite),
        _ => None,
    })
    .await;
    b.alliance_invite(AllianceInvite { target: alice.entity })
        .unwrap();
    receive(&mut a, |message| match message {
        ServerMessage::AllianceInvited(invite) => Some(invite),
        _ => None,
    })
    .await;
    a.clan_war_declare(ClanWarDeclare {
        kind: ClanWarKind::War,
        target: Some(erin.entity),
        name: None,
    })
    .unwrap();
    receive(&mut e, |message| match message {
        ServerMessage::ClanWarChallenged(challenge) => Some(challenge),
        _ => None,
    })
    .await;
    a.symbol_request(SymbolRequest {
        clans: vec![clans[1]],
    })
    .unwrap();
    a.room_create(RoomCreate {
        name: "Den".into(),
        limit: 4,
        password: String::new(),
    })
    .unwrap();
    result(&mut a, Action::RoomCreate, Code::Ok).await;
    d.room_enter(RoomEnter {
        owner: alice.entity,
        password: String::new(),
    })
    .unwrap();
    result(&mut d, Action::RoomEnter, Code::Ok).await;
    a.clan_points_request().unwrap();
    receive(&mut a, |message| match message {
        ServerMessage::ClanPoints(points) => Some(points),
        _ => None,
    })
    .await;
    let held = api.retained_for_test(f.ids[0]);
    for name in [
        "online",
        "symbol queues",
        "intervals",
        "clan invites",
        "alliance invites",
        "challenges",
        "friends online",
        "friend reverse index",
    ] {
        assert!(held.contains(&name), "{name} not held before the flood: {held:?}");
    }

    // 32 burst (the fixture) and 5 per second: 5 × (10 × 5 + 32) = 410 frames in 10 s disconnect on the next.
    timeout(WAIT, async {
        for _ in 0..=410 {
            loop {
                match a.send(ClientMessage::ClanMembersRequest(
                    cs_bot::proto::ClanMembersRequest {},
                )) {
                    Ok(()) => break,
                    Err(cs_bot::BotError::QueueFull) => tokio::task::yield_now().await,
                    Err(error) => panic!("flood send failed: {error}"),
                }
            }
        }
        loop {
            match a.recv().await {
                Ok(_) => {}
                Err(cs_bot::BotError::Disconnected(reason)) => {
                    assert_eq!(reason, DisconnectReason::ProtocolError);
                    break;
                }
                Err(error) => panic!("unexpected error {error}"),
            }
        }
    })
    .await
    .unwrap();
    room_event(&mut d, RoomEventKind::Closed, None).await;
    receive(&mut e, |message| match message {
        ServerMessage::ClanWarState(war) if war.state == cs_bot::proto::ClanWarPhase::Declined => Some(()),
        _ => None,
    })
    .await;
    result(&mut b, Action::AllianceInvite, Code::Expired).await;
    timeout(WAIT, async {
        while !api.retained_for_test(f.ids[0]).is_empty() {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("still held: {:?}", api.retained_for_test(f.ids[0])));
    for (index, name) in [(1, "Bobby"), (2, "Carla"), (4, "Erin")] {
        let held = api.retained_for_test(f.ids[index]);
        for released in [
            "clan invites",
            "invite reservations",
            "alliance invites",
            "challenges",
        ] {
            assert!(!held.contains(&released), "{name} still in {released}");
        }
    }
    f.server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_css_17_social_queued_writes_leave_ticks_live_and_rollback() {
    let delay = cs_storage::WriteDelayHandle::new(Duration::ZERO);
    let f = Fixture::launch_with(
        "[friends]\ninterval=0\n[mail]\ninterval=0",
        &[("Alice", 1, 1), ("Bobby", 1, 1)],
        |_, _, _| {},
        |_| {},
        Some(delay.clone()),
    )
    .await;
    let (mut a, _) = f.enter("Alice", 0).await;
    ready_social(&mut a).await;
    delay.set_delay(Duration::from_millis(500));
    for _ in 0..2 {
        a.friend_add(FriendAdd { name: "Bobby".into() }).unwrap();
    }
    result(&mut a, Action::FriendAdd, Code::Busy).await;
    timeout(Duration::from_millis(350), wait_for_ticks(&f.server, 1, 3))
        .await
        .unwrap();
    result(&mut a, Action::FriendAdd, Code::Ok).await;
    let db = f.sql();
    db.execute_batch(
        "CREATE TRIGGER fail_letter BEFORE INSERT ON letters
        BEGIN SELECT RAISE(ABORT, 'test mail write failure'); END;",
    )
    .unwrap();
    for _ in 0..2 {
        a.mail_send(letter("Bobby", "Rollback", 20, 0)).unwrap();
    }
    result(&mut a, Action::MailSend, Code::Busy).await;
    timeout(Duration::from_millis(350), wait_for_ticks(&f.server, 1, 3))
        .await
        .unwrap();
    result(&mut a, Action::MailSend, Code::Other).await;
    assert_eq!(
        db.query_row(
            "SELECT money FROM characters WHERE id = ?",
            [f.ids[0].0 as i64],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        100
    );
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM letters", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    delay.set_delay(Duration::ZERO);
    db.execute_batch("DROP TRIGGER fail_letter").unwrap();
    a.mail_send(letter("Bobby", "Return me", 20, 0)).unwrap();
    result(&mut a, Action::MailSend, Code::Ok).await;
    let expiry = db
        .query_row("SELECT expires FROM letters", [], |r| r.get::<_, i64>(0))
        .unwrap();
    f.server.expire_mail_for_test(WORLD, expiry + 1).await;
    let list = mailbox(&mut a).await;
    assert_eq!(
        (list.letters[0].kind, list.letters[0].money),
        (LetterKind::Returned, 20)
    );
    f.server
        .expire_mail_for_test(WORLD, list.letters[0].expires as i64 + 1)
        .await;
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM letters", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        0
    );
    f.server.shutdown().await.unwrap();
}

/// CSS-114 (T-CSS-14 "return after the unread time and deletion of returned and system letters", with a test
/// clock): an unread player letter whose sender's mailbox is full, or whose sender was deleted, is deleted with
/// its contents instead of returned; an expired system letter is deleted with its contents; each deletion is
/// logged.
#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn css_114_expiry_deletes_for_full_or_missing_senders_and_drops_system_letters() {
    let f = Fixture::launch(
        "[mail]\ncapacity=1",
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carla", 1, 1), ("Dana", 1, 1)],
        |_, _, _| {},
    )
    .await;
    let (mut a, _) = f.enter("Alice", 0).await;
    let (mut c, _) = f.enter("Carla", 2).await;
    ready_social(&mut a).await;
    ready_social(&mut c).await;
    a.mail_send(letter("Bobby", "Full sender", 20, 0)).unwrap();
    result(&mut a, Action::MailSend, Code::Ok).await;
    c.mail_send(letter("Dana", "Gone sender", 10, 0)).unwrap();
    result(&mut c, Action::MailSend, Code::Ok).await;
    // Alice's one-letter mailbox is now full.
    f.server
        .clans(WORLD)
        .unwrap()
        .send_system_letter(SystemLetter {
            receiver: f.ids[0],
            sender_name: "Town".into(),
            kind: SystemLetterKind::System,
            subject: "Reward".into(),
            text: String::new(),
            money: 5,
            item: None,
        })
        .await
        .unwrap();
    c.send(ClientMessage::ReturnToCharacterSelect(
        cs_bot::proto::ReturnToCharacterSelect {},
    ))
    .unwrap();
    receive(&mut c, |message| match message {
        ServerMessage::CharacterList(list) => Some(list),
        _ => None,
    })
    .await;
    let removed = c.delete_character(f.ids[2].0, "Carla").await.unwrap();
    assert_eq!(removed.result, cs_bot::proto::DeleteCharacterReason::Ok);

    let db = f.sql();
    let expiry = |subject: &str| {
        db.query_row(
            "SELECT expires FROM letters WHERE subject = ?",
            [subject],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
    };
    let player_expiry = expiry("Full sender").max(expiry("Gone sender"));
    let system_expiry = expiry("Reward");
    assert!(system_expiry > player_expiry);
    let discarded = |db: &rusqlite::Connection| {
        let mut rows: Vec<i64> = db
            .prepare("SELECT money FROM item_log WHERE kind = 'mail' AND to_context = 'discarded'")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        rows.sort_unstable();
        rows
    };
    let letters = |db: &rusqlite::Connection| {
        let mut rows: Vec<(String, String)> = db
            .prepare("SELECT subject, kind FROM letters ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        rows.sort();
        rows
    };

    f.server.expire_mail_for_test(WORLD, player_expiry).await;
    assert_eq!(discarded(&db), [10, 20]);
    assert_eq!(letters(&db), [("Reward".to_owned(), "system".to_owned())]);
    let money = db
        .query_row(
            "SELECT money FROM characters WHERE id = ?",
            [f.ids[0].0 as i64],
            |row| row.get::<_, i64>(0),
        )
        .unwrap();
    assert_eq!(money, 80, "a deleted letter's money is not returned");

    f.server.expire_mail_for_test(WORLD, system_expiry).await;
    assert_eq!(discarded(&db), [5, 10, 20]);
    assert!(letters(&db).is_empty());
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_css_14_take_refuses_full_and_overweight_inventory() {
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "tables/items.toml",
                "[[row]]\nid=501\nname='test.heavy'\nweight=50\n[[row]]\nid=502\nname='test.light'\nweight=0",
            ),
            (
                "tables/inventory_areas.toml",
                "[[row]]\nid=0\nkey='worn'\nkind='worn'\n[[row]]\nid=1\nkey='bag'\nkind='bag'\nsize=1\nweight=true",
            ),
            (
                "profile/rules/carry.luau",
                "return { carry_capacity = function() return 10 end }",
            ),
        ]),
        ..Default::default()
    });
    let instance = |serial, item| ItemInstance {
        serial,
        item,
        count: 1,
        durability: 0,
        state: 0,
        expires: None,
        props: Vec::new(),
    };
    let f = Fixture::launch_release(
        &release,
        &[("Alice", 1, 1)],
        |db, ids, _| {
            let mut character = db.load_character(ids[0]).unwrap().unwrap();
            db.set_gm_level(character.account_id.unwrap(), GmLevel::GameMaster)
                .unwrap();
            character.state.inventory = Arc::from([InventorySlot {
                place: ItemPlace { area: 1, index: 0 },
                item: instance(31, 502),
            }]);
            db.save_character_state(character.id, &character.state).unwrap();
        },
        |_| {},
        None,
    )
    .await;
    let (mut a, _) = f.enter("Alice", 0).await;
    ready_social(&mut a).await;
    let id = f
        .server
        .clans(WORLD)
        .unwrap()
        .send_system_letter(SystemLetter {
            receiver: f.ids[0],
            sender_name: "Town".into(),
            kind: SystemLetterKind::System,
            subject: "Heavy attachment".into(),
            text: String::new(),
            money: 0,
            item: Some(instance(32, 501)),
        })
        .await
        .unwrap();
    a.mail_take(MailTake { id }).unwrap();
    result(&mut a, Action::MailTake, Code::NoSpace).await;
    a.gm_command("take 502 1").unwrap();
    assert!(
        receive(&mut a, |message| match message {
            ServerMessage::GmResult(reply) => Some(reply.ok),
            _ => None,
        })
        .await
    );
    a.mail_take(MailTake { id }).unwrap();
    result(&mut a, Action::MailTake, Code::TooHeavy).await;
    assert_eq!(
        f.sql()
            .query_row("SELECT serial FROM letters WHERE id = ?", [id as i64], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        32
    );
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_css_14_system_mail_waits_at_the_wire_bound() {
    let f = Fixture::launch("[mail]\ncapacity=1", &[("Alice", 1, 1)], |_, ids, path| {
        let db = rusqlite::Connection::open(path).unwrap();
        db.execute("INSERT INTO letters (receiver, sender_name, kind, subject, text, money, sent, read, expires, returned)
            SELECT ?1, 'Town', 'system', 'Seeded', '', zeroblob(8), 1, 0, 4102444800, 0
            FROM (WITH RECURSIVE sequence(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM sequence WHERE n<200) SELECT n FROM sequence)",
            [ids[0].0 as i64]).unwrap();
    }).await;
    let (mut a, _) = f.enter("Alice", 0).await;
    ready_social(&mut a).await;
    let id = f
        .server
        .clans(WORLD)
        .unwrap()
        .send_system_letter(SystemLetter {
            receiver: f.ids[0],
            sender_name: "Town".into(),
            kind: SystemLetterKind::System,
            subject: "Next in line".into(),
            text: String::new(),
            money: 0,
            item: None,
        })
        .await
        .unwrap();
    a.mail_read(MailRead { id }).unwrap();
    result(&mut a, Action::MailRead, Code::NotFound).await;
    a.mail_delete(MailDelete { ids: vec![1] }).unwrap();
    let notice = receive(&mut a, |message| match message {
        ServerMessage::MailNotify(notice) => Some(notice),
        _ => None,
    })
    .await;
    assert_eq!((notice.arrived, notice.letters, notice.capacity), (true, 200, 1));
    assert_eq!(result(&mut a, Action::MailDelete, Code::Ok).await.ids, [1]);
    let list = mailbox(&mut a).await;
    assert_eq!(list.letters.len(), 200);
    assert_eq!(list.letters[0].id, id);
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_css_16_item_and_gm_renames_follow_character_ids_and_hold_old_names() {
    use cs_bot::proto::{ItemUse, NameChange, NameChangeKind, NameChangeOpen, NameChangeReason};

    let release = build_synthetic_release(ReleaseOverrides {
        profile_values: Some(("social", "[names]\nticket_timeout=5\n[mail]\ninterval=0")),
        extra_files: BTreeMap::from([
            (
                "profile/rules/rename.luau",
                r#"return {use_item = function(_, item)
                    return {code = "ok", consume = 0, opens = if item.id == 501 then "name_change_character" else "name_change_clan"}
                end}"#,
            ),
            (
                "tables/items.toml",
                "[[row]]\nid=501\nname='test.rename'\nstack_max=2\n[[row]]\nid=502\nname='test.clan_rename'",
            ),
        ]),
        ..Default::default()
    });
    let f = Fixture::launch_release(
        &release,
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carla", 1, 1)],
        |db, ids, _| {
            super::clans::seed_clan(db, &ids[..2], "Blue");
            let operator = db.get_account_by_name("Bobby").unwrap().unwrap();
            db.set_gm_level(operator.id, GmLevel::GameMaster).unwrap();
            let alice = db.load_character(ids[0]).unwrap().unwrap();
            let mut state = alice.state;
            state.inventory = Arc::from([
                InventorySlot {
                    place: ItemPlace { area: 1, index: 0 },
                    item: ItemInstance {
                        item: 501,
                        serial: 101,
                        count: 2,
                        durability: 0,
                        state: 0,
                        expires: None,
                        props: Vec::new(),
                    },
                },
                InventorySlot {
                    place: ItemPlace { area: 1, index: 1 },
                    item: ItemInstance {
                        item: 502,
                        serial: 102,
                        count: 1,
                        durability: 0,
                        state: 0,
                        expires: None,
                        props: Vec::new(),
                    },
                },
            ]);
            db.save_character_state(alice.id, &state).unwrap();
        },
        |_| {},
        None,
    )
    .await;
    let (mut a, alice) = f.enter("Alice", 0).await;
    ready_social(&mut a).await;
    let (mut b, _) = f.enter("Bobby", 1).await;
    ready_social(&mut b).await;
    let (mut c, _) = f.enter("Carla", 2).await;
    ready_social(&mut c).await;
    for (bot, name) in [(&mut b, "Alice"), (&mut a, "Bobby")] {
        bot.friend_add(FriendAdd { name: name.into() }).unwrap();
        result(bot, Action::FriendAdd, Code::Ok).await;
    }
    b.block_add(BlockAdd { name: "Alice".into() }).unwrap();
    result(&mut b, Action::BlockAdd, Code::Ok).await;
    a.mail_send(letter("Carla", "Name test", 0, 0)).unwrap();
    result(&mut a, Action::MailSend, Code::Ok).await;

    let count = |serial: i64| {
        f.sql()
            .query_row("SELECT count FROM inventory WHERE serial = ?", [serial], |row| {
                row.get::<_, u32>(0)
            })
    };
    let use_ticket = |bot: &Bot, index: u16| {
        bot.use_item(ItemUse {
            seq: index,
            at: Pos { area: 1, index },
            serial: 101 + u64::from(index),
            target: None,
            point: None,
            status: None,
        })
        .unwrap();
    };
    let change = |bot: &Bot, ticket, name: &str| {
        bot.name_change(NameChange {
            ticket,
            name: name.into(),
        })
        .unwrap();
    };
    async fn opened(bot: &mut Bot) -> NameChangeOpen {
        receive(bot, |message| match message {
            ServerMessage::NameChangeOpen(ticket) => Some(ticket),
            ServerMessage::ItemResult(result) => {
                assert_eq!(result.code, cs_bot::proto::ItemCode::Ok, "{result:?}");
                None
            }
            _ => None,
        })
        .await
    }
    use_ticket(&a, 0);
    let ticket = opened(&mut a).await;
    assert_eq!(
        (ticket.kind, ticket.reason),
        (NameChangeKind::Character, NameChangeReason::Start)
    );
    change(&c, ticket.ticket, "Alicia");
    result(&mut c, Action::NameChange, Code::Expired).await;
    change(&a, ticket.ticket, "Bobby");
    let taken = opened(&mut a).await;
    assert_eq!(
        (taken.ticket, taken.reason),
        (ticket.ticket, NameChangeReason::Taken)
    );
    change(&a, ticket.ticket, "Alice!");
    let invalid = opened(&mut a).await;
    assert_eq!(
        (invalid.ticket, invalid.reason),
        (ticket.ticket, NameChangeReason::Invalid)
    );
    assert_eq!(count(101).unwrap(), 2);

    f.sql()
        .execute_batch(
            "CREATE TRIGGER reject_rename_payment BEFORE DELETE ON inventory
        WHEN OLD.serial = 101 BEGIN SELECT RAISE(ABORT, 'synthetic payment failure'); END;",
        )
        .unwrap();
    change(&a, ticket.ticket, "Alicia");
    result(&mut a, Action::NameChange, Code::Other).await;
    assert_eq!(count(101).unwrap(), 2);
    assert_eq!(
        f.sql()
            .query_row(
                "SELECT name FROM characters WHERE id = ?",
                [f.ids[0].0 as i64],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        "Alice"
    );
    let rolled_back: u32 = f
        .sql()
        .query_row("SELECT count(*) FROM name_changes", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rolled_back, 0);
    f.sql()
        .execute_batch("DROP TRIGGER reject_rename_payment")
        .unwrap();

    change(&a, ticket.ticket, "Alicia");
    timeout(WAIT, async {
        let mut payment = false;
        let mut entity = false;
        loop {
            match a.recv().await.unwrap() {
                ServerMessage::InventoryUpdate(update)
                    if update.reason == cs_bot::proto::InventoryReason::Use =>
                {
                    payment = true
                }
                ServerMessage::EntityName(update) if update.id == alice.entity && update.name == "Alicia" => {
                    assert!(payment);
                    entity = true;
                }
                ServerMessage::SocialResult(reply) if reply.action == Action::NameChange => {
                    assert!(entity);
                    assert_eq!(reply.code, Code::Ok);
                    assert_eq!(reply.name.as_deref(), Some("Alicia"));
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    let source: (String, i64, i64) = f
        .sql()
        .query_row(
            "SELECT source, actor, item_serial FROM name_changes WHERE kind='character' AND subject_id=?",
            [f.ids[0].0 as i64],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(source, ("item".into(), f.ids[0].0 as i64, 101));
    assert_eq!(count(101).unwrap(), 1);
    let mut saw_name = false;
    let mut saw_friend = false;
    let mut saw_block = false;
    timeout(WAIT, async {
        while !(saw_name && saw_friend && saw_block) {
            match b.recv().await.unwrap() {
                ServerMessage::EntityName(update) if update.id == alice.entity => {
                    assert_eq!(update.name, "Alicia");
                    saw_name = true;
                }
                ServerMessage::FriendStatus(status) if status.name == "Alicia" => {
                    assert_eq!(status.old_name.as_deref(), Some("Alice"));
                    saw_friend = true;
                }
                ServerMessage::BlockList(list) if list.names == ["Alicia"] => saw_block = true,
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    b.clan_members_request().unwrap();
    let members = receive(&mut b, |message| match message {
        ServerMessage::ClanMembers(list) => Some(list.members),
        _ => None,
    })
    .await;
    assert!(members.iter().any(|member| member.name == "Alicia"));
    assert_eq!(mailbox(&mut c).await.letters[0].from, "Alicia");
    whisper(&c, "Alice", "old name");
    assert_eq!(whisper_failure(&mut c).await, ChatFailReason::NoSuchPlayer);
    whisper(&c, "aLiCiA", "new name");
    receive(&mut a, |message| match message {
        ServerMessage::ChatReceive(line) if line.text == "new name" => Some(()),
        _ => None,
    })
    .await;

    async fn gm(bot: &mut Bot, line: &str) -> cs_bot::proto::GmResult {
        bot.gm_command(line).unwrap();
        receive(bot, |message| match message {
            ServerMessage::GmResult(reply) => Some(reply),
            _ => None,
        })
        .await
    }
    assert!(!gm(&mut b, "rename Carla Alice").await.ok);
    assert!(gm(&mut b, "rename Carla Claire").await.ok);
    assert_eq!(
        f.sql()
            .query_row(
                "SELECT name FROM characters WHERE id = ?",
                [f.ids[2].0 as i64],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        "Claire"
    );

    use_ticket(&a, 1);
    let clan = opened(&mut a).await;
    assert_eq!(clan.kind, NameChangeKind::Clan);
    change(&a, clan.ticket, "Azure");
    result(&mut a, Action::NameChange, Code::Ok).await;
    assert!(count(102).is_err());
    let clan = receive(&mut b, |message| match message {
        ServerMessage::ClanInfo(info) => info.clan.filter(|clan| clan.name == "Azure"),
        _ => None,
    })
    .await;
    assert_eq!(clan.name, "Azure");
    assert!(!gm(&mut b, "clan rename Azure Blue").await.ok);

    use_ticket(&a, 0);
    let ticket = opened(&mut a).await;
    sleep(Duration::from_millis(5100)).await;
    change(&a, ticket.ticket, "Alison");
    result(&mut a, Action::NameChange, Code::Expired).await;
    assert_eq!(count(101).unwrap(), 1);
    f.server.shutdown().await.unwrap();
}
