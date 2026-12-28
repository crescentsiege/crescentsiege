//! Clan records, memberships, disband and restore, clan wars, counters and pending entries in
//! storage (specs/49 CSS-022, CSS-023, CSS-041, CSS-045, CSS-060, CSS-061, CSS-070, CSS-076,
//! CSS-086, CSS-155, CSS-160) on an in-memory database (TST-007).

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use super::SqliteStorage;
use super::fixture_tests::{NOW, WORLD, account, character, item_log, number, store, world};
use crate::clans::{
    Change, Clan, Conflict, ConflictEnd, CounterChange, CounterWrite, Disband, Member, Outcome, Payment,
    Pending, PendingKind, Request, Response,
};
use crate::world::{WorldRequest, WorldResponse};
use crate::{
    CharId, CharacterState, InventorySlot, ItemLogEntry, ItemLogKind, ItemParty, ItemPlace, Storage,
    StorageError,
};

fn clan(db: &SqliteStorage, request: Request) -> Response {
    match world(db, WorldRequest::Clan(Box::new(request))) {
        WorldResponse::Clan(response) => response,
        other => panic!("not a clan answer: {other:?}"),
    }
}

fn try_clan(db: &SqliteStorage, request: Request) -> Result<WorldResponse, StorageError> {
    db.world_request(&WorldRequest::Clan(Box::new(request)))
}

struct Snapshot {
    clans: Vec<Clan>,
    members: Vec<Member>,
    holds: Vec<(String, i64)>,
    active: Vec<Conflict>,
    finished: Vec<Conflict>,
}

fn load(db: &SqliteStorage) -> Snapshot {
    match clan(db, Request::Load(WORLD)) {
        Response::Snapshot {
            clans,
            members,
            holds,
            active_wars,
            finished_wars,
            ..
        } => Snapshot {
            clans,
            members,
            holds,
            active: active_wars,
            finished: finished_wars,
        },
        other => panic!("{other:?}"),
    }
}

fn member(character: CharId, duty: u8) -> Member {
    Member {
        character,
        clan: 0,
        name: String::new(),
        level: 0,
        class: 0,
        duty,
        joined: NOW,
        donated: 0,
        last_online: NOW,
        note: String::new(),
    }
}

fn create(db: &SqliteStorage, name: &str, chief: CharId, payment: Option<Payment>) -> Response {
    clan(db, create_request(name, chief, payment))
}

fn created(response: Response) -> u32 {
    match response {
        Response::Created(id) => id,
        other => panic!("not created: {other:?}"),
    }
}

fn change(clan: Clan) -> Change {
    Change {
        clan,
        upsert: Vec::new(),
        remove: Vec::new(),
        pending: Vec::new(),
        disband: None,
        conflict_end: None,
        alliances: Vec::new(),
    }
}

fn record(db: &SqliteStorage, id: u32) -> Clan {
    load(db).clans.into_iter().find(|clan| clan.id == id).unwrap()
}

fn fee(actor: CharId, money: u64) -> ItemLogEntry {
    ItemLogEntry {
        time: NOW,
        kind: ItemLogKind::Clan,
        item: None,
        related_serial: None,
        from: Some(ItemParty::Character {
            id: actor,
            name: "Founder".into(),
        }),
        to: None,
        zone: 1,
        money,
    }
}

