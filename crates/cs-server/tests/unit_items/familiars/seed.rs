//! REF-020A's familiar (Q-1735): a setup creates a record for each familiar item it wears, with
//! `ContentBundle::familiar_record` (the record hatching and `familiarmake` create, at a level) and
//! the storage's own writers, before the server loads.

use std::sync::{Arc, Mutex};

use cs_bot::proto::*;
use cs_storage::{CharId, CharacterState, GmLevel, NewCharacter, Storage};

use super::super::{PASSWORD, Timed, WORLD};
use super::kit::*;

/// A scripted `companion_stats` (FMS-140) whose maxima follow the level, so the seeded hp and mp
/// show the rule's path, not the kind's row (100 hp and 20 mp, plus 0.7 hp a level).
const STATS: &str = "return { companion_stats = function(kind, level, places) return { \
                     hp_max = 400 + 25 * level, mp_max = 30 + 5 * level, attack = 10, defence = 5, \
                     resists = {}, attack_range = 2, attack_interval = 2, search_range = 10, speed = 5 } end }";

fn rules() -> [(&'static str, &'static str); 1] {
    [("profile/rules/companion_stats.luau", STATS)]
}

/// Q-1735: a setup's character wears a hare item (kind 1) with `familiar = { name, level = 3,
/// satiety = 4,200 }`. The replay's sequence, through `Storage` only: reserve a serial, create the
/// character wearing the item at `familiars.slot` of the worn area, take
/// `ContentBundle::familiar_record` at level 3, override its satiety, set its serial to the item's
/// and write it. The player enters with the record in FMS-012's full list (name, level, satiety)
/// and summons the familiar with the record's hp and mp, the rule's maxima at level 3. Unknown and
/// guard kinds, level 0 and a level past `level_max` (40) give no record.
#[tokio::test]
async fn q1735_a_seeded_familiar_record_reaches_the_player_at_entry() {
    let _timed = Timed::start("q1735_seeded_familiar");
    let seeded = Arc::new(Mutex::new(None));
    let written = seeded.clone();
    let world = start_seeded(&rules(), move |db, content| {
        assert!(content.familiar_record(CharId(1), 9, "Nobody", 1).is_none());
        assert!(content.familiar_record(CharId(1), 3, "Sentry", 1).is_none());
        assert!(content.familiar_record(CharId(1), 1, "Hop", 0).is_none());
        assert!(content.familiar_record(CharId(1), 1, "Hop", 41).is_none());
        assert!(content.familiar_record(CharId(1), 1, "Hop", 40).is_some());

        let hash = cs_storage::password::hash(PASSWORD, &cheap_hash()).unwrap();
        let account = db.create_account("Seeder", &hash)?;
        let serial = (u64::from(WORLD) << 48) | db.reserve_item_serials(WORLD)?.start;
        let slot = content.profile.int("familiars.slot").unwrap();
        assert_eq!(slot, 1, "the kit wears familiars at place 1 of the worn area 0");
        let character = db.create_character(&NewCharacter {
            account_id: account.id,
            world: WORLD,
            slot: 0,
            name: "Seeder".to_owned(),
            nation: 1,
            race: 1,
            class: 1,
            appearance: Vec::new(),
            state: CharacterState {
                zone: 1,
                position: [4.0, 0.0, 4.0],
                hp: 100,
                level: 3,
                ..holding(vec![worn(serial, 600)])
            },
        })?;
        let mut write = content.familiar_record(character.id, 1, "Clover", 3).unwrap();
        assert_eq!(
            (
                write.record.serial,
                write.record.level,
                write.record.hp,
                write.record.mp,
                write.record.holder
            ),
            (0, 3, 475, 45, Some(character.id))
        );
        write.record.satiety = 4_200;
        write.record.serial = serial;
        db.write_familiar(&write)?;
        *written.lock().unwrap() = Some((character.id, serial));
        Ok(())
    })
    .await;
    let (character, serial) = seeded.lock().unwrap().unwrap();
    let records = stored(&world, character).await;
    assert_eq!(
        records
            .iter()
            .map(|r| (r.serial, r.level, r.satiety))
            .collect::<Vec<_>>(),
        [(serial, 3, 4_200)]
    );

    let (mut bot, _, entry) = join_entered(&world, "Seeder", character).await;
    let listed = entry
        .companion_state
        .iter()
        .find_map(|message| match message {
            ServerMessage::FamiliarRecords(list) if list.full => Some(list.records.clone()),
            _ => None,
        })
        .expect("FMS-012's full record list at entry");
    let [shown] = listed.as_slice() else {
        panic!("the seeded record alone: {listed:?}")
    };
    assert_eq!(
        (
            shown.serial,
            shown.kind,
            shown.name.as_str(),
            shown.level,
            shown.satiety
        ),
        (serial, 1, "Clover", 3, 4_200)
    );
    let worn_item = entry
        .inventory
        .as_ref()
        .unwrap()
        .slots
        .iter()
        .find(|slot| slot.inst.serial == serial)
        .map(|slot| (slot.pos.area, slot.pos.index, slot.inst.item));
    assert_eq!(worn_item, Some((0, 1, 600)));

    let info = summon(&mut bot, 1, 1).await;
    assert_eq!(
        (info.serial, info.hp, info.hp_max, info.mp, info.mp_max),
        (Some(serial), 475, 475, 45, 45)
    );
    world.end().await;
}

/// Q-1735: at level 1, `ContentBundle::familiar_record` is the record the zone's
/// `make_familiar_record` writes for `familiarmake` (FMS-130): every field but `created_at` (and the
/// serial, the item's, which the caller sets), with `unique_name` from `familiars.unique_names`
/// and no places.
#[tokio::test]
async fn q1735_level_one_seed_record_is_the_record_familiarmake_creates() {
    let _timed = Timed::start("q1735_level_one");
    let world = start(&rules()).await;
    let maker = owner(&world, "Maker", GmLevel::Administrator, CharacterState::default()).await;
    let (mut bot, _, _) = world.join("Maker", maker).await;
    gm_as(&mut bot, "familiarmake hare Juniper", true).await;
    let records = stored(&world, maker).await;
    let [made] = records.as_slice() else {
        panic!("one made record: {records:?}")
    };

    let write = world
        .server()
        .content()
        .familiar_record(maker, 1, "Juniper", 1)
        .unwrap();
    assert_eq!((write.unique_name, write.places), (true, None));
    let mut seeded = write.record;
    assert_eq!((seeded.serial, seeded.hp, seeded.mp), (0, 425, 35));
    seeded.serial = made.serial;
    seeded.created_at = made.created_at;
    assert_eq!(&seeded, made);
    world.end().await;
}

fn cheap_hash() -> cs_storage::password::PasswordHashConfig {
    cs_storage::password::PasswordHashConfig {
        memory_kib: 64,
        iterations: 1,
        parallelism: 1,
        ..Default::default()
    }
}
