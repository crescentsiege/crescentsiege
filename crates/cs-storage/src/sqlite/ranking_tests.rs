//! Ranking computation (specs/49 CSS-090, CSS-091) over the storage's saved characters and clans
//! on an in-memory database (TST-007).

#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::collections::BTreeMap;
use std::sync::Arc;

use super::SqliteStorage;
use crate::clans::{Request, Response};
use crate::rankings::{Compute, Definition, Entry, Metric, OnlineValues, Snapshot, Subject};
use crate::world::{WorldRequest, WorldResponse};
use crate::{
    AccountId, CharId, CharacterState, GmLevel, ManualClock, NewCharacter, StatValue, Storage, StorageConfig,
    WarStanding,
};

const NOW: i64 = 1_700_000_000;
const WORLD: u16 = 1;

fn account(db: &SqliteStorage, name: &str) -> AccountId {
    let hash = crate::password::hash(
        "synthetic password",
        &crate::PasswordHashConfig {
            memory_kib: 64,
            iterations: 1,
            ..crate::PasswordHashConfig::default()
        },
    )
    .unwrap();
    db.create_account(name, &hash).unwrap().id
}

/// A character of `account` in its own slot with `level`, `experience` and the stat 3 at `level * 2`.
fn character(
    db: &SqliteStorage,
    account_id: AccountId,
    slot: u8,
    name: &str,
    nation: u8,
    level: u16,
    experience: u64,
) -> CharId {
    db.create_character(&NewCharacter {
        account_id,
        world: WORLD,
        slot,
        name: name.to_owned(),
        nation,
        race: 1,
        class: 1,
        appearance: Vec::new(),
        state: CharacterState {
            zone: 1,
            hp: 10,
            level,
            experience,
            stats: vec![StatValue {
                id: 3,
                value: i32::from(level) * 2,
            }],
            ..CharacterState::default()
        },
    })
    .unwrap()
    .id
}

fn definition(subject: Subject, score: Metric) -> Definition {
    Definition {
        subject,
        score,
        tiebreak: None,
        by_nation: false,
        size: 100,
        min_score: 1,
        exclude_gm: true,
    }
}

fn compute(
    db: &SqliteStorage,
    definition: Definition,
    online: BTreeMap<CharId, OnlineValues>,
    previous: BTreeMap<u64, u16>,
) -> Snapshot {
    let query = Compute {
        world: WORLD,
        started: NOW,
        definition,
        month_reset: false,
        online,
        previous,
    };
    match db
        .world_request(&WorldRequest::Clan(Box::new(Request::ComputeRanking(Box::new(
            query,
        )))))
        .unwrap()
    {
        WorldResponse::Clan(Response::Ranking(snapshot)) => snapshot,
        other => panic!("{other:?}"),
    }
}

/// Each list as `(name, place, score, change)`.
fn rows(snapshot: &Snapshot) -> BTreeMap<u8, Vec<(String, u16, i64, i32)>> {
    assert_eq!(snapshot.computed, NOW);
    snapshot
        .lists
        .iter()
        .map(|(&nation, list)| {
            let rows = list
                .iter()
                .map(
                    |Entry {
                         name,
                         place,
                         score,
                         change,
                         ..
                     }| (name.clone(), *place, *score, *change),
                )
                .collect();
            (nation, rows)
        })
        .collect()
}

struct Seeded {
    db: SqliteStorage,
    ids: BTreeMap<&'static str, CharId>,
}