/// CSS-022, CSS-023: a clan is created with its chief and its cost in one transaction (a stale
/// payment creates nothing); a folded name in use is taken. CSS-041: a disband deletes every
/// membership, stores a name hold and drops alliances; while the hold lasts the name stays taken,
/// and the clan is found by name among the inactive ones. CSS-160: a GM restore needs the old chief,
/// alive, in its nation and in no clan, brings the clan back with its chief alone, frees the hold
/// and drops the chief's disband entry; the purge deletes expired holds and old disbanded clans.
#[test]
fn css_023_041_160_creation_disband_hold_restore_and_purge() {
    let (db, _) = store();
    let accounts = account(&db, "Founders");
    let chief = character(&db, accounts, WORLD, 0, "Founder", 1, 5_000);
    let helper = character(&db, accounts, WORLD, 1, "Helper", 1, 0);
    let foreign = character(&db, account(&db, "Foreigners"), WORLD, 0, "Foreign", 2, 0);

    // A stale revision: nothing is created.
    let stale = Payment {
        revision: 9,
        log: fee(chief, 1_000),
        pending: None,
    };
    assert!(try_clan(&db, create_request("Wardens", chief, Some(stale))).is_err());
    assert!(load(&db).clans.is_empty());
    let paid = Payment {
        revision: 0,
        log: fee(chief, 1_000),
        pending: None,
    };
    let id = created(create(&db, "Wardens", chief, Some(paid)));
    assert_eq!(db.load_character(chief).unwrap().unwrap().state.money, 4_000);
    assert_eq!(item_log(&db), [("clan".to_owned(), None, None, None, 1_000)]);
    assert!(matches!(
        create(&db, "WARDENS", helper, None),
        Response::NameTaken
    ));
    // A member of another nation cannot be added.
    let mut wardens = record(&db, id);
    let mut wrong = change(wardens.clone());
    wrong.upsert = vec![member(foreign, 3)];
    assert!(
        try_clan(
            &db,
            Request::Change {
                actor: Some(chief),
                change: wrong
            }
        )
        .is_err()
    );
    let mut join = change(wardens.clone());
    join.upsert = vec![member(helper, 3)];
    join.alliances = vec![(id, id)];
    clan(
        &db,
        Request::Change {
            actor: Some(helper),
            change: join,
        },
    );
    let snapshot = load(&db);
    assert_eq!(snapshot.members.len(), 2);
    assert_eq!(snapshot.clans[0].alliance, id);
    assert_eq!(snapshot.clans[0].chief, chief);
    assert_eq!(number(&db, "SELECT count(*) FROM alliances"), 1);

    wardens.alliance = id;
    let mut disband = change(wardens.clone());
    disband.disband = Some(Disband {
        time: NOW + 10,
        hold_until: NOW + 1_000,
    });
    disband.pending = vec![Pending {
        id: 0,
        character: chief,
        kind: PendingKind::Disbanded,
        clan_name: "Wardens".into(),
        time: NOW + 10,
    }];
    let Response::Changed(entries) = clan(
        &db,
        Request::Change {
            actor: Some(chief),
            change: disband,
        },
    ) else {
        panic!("not disbanded")
    };
    assert_eq!(entries.len(), 1);
    // CSS-045: the chief's entry reads back as a disband.
    let Response::Pending(listed) = clan(&db, Request::Pending(chief)) else {
        panic!("no pending entries")
    };
    let listed: Vec<_> = listed
        .iter()
        .map(|entry| (entry.kind, entry.clan_name.as_str(), entry.time))
        .collect();
    assert_eq!(listed, [(PendingKind::Disbanded, "Wardens", NOW + 10)]);
    let snapshot = load(&db);
    assert!(snapshot.clans.is_empty() && snapshot.members.is_empty());
    assert_eq!(snapshot.holds, [("wardens".to_owned(), NOW + 1_000)]);
    assert!(matches!(
        create(&db, "Wardens", helper, None),
        Response::NameTaken
    ));
    let Response::Inactive(Some(found)) = clan(&db, Request::Inactive(WORLD, "wardens".into())) else {
        panic!("no inactive clan")
    };
    assert_eq!((found.id, found.alliance), (id, 0));
    assert!(matches!(
        clan(&db, Request::Inactive(WORLD, "Other".into())),
        Response::Inactive(None)
    ));
    // A change to a disbanded clan is refused.
    assert!(
        try_clan(
            &db,
            Request::Change {
                actor: None,
                change: change(wardens.clone())
            }
        )
        .is_err()
    );

    let restore = |chief, before| Request::Restore {
        world: WORLD,
        clan: id,
        chief,
        duty: 1,
        now: NOW + 20,
        before,
        hold_seconds: 990,
    };
    assert!(matches!(clan(&db, restore(helper, NOW)), Response::NotFound));
    assert!(matches!(clan(&db, restore(chief, NOW + 10)), Response::NotFound));
    let other = created(create(&db, "Others", chief, None));
    assert!(matches!(clan(&db, restore(chief, NOW)), Response::AlreadyInClan));
    let mut leave = change(record(&db, other));
    leave.disband = Some(Disband {
        time: NOW + 15,
        hold_until: NOW + 15,
    });
    clan(
        &db,
        Request::Change {
            actor: Some(chief),
            change: leave,
        },
    );
    let Response::Restored(restored, chief_member) = clan(&db, restore(chief, NOW)) else {
        panic!("not restored")
    };
    assert_eq!((restored.id, restored.name.as_str()), (id, "Wardens"));
    assert_eq!(
        (chief_member.character, chief_member.duty, chief_member.joined),
        (chief, 1, NOW + 20)
    );
    let snapshot = load(&db);
    assert_eq!(snapshot.clans.len(), 1);
    assert_eq!(snapshot.members.len(), 1);
    assert_eq!(snapshot.holds, [("others".to_owned(), NOW + 15)]);
    assert_eq!(
        number(
            &db,
            "SELECT count(*) FROM social_pending WHERE kind = 'clan_disbanded'"
        ),
        0
    );

    // The purge: holds past their time and clans disbanded before the cut-off.
    clan(
        &db,
        Request::Purge {
            world: WORLD,
            now: NOW + 15,
            before: NOW + 15,
        },
    );
    assert!(load(&db).holds.is_empty());
    assert_eq!(number(&db, "SELECT count(*) FROM clans"), 1);
    assert!(matches!(
        clan(&db, Request::Inactive(WORLD, "Others".into())),
        Response::Inactive(None)
    ));
}

