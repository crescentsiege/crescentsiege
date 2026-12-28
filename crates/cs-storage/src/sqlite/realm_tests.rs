//! Arena escrow, castles and sieges, and the rulers' state in storage (specs/4A WAR-084,
//! WAR-090 to WAR-095, WAR-100 to WAR-105, WAR-130) on an in-memory database (TST-007).

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::{BTreeMap, BTreeSet};

use super::SqliteStorage;
use super::fixture_tests::{NOW, WORLD, account, character, item, item_log, number, store, world};
use crate::arena::{Action, Asset, Delivery, Entry, Request};
use crate::castles::{Castle, CastleCommit, CloakPurchase, MoneyChange, SiegeApplicant};
use crate::rulers::{Change, Election, Event, Impeachment, MapVote, Nation, NationRows, Nominee, Weather};
use crate::social::{Letter, LetterKind};
use crate::world::{WorldRequest, WorldResponse};
use crate::{
    CharId, InventorySlot, ItemHoldings, ItemLogEntry, ItemLogKind, ItemParty, ItemTransfer, Storage,
    StorageError, StorageOwner, WarPayout, WarStanding,
};

fn arena(db: &SqliteStorage, action: Action) -> Result<WorldResponse, StorageError> {
    db.world_request(&WorldRequest::Arena(Box::new(Request { world: WORLD, action })))
}

fn holdings(id: CharId, revision: u64, money: u64, slots: Vec<InventorySlot>) -> (CharId, ItemHoldings) {
    (
        id,
        ItemHoldings {
            slots,
            money,
            revision,
        },
    )
}

fn transfer(characters: Vec<(CharId, ItemHoldings)>) -> ItemTransfer {
    ItemTransfer {
        characters,
        storage: None,
        log: Vec::new(),
        quests: BTreeMap::new(),
    }
}

/// The receiver's delivered letters (not waiting past the 200 held, CSS-115).
fn letters(db: &SqliteStorage, receiver: CharId) -> Vec<(i64, Option<i64>, String)> {
    let conn = db.lock_conn().unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT hex(money), serial, subject FROM letters WHERE receiver = ? AND pending = 0 ORDER BY id",
        )
        .unwrap();
    stmt.query_map([receiver.0 as i64], |row| {
        let hex: String = row.get(0)?;
        Ok((i64::from_str_radix(&hex, 16).unwrap(), row.get(1)?, row.get(2)?))
    })
    .unwrap()
    .collect::<Result<_, _>>()
    .unwrap()
}

