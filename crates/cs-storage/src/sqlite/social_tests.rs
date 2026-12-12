//! Friends, blocks, whisper preference and letters in storage (specs/49 CSS-100, CSS-101,
//! CSS-105, CSS-110 to CSS-115, CSS-155) on an in-memory database (TST-007).

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use super::SqliteStorage;
use super::fixture_tests::{NOW, WORLD, account, character, item, item_log, number, store, world};
use crate::social::{
    ContactChange, ContactList, HoldingsChange, Letter, LetterKind, MailSend, Refusal, Request, Response,
};
use crate::world::{WorldRequest, WorldResponse};
use crate::{CharId, ItemHoldings, ItemLogEntry, ItemLogKind, ItemParty, Storage};

fn social(db: &SqliteStorage, request: Request) -> Response {
    match world(db, WorldRequest::Social(Box::new(request))) {
        WorldResponse::Social(response) => response,
        other => panic!("not a social answer: {other:?}"),
    }
}

fn change(owner: CharId, list: ContactList, name: &str, add: bool, max: u16, cross_nation: bool) -> Request {
    Request::ContactChange(ContactChange {
        owner,
        world: WORLD,
        list,
        name: name.to_owned(),
        add,
        max,
        cross_nation,
        now: NOW,
    })
}

fn added_at(mut request: Request, now: i64) -> Request {
    if let Request::ContactChange(change) = &mut request {
        change.now = now;
    }
    request
}

fn refused(response: Response) -> Refusal {
    match response {
        Response::Refused(refusal) => refusal,
        other => panic!("not refused: {other:?}"),
    }
}

fn names(response: Response) -> Vec<String> {
    match response {
        Response::Contacts(list) | Response::ContactChanged(_, list) => {
            list.into_iter().map(|contact| contact.name).collect()
        }
        other => panic!("not a contact list: {other:?}"),
    }
}

/// CSS-100, CSS-101: a friend or block is added by its folded name in the world; a missing or
/// deleted name, the requester itself, a listed name, another nation without `cross_nation` and a
/// full list are refused with their codes; a block list of size 0 is `unavailable`; removing an
/// unlisted name is `not_found`; lists come back in the order added, without deleted characters.
/// CSS-105: the stored whisper preference is set and read, and a missing character is `not_found`.
#[test]
fn css_100_101_105_contacts_are_checked_listed_in_order_and_whisper_preference_is_stored() {
    let (db, _) = store();
    let owner_account = account(&db, "Owners");
    let other_account = account(&db, "Others");
    let owner = character(&db, owner_account, WORLD, 0, "Owner", 1, 0);
    character(&db, other_account, WORLD, 0, "Alpha", 1, 0);
    character(&db, other_account, WORLD, 1, "Bravo", 2, 0);
    let gone = character(&db, other_account, WORLD, 2, "Gone", 1, 0);
    character(&db, other_account, 2, 0, "Elsewhere", 1, 0);
    use ContactList::{Blocks, Friends};

    assert_eq!(
        refused(social(&db, change(owner, Friends, "nobody", true, 5, true))),
        Refusal::NotFound
    );
    assert_eq!(
        refused(social(&db, change(owner, Friends, "Elsewhere", true, 5, true))),
        Refusal::NotFound
    );
    assert_eq!(
        refused(social(&db, change(owner, Friends, "OWNER", true, 5, true))),
        Refusal::SelfTarget
    );
    assert_eq!(
        refused(social(&db, change(owner, Friends, "bravo", true, 5, false))),
        Refusal::OtherNation
    );
    assert_eq!(
        names(social(&db, change(owner, Friends, "bravo", true, 5, true))),
        ["Bravo"]
    );
    assert_eq!(
        refused(social(&db, change(owner, Friends, "Bravo", true, 5, true))),
        Refusal::Duplicate
    );
    assert_eq!(
        refused(social(&db, change(owner, Friends, "Alpha", true, 1, true))),
        Refusal::Limit
    );
    assert_eq!(
        names(social(
            &db,
            added_at(change(owner, Friends, "alpha", true, 5, true), NOW + 1)
        )),
        ["Bravo", "Alpha"]
    );
    assert_eq!(
        names(social(
            &db,
            added_at(change(owner, Friends, "gone", true, 5, true), NOW + 2)
        )),
        ["Bravo", "Alpha", "Gone"]
    );
    db.delete_character(gone).unwrap();
    assert_eq!(
        names(social(&db, Request::Contacts(owner, Friends, 5))),
        ["Bravo", "Alpha"]
    );
    // The listing is capped at the list size it is asked for.
    assert_eq!(
        names(social(&db, Request::Contacts(owner, Friends, 1))),
        ["Bravo"]
    );
    let Response::ContactChanged(removed, rest) =
        social(&db, change(owner, Friends, "Bravo", false, 5, true))
    else {
        panic!("not removed")
    };
    assert_eq!((removed.name.as_str(), removed.nation), ("Bravo", 2));
    assert_eq!(
        rest.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        ["Alpha"]
    );
    assert_eq!(
        refused(social(&db, change(owner, Friends, "Bravo", false, 5, true))),
        Refusal::NotFound
    );

    // Blocks are a separate list; a size of 0 turns blocking off.
    assert_eq!(
        refused(social(&db, change(owner, Blocks, "Alpha", true, 0, true))),
        Refusal::Unavailable
    );
    assert_eq!(
        names(social(&db, change(owner, Blocks, "Alpha", true, 5, true))),
        ["Alpha"]
    );
    assert_eq!(
        names(social(&db, Request::Contacts(owner, Friends, 5))),
        ["Alpha"]
    );
    assert_eq!(names(social(&db, Request::Contacts(owner, Blocks, 5))), ["Alpha"]);

    let preference = |db: &SqliteStorage, id| match social(db, Request::WhisperPreference(id)) {
        Response::WhisperPreference(blocked) => blocked,
        other => panic!("{other:?}"),
    };
    assert!(!preference(&db, owner));
    assert!(matches!(
        social(&db, Request::SetWhisperPreference(owner, true)),
        Response::WhisperPreference(true)
    ));
    assert!(preference(&db, owner));
    assert_eq!(
        refused(social(&db, Request::SetWhisperPreference(gone, true))),
        Refusal::NotFound
    );
}