fn create_request(name: &str, chief: CharId, payment: Option<Payment>) -> Request {
    Request::Create {
        world: WORLD,
        clan: Clan::new(1, name.to_owned(), chief, 1, 1, NOW),
        chief: member(chief, 1),
        payment,
    }
}

/// CSS-076: a war or battle is recorded once per pair (a clan already at war is `in progress`),
/// listed as active, and ended once with its result (a second end is `not in progress`, as is a
/// change that ends a war no longer active); the winner gains a win and the loser a loss, a draw
/// neither, and the last finished war of each clan is listed.
#[test]
fn css_076_clan_wars_start_once_end_once_and_count_wins_and_losses() {
    let (db, _) = store();
    let accounts = account(&db, "Chiefs");
    let ids: Vec<u32> = ["North", "South", "East"]
        .iter()
        .enumerate()
        .map(|(slot, name)| {
            let chief = character(&db, accounts, WORLD, slot as u8, &format!("{name}Chief"), 1, 0);
            created(create(&db, name, chief, None))
        })
        .collect();
    let start = |a, b, battle, started| Request::StartConflict {
        world: WORLD,
        conflict: Conflict {
            id: 0,
            battle,
            clans: [a, b],
            names: [String::new(), String::new()],
            started,
            end: None,
        },
    };
    let Response::ConflictStarted(war) = clan(&db, start(ids[0], ids[1], false, NOW)) else {
        panic!("not started")
    };
    assert!(matches!(
        clan(&db, start(ids[2], ids[1], true, NOW)),
        Response::InProgress
    ));
    let snapshot = load(&db);
    assert_eq!(snapshot.active.len(), 1);
    assert_eq!(snapshot.active[0].names, ["North".to_owned(), "South".to_owned()]);
    assert!(!snapshot.active[0].battle && snapshot.active[0].end.is_none());
    let end = |id, clans, outcome, time| ConflictEnd {
        id,
        clans,
        time,
        outcome,
        by_surrender: true,
    };
    assert!(matches!(
        clan(
            &db,
            Request::EndConflict(end(war, [ids[1], ids[0]], Outcome::WinA, NOW + 5))
        ),
        Response::NotInProgress
    ));
    assert!(matches!(
        clan(
            &db,
            Request::EndConflict(end(war, [ids[0], ids[1]], Outcome::WinB, NOW + 5))
        ),
        Response::Done
    ));
    assert!(matches!(
        clan(
            &db,
            Request::EndConflict(end(war, [ids[0], ids[1]], Outcome::WinB, NOW + 6))
        ),
        Response::NotInProgress
    ));
    let mut ended = change(record(&db, ids[0]));
    ended.conflict_end = Some(end(war, [ids[0], ids[1]], Outcome::Draw, NOW + 7));
    assert!(
        try_clan(
            &db,
            Request::Change {
                actor: None,
                change: ended
            }
        )
        .is_err()
    );
    let Response::ConflictStarted(battle) = clan(&db, start(ids[2], ids[1], true, NOW + 10)) else {
        panic!("not started")
    };
    // A war ended inside a clan change: a draw counts for neither.
    let mut drawn = change(record(&db, ids[2]));
    drawn.conflict_end = Some(end(battle, [ids[2], ids[1]], Outcome::Draw, NOW + 20));
    clan(
        &db,
        Request::Change {
            actor: None,
            change: drawn,
        },
    );
    let snapshot = load(&db);
    assert!(snapshot.active.is_empty());
    let record_of = |id| {
        let clan = snapshot.clans.iter().find(|clan| clan.id == id).unwrap();
        (clan.wins, clan.losses)
    };
    assert_eq!(
        [record_of(ids[0]), record_of(ids[1]), record_of(ids[2])],
        [(0, 1), (1, 0), (0, 0)]
    );
    let finished: Vec<_> = snapshot
        .finished
        .iter()
        .map(|war| {
            (
                war.id,
                war.battle,
                war.end.as_ref().map(|end| (end.outcome, end.by_surrender)),
            )
        })
        .collect();
    assert_eq!(
        finished,
        [
            (war, false, Some((Outcome::WinB, true))),
            (battle, true, Some((Outcome::Draw, true)))
        ]
    );
}

