//! Stored war instances, results, reward payouts and the monthly reset (specs/4A WAR-015,
//! WAR-016, WAR-062, WAR-130) on an in-memory database (TST-007).

#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeMap;

use super::fixture_tests::{NOW, WORLD, account, character, item, store};
use crate::{
    CharId, InventorySlot, ItemPlace, Storage, WarCommander, WarCommit, WarCount, WarInstance, WarPayout,
    WarPhase, WarProgress, WarResult, WarReward, WarStanding, WarTally,
};

fn tally(nation: u8, kills: u32, points: i64) -> WarTally {
    WarTally {
        nation,
        kills,
        deaths: 1,
        points,
        seconds: 600,
    }
}

fn instance(war: u16, state: WarPhase, opened: i64) -> WarInstance {
    WarInstance {
        war,
        state,
        opened,
        scheduled_end: Some(opened + 3_600),
        closing_started: None,
        next_step: 0,
        winner: None,
        counts: BTreeMap::from([(1, WarCount { dead: 2, kills: 5 })]),
        owners: BTreeMap::from([(3, 1)]),
        captures: BTreeMap::from([(1, 4)]),
        tallies: BTreeMap::new(),
        progress: WarProgress::default(),
    }
}

fn commit(instance: WarInstance) -> WarCommit {
    WarCommit {
        world: WORLD,
        instance,
        result: None,
        payout: None,
        results_kept: 2,
    }
}

/// WAR-016, WAR-130: an instance is stored on each change, one row per war definition, and read
/// back whole (counts, owners, captures, tallies, progress and the appointed commanders) by its
/// world only.
#[test]
fn war_016_130_an_instance_is_stored_per_war_and_read_back_whole_by_its_world() {
    let (db, _) = store();
    let mut open = instance(4, WarPhase::Open, NOW);
    open.tallies = BTreeMap::from([(CharId(9), tally(1, 3, 40))]);
    open.progress.scores = BTreeMap::from([(1, 30), (2, 10)]);
    open.progress.commanders = BTreeMap::from([(
        CharId(9),
        WarCommander {
            clan: 7,
            nation: 1,
            duty: 4,
            previous: 1,
            clan_name: "Wardens".into(),
            name: "Leader".into(),
            appointed: true,
        },
    )]);
    db.commit_war(&commit(open.clone())).unwrap();
    db.commit_war(&commit(instance(2, WarPhase::Closed, NOW - 50)))
        .unwrap();
    let mut elsewhere = commit(instance(4, WarPhase::Open, NOW));
    elsewhere.world = 2;
    db.commit_war(&elsewhere).unwrap();
    let stored = db.stored_wars(WORLD).unwrap();
    assert_eq!(stored.instances.len(), 2);
    assert_eq!(stored.instances[0].war, 2);
    assert_eq!(stored.instances[0].state, WarPhase::Closed);
    assert_eq!(stored.instances[1], open);
    // A later state replaces the row.
    open.state = WarPhase::Closing;
    open.closing_started = Some(NOW + 60);
    open.next_step = 3;
    db.commit_war(&commit(open.clone())).unwrap();
    assert_eq!(db.stored_wars(WORLD).unwrap().instances[1], open);
}