/// Ann and Ben (nation 1, level 10, experience 500 and 900), Cid (nation 2, level 7), Dot
/// (nation 1, level 3), and Gil (nation 1, level 50) of a helper's account. Ann and Ben are in
/// clan Red (grade 3, 100 points), Cid in Blue (grade 1, 50 points); Old (grade 0, 900 points) is
/// disbanded.
fn seeded() -> Seeded {
    let db =
        SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(ManualClock::new(NOW))).unwrap();
    let player = account(&db, "player");
    let helper = account(&db, "helper");
    db.set_gm_level(helper, GmLevel::Helper).unwrap();
    let mut ids = BTreeMap::new();
    for (slot, (name, nation, level, experience)) in [
        ("Ann", 1, 10, 500),
        ("Ben", 1, 10, 900),
        ("Cid", 2, 7, 0),
        ("Dot", 1, 3, 0),
    ]
    .into_iter()
    .enumerate()
    {
        ids.insert(
            name,
            character(
                &db,
                player,
                u8::try_from(slot).unwrap(),
                name,
                nation,
                level,
                experience,
            ),
        );
    }
    ids.insert("Gil", character(&db, helper, 0, "Gil", 1, 50, 0));
    {
        let conn = db.lock_conn().unwrap();
        let points = |n: u64| n.to_be_bytes().to_vec();
        for (id, nation, name, chief, grade, amount, disbanded) in [
            (1, 1, "Red", ids["Ann"], 3, 100, None),
            (2, 2, "Blue", ids["Cid"], 1, 50, None),
            (3, 1, "Old", ids["Dot"], 0, 900, Some(NOW - 10)),
        ] {
            conn.execute(
                "INSERT INTO clans (id, world, nation, name, name_folded, chief, tier, grade, points, created, disbanded)
                 VALUES (?1, ?2, ?3, ?4, lower(?4), ?5, 1, ?6, ?7, ?8, ?9)",
                rusqlite::params![id, WORLD, nation, name, i64::try_from(chief.0).unwrap(), grade, points(amount), NOW - 100, disbanded],
            )
            .unwrap();
        }
        for (character, clan) in [(ids["Ann"], 1), (ids["Ben"], 1), (ids["Cid"], 2)] {
            conn.execute(
                "INSERT INTO clan_members (character, clan, duty, joined, last_online) VALUES (?1, ?2, 1, ?3, ?3)",
                rusqlite::params![i64::try_from(character.0).unwrap(), clan, NOW - 50],
            )
            .unwrap();
        }
    }
    Seeded { db, ids }
}

fn named(rows: &[(&str, u16, i64, i32)]) -> Vec<(String, u16, i64, i32)> {
    rows.iter()
        .map(|&(name, place, score, change)| (name.to_owned(), place, score, change))
        .collect()
}

/// CSS-090, CSS-091: a character ranking orders by the score, then the tiebreak, then the older id;
/// leaves out subjects below `min_score` and, under `exclude_gm`, characters of a GM account
/// (online, by the zone's value); per-nation lists with `partition = nation`; keeps `size`
/// entries; `change` is the previous place less the new one, 0 for new entries; an online
/// character's values come from the zone, not storage.
#[test]
fn css_090_091_character_rankings_order_filter_partition_and_report_change() {
    let Seeded { db, ids } = seeded();
    let level = Definition {
        tiebreak: Some(Metric::Experience),
        by_nation: true,
        min_score: 5,
        ..definition(Subject::Character, Metric::Level)
    };
    let previous = BTreeMap::from([(ids["Ann"].0, 1)]);
    let snapshot = compute(&db, level.clone(), BTreeMap::new(), previous);
    assert_eq!(
        rows(&snapshot),
        BTreeMap::from([
            (1, named(&[("Ben", 1, 10, 0), ("Ann", 2, 10, -1)])),
            (2, named(&[("Cid", 1, 7, 0)])),
        ])
    );
    assert_eq!(snapshot.lists[&1][0].clan, 1);
    assert_eq!(snapshot.lists[&1][0].subject, ids["Ben"].0);

    // Ann online at level 12 leads; Gil online as a player is no longer left out.
    let online = |level, gm| OnlineValues {
        level,
        experience: 0,
        stats: vec![StatValue { id: 3, value: 1 }],
        standing: WarStanding::default(),
        gm,
    };
    let values = BTreeMap::from([(ids["Ann"], online(12, false)), (ids["Gil"], online(50, false))]);
    let all = Definition {
        by_nation: false,
        size: 2,
        ..level
    };
    assert_eq!(
        rows(&compute(&db, all.clone(), values, BTreeMap::new())),
        BTreeMap::from([(0, named(&[("Gil", 1, 50, 0), ("Ann", 2, 12, 0)]))])
    );
    let stored_gm = compute(
        &db,
        all,
        BTreeMap::from([(ids["Gil"], online(50, true))]),
        BTreeMap::new(),
    );
    assert_eq!(
        rows(&stored_gm)[&0],
        named(&[("Ben", 1, 10, 0), ("Ann", 2, 10, 0)])
    );

    // A stat score reads the saved stats; equal scores fall back to the older id.
    let stat = Definition {
        exclude_gm: false,
        ..definition(Subject::Character, Metric::Stat(3))
    };
    assert_eq!(
        rows(&compute(&db, stat, BTreeMap::new(), BTreeMap::new()))[&0],
        named(&[
            ("Gil", 1, 100, 0),
            ("Ann", 2, 20, 0),
            ("Ben", 3, 20, 0),
            ("Cid", 4, 14, 0),
            ("Dot", 5, 6, 0)
        ])
    );
}