/// WAR-084: stakes and bets leave their owners and enter the room's escrow in one transaction;
/// settling checks the escrow is still what the room expects (else nothing changes), empties it
/// and mails the winnings as system letters with their contents logged; after a restart every
/// held stake and bet goes back to its owner by letter. A transfer that names storage, a quest of a
/// non-participant or a deleted character is refused whole.
#[test]
fn war_084_arena_escrow_takes_settles_and_recovers_stakes_and_bets_atomically() {
    let (db, _) = store();
    let accounts = account(&db, "Arena");
    let red = character(&db, accounts, WORLD, 0, "Red", 1, 1_000);
    let blue = character(&db, accounts, WORLD, 1, "Blue", 2, 1_000);
    let far = character(&db, accounts, 2, 0, "Far", 1, 0);
    let bet = item(500, 12);
    let bettor = db
        .create_character(&crate::NewCharacter {
            account_id: accounts,
            world: WORLD,
            slot: 2,
            name: "Bettor".into(),
            nation: 1,
            race: 1,
            class: 2,
            appearance: Vec::new(),
            state: crate::CharacterState {
                zone: 1,
                hp: 10,
                level: 10,
                inventory: vec![InventorySlot {
                    place: crate::ItemPlace { area: 1, index: 0 },
                    item: bet.clone(),
                }]
                .into(),
                ..crate::CharacterState::default()
            },
        })
        .unwrap()
        .id;
    assert_eq!(
        db.load_character(bettor).unwrap().unwrap().state.inventory.len(),
        1
    );
    let entries = vec![
        Entry {
            owner: red,
            asset: Asset::Stake(100),
        },
        Entry {
            owner: blue,
            asset: Asset::Stake(100),
        },
        Entry {
            owner: bettor,
            asset: Asset::Bet(0, bet.clone()),
        },
    ];
    arena(
        &db,
        Action::Take {
            room: 1,
            entries: entries.clone(),
            transfer: transfer(vec![
                holdings(red, 0, 900, vec![]),
                holdings(blue, 0, 900, vec![]),
                holdings(bettor, 0, 0, vec![]),
            ]),
        },
    )
    .unwrap();
    assert_eq!(number(&db, "SELECT count(*) FROM arena_escrow"), 3);
    assert_eq!(db.load_character(red).unwrap().unwrap().state.money, 900);
    assert!(
        db.load_character(bettor)
            .unwrap()
            .unwrap()
            .state
            .inventory
            .is_empty()
    );

    let settle = |expected: Vec<Entry>, receiver| Action::Settle {
        room: 1,
        slot: None,
        expected,
        transfer: transfer(vec![]),
        mail: vec![Delivery {
            receiver,
            money: 200,
            item: Some(bet.clone()),
        }],
        now: NOW,
        expires: NOW + 100,
    };
    assert!(arena(&db, settle(entries[..2].to_vec(), red)).is_err());
    // As many entries as held, but not the ones held.
    let mut changed = entries.clone();
    changed[0].asset = Asset::Stake(99);
    assert!(arena(&db, settle(changed, red)).is_err());
    assert!(matches!(
        arena(&db, settle(entries.clone(), far)),
        Err(StorageError::CharacterNotFound)
    ));
    assert_eq!(number(&db, "SELECT count(*) FROM arena_escrow"), 3);
    arena(&db, settle(entries.clone(), red)).unwrap();
    assert_eq!(number(&db, "SELECT count(*) FROM arena_escrow"), 0);
    assert_eq!(
        letters(&db, red),
        [(200, Some(500), "Arena settlement".to_owned())]
    );
    let letter = number(&db, "SELECT id FROM letters");
    assert_eq!(
        item_log(&db).last().unwrap(),
        &(
            "mail".to_owned(),
            Some(500),
            None,
            Some(format!("letter:{letter}")),
            200
        )
    );

    // Recovery returns what a room held when the server stopped.
    arena(
        &db,
        Action::Take {
            room: 2,
            entries: vec![Entry {
                owner: blue,
                asset: Asset::Stake(50),
            }],
            transfer: transfer(vec![holdings(blue, 1, 850, vec![])]),
        },
    )
    .unwrap();
    arena(
        &db,
        Action::Recover {
            now: NOW,
            expires: NOW + 100,
        },
    )
    .unwrap();
    assert_eq!(number(&db, "SELECT count(*) FROM arena_escrow"), 0);
    assert_eq!(letters(&db, blue), [(50, None, "Arena settlement".to_owned())]);

    // Refused transfers leave the escrow empty.
    let take = |transfer| Action::Take {
        room: 3,
        entries: vec![Entry {
            owner: red,
            asset: Asset::Stake(10),
        }],
        transfer,
    };
    let mut with_storage = transfer(vec![holdings(red, 1, 890, vec![])]);
    with_storage.storage = Some((StorageOwner::Character(red), with_storage.characters[0].1.clone()));
    assert!(arena(&db, take(with_storage)).is_err());
    let mut with_quest = transfer(vec![holdings(red, 1, 890, vec![])]);
    with_quest.quests.insert(blue, BTreeMap::new());
    assert!(arena(&db, take(with_quest)).is_err());
    db.delete_character(bettor).unwrap();
    assert!(matches!(
        arena(&db, take(transfer(vec![holdings(bettor, 2, 0, vec![])]))),
        Err(StorageError::CharacterNotFound)
    ));
    assert_eq!(number(&db, "SELECT count(*) FROM arena_escrow"), 0);
    assert_eq!(db.load_character(red).unwrap().unwrap().state.money, 900);
}

fn castle(id: u8, owner: Option<u32>, applicants: Vec<SiegeApplicant>) -> Castle {
    Castle {
        id,
        owner,
        rates: vec![5, 10],
        fee: 3_000,
        collected: 120,
        cutoff: Some(NOW + 50),
        selected: true,
        scheduled_start: Some(NOW + 100),
        roster: Some((NOW + 90, vec![7, 8])),
        applicants,
    }
}

fn payout(character: CharId, money: u64) -> WarPayout {
    WarPayout {
        pending: None,
        character,
        previous_revision: 0,
        previous_points: 0,
        clan_change: None,
        standing: WarStanding {
            points: 3,
            points_month: 3,
            month_period: 1,
            title: 0,
            standing_flags: 0,
        },
        title_changed: false,
        money,
        inventory: None,
        requires_absent: Vec::new(),
    }
}