/// CSS-076: a war the first clan wins reads back as its win: the first clan's win, the second's
/// loss, and the finished war's outcome `WinA`.
#[test]
fn css_076_a_war_the_first_clan_wins_reads_back_as_its_win() {
    let (db, _) = store();
    let accounts = account(&db, "Rivals");
    let ids: Vec<u32> = ["Upper", "Lower"]
        .iter()
        .enumerate()
        .map(|(slot, name)| {
            let chief = character(&db, accounts, WORLD, slot as u8, &format!("{name}Chief"), 1, 0);
            created(create(&db, name, chief, None))
        })
        .collect();
    let Response::ConflictStarted(war) = clan(
        &db,
        Request::StartConflict {
            world: WORLD,
            conflict: Conflict {
                id: 0,
                battle: false,
                clans: [ids[0], ids[1]],
                names: [String::new(), String::new()],
                started: NOW,
                end: None,
            },
        },
    ) else {
        panic!("not started")
    };
    assert!(matches!(
        clan(
            &db,
            Request::EndConflict(ConflictEnd {
                id: war,
                clans: [ids[0], ids[1]],
                time: NOW + 5,
                outcome: Outcome::WinA,
                by_surrender: false,
            })
        ),
        Response::Done
    ));
    let snapshot = load(&db);
    let records: Vec<_> = ids
        .iter()
        .map(|&id| {
            let clan = snapshot.clans.iter().find(|clan| clan.id == id).unwrap();
            (clan.wins, clan.losses)
        })
        .collect();
    assert_eq!(records, [(1, 0), (0, 1)]);
    let finished: Vec<_> = snapshot
        .finished
        .iter()
        .map(|war| {
            (
                war.id,
                war.end.as_ref().map(|end| (end.outcome, end.by_surrender)),
            )
        })
        .collect();
    assert_eq!(finished, [(war, Some((Outcome::WinA, false)))]);
}