fn letter(receiver: CharId, sender: Option<CharId>, kind: LetterKind, money: u64, sent: i64) -> Letter {
    Letter {
        id: 0,
        receiver,
        sender,
        sender_name: "The Crown".into(),
        kind,
        subject: "Greetings".into(),
        text: "Body".into(),
        money,
        item: None,
        sent,
        read: false,
        expires: sent + 7 * 86_400,
    }
}

fn send(letter: Letter, capacity: u16, daily_max: u16, payment: Option<HoldingsChange>) -> Request {
    // The server sets this for system letters only (CSS-115).
    let system_over_capacity = letter.sender.is_none();
    Request::Send(MailSend {
        letter,
        world: WORLD,
        capacity,
        system_over_capacity,
        blocks_max: 50,
        daily_max,
        payment,
    })
}

fn sent(response: Response) -> (u64, bool, u16, u16) {
    match response {
        Response::Sent(id, delivered, status) => (id, delivered, status.letters, status.unread),
        other => panic!("not sent: {other:?}"),
    }
}

/// CSS-110, CSS-111: a player letter to a missing receiver is `not_found`, to a full mailbox
/// `mailbox_full`, from a blocked sender `not_allowed`, and past the daily count `too_soon`; a
/// sent letter takes the sender's money and item in the same transaction and logs them, stores
/// the sender's current name, and is listed newest first. CSS-112: the mailbox and its count.
/// CSS-115: system letters ignore capacity; past the 200 held they wait and are delivered in order
/// when a letter is deleted.
#[test]
fn css_110_115_letters_are_refused_in_order_stored_with_their_payment_and_held_past_200() {
    let (db, _) = store();
    let accounts = account(&db, "Writers");
    let sender = character(&db, accounts, WORLD, 0, "Sender", 1, 1_000);
    let receiver = character(&db, accounts, WORLD, 1, "Receiver", 1, 0);
    let blocked = character(&db, accounts, WORLD, 2, "Pest", 1, 0);
    let stranger = character(&db, accounts, 2, 0, "Stranger", 1, 0);
    social(&db, change(receiver, ContactList::Blocks, "Pest", true, 50, true));

    let player = |money, sent| letter(receiver, Some(sender), LetterKind::Player, money, sent);
    assert_eq!(
        refused(social(
            &db,
            send(
                letter(stranger, Some(sender), LetterKind::Player, 0, NOW),
                20,
                50,
                None
            )
        )),
        Refusal::NotFound
    );
    let mut pest = letter(receiver, Some(blocked), LetterKind::Player, 0, NOW);
    pest.sender_name = "Pest".into();
    assert_eq!(
        refused(social(&db, send(pest, 20, 50, None))),
        Refusal::NotAllowed
    );

    let parcel = item(900, 31);
    let mut first = player(300, NOW);
    first.item = Some(parcel.clone());
    first.sender_name = "Old name".into();
    let payment = HoldingsChange {
        owner: sender,
        holdings: ItemHoldings {
            slots: Vec::new(),
            money: 650,
            revision: 0,
        },
        log: vec![ItemLogEntry {
            time: NOW,
            kind: ItemLogKind::Mail,
            item: Some(parcel.clone()),
            related_serial: None,
            from: Some(ItemParty::Character {
                id: sender,
                name: "Sender".into(),
            }),
            to: None,
            zone: 1,
            money: 350,
        }],
    };
    let (first_id, delivered, letters, unread) = sent(social(&db, send(first, 20, 2, Some(payment))));
    assert!(delivered);
    assert_eq!((letters, unread), (1, 1));
    assert_eq!(db.load_character(sender).unwrap().unwrap().state.money, 650);
    assert_eq!(item_log(&db), [("mail".to_owned(), Some(900), None, None, 350)]);
    let (second_id, _, letters, _) = sent(social(&db, send(player(0, NOW + 5), 20, 2, None)));
    assert_eq!(letters, 2);
    assert_eq!(
        refused(social(&db, send(player(0, NOW + 10), 20, 2, None))),
        Refusal::TooSoon
    );
    // A new UTC day starts a new count; a full mailbox is refused first.
    assert_eq!(
        refused(social(&db, send(player(0, NOW + 86_400), 2, 2, None))),
        Refusal::MailboxFull
    );
    sent(social(&db, send(player(0, NOW + 86_400), 20, 2, None)));

    let Response::Mailbox(list) = social(&db, Request::Mailbox(receiver)) else {
        panic!("no mailbox")
    };
    assert_eq!(list.len(), 3);
    assert_eq!(list[1].id, second_id);
    assert_eq!(list[2].id, first_id);
    let oldest = &list[2];
    assert_eq!(oldest.sender_name, "Sender");
    assert_eq!((oldest.money, oldest.item.as_ref()), (300, Some(&parcel)));
    assert!(matches!(
        social(&db, Request::MailboxCount(receiver)),
        Response::MailboxCount(status) if status.letters == 3 && status.unread == 3
    ));
    let Response::Letter(found) = social(&db, Request::Letter(receiver, first_id)) else {
        panic!("no letter")
    };
    assert_eq!(&found, oldest);
    assert_eq!(
        refused(social(&db, Request::Letter(sender, first_id))),
        Refusal::NotFound
    );
    assert_eq!(
        refused(social(&db, Request::Letter(receiver, u64::MAX))),
        Refusal::NotFound
    );

    // System letters: over capacity up to 200 held, then they wait.
    let system = |sent| letter(sender, None, LetterKind::System, 0, sent);
    for n in 0..200 {
        assert!(sent(social(&db, send(system(NOW + n), 20, 2, None))).1);
    }
    let (waiting, delivered, letters, _) = sent(social(&db, send(system(NOW + 500), 20, 2, None)));
    assert!(!delivered);
    assert_eq!(letters, 200);
    let Response::Mailbox(list) = social(&db, Request::Mailbox(sender)) else {
        panic!("no mailbox")
    };
    assert!(list.iter().all(|letter| letter.id != waiting));
    assert_eq!(
        refused(social(&db, Request::Letter(sender, waiting))),
        Refusal::NotFound
    );
    let Response::Deleted { promoted, mailbox } =
        social(&db, Request::Delete(sender, vec![list[0].id], false, NOW + 600))
    else {
        panic!("not deleted")
    };
    assert!(promoted);
    assert_eq!(mailbox.letters, 200);
    assert!(matches!(
        social(&db, Request::Letter(sender, waiting)),
        Response::Letter(_)
    ));
}