/// WAR-101 to WAR-105, WAR-130: castles are stored per world with their owner, rates, fees,
/// schedule, roster and ordered applicants (a later commit replaces the applicants); a payment or
/// collection writes the payer's purse against its revision (and may move the payer) or the whole
/// commit fails; refund letters reach existing characters only; a clan change, a cloak purchase,
/// a payout and the item log go in the same transaction; a row may name a castle (Q-2417).
#[test]
fn war_101_105_castles_store_their_state_and_commit_payments_refunds_and_cloaks_atomically() {
    let (db, _) = store();
    let accounts = account(&db, "Lords");
    let chief = character(&db, accounts, WORLD, 0, "Lord", 1, 1_000);
    let rival = character(&db, accounts, WORLD, 1, "Rival", 1, 1_000);
    let clan = match world(
        &db,
        WorldRequest::Clan(Box::new(crate::clans::Request::Create {
            world: WORLD,
            clan: crate::clans::Clan::new(1, "Keep".into(), chief, 1, 1, NOW),
            chief: crate::clans::Member {
                character: chief,
                clan: 0,
                name: String::new(),
                level: 0,
                class: 0,
                duty: 1,
                joined: NOW,
                donated: 0,
                last_online: NOW,
                note: String::new(),
            },
            payment: None,
        })),
    ) {
        WorldResponse::Clan(crate::clans::Response::Created(id)) => id,
        other => panic!("{other:?}"),
    };
    let applicant = |clan, payer, chosen| SiegeApplicant {
        clan,
        payer,
        chosen,
        fee: 500,
    };
    let first = castle(
        1,
        Some(clan),
        vec![applicant(7, rival, true), applicant(8, chief, false)],
    );
    db.commit_castle(&CastleCommit {
        world: WORLD,
        castles: vec![first.clone(), castle(2, None, vec![])],
        ..CastleCommit::default()
    })
    .unwrap();
    assert_eq!(
        db.castles(WORLD).unwrap(),
        [first.clone(), castle(2, None, vec![])]
    );
    assert!(db.castles(2).unwrap().is_empty());

    // A stale purse: nothing of the commit is kept.
    let mut changed = first.clone();
    changed.collected = 0;
    changed.applicants = vec![applicant(8, chief, true)];
    let collect = |revision| MoneyChange {
        character: chief,
        revision,
        money: 1_120,
        arrival: Some((5, [1.0, 2.0, 3.0], 0.5)),
        pending: None,
    };
    assert!(
        db.commit_castle(&CastleCommit {
            world: WORLD,
            castles: vec![changed.clone()],
            money: Some(collect(4)),
            ..CastleCommit::default()
        })
        .is_err()
    );
    assert_eq!(db.castles(WORLD).unwrap()[0], first);

    let mut keep = crate::clans::Clan::new(1, "Keep".into(), chief, 1, 1, NOW);
    keep.id = clan;
    keep.cloak = 3;
    keep.cloak_colour = 0x00ff_0000;
    let refund = |receiver| Letter {
        id: 0,
        receiver,
        sender: None,
        sender_name: "Castle".into(),
        kind: LetterKind::System,
        subject: "Refund".into(),
        text: String::new(),
        money: 500,
        item: None,
        sent: NOW,
        read: false,
        expires: NOW + 100,
    };
    db.commit_castle(&CastleCommit {
        world: WORLD,
        castles: vec![changed.clone()],
        money: Some(collect(0)),
        purchase: Some(payout(rival, 400)),
        refunds: vec![refund(rival), refund(CharId(9_999))],
        clan: Some(crate::clans::Change {
            clan: keep,
            upsert: Vec::new(),
            remove: Vec::new(),
            pending: Vec::new(),
            disband: None,
            conflict_end: None,
            alliances: Vec::new(),
        }),
        cloak: Some(CloakPurchase {
            buyer: chief,
            clan,
            cloak: 3,
            colour: 0x00ff_0000,
            money: 0,
            points: 50,
            time: NOW,
        }),
        item_log: vec![
            ItemLogEntry {
                time: NOW,
                kind: ItemLogKind::War,
                item: None,
                related_serial: None,
                from: Some(ItemParty::Npc(4)),
                to: Some(ItemParty::Character {
                    id: chief,
                    name: "Lord".into(),
                }),
                zone: 5,
                money: 120,
            },
            ItemLogEntry {
                time: NOW,
                kind: ItemLogKind::War,
                item: None,
                related_serial: None,
                from: Some(ItemParty::Character {
                    id: chief,
                    name: "Lord".into(),
                }),
                to: Some(ItemParty::Castle(1)),
                zone: 5,
                money: 30,
            },
        ],
    })
    .unwrap();
    assert_eq!(db.castles(WORLD).unwrap()[0], changed);
    let lord = db.load_character(chief).unwrap().unwrap().state;
    assert_eq!(
        (lord.money, lord.zone, lord.position),
        (1_120, 5, [1.0, 2.0, 3.0])
    );
    assert_eq!(db.load_character(rival).unwrap().unwrap().state.money, 400);
    assert_eq!(letters(&db, rival), [(500, None, "Refund".to_owned())]);
    assert_eq!(number(&db, "SELECT count(*) FROM letters"), 1);
    assert_eq!(number(&db, "SELECT clan_points FROM cloak_purchases"), 50);
    assert_eq!(number(&db, "SELECT cloak FROM clans"), 3);
    assert_eq!(
        item_log(&db),
        [
            ("war".to_owned(), None, Some("npc:4".to_owned()), None, 120),
            // WAR-103 (Q-2417): an entry fee's row goes to the castle.
            ("war".to_owned(), None, None, Some("castle:1".to_owned()), 30),
        ]
    );
}