/// CSS-060, CSS-061: a donation writes the member's counter (a stat or the national points)
/// against its revision and old value, with the clan change, in one transaction; a stale counter
/// changes nothing; a refund writes several counters. CSS-086: a symbol is paid and stored with
/// the clan. CSS-070: a clan joins and leaves an alliance. CSS-045: entries for offline members are
/// listed oldest first and acknowledged one by one; the last-online time only moves forward.
#[test]
fn css_045_060_086_counters_symbols_alliances_and_pending_entries() {
    let (db, _) = store();
    let accounts = account(&db, "Donors");
    let chief = character(&db, accounts, WORLD, 0, "Donor", 1, 900);
    let member_id = character(&db, accounts, WORLD, 1, "Giver", 1, 0);
    let id = created(create(&db, "Patrons", chief, None));
    let mut join = change(record(&db, id));
    join.upsert = vec![member(member_id, 4)];
    clan(
        &db,
        Request::Change {
            actor: None,
            change: join,
        },
    );

    let donate = |revision, counter: CounterChange, points, donated| {
        let mut patrons = record(&db, id);
        patrons.points = points;
        let mut update = change(patrons);
        let mut giver = member(member_id, 4);
        giver.donated = donated;
        update.upsert = vec![giver];
        Request::Donate {
            counter: CounterWrite {
                character: member_id,
                revision,
                change: counter,
                pending: None,
            },
            change: update,
        }
    };
    let stat = |before, after| CounterChange::Stat {
        id: 40,
        before,
        after,
    };
    // The stat is missing, so its old value must be 0.
    assert!(try_clan(&db, donate(0, stat(5, 0), 5, 5)).is_err());
    clan(&db, donate(0, stat(0, 10), 10, 10));
    assert!(try_clan(&db, donate(1, stat(3, 0), 20, 20)).is_err());
    assert!(try_clan(&db, donate(0, stat(10, 0), 20, 20)).is_err());
    clan(&db, donate(1, stat(10, 4), 16, 16));
    assert!(matches!(
        try_clan(
            &db,
            donate(2, CounterChange::NationalPoints { before: 7, after: 0 }, 23, 23)
        ),
        Err(StorageError::StaleClanNationalPoints)
    ));
    let state = db.load_character(member_id).unwrap().unwrap().state;
    assert_eq!(
        state
            .stats
            .iter()
            .find(|stat| stat.id == 40)
            .map(|stat| stat.value),
        Some(4)
    );
    assert_eq!(state.item_revision, 2);
    let snapshot = load(&db);
    assert_eq!(snapshot.clans[0].points, 16);
    assert_eq!(
        snapshot
            .members
            .iter()
            .find(|m| m.character == member_id)
            .unwrap()
            .donated,
        16
    );

    // A refund with both counters; the member leaves.
    let mut leaving = change(record(&db, id));
    leaving.remove = vec![member_id];
    leaving.pending = vec![Pending {
        id: 0,
        character: member_id,
        kind: PendingKind::Removed,
        clan_name: "Patrons".into(),
        time: NOW + 3,
    }];
    let Response::Changed(written) = clan(
        &db,
        Request::Refund {
            actor: Some(chief),
            counters: vec![
                CounterWrite {
                    character: member_id,
                    revision: 2,
                    change: stat(4, 0),
                    pending: None,
                },
                CounterWrite {
                    character: member_id,
                    revision: 3,
                    change: CounterChange::NationalPoints { before: 0, after: 12 },
                    pending: None,
                },
            ],
            change: leaving,
        },
    ) else {
        panic!("no refund")
    };
    assert_eq!(written.len(), 1);
    let state = db.load_character(member_id).unwrap().unwrap().state;
    assert_eq!(state.standing.points, 12);
    assert_eq!(load(&db).members.len(), 1);

    // A symbol, paid from the actor.
    let mut symbol = record(&db, id);
    symbol.symbol.version = 1;
    symbol.symbol.width = 8;
    symbol.symbol.height = 8;
    symbol.symbol.pixels = vec![3; 64];
    symbol.symbol.setter = Some(chief);
    symbol.symbol.time = Some(NOW + 4);
    symbol.notice = "Welcome".into();
    symbol.notice_setter = Some(chief);
    clan(
        &db,
        Request::Symbol {
            actor: chief,
            change: change(symbol.clone()),
            payment: Payment {
                revision: 0,
                log: fee(chief, 400),
                pending: None,
            },
        },
    );
    assert_eq!(record(&db, id), symbol);
    assert_eq!(db.load_character(chief).unwrap().unwrap().state.money, 500);

    // Alliance: joined, then left.
    let mut ally = change(symbol.clone());
    ally.alliances = vec![(id, id)];
    clan(
        &db,
        Request::Change {
            actor: None,
            change: ally,
        },
    );
    assert_eq!(number(&db, "SELECT alliance FROM alliances"), i64::from(id));
    let mut alone = change(record(&db, id));
    alone.alliances = vec![(id, 0)];
    clan(
        &db,
        Request::Change {
            actor: None,
            change: alone,
        },
    );
    assert_eq!(number(&db, "SELECT count(*) FROM alliances"), 0);
    assert_eq!(record(&db, id).alliance, 0);

    // Pending entries of the member who left, oldest first; acknowledged one by one.
    let mut chief_entry = change(record(&db, id));
    chief_entry.pending = vec![Pending {
        id: 0,
        character: member_id,
        kind: PendingKind::Chief,
        clan_name: "Patrons".into(),
        time: NOW + 1,
    }];
    clan(
        &db,
        Request::Change {
            actor: None,
            change: chief_entry,
        },
    );
    let Response::Pending(entries) = clan(&db, Request::Pending(member_id)) else {
        panic!("no entries")
    };
    let kinds: Vec<_> = entries.iter().map(|entry| entry.kind).collect();
    assert_eq!(kinds, [PendingKind::Chief, PendingKind::Removed]);
    clan(&db, Request::AckPending(member_id, vec![entries[0].id]));
    // Another character's acknowledgement removes nothing.
    clan(&db, Request::AckPending(chief, vec![entries[1].id]));
    let Response::Pending(entries) = clan(&db, Request::Pending(member_id)) else {
        panic!("no entries")
    };
    assert_eq!(
        entries.iter().map(|entry| entry.kind).collect::<Vec<_>>(),
        [PendingKind::Removed]
    );

    clan(&db, Request::LastOnline(chief, NOW + 50));
    clan(&db, Request::LastOnline(chief, NOW + 20));
    assert_eq!(load(&db).members[0].last_online, NOW + 50);
}

