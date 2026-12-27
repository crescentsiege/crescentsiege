//! specs/49 friends, whispers, letters, chat rooms, name changes and the administrative clan
//! commands on the running server (TST-007, TST-040): ports of the `tests/zone/social.rs` and
//! `tests/ops` acceptance tests to the in-process harness. Storage is seeded through its own
//! writers before the server loads it; failures come from real constraints, not mocks.

use std::sync::{Arc, Mutex as StdMutex};

use cs_bot::proto::{
    BlockAdd, BlockRemove, ChatChannel, ChatFailReason, ChatSend, ClientMessage, FriendAdd, FriendStatus,
    ItemUse, LetterKind, MailAttachment, MailDelete, MailRead, MailSend, MailTake, MoveInput, MoveMode,
    NameChange, NameChangeKind, NameChangeOpen, NameChangeReason, Pos, Posture, RoomCreate, RoomEnter,
    RoomEventKind, RoomKick, RoomSay, RoomSetPassword, SocialAction as Action, SocialCode as Code,
};
use cs_server::clans::api::{SystemLetter, SystemLetterKind};
use cs_storage::social::{self as db_social, ContactChange, ContactList};
use cs_storage::world::{NameSource, NameSubject, WorldRequest, WorldResponse};
use cs_storage::{SqliteStorage, Storage};

use super::clans::{Social, seed_clan, seed_gm, seed_state, to_character_select};
use super::*;

fn social(text: &str) -> Content {
    Content::new().part("social", text)
}

/// Run `test` on Tokio's paused clock. A blocking task keeps the clock from jumping ahead
/// while the storage thread works; the test moves it with `tokio::time::advance`.
async fn paused(test: impl std::future::Future<Output = ()>) {
    let (done, wait) = std::sync::mpsc::channel::<()>();
    let guard = tokio::task::spawn_blocking(move || wait.recv_timeout(WATCHDOG));
    tokio::time::pause();
    test.await;
    tokio::time::resume();
    done.send(()).unwrap();
    guard.await.unwrap().unwrap();
}

/// The `MailNotify` sent after `ZoneEntered`: the social state of the character is loaded.
async fn ready(f: &Social, bot: &mut Bot) -> cs_bot::proto::MailNotify {
    f.receive(bot, |message| match message {
        ServerMessage::MailNotify(notify) => Some(notify),
        _ => None,
    })
    .await
}

async fn friend_status(f: &Social, bot: &mut Bot, name: &str) -> FriendStatus {
    f.receive(bot, |message| match message {
        ServerMessage::FriendStatus(status) if status.name == name => Some(status),
        _ => None,
    })
    .await
}

/// A seeded contact: `owner` lists `other` as a friend or a block.
fn contact(db: &SqliteStorage, owner: CharId, other: CharId, list: ContactList) {
    let name = db.load_character(other).unwrap().unwrap().name;
    let change = ContactChange {
        owner,
        world: WORLD,
        list,
        name,
        add: true,
        max: 200,
        cross_nation: true,
        now: 0,
    };
    db.world_request(&WorldRequest::Social(Box::new(
        db_social::Request::ContactChange(change),
    )))
    .unwrap();
}

/// A seeded letter written by the storage's mail writer; its id.
fn seed_letter(
    db: &SqliteStorage,
    receiver: CharId,
    sender: Option<(CharId, &str)>,
    subject: &str,
    item: Option<ItemInstance>,
) -> u64 {
    let letter = db_social::Letter {
        id: 0,
        receiver,
        sender: sender.map(|(id, _)| id),
        sender_name: sender.map_or("Town", |(_, name)| name).to_owned(),
        kind: if sender.is_some() {
            db_social::LetterKind::Player
        } else {
            db_social::LetterKind::System
        },
        subject: subject.to_owned(),
        text: String::new(),
        money: 0,
        item,
        sent: 1,
        read: false,
        expires: 4_102_444_800,
    };
    let send = db_social::MailSend {
        letter,
        world: WORLD,
        capacity: 200,
        system_over_capacity: true,
        blocks_max: 200,
        daily_max: 1000,
        payment: None,
    };
    match db
        .world_request(&WorldRequest::Social(Box::new(db_social::Request::Send(send))))
        .unwrap()
    {
        WorldResponse::Social(db_social::Response::Sent(id, ..)) => id,
        other => panic!("the seed letter {subject} was not stored: {other:?}"),
    }
}

/// The stored letters of `id`, read behind every queued write.
async fn letters(f: &Social, id: CharId) -> Vec<db_social::Letter> {
    match f
        .storage()
        .world_request(WorldRequest::Social(Box::new(db_social::Request::Mailbox(id))))
        .unwrap()
        .await
        .unwrap()
    {
        WorldResponse::Social(db_social::Response::Mailbox(letters)) => letters,
        other => panic!("{other:?}"),
    }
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

async fn mailbox(f: &Social, bot: &mut Bot) -> cs_bot::proto::MailList {
    bot.mail_list_request().unwrap();
    f.receive(bot, |message| match message {
        ServerMessage::MailList(list) => Some(list),
        _ => None,
    })
    .await
}

fn whisper(bot: &Bot, to: &str, text: &str) {
    bot.send_chat(ChatSend {
        channel: ChatChannel::Whisper,
        to: Some(to.into()),
        text: text.into(),
    })
    .unwrap();
}

async fn whisper_failure(f: &Social, bot: &mut Bot) -> ChatFailReason {
    f.receive(bot, |message| match message {
        ServerMessage::ChatFail(fail) => Some(fail.reason),
        _ => None,
    })
    .await
}

async fn hears(f: &Social, bot: &mut Bot, text: &str) {
    f.receive(bot, |message| match message {
        ServerMessage::ChatReceive(line) if line.text == text => Some(()),
        _ => None,
    })
    .await;
}

/// A GM command's reply, with the zones ticking while it travels.
async fn gm_line(f: &Social, bot: &mut Bot, line: &str) -> cs_bot::proto::GmResult {
    bot.gm_command(line).unwrap();
    f.receive(bot, |message| match message {
        ServerMessage::GmResult(reply) => Some(reply),
        _ => None,
    })
    .await
}

/// CSS-102, CSS-157 (T-CSS-13): adding a friend answers its status (offline: both flags
/// false); a friend entering and leaving the world is announced; `FriendList` is sorted by
/// name with the online flags, and a second request inside `friends.list_interval` is ignored;
/// a deleted friend is announced `removed` with its last name and both flags false.
#[tokio::test]
async fn t_css_13_friend_status_list_and_removal() {
    let _timed = Timed::start("t_css_13_friends");
    let f = Social::launch(
        social("[friends]\ninterval=0\n"),
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
        |_, _| {},
    )
    .await;
    let (mut a, alice) = f.enter(0).await;
    ready(&f, &mut a).await;
    for (asked, name) in [("Carol", "Carol"), ("bObBy", "Bobby")] {
        a.friend_add(FriendAdd { name: asked.into() }).unwrap();
        let status = friend_status(&f, &mut a, name).await;
        assert!(
            !status.online && !status.party && !status.removed && status.old_name.is_none(),
            "{status:?}"
        );
        f.result(&mut a, Action::FriendAdd, Code::Ok).await;
    }

    let (mut b, _) = f.enter(1).await;
    let status = friend_status(&f, &mut a, "Bobby").await;
    assert!(status.online && !status.party && !status.removed, "{status:?}");
    a.friend_list_request().unwrap();
    let list = f
        .receive(&mut a, |message| match message {
            ServerMessage::FriendList(list) => Some(list.friends),
            _ => None,
        })
        .await;
    let entries: Vec<_> = list
        .iter()
        .map(|entry| (entry.name.as_str(), entry.online, entry.party))
        .collect();
    assert_eq!(entries, [("Bobby", true, false), ("Carol", false, false)]);
    a.friend_list_request().unwrap();
    let seen = f.drain(&mut a, alice.entity, 3).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::FriendList(_))),
        "a list inside its interval was answered: {seen:?}"
    );

    to_character_select(&f, &mut b).await;
    let status = friend_status(&f, &mut a, "Bobby").await;
    assert!(!status.online && !status.party && !status.removed, "{status:?}");
    let deleted = b.delete_character(f.ids[1].0, "Bobby").await.unwrap();
    assert_eq!(deleted.result, cs_bot::proto::DeleteCharacterReason::Ok);
    let status = friend_status(&f, &mut a, "Bobby").await;
    assert!(
        status.removed && !status.online && !status.party && status.old_name.is_none(),
        "{status:?}"
    );
    f.world.harness.shutdown().await.unwrap();
}

