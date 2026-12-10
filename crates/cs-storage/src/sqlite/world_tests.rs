//! Script variables and the GM quest commands in storage (specs/48 NQS-021, NQS-111, NQS-130)
//! on an in-memory database (TST-007).

#![allow(clippy::unwrap_used, clippy::panic)]

use super::fixture_tests::{WORLD, account, character, store, world};
use crate::Storage;
use crate::world::{QuestEdit, VariableScope, WorldRequest, WorldResponse};

/// NQS-021: a character holds at most 256 variables: a new name beyond that fails while an existing
/// one still changes; names outside the variable rule are refused. NQS-111: world variables are
/// stored per world and read back.
#[test]
fn nqs_021_111_variables_are_stored_per_owner_within_their_limits() {
    let (db, _) = store();
    let id = character(&db, account(&db, "Scripted"), WORLD, 0, "Scripted", 1, 0);
    let set =
        |scope, name: &str, value| db.world_request(&WorldRequest::Variable(scope, name.to_owned(), value));
    let mine = VariableScope::Character(id);
    for n in 0..256 {
        assert!(matches!(
            set(mine, &format!("v{n}"), Some(n)).unwrap(),
            WorldResponse::Variable(Some(value)) if value == n
        ));
    }
    assert!(set(mine, "one_more", Some(1)).is_err());
    assert!(matches!(
        set(mine, "v7", Some(70)).unwrap(),
        WorldResponse::Variable(Some(70))
    ));
    assert!(matches!(
        set(mine, "v7", None).unwrap(),
        WorldResponse::Variable(Some(70))
    ));
    assert!(matches!(
        set(mine, "one_more", None).unwrap(),
        WorldResponse::Variable(None)
    ));
    assert!(set(mine, "Bad-Name", Some(1)).is_err());
    assert!(set(mine, "", None).is_err());

    let here = VariableScope::World(WORLD);
    set(here, "season.round", Some(4)).unwrap();
    assert!(matches!(
        set(here, "season.round", None).unwrap(),
        WorldResponse::Variable(Some(4))
    ));
    assert!(matches!(
        set(VariableScope::World(2), "season.round", None).unwrap(),
        WorldResponse::Variable(None)
    ));
}

/// NQS-130: `quest` sets a record's status (creating it at step 1 when it has none, keeping its
/// step when none is given) and `none` deletes it; `questcount` sets one of the four kill counters
/// of an existing record (another index is refused, a missing record answers none); `quests` lists
/// them in quest order.
#[test]
fn nqs_130_gm_quest_edits_set_status_counters_and_remove_records() {
    let (db, _) = store();
    let id = character(&db, account(&db, "Questing"), WORLD, 0, "Questing", 1, 0);
    let edit = |quest, edit| match world(&db, WorldRequest::EditQuest(id, quest, edit)) {
        WorldResponse::Quest(record) => record,
        other => panic!("{other:?}"),
    };
    let created = edit(
        20,
        QuestEdit::Status {
            status: "active",
            step: None,
        },
    )
    .unwrap();
    assert_eq!(
        (created.quest, created.status.as_str(), created.step),
        (20, "active", 1)
    );
    let stepped = edit(
        20,
        QuestEdit::Status {
            status: "active",
            step: Some(3),
        },
    )
    .unwrap();
    assert_eq!(stepped.step, 3);
    let kept = edit(
        20,
        QuestEdit::Status {
            status: "done",
            step: None,
        },
    )
    .unwrap();
    assert_eq!((kept.status.as_str(), kept.step), ("done", 3));
    let counted = edit(20, QuestEdit::Counter { index: 2, value: 9 }).unwrap();
    assert_eq!(counted.counters, [0, 0, 9, 0]);
    assert!(
        db.world_request(&WorldRequest::EditQuest(
            id,
            20,
            QuestEdit::Counter { index: 4, value: 1 }
        ))
        .is_err()
    );
    assert!(edit(21, QuestEdit::Counter { index: 0, value: 1 }).is_none());
    edit(
        5,
        QuestEdit::Status {
            status: "active",
            step: Some(2),
        },
    );
    let WorldResponse::Quests(records) = world(&db, WorldRequest::Quests(id)) else {
        panic!("no quests")
    };
    assert_eq!(
        records.iter().map(|record| record.quest).collect::<Vec<_>>(),
        [5, 20]
    );
    let removed = edit(20, QuestEdit::Remove).unwrap();
    assert_eq!(removed.counters, [0, 0, 9, 0]);
    assert!(edit(20, QuestEdit::Remove).is_none());
    let WorldResponse::Quests(records) = world(&db, WorldRequest::Quests(id)) else {
        panic!("no quests")
    };
    assert_eq!(records.len(), 1);
}