/// REF-020A (Q-1726): a start's `[clan]` is seeded as the server stores a clan: `Create` keeps the
/// record's tier (the start's `type`) and grade, and a `Change` of the created clan then keeps
/// its points, cloak and cloak colour, which `Create` leaves at their CSS-023 values.
#[test]
fn ref_020a_a_start_seeds_its_clan_type_points_and_cloak() {
    let (db, _) = store();
    let chief = character(&db, account(&db, "Seeders"), WORLD, 0, "Seeder", 1, 0);
    let mut seeded = Clan::new(1, "Seeded".into(), chief, 7, 3, NOW);
    seeded.points = 12_345;
    seeded.cloak = 42;
    seeded.cloak_colour = 0x0012_3456;
    let id = created(clan(
        &db,
        Request::Create {
            world: WORLD,
            clan: seeded.clone(),
            chief: member(chief, 1),
            payment: None,
        },
    ));
    let stored = record(&db, id);
    assert_eq!(
        (
            stored.tier,
            stored.grade,
            stored.points,
            stored.cloak,
            stored.cloak_colour
        ),
        (7, 3, 0, 0, 0)
    );
    seeded.id = id;
    assert!(matches!(
        clan(
            &db,
            Request::Change {
                actor: None,
                change: change(seeded.clone()),
            }
        ),
        Response::Changed(_)
    ));
    let stored = record(&db, id);
    assert_eq!(
        (
            stored.tier,
            stored.grade,
            stored.points,
            stored.cloak,
            stored.cloak_colour
        ),
        (7, 3, 12_345, 42, 0x0012_3456)
    );
    assert_eq!(load(&db).members.len(), 1, "the chief stays the only member");
}

/// CSS-050A (Q-2425): a member's note is stored on its membership row: a change writes it, a
/// later change of the row keeps what the change carries (an empty note clears it), a last-online
/// update leaves it, and it goes with the row, so a character that leaves and joins again starts
/// without one.
#[test]
fn css_050a_a_member_note_is_stored_with_the_membership_and_goes_with_it() {
    let (db, _) = store();
    let accounts = account(&db, "Noters");
    let chief = character(&db, accounts, WORLD, 0, "Founder", 1, 0);
    let other = character(&db, accounts, WORLD, 1, "Helper", 1, 0);
    let id = created(create(&db, "Notes", chief, None));
    let notes = |db: &SqliteStorage| -> Vec<(CharId, String)> {
        let mut rows: Vec<_> = load(db)
            .members
            .into_iter()
            .map(|member| (member.character, member.note))
            .collect();
        rows.sort();
        rows
    };
    assert_eq!(notes(&db), [(chief, String::new())]);
    let write = |db: &SqliteStorage, upsert: Vec<Member>, remove: Vec<CharId>| {
        let mut update = change(record(db, id));
        update.upsert = upsert;
        update.remove = remove;
        clan(
            db,
            Request::Change {
                actor: None,
                change: update,
            },
        );
    };
    let with = |character, duty, note: &str| Member {
        clan: id,
        note: note.into(),
        ..member(character, duty)
    };
    write(
        &db,
        vec![with(chief, 1, "Back at dusk"), with(other, 2, "Ölmühle")],
        vec![],
    );
    assert_eq!(
        notes(&db),
        [(chief, "Back at dusk".to_owned()), (other, "Ölmühle".to_owned())]
    );
    clan(&db, Request::LastOnline(other, NOW + 5));
    assert_eq!(notes(&db)[1], (other, "Ölmühle".to_owned()));
    write(&db, vec![with(chief, 1, "")], vec![]);
    assert_eq!(notes(&db)[0], (chief, String::new()));

    write(&db, vec![], vec![other]);
    assert_eq!(notes(&db), [(chief, String::new())]);
    write(&db, vec![with(other, 2, "")], vec![]);
    assert_eq!(notes(&db), [(chief, String::new()), (other, String::new())]);
}