/// WAR-090 to WAR-095, WAR-130: each nation's state (ruler, treasury, fund, rate, events and
/// weather), its election and impeachment, and each war's map vote are stored per world and
/// read back whole; a nation committed without an election or impeachment deletes them; a ruler
/// change with a payout that no longer applies changes nothing.
#[test]
fn war_090_095_ruler_state_elections_impeachments_and_map_votes_round_trip() {
    let (db, _) = store();
    let accounts = account(&db, "Crown");
    let ruler = character(&db, accounts, WORLD, 0, "Monarch", 1, 100);
    let voter = character(&db, accounts, WORLD, 1, "Voter", 1, 0);
    let rulers = |db: &SqliteStorage, world| match db
        .world_request(&WorldRequest::Rulers(crate::rulers::Request::Load(world)))
        .unwrap()
    {
        WorldResponse::Rulers(snapshot) => snapshot,
        other => panic!("{other:?}"),
    };
    let commit = |db: &SqliteStorage, change: Change| {
        db.world_request(&WorldRequest::Rulers(crate::rulers::Request::Commit(
            WORLD,
            Box::new(change),
        )))
    };
    assert!(rulers(&db, WORLD).nations.is_empty());
    let nation = Nation {
        ruler: Some(ruler),
        treasury: 9_000,
        fund: 500,
        rate: 10,
        introduction: "Long live".into(),
        term_started: NOW,
        item_given: true,
        coin: Some(Event {
            rate: 50,
            until: NOW + 60,
        }),
        experience: None,
        weather: Some(Weather {
            preset: 2,
            intensity: 80,
            until: NOW + 30,
        }),
    };
    let rows = NationRows {
        nation: nation.clone(),
        election: Some(Election {
            nomination: NOW,
            starts: NOW + 10,
            ends: NOW + 20,
            special: false,
            finished: false,
            nominations: BTreeSet::from([ruler]),
            withdrawn: BTreeSet::new(),
            nominees: vec![Nominee {
                character: ruler,
                plan: Some("Peace".into()),
            }],
            votes: BTreeMap::from([(voter, ruler)]),
        }),
        impeachment: Some(Impeachment {
            ruler,
            ends: NOW + 40,
            public: false,
            senators: vec![voter],
            prompted: BTreeSet::new(),
            senate_votes: BTreeMap::from([(voter, false)]),
            public_votes: BTreeMap::new(),
        }),
    };
    let vote = MapVote {
        starts: NOW,
        votes: BTreeMap::from([(voter, 21)]),
        winner: Some((NOW - 100, 22)),
        counted: true,
    };
    commit(
        &db,
        Change {
            nation: Some((1, rows.clone())),
            map: Some((3, vote.clone())),
            payout: Some(payout(ruler, 600)),
            audit: vec![ItemLogEntry {
                time: NOW,
                kind: ItemLogKind::War,
                item: None,
                related_serial: None,
                from: None,
                to: Some(ItemParty::Character {
                    id: ruler,
                    name: "Monarch".into(),
                }),
                zone: 1,
                money: 500,
            }],
        },
    )
    .unwrap();
    let snapshot = rulers(&db, WORLD);
    assert_eq!(snapshot.nations[&1], rows);
    assert_eq!(snapshot.maps[&3], vote);
    assert!(rulers(&db, 2).nations.is_empty());
    assert_eq!(db.load_character(ruler).unwrap().unwrap().state.money, 600);
    assert_eq!(item_log(&db).len(), 1);

    // The same payout again is stale: the treasury change is not kept.
    let mut poorer = nation.clone();
    poorer.treasury = 0;
    let stale = Change {
        nation: Some((
            1,
            NationRows {
                nation: poorer.clone(),
                election: None,
                impeachment: None,
            },
        )),
        payout: Some(payout(ruler, 700)),
        ..Change::default()
    };
    assert!(commit(&db, stale.clone()).is_err());
    assert_eq!(rulers(&db, WORLD).nations[&1], rows);
    commit(
        &db,
        Change {
            payout: None,
            ..stale
        },
    )
    .unwrap();
    let snapshot = rulers(&db, WORLD);
    assert_eq!(
        snapshot.nations[&1],
        NationRows {
            nation: poorer,
            election: None,
            impeachment: None,
        }
    );
    assert_eq!(snapshot.maps[&3], vote);
}