/// CSS-090: a ranking by the monthly national points (tiebreak the total) leaves out a GM
/// account's character (level 1) whatever its score and tiebreak, and a character with no monthly
/// points whatever its total (below `min_score` 1); a player with the GM's score and one with a
/// single monthly point are listed. The same holds with the values from the zone (online).
#[test]
fn css_090_monthly_points_ranking_leaves_out_gms_and_characters_without_monthly_points() {
    let db =
        SqliteStorage::open_in_memory(StorageConfig::default(), Arc::new(ManualClock::new(NOW))).unwrap();
    let player = account(&db, "player");
    let helper = account(&db, "helper");
    db.set_gm_level(helper, GmLevel::Helper).unwrap();
    let standing = |month, total| WarStanding {
        points: total,
        points_month: month,
        ..WarStanding::default()
    };
    let mut ids = BTreeMap::new();
    for (account_id, slot, name, month, total) in [
        (helper, 0, "Gil", 5, 200),
        (player, 0, "Ann", 5, 100),
        (player, 1, "Ben", 0, 100),
        (player, 2, "Cid", 1, 1),
    ] {
        let id = character(&db, account_id, slot, name, 1, 10, 0);
        let mut state = db.load_character(id).unwrap().unwrap().state;
        state.standing = standing(month, total);
        db.save_character_state(id, &state).unwrap();
        ids.insert(name, id);
    }
    let monthly = Definition {
        tiebreak: Some(Metric::NationalPoints),
        by_nation: true,
        ..definition(Subject::Character, Metric::NationalPointsMonth)
    };
    let expected = BTreeMap::from([(1, named(&[("Ann", 1, 5, 0), ("Cid", 2, 1, 0)]))]);
    assert_eq!(
        rows(&compute(&db, monthly.clone(), BTreeMap::new(), BTreeMap::new())),
        expected
    );
    let online = |gm, month, total| OnlineValues {
        level: 10,
        experience: 0,
        stats: Vec::new(),
        standing: standing(month, total),
        gm,
    };
    let values = BTreeMap::from([
        (ids["Gil"], online(true, 5, 200)),
        (ids["Ben"], online(false, 0, 100)),
    ]);
    assert_eq!(rows(&compute(&db, monthly, values, BTreeMap::new())), expected);
}