/// CSS-113: a first read marks the letter read and may set a new expiry, and answers the new
/// count; a repeated read changes nothing. Taking checks the letter still holds what was shown
/// (`stale`), moves the contents, and deletes a read letter when asked or keeps it emptied.
/// Deleting validates every id first: a missing or other character's letter is `not_found` and
/// a letter with contents `not_allowed` unless allowed; then all go, their contents logged as
/// discarded.
#[test]
fn css_113_read_take_and_delete_check_their_letters_and_move_or_discard_the_contents() {
    let (db, _) = store();
    let accounts = account(&db, "Readers");
    let reader = character(&db, accounts, WORLD, 0, "Reader", 1, 0);
    let other = character(&db, accounts, WORLD, 1, "Other", 1, 0);
    let stocked = |n: u64| {
        let mut stocked = letter(reader, None, LetterKind::System, 40, NOW);
        stocked.item = Some(item(77 + n, 5));
        stocked
    };
    let ids: Vec<u64> = (0..3)
        .map(|n| sent(social(&db, send(stocked(n), 20, 50, None))).0)
        .collect();
    let plain = sent(social(
        &db,
        send(letter(reader, None, LetterKind::Notice, 0, NOW), 20, 50, None),
    ))
    .0;

    let Response::Read(read, Some(status)) = social(&db, Request::Read(reader, ids[0], Some(NOW + 99)))
    else {
        panic!("first read")
    };
    assert!(read.read);
    assert_eq!(read.expires, NOW + 99);
    assert_eq!((status.letters, status.unread), (4, 3));
    let Response::Read(again, None) = social(&db, Request::Read(reader, ids[0], Some(NOW + 500))) else {
        panic!("second read")
    };
    assert_eq!(again.expires, NOW + 99);
    assert_eq!(
        refused(social(&db, Request::Read(other, ids[0], None))),
        Refusal::NotFound
    );

    // The server's new holdings: every item taken so far, one per bag place, and the money.
    let take = |id, expected: &Letter, revision: u64, delete_when_empty| Request::Take {
        id,
        expected: expected.clone(),
        change: HoldingsChange {
            owner: reader,
            holdings: ItemHoldings {
                slots: (0..=revision)
                    .map(|n| crate::InventorySlot {
                        place: crate::ItemPlace {
                            area: 1,
                            index: n as u16,
                        },
                        item: item(77 + n, 5),
                    })
                    .collect(),
                money: 40 * (revision + 1),
                revision,
            },
            log: Vec::new(),
        },
        delete_when_empty,
    };
    let mut changed = stocked(0);
    changed.money = 41;
    assert_eq!(
        refused(social(&db, take(ids[0], &changed, 0, true))),
        Refusal::Stale
    );
    assert_eq!(
        refused(social(&db, take(9_999, &stocked(0), 0, true))),
        Refusal::NotFound
    );
    let Response::Taken { deleted, mailbox, .. } = social(&db, take(ids[0], &stocked(0), 0, true)) else {
        panic!("not taken")
    };
    assert!(deleted);
    assert_eq!(mailbox.letters, 3);
    assert_eq!(db.load_character(reader).unwrap().unwrap().state.money, 40);
    // An unread letter is kept, emptied.
    let Response::Taken { deleted, .. } = social(&db, take(ids[1], &stocked(1), 1, true)) else {
        panic!("not taken")
    };
    assert!(!deleted);
    let Response::Letter(emptied) = social(&db, Request::Letter(reader, ids[1])) else {
        panic!("kept letter")
    };
    assert_eq!((emptied.money, emptied.item), (0, None));

    assert_eq!(
        refused(social(
            &db,
            Request::Delete(reader, vec![plain, 9_999], false, NOW)
        )),
        Refusal::NotFound
    );
    assert_eq!(
        refused(social(
            &db,
            Request::Delete(reader, vec![plain, ids[2]], false, NOW)
        )),
        Refusal::NotAllowed
    );
    assert_eq!(number(&db, "SELECT count(*) FROM letters"), 3);
    let Response::Deleted { promoted, mailbox } = social(
        &db,
        Request::Delete(reader, vec![plain, ids[2], ids[1]], true, NOW + 1),
    ) else {
        panic!("not deleted")
    };
    assert!(!promoted);
    assert_eq!(mailbox.letters, 0);
    let discarded: Vec<_> = item_log(&db)
        .into_iter()
        .filter(|row| row.3.as_deref() == Some("discarded"))
        .collect();
    assert_eq!(
        discarded,
        [(
            "mail".to_owned(),
            Some(79),
            Some(format!("letter:{}", ids[2])),
            Some("discarded".to_owned()),
            40
        )]
    );
}