/// WAR-015, WAR-130: closing a war stores one result row (a repeated close of the same instance
/// adds none), keeps at most `results_kept` per war, gives the latest winner of each war, and
/// builds the board of the last results: the top three of each nation by kills and by points,
/// by name, skipping characters that no longer exist in the world.
#[test]
fn war_015_results_are_kept_per_war_with_the_last_winner_and_each_nations_top_three() {
    let (db, _) = store();
    let accounts = account(&db, "Fighters");
    let ids: Vec<CharId> = ["Ash", "Birch", "Cedar", "Dune", "Elm"]
        .iter()
        .enumerate()
        .map(|(slot, name)| character(&db, accounts, WORLD, slot as u8, name, 1, 0))
        .collect();
    let rival = character(&db, account(&db, "Rivals"), WORLD, 0, "Fen", 2, 0);
    let close = |db: &crate::SqliteStorage, opened, winner| {
        let mut closed = instance(6, WarPhase::Closed, opened);
        closed.winner = winner;
        closed.tallies = BTreeMap::from([
            (ids[0], tally(1, 9, 10)),
            (ids[1], tally(1, 7, 50)),
            (ids[2], tally(1, 7, 30)),
            (ids[3], tally(1, 1, 90)),
            (ids[4], tally(1, 0, 0)),
            (rival, tally(2, 2, 5)),
            (CharId(999), tally(2, 50, 500)),
        ]);
        let mut write = commit(closed);
        write.result = Some(WarResult {
            closed: opened + 100,
            cleared: false,
            scores: BTreeMap::from([(1, 20)]),
            top_three: BTreeMap::from([(1, vec![ids[0]])]),
        });
        db.commit_war(&write).unwrap();
    };
    close(&db, NOW, Some(1));
    close(&db, NOW, Some(1));
    let results = |db: &crate::SqliteStorage| -> i64 {
        db.lock_conn()
            .unwrap()
            .query_row("SELECT count(*) FROM war_results", [], |row| row.get(0))
            .unwrap()
    };
    assert_eq!(results(&db), 1);
    close(&db, NOW + 1_000, None);
    close(&db, NOW + 2_000, Some(2));
    assert_eq!(results(&db), 2);
    let stored = db.stored_wars(WORLD).unwrap();
    assert_eq!(stored.last_winners, BTreeMap::from([(6, Some(2))]));
    let boards = &stored.board_results[&6];
    assert_eq!(boards.len(), 2);
    let names = |entries: &BTreeMap<u8, Vec<crate::WarBoardEntry>>, nation| {
        entries[&nation]
            .iter()
            .map(|entry| (entry.name.clone(), entry.value))
            .collect::<Vec<_>>()
    };
    let by = |name: &str, value| (name.to_owned(), value);
    assert_eq!(
        names(&boards[0].kills, 1),
        [by("Ash", 9), by("Birch", 7), by("Cedar", 7)]
    );
    assert_eq!(
        names(&boards[0].heroes, 1),
        [by("Dune", 90), by("Birch", 50), by("Cedar", 30)]
    );
    // A tally of a character that no longer exists is left out.
    assert_eq!(names(&boards[0].kills, 2), [by("Fen", 2)]);
    assert!(db.stored_wars(2).unwrap().board_results.is_empty());
}

/// SES-011 (Q-2066): the realm's last winner is the winner of the world's result with the greatest
/// `closed`, whatever its war; equal `closed` go to the later row; a latest war without a winner gives 0
/// even when an older one had a winner; a world without results has none.
#[test]
fn ses_011_q_2066_realm_last_winner_is_the_latest_closed_result() {
    let (db, _) = store();
    let close = |war: u16, opened: i64, closed: i64, winner: Option<u8>| {
        let mut ended = instance(war, WarPhase::Closed, opened);
        ended.winner = winner;
        let mut write = commit(ended);
        write.result = Some(WarResult {
            closed,
            cleared: false,
            scores: BTreeMap::new(),
            top_three: BTreeMap::new(),
        });
        db.commit_war(&write).unwrap();
    };
    let realm = |world| db.stored_wars(world).unwrap().realm_last_winner;
    // No result row: none.
    assert_eq!(realm(WORLD), None);
    // The greatest `closed` wins, not the latest row.
    close(3, NOW, NOW + 500, Some(1));
    close(5, NOW, NOW + 100, Some(2));
    assert_eq!(realm(WORLD), Some(1));
    // A tie on `closed` goes to the greater id (the later row), whatever the war's id.
    close(2, NOW, NOW + 500, Some(2));
    assert_eq!(realm(WORLD), Some(2));
    // A latest war without a winner gives 0, with no fall-back to an older winner.
    close(3, NOW + 600, NOW + 900, None);
    let stored = db.stored_wars(WORLD).unwrap();
    assert_eq!(stored.realm_last_winner, Some(0));
    assert_eq!(stored.last_winners[&5], Some(2));
    // Another world's results are its own.
    assert_eq!(realm(2), None);
}

fn reward(character: CharId) -> WarReward {
    WarReward {
        character,
        nation: 1,
        points: 5,
        money: 100,
        items: Vec::new(),
    }
}

fn payout(character: CharId, previous_revision: u64, requires_absent: Vec<u32>) -> WarPayout {
    WarPayout {
        pending: None,
        character,
        previous_revision,
        previous_points: 0,
        clan_change: None,
        standing: WarStanding {
            points: 5,
            points_month: 5,
            month_period: 3,
            title: 2,
            standing_flags: 4,
        },
        title_changed: true,
        money: 600,
        inventory: Some(vec![InventorySlot {
            place: ItemPlace { area: 1, index: 0 },
            item: item(4_000 + character.0 * 10 + previous_revision, 70),
        }]),
        requires_absent,
    }
}