/// engine#216 (WAR-094, WAR-101, WAR-103, WAR-106): a castle payment (`MoneyChange`) and a ruler
/// payout (`WarPayout`) write the absolute money of the character's state in memory; with an
/// unsaved NPC sale (the item gone and the money up in memory only) they carry that state, so the
/// row is left with the item gone and the money written, not the sale's money with the sold item
/// back. A pending state at a revision another write has since advanced is refused with all of
/// its write.
#[test]
fn war_094_101_103_106_money_writes_keep_the_pending_state_they_carry() {
    let (db, _) = store();
    let accounts = account(&db, "Sellers");
    let seller = character(&db, accounts, WORLD, 0, "Seller", 1, 100);
    let mut saved = db.load_character(seller).unwrap().unwrap().state;
    saved.inventory = vec![InventorySlot {
        place: crate::ItemPlace { area: 1, index: 3 },
        item: item(77, 2_001),
    }]
    .into();
    db.save_character_state(seller, &saved).unwrap();
    let state = |db: &SqliteStorage| db.load_character(seller).unwrap().unwrap().state;
    // The sale, in memory: the item gone, 300 more.
    let sold = |revision| {
        let mut live = state(&db);
        live.inventory = Vec::new().into();
        live.money += 300;
        live.item_revision = revision;
        Some(Box::new(live))
    };
    let castle_money = |revision, money, pending| CastleCommit {
        world: WORLD,
        money: Some(MoneyChange {
            character: seller,
            revision,
            money,
            arrival: None,
            pending,
        }),
        ..CastleCommit::default()
    };

    db.commit_castle(&castle_money(0, 375, sold(0))).unwrap();
    let after = state(&db);
    assert!(after.inventory.is_empty());
    assert_eq!((after.money, after.item_revision), (375, 1));
    // Behind the row (revision 0, the row at 1): nothing of it is written.
    let mut behind = sold(0).unwrap();
    behind.inventory = saved.inventory.clone();
    assert!(db.commit_castle(&castle_money(0, 5, Some(behind))).is_err());
    assert_eq!(state(&db).money, 375);

    let commit = |db: &SqliteStorage, change: Change| {
        db.world_request(&WorldRequest::Rulers(crate::rulers::Request::Commit(
            WORLD,
            Box::new(change),
        )))
    };
    // A ruler payout at revision 1, with the item back on the row as a later save would leave it.
    let mut restocked = state(&db);
    restocked.inventory = saved.inventory.clone();
    db.save_character_state(seller, &restocked).unwrap();
    let ruler_payout = |revision, money, pending| Change {
        payout: Some(WarPayout {
            previous_revision: revision,
            pending,
            ..payout(seller, money)
        }),
        ..Change::default()
    };
    commit(&db, ruler_payout(1, 685, sold(1))).unwrap();
    let after = state(&db);
    assert!(after.inventory.is_empty());
    assert_eq!((after.money, after.item_revision), (685, 2));
    assert!(commit(&db, ruler_payout(1, 5, sold(1))).is_err());
    assert_eq!(state(&db).money, 685);
}