/// CSS-090: clan rankings count only clans not disbanded, by points, members or grade (grade
/// ascending); `clan_member` ranks only characters in a clan, with their clan.
#[test]
fn css_090_clan_and_clan_member_rankings() {
    let Seeded { db, ids } = seeded();
    let clans = |score| {
        rows(&compute(
            &db,
            definition(Subject::Clan, score),
            BTreeMap::new(),
            BTreeMap::new(),
        ))[&0]
            .clone()
    };
    assert_eq!(
        clans(Metric::Points),
        named(&[("Red", 1, 100, 0), ("Blue", 2, 50, 0)])
    );
    assert_eq!(
        clans(Metric::Members),
        named(&[("Red", 1, 2, 0), ("Blue", 2, 1, 0)])
    );
    assert_eq!(
        clans(Metric::Grade),
        named(&[("Blue", 1, 1, 0), ("Red", 2, 3, 0)])
    );

    let members = compute(
        &db,
        definition(Subject::ClanMember, Metric::Level),
        BTreeMap::new(),
        BTreeMap::new(),
    );
    assert_eq!(
        rows(&members)[&0],
        named(&[("Ann", 1, 10, 0), ("Ben", 2, 10, 0), ("Cid", 3, 7, 0)])
    );
    let clan_of = |name: &str| {
        members.lists[&0]
            .iter()
            .find(|entry| entry.subject == ids[name].0)
            .unwrap()
            .clan
    };
    assert_eq!((clan_of("Ann"), clan_of("Cid")), (1, 2));
}

/// Stores a closed instance of `war` opened at `opened` with its result and `tallies` as
/// `(character, nation, kills, points)`.
fn close_war(db: &SqliteStorage, war: u16, opened: i64, tallies: &[(CharId, u8, u32, i64)]) {
    let tallies = tallies
        .iter()
        .map(|&(character, nation, kills, points)| {
            (
                character,
                crate::WarTally {
                    nation,
                    kills,
                    deaths: 0,
                    points,
                    seconds: 60,
                },
            )
        })
        .collect();
    db.commit_war(&crate::WarCommit {
        world: WORLD,
        instance: crate::WarInstance {
            war,
            state: crate::WarPhase::Closed,
            opened,
            scheduled_end: None,
            closing_started: None,
            next_step: 0,
            winner: None,
            counts: BTreeMap::new(),
            owners: BTreeMap::new(),
            captures: BTreeMap::new(),
            tallies,
            progress: crate::WarProgress::default(),
        },
        result: Some(crate::WarResult {
            closed: opened + 60,
            cleared: false,
            scores: BTreeMap::new(),
            top_three: BTreeMap::new(),
        }),
        payout: None,
        results_kept: 3,
    })
    .unwrap();
}

/// CSS-090, WAR-072: a character ranking scored by a war's kills or points reads the tallies of
/// that war's latest stored result (not an older one, not another war's); the tiebreak may be the
/// other value, and a character without a tally scores 0.
#[test]
fn css_090_war_072_rankings_score_the_latest_result_of_their_war() {
    let Seeded { db, ids } = seeded();
    close_war(&db, 7, NOW - 900, &[(ids["Dot"], 1, 90, 900)]);
    close_war(
        &db,
        7,
        NOW - 500,
        &[
            (ids["Ann"], 1, 2, 70),
            (ids["Ben"], 1, 5, 10),
            (ids["Cid"], 2, 5, 40),
        ],
    );
    close_war(&db, 8, NOW - 100, &[(ids["Ann"], 1, 80, 800)]);
    let kills = Definition {
        tiebreak: Some(Metric::WarPoints(7)),
        ..definition(Subject::Character, Metric::WarKills(7))
    };
    assert_eq!(
        rows(&compute(&db, kills, BTreeMap::new(), BTreeMap::new()))[&0],
        named(&[("Cid", 1, 5, 0), ("Ben", 2, 5, 0), ("Ann", 3, 2, 0)])
    );
    let points = Definition {
        tiebreak: Some(Metric::WarKills(7)),
        ..definition(Subject::Character, Metric::WarPoints(7))
    };
    assert_eq!(
        rows(&compute(&db, points, BTreeMap::new(), BTreeMap::new()))[&0],
        named(&[("Ann", 1, 70, 0), ("Cid", 2, 40, 0), ("Ben", 3, 10, 0)])
    );
}