/// WAR-062: the recipients are snapshot before paying; each payout advances the stored cursor by
/// one in the same transaction as its grant, so a retried grant is not paid twice, a payout for a
/// recipient other than the cursor's is refused, and an `unless_held` grant is refused when the
/// character holds that item. WAR-042, WAR-043: the points, money, title and inventory are written
/// against the character's revision and points.
#[test]
fn war_062_payouts_follow_the_reward_snapshot_once_each_against_the_characters_revision() {
    let (db, _) = store();
    let accounts = account(&db, "Rewarded");
    let first = character(&db, accounts, WORLD, 0, "First", 1, 500);
    let second = character(&db, accounts, WORLD, 1, "Second", 1, 500);
    let mut closing = instance(8, WarPhase::Closing, NOW);
    closing.next_step = 2;
    closing.progress.reward_snapshot = Some(vec![reward(first), reward(second)]);
    db.commit_war(&commit(closing.clone())).unwrap();

    let mut paid = closing.clone();
    paid.progress.reward_cursor = 1;
    let mut write = commit(paid.clone());
    write.payout = Some(payout(first, 0, vec![]));
    db.commit_war(&write).unwrap();
    let state = db.load_character(first).unwrap().unwrap().state;
    assert_eq!(state.money, 600);
    assert_eq!(
        (
            state.standing.points,
            state.standing.points_month,
            state.standing.title,
            state.standing.standing_flags
        ),
        (5, 5, 2, 4)
    );
    assert_eq!(state.inventory.len(), 1);
    assert!(db.war_item_held(WORLD, first, 70).unwrap());
    assert!(!db.war_item_held(WORLD, second, 70).unwrap());
    // The same grant again is already done: nothing changes.
    db.commit_war(&write).unwrap();
    assert_eq!(db.load_character(first).unwrap().unwrap().state.money, 600);

    // The next grant must be the snapshot's next recipient.
    let mut next = closing.clone();
    next.progress.reward_cursor = 2;
    let mut wrong = commit(next.clone());
    wrong.payout = Some(payout(first, 1, vec![]));
    assert!(db.commit_war(&wrong).is_err());
    // A grant that skips a recipient is refused too.
    let mut skipped = closing.clone();
    skipped.progress.reward_cursor = 3;
    let mut skip = commit(skipped);
    skip.payout = Some(payout(second, 0, vec![]));
    assert!(db.commit_war(&skip).is_err());
    // A changed opening step means another instance.
    let mut reopened = next.clone();
    reopened.progress.opening_step = 1;
    let mut stale = commit(reopened);
    stale.payout = Some(payout(second, 0, vec![]));
    assert!(db.commit_war(&stale).is_err());
    // unless_held: a grant is refused while the character holds the item anywhere.
    let snapshot = |war, recipient| {
        let mut held = instance(war, WarPhase::Closing, NOW);
        held.next_step = 2;
        held.progress.reward_snapshot = Some(vec![reward(recipient)]);
        db.commit_war(&commit(held.clone())).unwrap();
        held.progress.reward_cursor = 1;
        held
    };
    let mut refused = commit(snapshot(9, first));
    refused.payout = Some(payout(first, 1, vec![70]));
    assert!(db.commit_war(&refused).is_err());
    assert_eq!(db.load_character(first).unwrap().unwrap().state.money, 600);
    let mut granted = commit(next);
    granted.payout = Some(payout(second, 0, vec![70]));
    db.commit_war(&granted).unwrap();
    assert_eq!(db.load_character(second).unwrap().unwrap().state.money, 600);
    // A payout prepared against an older revision is refused.
    let mut stale = commit(snapshot(10, second));
    stale.payout = Some(payout(second, 0, vec![]));
    assert!(db.commit_war(&stale).is_err());
}

/// WAR-130: the monthly points reset starts the first period without clearing anything, clears
/// `points_month` of the world's characters at each later period, and ignores a period that is
/// not newer.
#[test]
fn war_130_the_monthly_reset_clears_month_points_once_per_newer_period() {
    let (db, _) = store();
    let accounts = account(&db, "Monthly");
    let id = character(&db, accounts, WORLD, 0, "Monthly", 1, 0);
    let mut write = commit(instance(8, WarPhase::Closing, NOW));
    write.instance.progress.reward_snapshot = Some(vec![reward(id)]);
    db.commit_war(&write).unwrap();
    write.instance.progress.reward_cursor = 1;
    let mut grant = payout(id, 0, vec![]);
    grant.standing.month_period = 1;
    write.payout = Some(grant);
    db.commit_war(&write).unwrap();
    let month = |db: &crate::SqliteStorage| {
        let standing = db.load_character(id).unwrap().unwrap().state.standing;
        (standing.points_month, standing.month_period)
    };
    assert_eq!(month(&db), (5, 1));
    assert!(!db.reset_war_month(WORLD, 1).unwrap());
    assert_eq!(month(&db), (5, 1));
    assert!(!db.reset_war_month(WORLD, 1).unwrap());
    assert!(db.reset_war_month(WORLD, 2).unwrap());
    assert_eq!(month(&db), (0, 2));
    assert!(!db.reset_war_month(WORLD, 2).unwrap());
}