/// MSG `WhisperBlock` (specs/32: refused "unless the sender's GM level is 2 or more"), CSS-101:
/// while a player refuses whispers, a helper's (level 1) whisper gets `ChatFail { blocked }`
/// and a game master's (level 2) reaches it.
#[tokio::test]
async fn css_101_a_whisper_block_lets_a_level_two_gm_through_and_refuses_a_helper() {
    let _timed = Timed::start("css_101_whisper_block_gm");
    let f = Social::launch(
        social("[friends]\ninterval=0\n"),
        &[("Alice", 1, 1), ("Helen", 1, 1), ("Gary", 1, 1)],
        |db, _| {
            seed_gm(db, "Helen", GmLevel::Helper);
            seed_gm(db, "Gary", GmLevel::GameMaster);
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut h, _) = f.enter(1).await;
    let (g, _) = f.enter(2).await;
    ready(&f, &mut a).await;
    ready(&f, &mut h).await;

    a.whisper_block(true).unwrap();
    // A refused BlockAdd travels behind the preference on Alice's social stream.
    a.block_add(BlockAdd {
        name: "Nobody".into(),
    })
    .unwrap();
    f.result(&mut a, Action::BlockAdd, Code::NotFound).await;
    whisper(&h, "Alice", "from a helper");
    assert_eq!(whisper_failure(&f, &mut h).await, ChatFailReason::Blocked);
    whisper(&g, "Alice", "from a game master");
    hears(&f, &mut a, "from a game master").await;
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-160 `clan rename` (level 2, as CSS-142): the members' zones send the new tag as soon as
/// the command is done, without waiting for a tick: the member sees its own `EntitySocial` with
/// the new name before any zone ticks again.
#[tokio::test]
async fn css_160_a_gm_clan_rename_sends_the_new_tag_without_a_tick() {
    let _timed = Timed::start("css_160_clan_rename_flush");
    let f = Social::launch(social(""), &[("Alice", 1, 1), ("Bobby", 1, 1)], |db, ids| {
        seed_clan(db, &ids[..1], "Azure");
        seed_gm(db, "Bobby", GmLevel::GameMaster);
    })
    .await;
    let (mut a, alice) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    ready(&f, &mut a).await;
    ready(&f, &mut b).await;

    b.gm_command("clan rename Azure Cobalt").unwrap();
    let reply = message(&mut b, |message| match message {
        ServerMessage::GmResult(reply) => Some(reply),
        _ => None,
    })
    .await;
    assert!(reply.ok, "{reply:?}");
    let tag = message(&mut a, |message| match message {
        ServerMessage::EntitySocial(update) if update.id == alice.entity => update.social.clan,
        _ => None,
    })
    .await;
    assert_eq!(tag.name, "Cobalt");
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-105 (T-CSS-13 "`block_persist` on and off"): a block added in the middle of a
/// conversation refuses the very next whisper `blocked`, and removing it lets the following line
/// through; with `whisper.block_persist` false the `WhisperBlock` state is never stored and
/// resets at the next world entry.
#[tokio::test]
async fn css_105_whisper_blocks_apply_per_line_and_reset_at_entry() {
    let _timed = Timed::start("css_105");
    let f = Social::launch(
        social("[friends]\ninterval=0\n"),
        &[("Alice", 1, 1), ("Bobby", 1, 1)],
        |_, _| {},
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    ready(&f, &mut a).await;
    ready(&f, &mut b).await;

    whisper(&b, "Alice", "line one");
    hears(&f, &mut a, "line one").await;
    a.block_add(BlockAdd { name: "Bobby".into() }).unwrap();
    f.result(&mut a, Action::BlockAdd, Code::Ok).await;
    whisper(&b, "Alice", "line two");
    assert_eq!(whisper_failure(&f, &mut b).await, ChatFailReason::Blocked);
    a.block_remove(BlockRemove { name: "Bobby".into() }).unwrap();
    f.result(&mut a, Action::BlockRemove, Code::Ok).await;
    whisper(&b, "Alice", "line three");
    hears(&f, &mut a, "line three").await;

    a.whisper_block(true).unwrap();
    // A refused BlockAdd travels behind the preference on Alice's social stream.
    a.block_add(BlockAdd {
        name: "Nobody".into(),
    })
    .unwrap();
    f.result(&mut a, Action::BlockAdd, Code::NotFound).await;
    whisper(&b, "Alice", "line four");
    assert_eq!(whisper_failure(&f, &mut b).await, ChatFailReason::Blocked);
    let stored = || async {
        match f
            .storage()
            .world_request(WorldRequest::Social(Box::new(
                db_social::Request::WhisperPreference(f.ids[0]),
            )))
            .unwrap()
            .await
            .unwrap()
        {
            WorldResponse::Social(db_social::Response::WhisperPreference(blocked)) => blocked,
            other => panic!("{other:?}"),
        }
    };
    assert!(!stored().await);

    to_character_select(&f, &mut a).await;
    let entered = a.select_character(f.ids[0].0).await.unwrap();
    a.zone_ready(entered.zone).await.unwrap();
    ready(&f, &mut a).await;
    whisper(&b, "Alice", "line five");
    hears(&f, &mut a, "line five").await;
    assert!(!stored().await);
    f.world.harness.shutdown().await.unwrap();
}

fn mail_content() -> Content {
    social("[mail]\ninterval=0\nread_extends=true\nread_days=17\ncapacity=1\n")
        .file(
            "profile/rules/mail.luau",
            "return { mail_postage = function(_, money, item) return if item then 7 elseif money > 0 then 3 else 2 end }",
        )
        .file("tables/items.toml", "[[row]]\nid=501\nname='test.letter'\nweight=1\nstack_max=20")
}

/// CSS-110, CSS-111, CSS-112, CSS-113, CSS-143 (T-CSS-14): each send refusal in order, the
/// postage of the rule and `price_changed`; the parcel's money, postage and item leaving the
/// sender with `InventoryUpdate { mail }` before the result and `MailNotify { arrived }` to the
/// receiver; `mailbox_full`; the list newest first with its capacity; an ordered delete refused
/// whole; the first read extending the expiry and a repeated one leaving it; taking the contents
/// and the emptied, read letter deleted; a missing letter `not_found`.
#[tokio::test]
async fn t_css_14_mail_checks_postage_transfer_read_take_and_delete() {
    let _timed = Timed::start("t_css_14_mail");
    let f = Social::launch(mail_content(), &[("Alice", 1, 1), ("Bobby", 1, 1)], |db, ids| {
        seed_state(db, ids[0], |state| {
            state.inventory = vec![instance(1, 0, 17, 501, 4)].into()
        });
    })
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    ready(&f, &mut a).await;
    ready(&f, &mut b).await;

    for (request, code) in [
        (letter("Unknown", "Missing", 0, 2), Code::NotFound),
        (letter("Alice", "Self", 0, 2), Code::SelfTarget),
        (letter("Bobby", &"a".repeat(33), 0, 2), Code::TooLong),
        (letter("Bobby", "Too much", 100_000_001, 3), Code::AmountTooHigh),
        (letter("Bobby", "Too expensive", 100, 3), Code::NotEnoughMoney),
    ] {
        a.mail_send(request).unwrap();
        f.result(&mut a, Action::MailSend, code).await;
    }
    let mut send = letter("Bobby", "Parcel", 15, 0);
    send.item = Some(MailAttachment {
        pos: Pos { area: 1, index: 0 },
        count: 2,
    });
    let mut stale = send.clone();
    stale.item.as_mut().unwrap().count = 5;
    a.mail_send(stale).unwrap();
    f.result(&mut a, Action::MailSend, Code::Stale).await;
    a.mail_send(send.clone()).unwrap();
    f.result(&mut a, Action::MailSend, Code::PriceChanged).await;
    assert_eq!(f.saved(f.ids[0]).await.money, 100, "a refusal changes nothing");

    send.postage = 7;
    a.mail_send(send).unwrap();
    let paid = f
        .receive(&mut a, |message| match message {
            ServerMessage::InventoryUpdate(update)
                if update.reason == cs_bot::proto::InventoryReason::Mail =>
            {
                Some(update)
            }
            ServerMessage::SocialResult(reply) if reply.action == Action::MailSend => {
                panic!("send answered before the inventory: {reply:?}")
            }
            _ => None,
        })
        .await;
    assert_eq!(paid.money, Some(78));
    assert_eq!(paid.changes[0].inst.as_ref().unwrap().count, 2);
    f.result(&mut a, Action::MailSend, Code::Ok).await;
    let notify = f
        .receive(&mut b, |message| match message {
            ServerMessage::MailNotify(notify) if notify.arrived => Some(notify),
            _ => None,
        })
        .await;
    assert_eq!((notify.unread, notify.letters, notify.capacity), (1, 1, 1));
    let stored = letters(&f, f.ids[1]).await;
    assert_eq!(stored.len(), 1);
    assert_eq!(
        (stored[0].kind, stored[0].sender, stored[0].sender_name.as_str()),
        (db_social::LetterKind::Player, Some(f.ids[0]), "Alice")
    );
    assert_eq!(stored[0].expires - stored[0].sent, 7 * 86_400, "mail.unread_days");

    a.mail_send(letter("Bobby", "Overflow", 0, 2)).unwrap();
    f.result(&mut a, Action::MailSend, Code::MailboxFull).await;
    let note = f
        .clans()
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
    let list = mailbox(&f, &mut b).await;
    assert_eq!(list.capacity, 1);
    assert_eq!(list.letters.len(), 2);
    assert_eq!(list.letters[0].id, note, "newest first");
    let parcel = &list.letters[1];
    let id = parcel.id;
    assert_eq!(
        (parcel.kind, parcel.money, parcel.item.as_ref().unwrap().count),
        (LetterKind::Player, 15, 2)
    );

    b.mail_delete(MailDelete { ids: vec![note, id] }).unwrap();
    assert!(
        f.result(&mut b, Action::MailDelete, Code::NotAllowed)
            .await
            .ids
            .is_empty()
    );
    b.mail_delete(MailDelete {
        ids: vec![note, 999_999],
    })
    .unwrap();
    assert!(
        f.result(&mut b, Action::MailDelete, Code::NotFound)
            .await
            .ids
            .is_empty()
    );
    assert_eq!(
        letters(&f, f.ids[1]).await.len(),
        2,
        "a refused delete deletes nothing"
    );
    b.mail_read(MailRead { id: 999_999 }).unwrap();
    f.result(&mut b, Action::MailRead, Code::NotFound).await;

    let mut first = None;
    for _ in 0..2 {
        b.mail_read(MailRead { id }).unwrap();
        let body = f
            .receive(&mut b, |message| match message {
                ServerMessage::MailBody(body) if body.id == id => Some(body),
                _ => None,
            })
            .await;
        assert_eq!(body.text, "Message\nSecond line");
        let stored = letters(&f, f.ids[1]).await;
        let parcel = stored.iter().find(|letter| letter.id == id).unwrap();
        assert!(parcel.read);
        match first {
            None => {
                assert!(parcel.expires - parcel.sent >= 17 * 86_400, "mail.read_days");
                first = Some(parcel.expires);
                f.world.harness.advance(Duration::from_secs(5)).await.unwrap();
            }
            Some(expires) => assert_eq!(parcel.expires, expires, "a repeated read keeps the expiry"),
        }
    }

    b.mail_take(MailTake { id }).unwrap();
    let taken = f
        .receive(&mut b, |message| match message {
            ServerMessage::InventoryUpdate(update)
                if update.reason == cs_bot::proto::InventoryReason::Mail =>
            {
                Some(update)
            }
            ServerMessage::SocialResult(reply) if reply.action == Action::MailTake => {
                panic!("take answered before the inventory: {reply:?}")
            }
            _ => None,
        })
        .await;
    assert_eq!(taken.money, Some(115));
    assert_eq!(taken.changes[0].inst.as_ref().unwrap().count, 2);
    assert_eq!(f.result(&mut b, Action::MailTake, Code::Ok).await.ids, [id]);
    b.mail_read(MailRead { id: note }).unwrap();
    f.receive(&mut b, |message| match message {
        ServerMessage::MailBody(body) if body.id == note => Some(()),
        _ => None,
    })
    .await;
    b.mail_delete(MailDelete { ids: vec![note] }).unwrap();
    assert_eq!(f.result(&mut b, Action::MailDelete, Code::Ok).await.ids, [note]);
    assert!(letters(&f, f.ids[1]).await.is_empty());
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-156 (T-CSS-17): while a letter's write is pending a second send is answered `busy`; a
/// write the storage refuses (the attachment's serial already stored in a letter) answers
/// `other`, takes nothing from the sender and leaves its next request free.
#[tokio::test]
async fn t_css_17_mail_busy_while_pending_and_a_failed_write_changes_nothing() {
    let _timed = Timed::start("t_css_17_mail");
    let content = social("[mail]\ninterval=0\ncapacity=20\n").file(
        "tables/items.toml",
        "[[row]]\nid=501\nname='test.letter'\nweight=1\nstack_max=20",
    );
    let f = Social::launch(content, &[("Alice", 1, 1), ("Bobby", 1, 1)], |db, ids| {
        seed_state(db, ids[0], |state| {
            state.inventory = vec![instance(1, 0, 900, 501, 1)].into()
        });
        let parcel = instance(1, 0, 900, 501, 1).item;
        seed_letter(db, ids[1], None, "Same serial", Some(parcel));
    })
    .await;
    let (mut a, _) = f.enter(0).await;
    ready(&f, &mut a).await;

    paused(async {
        for subject in ["One", "Two"] {
            a.mail_send(letter("Bobby", subject, 0, 0)).unwrap();
        }
        f.result(&mut a, Action::MailSend, Code::Busy).await;
        f.result(&mut a, Action::MailSend, Code::Ok).await;
    })
    .await;
    let subjects: Vec<_> = letters(&f, f.ids[1])
        .await
        .into_iter()
        .map(|letter| letter.subject)
        .collect();
    assert!(
        subjects.contains(&"One".to_owned()) && !subjects.contains(&"Two".to_owned()),
        "{subjects:?}"
    );

    let mut parcel = letter("Bobby", "Parcel", 10, 0);
    parcel.item = Some(MailAttachment {
        pos: Pos { area: 1, index: 0 },
        count: 1,
    });
    a.mail_send(parcel).unwrap();
    f.result(&mut a, Action::MailSend, Code::Other).await;
    let saved = f.saved(f.ids[0]).await;
    assert_eq!(saved.money, 100);
    assert_eq!(
        saved
            .inventory
            .iter()
            .map(|slot| (slot.item.serial, slot.item.count))
            .collect::<Vec<_>>(),
        [(900, 1)]
    );
    a.mail_send(letter("Bobby", "After", 5, 0)).unwrap();
    f.result(&mut a, Action::MailSend, Code::Ok).await;
    assert_eq!(f.saved(f.ids[0]).await.money, 95, "the failed send took nothing");
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-114 (T-CSS-14 "return after the unread time"): at its expiry an unread player letter is
/// returned to its sender (kind `returned`, money kept, `mail.returned_days`), unless the
/// sender's mailbox is full or the sender was deleted, when it is deleted with its contents; an
/// expired system letter is deleted; a returned letter is never returned again.
#[tokio::test]
async fn css_114_expiry_returns_or_deletes_and_never_returns_twice() {
    let _timed = Timed::start("css_114");
    let f = Social::launch(
        social("[mail]\ncapacity=2\ninterval=0\n"),
        &[
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Carol", 1, 1),
            ("Dana", 1, 1),
            ("Erin", 1, 1),
        ],
        |_, _| {},
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut c, _) = f.enter(2).await;
    let (mut e, _) = f.enter(4).await;
    for bot in [&mut a, &mut c, &mut e] {
        ready(&f, bot).await;
    }
    for (bot, to, subject, money) in [
        (&mut a, "Bobby", "Full sender", 20),
        (&mut c, "Dana", "Gone sender", 10),
        (&mut e, "Bobby", "Return me", 5),
    ] {
        bot.mail_send(letter(to, subject, money, 0)).unwrap();
        f.result(bot, Action::MailSend, Code::Ok).await;
    }
    for subject in ["Reward", "Bonus"] {
        f.clans()
            .send_system_letter(SystemLetter {
                receiver: f.ids[0],
                sender_name: "Town".into(),
                kind: SystemLetterKind::System,
                subject: subject.into(),
                text: String::new(),
                money: 5,
                item: None,
            })
            .await
            .unwrap();
    }
    // Alice's two-letter mailbox is now full; Carol is deleted.
    to_character_select(&f, &mut c).await;
    let deleted = c.delete_character(f.ids[2].0, "Carol").await.unwrap();
    assert_eq!(deleted.result, cs_bot::proto::DeleteCharacterReason::Ok);

    let mut player_expiry = 0;
    for id in [f.ids[1], f.ids[3]] {
        for letter in letters(&f, id).await {
            player_expiry = player_expiry.max(letter.expires);
        }
    }
    let system_expiry = letters(&f, f.ids[0])
        .await
        .iter()
        .map(|letter| letter.expires)
        .max()
        .unwrap();
    assert!(system_expiry > player_expiry);
    f.server().expire_mail_for_test(WORLD, player_expiry).await;
    assert!(letters(&f, f.ids[1]).await.is_empty());
    assert!(letters(&f, f.ids[3]).await.is_empty());
    assert_eq!(
        f.saved(f.ids[0]).await.money,
        80,
        "a deleted letter's money is not returned"
    );
    let returned = letters(&f, f.ids[4]).await;
    assert_eq!(returned.len(), 1);
    let back = &returned[0];
    assert_eq!(
        (back.kind, back.money, back.subject.as_str()),
        (db_social::LetterKind::Returned, 5, "Return me")
    );
    assert_eq!(back.expires, player_expiry + 7 * 86_400, "mail.returned_days");
    assert_eq!(
        letters(&f, f.ids[0]).await.len(),
        2,
        "system letters wait for their own expiry"
    );

    f.server().expire_mail_for_test(WORLD, system_expiry).await;
    assert!(letters(&f, f.ids[0]).await.is_empty());
    assert!(
        letters(&f, f.ids[4]).await.is_empty(),
        "a returned letter is deleted, not returned again"
    );
    assert!(letters(&f, f.ids[1]).await.is_empty());
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-115 (T-CSS-14 "system letters"): a system letter expires after `mail.system_days`,
/// ignores the capacity up to the 200 letters `MailList` carries, and one past that waits in
/// storage (not readable) until a delete makes room, when `MailNotify { arrived }` delivers it.
#[tokio::test]
async fn t_css_14_system_letters_ignore_capacity_and_wait_at_the_bound() {
    let _timed = Timed::start("t_css_14_system");
    let f = Social::launch(social("[mail]\ncapacity=1\n"), &[("Alice", 1, 1)], |db, ids| {
        for index in 0..200 {
            seed_letter(db, ids[0], None, &format!("Seeded {index}"), None);
        }
    })
    .await;
    let (mut a, _) = f.enter(0).await;
    let notify = ready(&f, &mut a).await;
    assert_eq!((notify.letters, notify.capacity), (200, 1));
    let first = letters(&f, f.ids[0])
        .await
        .iter()
        .map(|letter| letter.id)
        .min()
        .unwrap();
    let id = f
        .clans()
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
    f.result(&mut a, Action::MailRead, Code::NotFound).await;
    a.mail_delete(MailDelete { ids: vec![first] }).unwrap();
    let notify = f
        .receive(&mut a, |message| match message {
            ServerMessage::MailNotify(notify) if notify.arrived => Some(notify),
            _ => None,
        })
        .await;
    assert_eq!((notify.letters, notify.capacity), (200, 1));
    assert_eq!(f.result(&mut a, Action::MailDelete, Code::Ok).await.ids, [first]);
    let list = mailbox(&f, &mut a).await;
    assert_eq!(list.letters.len(), 200);
    assert_eq!(list.letters[0].id, id);
    assert_eq!(list.letters[0].kind, LetterKind::System);
    assert_eq!(
        list.letters[0].expires - list.letters[0].sent,
        30 * 86_400,
        "mail.system_days"
    );
    f.world.harness.shutdown().await.unwrap();
}

async fn room_event(f: &Social, bot: &mut Bot, kind: RoomEventKind, name: Option<&str>) {
    f.receive(bot, |message| match message {
        ServerMessage::RoomEvent(event) if event.kind == kind && event.name.as_deref() == name => Some(()),
        _ => None,
    })
    .await;
}

fn stand(bot: &Bot) {
    bot.send(ClientMessage::Posture(Posture { sitting: false }))
        .unwrap();
}

/// ARCH-082 (Q-2329): a stop report sent just before a `RoomEnter`, at the edge of
/// `rooms.enter_range` (5 m), is applied first, so the entry is judged from where the player
/// stopped, not from where the last tick left it.
#[tokio::test]
async fn arch_082_q_2329_a_room_enter_is_judged_after_the_stop_sent_before_it() {
    let f = Social::launch_with(social(""), &[("Alice", 1, 1), ("Bobby", 1, 1)], |_, _| {}, |_| {}).await;
    let (mut a, alice) = f.enter(0).await;
    let (mut b, bobby) = f.enter(1).await;
    a.room_create(RoomCreate {
        name: "Room".into(),
        limit: 2,
        password: String::new(),
    })
    .unwrap();
    f.result(&mut a, Action::RoomCreate, Code::Ok).await;
    let [x, y, z] = alice.position;
    let report = |seq: u16, dx: f32, mode| MoveInput {
        seq,
        tick: u32::MAX,
        position: [x + dx, y, z],
        heading: 0.0,
        mode,
        speed: None,
    };
    let enter = |bot: &Bot| {
        bot.room_enter(RoomEnter {
            owner: alice.entity,
            password: String::new(),
        })
        .unwrap()
    };
    // Bobby runs 5.5 m away in two steps, a second apart, each applied at the ticks: out of range.
    let _ = f.drain(&mut b, bobby.entity, 20).await;
    for (seq, dx) in [(1, 2.75), (2, 5.5)] {
        b.move_input(report(seq, dx, MoveMode::Run)).unwrap();
        let seen = f.drain(&mut b, bobby.entity, 20).await;
        assert!(
            !seen
                .iter()
                .any(|message| matches!(message, ServerMessage::MoveCorrection(_))),
            "{seen:?}"
        );
    }
    enter(&b);
    f.result(&mut b, Action::RoomEnter, Code::TooFar).await;
    let _ = f.drain(&mut b, bobby.entity, 20).await;
    // A stop 4.9 m away and the entry at once, with no tick between: the stop goes first.
    b.move_input(report(3, 4.9, MoveMode::Stop)).unwrap();
    enter(&b);
    f.result(&mut b, Action::RoomEnter, Code::Ok).await;
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-130, CSS-131, CSS-132, CSS-133, CSS-134 (T-CSS-15): creation over the member limit and
/// over the zone's room limit; the room state and locked title; wrong passwords up to the
/// per-minute limit, a full room; lines to every member and the spam mute; movement corrected
/// back to the room position; the password cleared, a kick, and the owner standing up closing
/// the room.
#[tokio::test]
async fn t_css_15_rooms_passwords_spam_kick_and_close() {
    let _timed = Timed::start("t_css_15");
    let f = Social::launch_with(
        social("[rooms]\nmax_members=2\nmax_per_zone=1\nrepeat_interval=0\nspam_lines=2\nspam_window=10\nspam_mute=20\n"),
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
        |_, _| {},
        |config| config.limits.rate_chat_burst = 16,
    )
    .await;
    let (mut a, alice) = f.enter(0).await;
    let (mut b, bobby) = f.enter(1).await;
    let (mut c, _) = f.enter(2).await;
    let create = |bot: &Bot, limit| {
        bot.room_create(RoomCreate {
            name: "Room".into(),
            limit,
            password: "pass".into(),
        })
        .unwrap()
    };
    create(&a, 3);
    f.result(&mut a, Action::RoomCreate, Code::AmountTooHigh).await;
    create(&a, 2);
    let state = f
        .receive(&mut a, |message| match message {
            ServerMessage::RoomState(state) => Some(state),
            ServerMessage::SocialResult(reply) if reply.action == Action::RoomCreate => {
                panic!("created before the room state: {reply:?}")
            }
            _ => None,
        })
        .await;
    assert!(
        state.locked && state.members == ["Alice"] && state.limit == 2,
        "{state:?}"
    );
    f.result(&mut a, Action::RoomCreate, Code::Ok).await;
    create(&b, 2);
    f.result(&mut b, Action::RoomCreate, Code::Limit).await;

    let enter = |bot: &Bot, password: &str| {
        bot.room_enter(RoomEnter {
            owner: alice.entity,
            password: password.into(),
        })
        .unwrap()
    };
    for _ in 0..5 {
        enter(&c, "bad");
        f.result(&mut c, Action::RoomEnter, Code::Password).await;
    }
    enter(&c, "pass");
    f.result(&mut c, Action::RoomEnter, Code::TooSoon).await;
    enter(&b, "pass");
    f.result(&mut b, Action::RoomEnter, Code::Ok).await;
    // WLD-010 (Q-1592): a move applied within `move.speed_grace` (1 s) of joining is checked as
    // any other: the client's in-flight report is accepted.
    let run = |bot: &Bot, seq: u16, x: f32| {
        bot.move_input(MoveInput {
            seq,
            tick: u32::MAX,
            position: [x, 0.0, 4.0],
            heading: 0.0,
            mode: MoveMode::Run,
            speed: None,
        })
        .unwrap();
    };
    run(&b, 1, 4.3);
    let seen = f.drain(&mut b, bobby.entity, 1).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::MoveCorrection(_))),
        "{seen:?}"
    );
    room_event(&f, &mut a, RoomEventKind::Joined, Some("Bobby")).await;
    enter(&c, "pass");
    f.result(&mut c, Action::RoomEnter, Code::Full).await;

    let say = |bot: &Bot, text: &str| bot.room_say(RoomSay { text: text.into() }).unwrap();
    for text in ["first", "second"] {
        say(&b, text);
        for bot in [&mut a, &mut b] {
            f.receive(bot, |message| match message {
                ServerMessage::RoomLine(line) if line.text == text && line.from == "Bobby" => Some(()),
                _ => None,
            })
            .await;
        }
        f.result(&mut b, Action::RoomSay, Code::Ok).await;
    }
    say(&b, "spam");
    f.result(&mut b, Action::RoomSay, Code::TooSoon).await;

    // Past the grace a member's move is corrected (CSS-134).
    f.drain(&mut b, bobby.entity, 21).await;
    run(&b, 2, 5.0);
    let correction = f
        .receive(&mut b, |message| match message {
            ServerMessage::MoveCorrection(correction) if correction.seq == 2 => Some(correction),
            _ => None,
        })
        .await;
    assert_eq!(correction.position, [4.3, 0.0, 4.0]);

    b.room_set_password(RoomSetPassword {
        password: String::new(),
    })
    .unwrap();
    f.result(&mut b, Action::RoomPassword, Code::NoPermission).await;
    a.room_set_password(RoomSetPassword {
        password: String::new(),
    })
    .unwrap();
    room_event(&f, &mut b, RoomEventKind::PasswordCleared, None).await;
    f.result(&mut a, Action::RoomPassword, Code::Ok).await;
    a.room_kick(RoomKick { name: "Bobby".into() }).unwrap();
    f.result(&mut a, Action::RoomKick, Code::Ok).await;
    room_event(&f, &mut b, RoomEventKind::Kicked, Some("Bobby")).await;
    enter(&b, "");
    f.result(&mut b, Action::RoomEnter, Code::Ok).await;
    stand(&a);
    room_event(&f, &mut b, RoomEventKind::Closed, None).await;
    say(&b, "closed");
    f.result(&mut b, Action::RoomSay, Code::NotMember).await;
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-133, CSS-134 (T-CSS-15 "each leaving cause"): standing up, dying, a summon inside the
/// zone, a server-made zone change, `RoomLeave` and leaving the world each remove a member with
/// `RoomEvent { left }` to the others; the owner leaving the world closes the room.
#[tokio::test]
async fn t_css_15_each_leaving_cause_removes_a_room_member() {
    let _timed = Timed::start("css_133");
    let names = [
        "Alice", "Bobby", "Carol", "Dana", "Erin", "Finn", "Hank", "Ivan", "Gary",
    ];
    let roster: Vec<_> = names.iter().map(|name| (*name, 1, 1)).collect();
    let f = Social::launch(social(""), &roster, |db, _| {
        seed_gm(db, "Gary", GmLevel::GameMaster)
    })
    .await;
    let mut bots = Vec::new();
    let mut owner = None;
    for index in 0..names.len() {
        let (bot, entered) = f.enter(index).await;
        owner.get_or_insert(entered.entity);
        bots.push(bot);
    }
    let owner = owner.unwrap();
    let [a, b, c, d, e, fi, h, i, gm] = bots.as_mut_slice() else {
        unreachable!()
    };
    a.room_create(RoomCreate {
        name: "Den".into(),
        limit: 15,
        password: String::new(),
    })
    .unwrap();
    f.result(a, Action::RoomCreate, Code::Ok).await;
    for member in [&mut *b, &mut *c, &mut *d, &mut *e, &mut *fi, &mut *h, &mut *i] {
        member
            .room_enter(RoomEnter {
                owner,
                password: String::new(),
            })
            .unwrap();
        f.result(member, Action::RoomEnter, Code::Ok).await;
    }

    stand(b);
    room_event(&f, a, RoomEventKind::Left, Some("Bobby")).await;
    assert!(gm_line(&f, gm, "kill Carol").await.ok);
    room_event(&f, a, RoomEventKind::Left, Some("Carol")).await;
    assert!(gm_line(&f, gm, "summon Dana").await.ok);
    room_event(&f, a, RoomEventKind::Left, Some("Dana")).await;
    i.room_leave().unwrap();
    f.result(i, Action::RoomLeave, Code::Ok).await;
    room_event(&f, a, RoomEventKind::Left, Some("Ivan")).await;
    to_character_select(&f, fi).await;
    room_event(&f, a, RoomEventKind::Left, Some("Finn")).await;

    assert!(gm_line(&f, gm, "zone 2").await.ok);
    let destination = f
        .receive(gm, |message| match message {
            ServerMessage::ZoneChange(change) => Some(change.zone),
            _ => None,
        })
        .await;
    gm.zone_ready(destination).await.unwrap();
    assert!(gm_line(&f, gm, "summon Erin").await.ok);
    let destination = f
        .receive(e, |message| match message {
            ServerMessage::ZoneChange(change) => Some(change.zone),
            _ => None,
        })
        .await;
    assert_eq!(destination, 2);
    room_event(&f, a, RoomEventKind::Left, Some("Erin")).await;

    to_character_select(&f, a).await;
    room_event(&f, h, RoomEventKind::Closed, None).await;
    h.room_say(RoomSay {
        text: "anyone?".into(),
    })
    .unwrap();
    f.result(h, Action::RoomSay, Code::NotMember).await;
    f.world.harness.shutdown().await.unwrap();
}

fn rename_content() -> Content {
    social("[names]\nticket_timeout=5\n[mail]\ninterval=0\n")
        .file(
            "profile/rules/rename.luau",
            r#"return {use_item = function(_, item)
                return {code = "ok", consume = 0, opens = if item.id == 501 then "name_change_character" else "name_change_clan"}
            end}"#,
        )
        .file("tables/items.toml", "[[row]]\nid=501\nname='test.rename'\nstack_max=2\n[[row]]\nid=502\nname='test.clan_rename'")
}

/// The count of rename tickets (serial 101) `id` holds in its saved inventory.
async fn tickets(f: &Social, id: CharId) -> Option<u32> {
    f.saved(id)
        .await
        .inventory
        .iter()
        .find(|slot| slot.item.serial == 101)
        .map(|slot| slot.item.count)
}

async fn opened(f: &Social, bot: &mut Bot) -> NameChangeOpen {
    f.receive(bot, |message| match message {
        ServerMessage::NameChangeOpen(ticket) => Some(ticket),
        ServerMessage::ItemResult(reply) => {
            assert_eq!(reply.code, cs_bot::proto::ItemCode::Ok, "{reply:?}");
            None
        }
        _ => None,
    })
    .await
}

/// CSS-141, CSS-142 (T-CSS-16): an item opens a character or a clan ticket; a foreign ticket is
/// `expired`, a taken or invalid name reopens the ticket and consumes nothing; a change pays,
/// renames (`EntityName`, `FriendStatus` with the old name, the block list, clan members and
/// letters follow the id) and is logged with its source; the old name is held against GM
/// renames; a clan rename reaches the members; a ticket past `names.ticket_timeout` is `expired`.
#[tokio::test]
async fn t_css_16_item_tickets_rename_characters_and_clans() {
    let _timed = Timed::start("t_css_16");
    let f = Social::launch(
        rename_content(),
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
        |db, ids| {
            seed_clan(db, &ids[..2], "Blue");
            seed_gm(db, "Bobby", GmLevel::GameMaster);
            seed_state(db, ids[0], |state| {
                state.inventory = vec![instance(1, 0, 101, 501, 2), instance(1, 1, 102, 502, 1)].into();
            });
            contact(db, ids[0], ids[1], ContactList::Friends);
            contact(db, ids[1], ids[0], ContactList::Friends);
            contact(db, ids[1], ids[0], ContactList::Blocks);
            seed_letter(db, ids[2], Some((ids[0], "Alice")), "Name test", None);
        },
    )
    .await;
    let (mut a, alice) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    let (mut c, _) = f.enter(2).await;
    for bot in [&mut a, &mut b, &mut c] {
        ready(&f, bot).await;
    }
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
        .unwrap()
    };

    use_ticket(&a, 0);
    let ticket = opened(&f, &mut a).await;
    assert_eq!(
        (ticket.kind, ticket.reason),
        (NameChangeKind::Character, NameChangeReason::Start)
    );
    change(&c, ticket.ticket, "Alicia");
    f.result(&mut c, Action::NameChange, Code::Expired).await;
    change(&a, ticket.ticket, "Bobby");
    let taken = opened(&f, &mut a).await;
    assert_eq!(
        (taken.ticket, taken.reason),
        (ticket.ticket, NameChangeReason::Taken)
    );
    change(&a, ticket.ticket, "Alice!");
    let invalid = opened(&f, &mut a).await;
    assert_eq!(
        (invalid.ticket, invalid.reason),
        (ticket.ticket, NameChangeReason::Invalid)
    );
    assert_eq!(tickets(&f, f.ids[0]).await, Some(2));

    change(&a, ticket.ticket, "Alicia");
    let mut payment = false;
    let mut entity = false;
    f.receive(&mut a, |message| match message {
        ServerMessage::InventoryUpdate(update) if update.reason == cs_bot::proto::InventoryReason::Use => {
            payment = true;
            None
        }
        ServerMessage::EntityName(update) if update.id == alice.entity && update.name == "Alicia" => {
            assert!(payment, "renamed before the payment");
            entity = true;
            None
        }
        ServerMessage::SocialResult(reply) if reply.action == Action::NameChange => {
            assert!(entity, "answered before the entity name");
            assert_eq!((reply.code, reply.name.as_deref()), (Code::Ok, Some("Alicia")));
            Some(())
        }
        _ => None,
    })
    .await;
    assert_eq!(tickets(&f, f.ids[0]).await, Some(1));
    let history = match f
        .storage()
        .world_request(WorldRequest::NameHistory(
            WORLD,
            NameSubject::Character(f.ids[0]),
            10,
        ))
        .unwrap()
        .await
        .unwrap()
    {
        WorldResponse::NameHistory(records) => records,
        other => panic!("{other:?}"),
    };
    assert_eq!(history.len(), 1);
    assert_eq!(
        (history[0].old_name.as_str(), history[0].new_name.as_str()),
        ("Alice", "Alicia")
    );
    assert_eq!(
        history[0].source,
        NameSource::Item {
            actor: f.ids[0],
            serial: 101
        }
    );

    let (mut name, mut friend, mut blocked) = (false, false, false);
    f.receive(&mut b, |message| {
        match message {
            ServerMessage::EntityName(update) if update.id == alice.entity => {
                assert_eq!(update.name, "Alicia");
                name = true;
            }
            ServerMessage::FriendStatus(status) if status.name == "Alicia" => {
                assert_eq!(status.old_name.as_deref(), Some("Alice"));
                friend = true;
            }
            ServerMessage::BlockList(list) if list.names == ["Alicia"] => blocked = true,
            _ => {}
        }
        (name && friend && blocked).then_some(())
    })
    .await;
    assert!(
        f.members(&mut b)
            .await
            .members
            .iter()
            .any(|member| member.name == "Alicia")
    );
    assert_eq!(mailbox(&f, &mut c).await.letters[0].from, "Alicia");
    whisper(&c, "Alice", "old name");
    assert_eq!(whisper_failure(&f, &mut c).await, ChatFailReason::NoSuchPlayer);
    whisper(&c, "aLiCiA", "new name");
    hears(&f, &mut a, "new name").await;
    assert!(
        !gm_line(&f, &mut b, "rename Carol Alice").await.ok,
        "the old name is held"
    );
    assert!(gm_line(&f, &mut b, "rename Carol Claire").await.ok);

    use_ticket(&a, 1);
    let clan = opened(&f, &mut a).await;
    assert_eq!(clan.kind, NameChangeKind::Clan);
    change(&a, clan.ticket, "Azure");
    f.result(&mut a, Action::NameChange, Code::Ok).await;
    let info = f
        .receive(&mut b, |message| match message {
            ServerMessage::ClanInfo(info) => info.clan.filter(|clan| clan.name == "Azure"),
            _ => None,
        })
        .await;
    assert_eq!(info.name, "Azure");
    assert!(
        !gm_line(&f, &mut b, "clan rename Azure Blue").await.ok,
        "the old clan name is held"
    );

    use_ticket(&a, 0);
    let ticket = opened(&f, &mut a).await;
    paused(async {
        tokio::time::advance(Duration::from_secs(6)).await;
        change(&a, ticket.ticket, "Alison");
        f.result(&mut a, Action::NameChange, Code::Expired).await;
    })
    .await;
    assert_eq!(tickets(&f, f.ids[0]).await, Some(1));
    f.world.harness.shutdown().await.unwrap();
}

/// specs/48 `name_change` (Q-1933): a talk event with `{ op = "name_change", kind = "character", item }`
/// opens CSS-141's ticket for a holder (`NameChangeOpen { start, character }`, then the event goes
/// on) with a held unit as the source item, consumed only by CSS-142's accepted change; a
/// non-holder takes the failure flow with no ticket; a CSS-141 refusal (`already_in_clan` under
/// `names.character_in_clan = false`) sends its `SocialResult` and takes the failure flow; neither
/// consumes anything. `kind = "clan"` opens the chief's ticket for its clan's name.
#[tokio::test]
async fn nqs_022_name_change_action_opens_a_ticket_with_a_held_source_item() {
    let _timed = Timed::start("nqs_022_name_change");
    let events = "
[[event]]
id=1
do=[{op='name_change',kind='character',item=501,on_fail=3},{op='say',text='test.answer'}]
[[event]]
id=3
do=[{op='say',text='test.fallback'}]
[[event]]
id=4
do=[{op='name_change',kind='clan',on_fail=3},{op='say',text='test.answer'}]
";
    let content = super::npc_events::talk_content(events, "return {}", "", "")
        .file(
            "profile/profile.toml",
            "name='synthetic'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['looks','quests_party','social']",
        )
        .file("profile/social.toml", "[names]\ncharacter_in_clan=false\n");
    let f = Social::launch(
        content,
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
        |db, ids| {
            seed_clan(db, &ids[2..], "Blue");
            seed_state(db, ids[0], |state| {
                state.inventory = vec![instance(1, 0, 101, 501, 2)].into();
            });
            seed_state(db, ids[2], |state| {
                state.inventory = vec![instance(1, 0, 103, 501, 1)].into();
            });
        },
    )
    .await;
    let held = async |id: CharId, serial: u64| {
        f.saved(id)
            .await
            .inventory
            .iter()
            .find(|slot| slot.item.serial == serial)
            .map(|slot| slot.item.count)
    };
    // The run's name-change messages, up to its dialogue's text.
    let talk = async |bot: &mut Bot, npc: EntityId| {
        bot.interact(npc).unwrap();
        let mut seen = Vec::new();
        let text = f
            .receive(bot, |message| match message {
                ServerMessage::NpcDialog(dialogue) => Some(dialogue.text),
                ServerMessage::NameChangeOpen(_) => {
                    seen.push(message);
                    None
                }
                ServerMessage::SocialResult(ref reply) if reply.action == Action::NameChange => {
                    seen.push(message);
                    None
                }
                _ => None,
            })
            .await;
        (seen, text)
    };

    let (mut a, _, entry) = f.enter_with_entry(0).await;
    let npc = entry.npcs().find(|npc| npc.template == 1).unwrap().id;
    ready(&f, &mut a).await;
    let (seen, text) = talk(&mut a, npc).await;
    let [ServerMessage::NameChangeOpen(ticket)] = seen.as_slice() else {
        panic!("{seen:?}");
    };
    assert_eq!(
        (ticket.kind, ticket.reason, text.as_str()),
        (NameChangeKind::Character, NameChangeReason::Start, "test.answer")
    );
    assert_eq!(
        held(f.ids[0], 101).await,
        Some(2),
        "nothing is consumed at the start"
    );
    a.name_change(NameChange {
        ticket: ticket.ticket,
        name: "Alicia".into(),
    })
    .unwrap();
    f.result(&mut a, Action::NameChange, Code::Ok).await;
    assert_eq!(
        held(f.ids[0], 101).await,
        Some(1),
        "the accepted change consumes one unit"
    );
    let history = match f
        .storage()
        .world_request(WorldRequest::NameHistory(
            WORLD,
            NameSubject::Character(f.ids[0]),
            10,
        ))
        .unwrap()
        .await
        .unwrap()
    {
        WorldResponse::NameHistory(records) => records,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        history.iter().map(|record| record.source).collect::<Vec<_>>(),
        [NameSource::Item {
            actor: f.ids[0],
            serial: 101
        }]
    );

    // Not held: the failure flow, no ticket and no result.
    let (mut b, _) = f.enter(1).await;
    ready(&f, &mut b).await;
    let (seen, text) = talk(&mut b, npc).await;
    assert!(seen.is_empty(), "{seen:?}");
    assert_eq!(text, "test.fallback");

    // CSS-141's refusal: its result, the failure flow, nothing consumed.
    let (mut c, _) = f.enter(2).await;
    ready(&f, &mut c).await;
    let (seen, text) = talk(&mut c, npc).await;
    let [ServerMessage::SocialResult(refused)] = seen.as_slice() else {
        panic!("{seen:?}");
    };
    assert_eq!(
        (refused.code, text.as_str()),
        (Code::AlreadyInClan, "test.fallback")
    );
    assert_eq!(held(f.ids[2], 103).await, Some(1));

    // `kind = "clan"`: the chief's ticket is for its clan's name.
    let chief_npc = entry.npcs().find(|npc| npc.template == 11).unwrap().id;
    let (seen, text) = talk(&mut c, chief_npc).await;
    let [ServerMessage::NameChangeOpen(ticket)] = seen.as_slice() else {
        panic!("{seen:?}");
    };
    assert_eq!(
        (ticket.kind, ticket.reason, text.as_str()),
        (NameChangeKind::Clan, NameChangeReason::Start, "test.answer")
    );
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-157 (T-CSS-04, T-CSS-13): a deleted chief leaves its clan by `clans.chief_leave` with
/// `refuse` treated as `transfer`, its friend entries go on both sides (`removed` to the online
/// friend), and its unread sent letter stays with the receiver.
#[tokio::test]
async fn css_157_deleted_character_leaves_clan_friends_and_keeps_sent_letters() {
    let _timed = Timed::start("css_157");
    let f = Social::launch(
        social("[clans]\nchief_leave='refuse'\n"),
        &[("Alice", 1, 1), ("Bobby", 1, 1), ("Carol", 1, 1)],
        |db, ids| {
            seed_clan(db, &ids[..2], "Blue");
            contact(db, ids[2], ids[0], ContactList::Friends);
            contact(db, ids[0], ids[2], ContactList::Friends);
            seed_letter(db, ids[2], Some((ids[0], "Alice")), "Before I go", None);
        },
    )
    .await;
    let (mut b, _) = f.enter(1).await;
    let (mut c, _) = f.enter(2).await;
    ready(&f, &mut c).await;
    let (mut a, _) = f.world_session("Alice").await;
    let deleted = a.delete_character(f.ids[0].0, "Alice").await.unwrap();
    assert_eq!(deleted.result, cs_bot::proto::DeleteCharacterReason::Ok);

    let event = f.clan_event(&mut b, cs_bot::proto::ClanEventKind::Chief).await;
    assert_eq!(
        (event.name.as_deref(), event.other.as_deref()),
        (Some("Alice"), Some("Bobby"))
    );
    let api = f.clans();
    assert!(api.membership(f.ids[0]).is_none());
    assert_eq!(api.membership(f.ids[1]).unwrap().duty, 1);
    let status = friend_status(&f, &mut c, "Alice").await;
    assert!(status.removed && !status.online && !status.party, "{status:?}");
    let contacts = match f
        .storage()
        .world_request(WorldRequest::Social(Box::new(db_social::Request::Contacts(
            f.ids[2],
            ContactList::Friends,
            200,
        ))))
        .unwrap()
        .await
        .unwrap()
    {
        WorldResponse::Social(db_social::Response::Contacts(contacts)) => contacts,
        other => panic!("{other:?}"),
    };
    assert!(contacts.is_empty(), "{contacts:?}");
    let kept = letters(&f, f.ids[2]).await;
    assert_eq!(kept.len(), 1);
    assert_eq!(
        (kept[0].subject.as_str(), kept[0].sender_name.as_str()),
        ("Before I go", "Alice")
    );
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-176 (T-CSS-17 "flood"): a character disconnected for flooding leaves every
/// per-character collection: its room closes, its challenge is declined, the alliance invite it
/// was asked is expired, and nothing holds it afterwards.
#[tokio::test]
async fn t_css_17_flood_disconnect_releases_every_per_character_collection() {
    use cs_bot::proto::{
        AllianceInvite, ClanInvite, ClanWarDeclare, ClanWarKind, ClanWarPhase, DisconnectReason,
    };
    let _timed = Timed::start("css_176");
    let f = Social::launch_with(
        social("[friends]\ninterval=0\n"),
        &[
            ("Alice", 1, 1),
            ("Bobby", 1, 1),
            ("Carol", 1, 1),
            ("Dana", 1, 1),
            ("Erin", 1, 1),
        ],
        |db, ids| {
            for (index, name) in [(0, "Blue"), (1, "Gold"), (4, "Grey")] {
                seed_clan(db, &ids[index..=index], name);
            }
        },
        |config| config.limits.rate_social_burst = 32,
    )
    .await;
    let (mut a, alice) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    let (mut c, carol) = f.enter(2).await;
    let (mut d, _) = f.enter(3).await;
    let (mut e, erin) = f.enter(4).await;
    ready(&f, &mut a).await;
    let api = f.clans();

    a.friend_add(FriendAdd { name: "Bobby".into() }).unwrap();
    f.result(&mut a, Action::FriendAdd, Code::Ok).await;
    a.clan_invite(ClanInvite { target: carol.entity }).unwrap();
    f.receive(&mut c, |message| match message {
        ServerMessage::ClanInvited(invite) => Some(invite),
        _ => None,
    })
    .await;
    b.alliance_invite(AllianceInvite { target: alice.entity })
        .unwrap();
    f.receive(&mut a, |message| match message {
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
    f.receive(&mut e, |message| match message {
        ServerMessage::ClanWarChallenged(challenge) => Some(challenge),
        _ => None,
    })
    .await;
    a.room_create(RoomCreate {
        name: "Den".into(),
        limit: 4,
        password: String::new(),
    })
    .unwrap();
    f.result(&mut a, Action::RoomCreate, Code::Ok).await;
    d.room_enter(RoomEnter {
        owner: alice.entity,
        password: String::new(),
    })
    .unwrap();
    f.result(&mut d, Action::RoomEnter, Code::Ok).await;
    let held = api.retained_for_test(f.ids[0]);
    for name in [
        "online",
        "clan invites",
        "alliance invites",
        "challenges",
        "friends online",
        "friend reverse index",
    ] {
        assert!(held.contains(&name), "{name} not held before the flood: {held:?}");
    }

    // The limits clock stands still: past the burst every frame is dropped until the
    // connection is closed for flooding.
    let mut sent = 0;
    loop {
        match a.send(ClientMessage::ClanMembersRequest(
            cs_bot::proto::ClanMembersRequest {},
        )) {
            Ok(()) => sent += 1,
            Err(cs_bot::BotError::QueueFull) => tokio::task::yield_now().await,
            Err(_) => break,
        }
        if sent > 5_000 {
            break;
        }
    }
    assert_eq!(closed(&mut a).await, DisconnectReason::ProtocolError);
    room_event(&f, &mut d, RoomEventKind::Closed, None).await;
    f.receive(&mut e, |message| match message {
        ServerMessage::ClanWarState(war) if war.state == ClanWarPhase::Declined => Some(()),
        _ => None,
    })
    .await;
    f.result(&mut b, Action::AllianceInvite, Code::Expired).await;
    // The disconnected character's holds are released off the test's steps: tick until they
    // are, bounded only by the watchdog (not a number of ticks).
    let released = timeout(WATCHDOG, async {
        while !api.retained_for_test(f.ids[0]).is_empty() {
            f.world.tick(1).await.unwrap();
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(
        released.is_ok(),
        "still held: {:?}",
        api.retained_for_test(f.ids[0])
    );
    for index in [1, 2, 4] {
        let held = api.retained_for_test(f.ids[index]);
        for released in [
            "clan invites",
            "invite reservations",
            "alliance invites",
            "challenges",
        ] {
            assert!(!held.contains(&released), "{} still in {released}", f.ids[index]);
        }
    }
    f.world.harness.shutdown().await.unwrap();
}

/// Log lines written while a closure runs on this thread.
#[derive(Clone, Default)]
struct Captured(Arc<StdMutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        std::io::Write::write(&mut *self.0.lock().unwrap(), data)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Captured {
    fn run<T>(&self, work: impl FnOnce() -> T) -> T {
        let writer = self.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(tracing::Level::INFO)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, work)
    }

    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

/// CSS-161, CSS-162 (T-CSS-18 "administrative commands"): `clan list | show | rename | set-chief
/// | disband | restore` and `mail purge` on a stopped server's database, each change logged with
/// the local operator as its actor.
#[test]
fn t_css_18_stopped_server_clan_commands_and_mail_purge_are_logged() {
    use cs_server::admin::social::{ClanCommand, stopped_clan, stopped_mail_purge};
    use cs_server::admin::{AdminCommand, AdminContext};
    let _timed = Timed::start("t_css_18_admin");
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::t_css_18_stopped_server_clan_commands_and_mail_purge_are_logged"
    )) {
        return;
    }
    let release = social("[clans]\nname_hold_days=1\n").build();
    let config = Harness::config(&release.root, REALM).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("realm.sqlite");
    let ids = {
        let db = SqliteStorage::open(
            &path,
            cs_storage::StorageConfig::default(),
            Arc::new(cs_storage::SystemClock),
        )
        .unwrap();
        let hash = cs_storage::password::hash(PASSWORD, &config.login.password_hash).unwrap();
        let ids: Vec<CharId> = ["Alice", "Bobby"]
            .into_iter()
            .map(|name| {
                let account = db.create_account(name, &hash).unwrap();
                db.create_character(&NewCharacter {
                    account_id: account.id,
                    world: WORLD,
                    slot: 0,
                    name: name.to_owned(),
                    nation: 1,
                    race: 1,
                    class: 1,
                    appearance: vec![],
                    state: CharacterState {
                        level: 3,
                        zone: 1,
                        position: [4.0, 0.0, 4.0],
                        hp: 100,
                        ..Default::default()
                    },
                })
                .unwrap()
                .id
            })
            .collect();
        seed_clan(&db, &ids, "Blue");
        let mut expired = db_social::Letter {
            id: 0,
            receiver: ids[0],
            sender: None,
            sender_name: "Town".into(),
            kind: db_social::LetterKind::System,
            subject: "Old".into(),
            text: String::new(),
            money: 0,
            item: None,
            sent: 1,
            read: false,
            expires: 2,
        };
        for subject in ["Old", "Older"] {
            expired.subject = subject.into();
            db.world_request(&WorldRequest::Social(Box::new(db_social::Request::Send(
                db_social::MailSend {
                    letter: expired.clone(),
                    world: WORLD,
                    capacity: 20,
                    system_over_capacity: true,
                    blocks_max: 200,
                    daily_max: 50,
                    payment: None,
                },
            ))))
            .unwrap();
        }
        ids
    };
    let ctx = AdminContext::open(&path, Some(&config), AdminCommand::AccountWrite).unwrap();
    let log = Captured::default();
    let run = |command: ClanCommand| log.run(|| stopped_clan(&ctx, Some(&config), WORLD, &command));
    let listed = run(ClanCommand::List).unwrap();
    assert_eq!(listed.len(), 1);
    assert!(
        listed[0].contains("| Blue |") && listed[0].contains("2 members"),
        "{listed:?}"
    );
    let shown = run(ClanCommand::Show { clan: "blue".into() }).unwrap().join("\n");
    assert!(
        shown.contains("Blue") && shown.contains("Alice") && shown.contains("Bobby"),
        "{shown}"
    );
    assert!(
        run(ClanCommand::Show {
            clan: "Nobody".into()
        })
        .is_err()
    );
    assert!(
        run(ClanCommand::Rename {
            clan: "Blue".into(),
            name: "x".into()
        })
        .is_err(),
        "the clan name rule applies"
    );
    run(ClanCommand::Rename {
        clan: "Blue".into(),
        name: "Azure".into(),
    })
    .unwrap();
    run(ClanCommand::SetChief {
        clan: "Azure".into(),
        character: "Bobby".into(),
    })
    .unwrap();
    let snapshot = |ctx: &AdminContext| match ctx
        .storage
        .world_request(&WorldRequest::Clan(Box::new(cs_storage::clans::Request::Load(
            WORLD,
        ))))
        .unwrap()
    {
        WorldResponse::Clan(cs_storage::clans::Response::Snapshot { clans, .. }) => clans,
        other => panic!("{other:?}"),
    };
    let clans = snapshot(&ctx);
    assert_eq!((clans[0].name.as_str(), clans[0].chief), ("Azure", ids[1]));
    run(ClanCommand::Disband { clan: "Azure".into() }).unwrap();
    assert!(snapshot(&ctx).is_empty());
    assert!(run(ClanCommand::List).unwrap().is_empty());
    run(ClanCommand::Restore { clan: "Azure".into() }).unwrap();
    let clans = snapshot(&ctx);
    assert_eq!((clans.len(), clans[0].name.as_str()), (1, "Azure"));
    assert_eq!(
        log.run(|| stopped_mail_purge(&ctx, Some(&config), WORLD))
            .unwrap(),
        2
    );

    let text = log.text();
    for line in [
        "name change",
        "clan chief changed",
        "clan disbanded",
        "clan restored",
    ] {
        assert!(
            text.lines()
                .any(|logged| logged.contains(line) && logged.contains("local operator")),
            "{line} not logged with its actor:\n{text}"
        );
    }
}

/// CSS-133: standing up removes a room member, and a posture it already has is not standing up.
/// A member seated by joining (`rooms.sit`, default true) that sends `Posture { sitting: true }`
/// again, and with `rooms.sit` off a member left standing that sends `Posture { sitting: false }`,
/// stays in the room and its next line is sent; sitting down and standing up then removes it with
/// `RoomEvent { left }` to the owner.
#[tokio::test]
async fn css_133_a_repeated_sit_or_stand_keeps_a_room_member() {
    let _timed = Timed::start("css_133_repeated_posture");
    for (values, sitting) in [("", true), ("[rooms]\nsit=false\n", false)] {
        let f = Social::launch(social(values), &[("Alice", 1, 1), ("Bobby", 1, 1)], |_, _| {}).await;
        let (mut a, alice) = f.enter(0).await;
        let (mut b, _) = f.enter(1).await;
        a.room_create(RoomCreate {
            name: "Den".into(),
            limit: 4,
            password: String::new(),
        })
        .unwrap();
        f.result(&mut a, Action::RoomCreate, Code::Ok).await;
        b.room_enter(RoomEnter {
            owner: alice.entity,
            password: String::new(),
        })
        .unwrap();
        f.result(&mut b, Action::RoomEnter, Code::Ok).await;

        b.send(ClientMessage::Posture(Posture { sitting })).unwrap();
        b.room_say(RoomSay {
            text: "still here".into(),
        })
        .unwrap();
        f.result(&mut b, Action::RoomSay, Code::Ok).await;
        b.send(ClientMessage::Posture(Posture { sitting: true })).unwrap();
        stand(&b);
        room_event(&f, &mut a, RoomEventKind::Left, Some("Bobby")).await;
        f.world.harness.shutdown().await.unwrap();
    }
}

#[path = "social_services/item_use.rs"]
mod item_use;

#[path = "social_services/stat_points.rs"]
mod stat_points;

/// CSS-101: a receiver's block list counts against senders below GM level 2 only: with a helper
/// (level 1) and a game master (level 2) both on Alice's block list, the helper's whisper fails
/// and the game master's reaches her.
#[tokio::test]
async fn css_101_a_block_list_entry_holds_a_helper_and_lets_a_level_two_gm_through() {
    let _timed = Timed::start("css_101_block_list_gm");
    let f = Social::launch(
        social("[friends]\ninterval=0\n"),
        &[("Alice", 1, 1), ("Helen", 1, 1), ("Gary", 1, 1)],
        |db, _| {
            seed_gm(db, "Helen", GmLevel::Helper);
            seed_gm(db, "Gary", GmLevel::GameMaster);
        },
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut h, _) = f.enter(1).await;
    let (g, _) = f.enter(2).await;
    ready(&f, &mut a).await;
    ready(&f, &mut h).await;

    for name in ["Helen", "Gary"] {
        a.block_add(BlockAdd { name: name.into() }).unwrap();
        f.result(&mut a, Action::BlockAdd, Code::Ok).await;
    }
    whisper(&h, "Alice", "from a helper");
    whisper_failure(&f, &mut h).await;
    whisper(&g, "Alice", "from a game master");
    hears(&f, &mut a, "from a game master").await;
    f.world.harness.shutdown().await.unwrap();
}

/// CSS-105 with `whisper.block_persist`: a `WhisperBlock` change sent while the previous one is
/// still being stored is stored after it, so the last one sent wins: on, then off at once,
/// leaves the preference stored off and whispers reaching the player.
#[tokio::test]
async fn css_105_a_whisper_block_change_behind_a_pending_one_is_stored_last() {
    let _timed = Timed::start("css_105_pending_preference");
    let f = Social::launch(
        social("[friends]\ninterval=0\n[whisper]\nblock_persist=true\n"),
        &[("Alice", 1, 1), ("Bobby", 1, 1)],
        |_, _| {},
    )
    .await;
    let (mut a, _) = f.enter(0).await;
    let (mut b, _) = f.enter(1).await;
    ready(&f, &mut a).await;

    a.whisper_block(true).unwrap();
    a.whisper_block(false).unwrap();
    // A refused BlockAdd travels behind both on Alice's social stream.
    a.block_add(BlockAdd {
        name: "Nobody".into(),
    })
    .unwrap();
    f.result(&mut a, Action::BlockAdd, Code::NotFound).await;
    let stored = || async {
        match f
            .storage()
            .world_request(WorldRequest::Social(Box::new(
                db_social::Request::WhisperPreference(f.ids[0]),
            )))
            .unwrap()
            .await
            .unwrap()
        {
            WorldResponse::Social(db_social::Response::WhisperPreference(blocked)) => blocked,
            other => panic!("{other:?}"),
        }
    };
    // The second write starts once the first is stored: until then a whisper is still refused
    // `blocked`; once it is, the whisper reaches Alice.
    timeout(WATCHDOG, async {
        for probe in 0.. {
            let text = format!("probe {probe}");
            whisper(&b, "Alice", &text);
            tokio::select! {
                () = hears(&f, &mut a, &text) => break,
                reason = whisper_failure(&f, &mut b) => assert_eq!(reason, ChatFailReason::Blocked),
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the later preference (off) never applied");
    assert!(!stored().await);
    f.world.harness.shutdown().await.unwrap();
}