/// CSS-113: a delete without the contents allowed is refused `not_allowed` for a letter that holds
/// only money or only an item, and deletes nothing; with them allowed both go.
#[test]
fn css_113_delete_refuses_a_letter_with_only_money_or_only_an_item() {
    let (db, _) = store();
    let accounts = account(&db, "Keepers");
    let reader = character(&db, accounts, WORLD, 0, "Keeper", 1, 0);
    let coins = sent(social(
        &db,
        send(letter(reader, None, LetterKind::System, 1, NOW), 20, 50, None),
    ))
    .0;
    let mut parcel = letter(reader, None, LetterKind::System, 0, NOW);
    parcel.item = Some(item(91, 1));
    let parcel = sent(social(&db, send(parcel, 20, 50, None))).0;
    for id in [coins, parcel] {
        assert_eq!(
            refused(social(&db, Request::Delete(reader, vec![id], false, NOW))),
            Refusal::NotAllowed
        );
    }
    assert_eq!(number(&db, "SELECT count(*) FROM letters"), 2);
    let Response::Deleted { mailbox, .. } =
        social(&db, Request::Delete(reader, vec![coins, parcel], true, NOW))
    else {
        panic!("not deleted")
    };
    assert_eq!(mailbox.letters, 0);
}

/// CSS-114: the expiry task lists the world's letters past their expiry; an unread player letter
/// goes back to a live sender with room as `returned` (from the receiver, by name) with its
/// contents logged to the sender; a returned letter, a letter whose sender is gone or full, and
/// any other expired letter is deleted with its contents logged as discarded; a letter no longer
/// due is left alone.
#[test]
fn css_114_expired_letters_return_once_to_a_sender_with_room_or_are_discarded() {
    let (db, _) = store();
    let accounts = account(&db, "Posters");
    let sender = character(&db, accounts, WORLD, 0, "Poster", 1, 0);
    let receiver = character(&db, accounts, WORLD, 1, "Absent", 1, 0);
    let mut parcel = letter(receiver, Some(sender), LetterKind::Player, 25, NOW);
    parcel.expires = NOW + 10;
    let returning = sent(social(&db, send(parcel.clone(), 20, 50, None))).0;
    let mut notice = letter(receiver, None, LetterKind::Notice, 0, NOW);
    notice.expires = NOW + 20;
    let notice_id = sent(social(&db, send(notice, 20, 50, None))).0;
    let mut later = letter(receiver, None, LetterKind::Notice, 0, NOW);
    later.expires = NOW + 1_000;
    sent(social(&db, send(later, 20, 50, None)));

    let due = |db: &SqliteStorage, now| match social(db, Request::Expiring(WORLD, now)) {
        Response::Mailbox(letters) => letters,
        other => panic!("{other:?}"),
    };
    let listed = due(&db, NOW + 30);
    assert_eq!(
        listed.iter().map(|l| l.id).collect::<Vec<_>>(),
        [returning, notice_id]
    );
    assert!(due(&db, NOW).is_empty());
    let expire = |db: &SqliteStorage, letter: &Letter, now, capacity| match social(
        db,
        Request::Expire {
            letter: letter.clone(),
            now,
            returned_until: now + 700,
            capacity,
        },
    ) {
        Response::Expired(changed) => changed,
        other => panic!("{other:?}"),
    };
    // Not yet due: nothing happens.
    assert!(expire(&db, &listed[0], NOW + 5, 20).is_empty());
    assert_eq!(
        expire(&db, &listed[0], NOW + 30, 20),
        [(sender, true), (receiver, false)]
    );
    let Response::Letter(back) = social(&db, Request::Letter(sender, returning)) else {
        panic!("not returned")
    };
    assert_eq!(back.kind, LetterKind::Returned);
    assert_eq!(
        (back.sender, back.sender_name.as_str()),
        (Some(receiver), "Absent")
    );
    assert_eq!(
        (back.money, back.read, back.expires, back.sent),
        (25, false, NOW + 730, NOW + 30)
    );
    // A returned letter is never returned again.
    assert_eq!(expire(&db, &back, NOW + 800, 20), [(sender, false)]);
    assert_eq!(
        refused(social(&db, Request::Letter(sender, returning))),
        Refusal::NotFound
    );
    assert_eq!(expire(&db, &listed[1], NOW + 30, 20), [(receiver, false)]);
    let log = item_log(&db);
    assert_eq!(
        log,
        [
            (
                "mail".to_owned(),
                None,
                Some(format!("letter:{returning}")),
                None,
                25
            ),
            (
                "mail".to_owned(),
                None,
                Some(format!("letter:{returning}")),
                Some("discarded".to_owned()),
                25
            ),
        ]
    );
    // A sender whose mailbox is full gets nothing back.
    let mut full = parcel.clone();
    full.expires = NOW;
    let id = sent(social(&db, send(full, 20, 50, None))).0;
    let mut expected = parcel;
    expected.id = id;
    assert_eq!(expire(&db, &expected, NOW + 900, 0), [(receiver, false)]);
    assert_eq!(number(&db, "SELECT count(*) FROM letters"), 1);
}