/// CSS-072A (Q-2447): the alliance's notice is stored on the leader's alliance row from its
/// record's `alliance_notice` and loaded back with it; a clan that leads no alliance stores none
/// (it has no such row) and loads ''; ending the alliance deletes the row and the notice with it,
/// and an alliance the clan forms again starts without one.
#[test]
fn css_072a_the_alliance_notice_is_stored_on_the_leaders_row_and_ends_with_the_alliance() {
    let (db, _) = store();
    let accounts = account(&db, "Allies");
    let chief = character(&db, accounts, WORLD, 0, "Leader", 1, 0);
    let other = character(&db, accounts, WORLD, 1, "Partner", 1, 0);
    let lead = created(create(&db, "Lanterns", chief, None));
    let ally = created(create(&db, "Kites", other, None));
    let write = |db: &SqliteStorage, id: u32, notice: &str, alliances: Vec<(u32, u32)>| {
        let mut update = change(record(db, id));
        update.clan.alliance_notice = notice.into();
        update.alliances = alliances;
        clan(
            db,
            Request::Change {
                actor: None,
                change: update,
            },
        );
    };
    let notices = |db: &SqliteStorage| -> Vec<(u32, String)> {
        let mut rows: Vec<_> = load(db)
            .clans
            .into_iter()
            .map(|clan| (clan.id, clan.alliance_notice))
            .collect();
        rows.sort();
        rows
    };
    // Outside an alliance a notice has nowhere to go.
    write(&db, lead, "Ignored", vec![]);
    assert_eq!(notices(&db), [(lead, String::new()), (ally, String::new())]);

    write(&db, lead, "", vec![(lead, lead), (ally, lead)]);
    write(&db, lead, "Hold the\nbridge", vec![]);
    assert_eq!(
        notices(&db),
        [(lead, "Hold the\nbridge".to_owned()), (ally, String::new())]
    );
    assert_eq!(
        number(&db, "SELECT count(*) FROM alliances WHERE notice != ''"),
        1
    );
    // A member clan's record carries none and writes none.
    write(&db, ally, "Not mine", vec![]);
    assert_eq!(notices(&db)[0], (lead, "Hold the\nbridge".to_owned()));
    assert_eq!(notices(&db)[1], (ally, String::new()));

    // The alliance ends: every row goes, the notice with them, whatever the record still says.
    write(&db, ally, "", vec![(lead, 0), (ally, 0)]);
    assert_eq!(number(&db, "SELECT count(*) FROM alliances"), 0);
    write(&db, lead, "Stale", vec![]);
    assert_eq!(notices(&db), [(lead, String::new()), (ally, String::new())]);
    write(&db, lead, "", vec![(lead, lead), (ally, lead)]);
    assert_eq!(notices(&db), [(lead, String::new()), (ally, String::new())]);
}

fn pending(state: &CharacterState) -> Option<Box<CharacterState>> {
    Some(Box::new(state.clone()))
}

/// engine#216 (CSS-023, CSS-086): a clan cost that the character's money in memory covers is taken
/// although the saved row is below it, because the payment carries the pending state and writes it
/// in its transaction (with the items edited in memory); without it the short row refuses the cost.
/// A pending state at a revision another write has since advanced is a real concurrent change: it
/// is refused and nothing of it is kept.
#[test]
fn css_023_086_a_cost_covered_by_unsaved_money_is_taken_with_the_pending_state() {
    let (db, _) = store();
    let accounts = account(&db, "Founders");
    let chief = character(&db, accounts, WORLD, 0, "Founder", 1, 489);
    let saved = db.load_character(chief).unwrap().unwrap().state;
    let pay = |revision, money, pending| Payment {
        revision,
        log: fee(chief, money),
        pending,
    };
    // In memory: money raised past the cost and an item picked up, neither saved yet.
    let mut live = saved.clone();
    live.money = 90_000;
    live.inventory = vec![InventorySlot {
        place: ItemPlace { area: 0, index: 3 },
        item: super::fixture_tests::item(77, 1_001),
    }]
    .into();

    // The saved row alone is short: nothing is created (the refusal of engine#216).
    assert!(try_clan(&db, create_request("Wardens", chief, Some(pay(0, 500, None)))).is_err());
    assert!(load(&db).clans.is_empty());
    let id = created(create(&db, "Wardens", chief, Some(pay(0, 500, pending(&live)))));
    let after = db.load_character(chief).unwrap().unwrap().state;
    assert_eq!((after.money, after.item_revision), (89_500, 1));
    assert_eq!(after.inventory.as_ref(), live.inventory.as_ref());
    assert_eq!(item_log(&db), [("clan".to_owned(), None, None, None, 500)]);

    // A symbol: more money in memory again, past the next cost.
    let mut live = after;
    live.money = 100_000;
    let mut symbol = record(&db, id);
    symbol.symbol.version = 1;
    symbol.symbol.width = 8;
    symbol.symbol.height = 8;
    symbol.symbol.pixels = vec![3; 64];
    let paid_symbol = |payment| Request::Symbol {
        actor: chief,
        change: change(symbol.clone()),
        payment,
    };
    assert!(try_clan(&db, paid_symbol(pay(1, 99_000, None))).is_err());
    clan(&db, paid_symbol(pay(1, 99_000, pending(&live))));
    let after = db.load_character(chief).unwrap().unwrap().state;
    assert_eq!((after.money, after.item_revision), (1_000, 2));
    assert_eq!(record(&db, id).symbol, symbol.symbol);

    // Another write moves the row on (revision 3); a pending state still at revision 2 is stale
    // and nothing of it, its charge or its clan change is kept.
    clan(&db, paid_symbol(pay(2, 100, None)));
    let mut late = after.clone();
    late.money = 5_000;
    let mut other = record(&db, id);
    other.symbol.version = 2;
    let stale = Request::Symbol {
        actor: chief,
        change: change(other),
        payment: pay(2, 100, pending(&late)),
    };
    assert!(try_clan(&db, stale).is_err());
    let kept = db.load_character(chief).unwrap().unwrap().state;
    assert_eq!((kept.money, kept.item_revision), (900, 3));
    assert_eq!(record(&db, id).symbol.version, 1);
    // A pending state that is not at the payment's own revision is refused as well.
    assert!(try_clan(&db, paid_symbol(pay(3, 100, pending(&late)))).is_err());
    assert_eq!(db.load_character(chief).unwrap().unwrap().state.money, 900);
}

/// engine#216 (CSS-060, CSS-061): a donation or a refund of a stat counter changed in memory since
/// the last save (a GM `skillpoints`, level rewards) is written with the pending state the counter
/// was read from; without it the row's old value refuses it, and a pending state behind the row's
/// revision is refused.
#[test]
fn css_060_061_a_counter_changed_in_memory_is_written_with_the_pending_state() {
    let (db, _) = store();
    let accounts = account(&db, "Donors");
    let chief = character(&db, accounts, WORLD, 0, "Donor", 1, 0);
    let member_id = character(&db, accounts, WORLD, 1, "Giver", 1, 0);
    let id = created(create(&db, "Patrons", chief, None));
    let mut join = change(record(&db, id));
    join.upsert = vec![member(member_id, 4)];
    clan(
        &db,
        Request::Change {
            actor: None,
            change: join,
        },
    );
    let write = |revision, change, state: &CharacterState, with: bool| CounterWrite {
        character: member_id,
        revision,
        change,
        pending: with.then(|| Box::new(state.clone())),
    };
    let donate = |counter, points| {
        let mut patrons = record(&db, id);
        patrons.points = points;
        Request::Donate {
            counter,
            change: change(patrons),
        }
    };
    let stat = |before, after| CounterChange::Stat {
        id: 40,
        before,
        after,
    };
    let saved = |db: &SqliteStorage| db.load_character(member_id).unwrap().unwrap().state;
    let credit = |state: &CharacterState| {
        state
            .stats
            .iter()
            .find(|stat| stat.id == 40)
            .map(|stat| stat.value)
    };

    // In memory the stat is 10; the row has none.
    let mut live = saved(&db);
    live.stats = vec![crate::StatValue { id: 40, value: 10 }];
    assert!(try_clan(&db, donate(write(0, stat(10, 4), &live, false), 6)).is_err());
    clan(&db, donate(write(0, stat(10, 4), &live, true), 6));
    let after = saved(&db);
    assert_eq!((credit(&after), after.item_revision), (Some(4), 1));
    assert_eq!(record(&db, id).points, 6);

    // A refund to the member, whose stat was spent in memory to 1 since.
    let mut live = after;
    live.stats = vec![crate::StatValue { id: 40, value: 1 }];
    let mut leaving = change(record(&db, id));
    leaving.remove = vec![member_id];
    let refund = |counter| Request::Refund {
        actor: Some(chief),
        counters: vec![counter],
        change: leaving.clone(),
    };
    assert!(try_clan(&db, refund(write(1, stat(1, 6), &live, false))).is_err());
    // A pending state at revision 0, behind the row (1): nothing is written.
    let mut behind = live.clone();
    behind.item_revision = 0;
    assert!(try_clan(&db, refund(write(0, stat(1, 6), &behind, true))).is_err());
    assert_eq!(load(&db).members.len(), 2);
    clan(&db, refund(write(1, stat(1, 6), &live, true)));
    let after = saved(&db);
    assert_eq!((credit(&after), after.item_revision), (Some(6), 2));
    assert_eq!(load(&db).members.len(), 1);
}
