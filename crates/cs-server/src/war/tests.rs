use std::{collections::BTreeMap, sync::Arc};

use cs_formats::table::{KeyRef, Lookup, Table, source};
use cs_formats::zone::{Area, AreaAction, AreaShape};
use cs_proto::WkcCode;
use cs_storage::{CharId, GmLevel, WarInstance, WarPhase};

use crate::zone::areas::ZoneAreas;

use super::{
    Fighter, Settings, Traveller, Wars,
    data::{Action, Data, Definition, Zone},
};

pub(super) fn definition() -> Definition {
    toml::from_str(
        r#"
        id = 7
        name = "war.example"
        kind = "event"
        zones = [2, 3]
        nations = [1, 2]
        min_level = 10
        max_level = 20
        cap = 2
        max_minutes = 3
        hostility = 1
        closing = [{ at = 0, action = "decide" }, { at = 120, action = "end" }]
        clear_on_open = []
        crossings = [{ home = 2, from = [3], opens_on = "victory" }]
        count_interval = 6.0
        show_counts = true
        timer = { kind = 1, slot = 0, zones = [] }
        notices = {}
        joinable = true
        arrival_protect = 5
    "#,
    )
    .unwrap()
}

pub(super) fn instance(phase: WarPhase) -> WarInstance {
    WarInstance {
        war: 7,
        state: phase,
        opened: 100,
        scheduled_end: Some(280),
        closing_started: (phase == WarPhase::Closing).then_some(150),
        next_step: 0,
        winner: None,
        counts: BTreeMap::new(),
        owners: BTreeMap::from([(3, 2)]),
        captures: BTreeMap::new(),
        tallies: BTreeMap::new(),
        progress: Default::default(),
    }
}

fn wars(data: Data) -> Wars {
    Wars::with_worlds(data, Settings::default(), [1])
}

#[test]
fn war_034_war_121_closing_commander_view_stays_set_until_demotion() {
    use cs_script::{Value, View};

    let wars = wars(Data {
        definitions: BTreeMap::from([(7, definition())]),
        ..Data::default()
    });
    let world = &wars.worlds[&1];
    let chief = CharId(12);
    let marked = || {
        wars.entity_view(
            1,
            2,
            View::new([
                ("kind", Value::enum_name("player")),
                ("nation", Value::Int(1)),
                ("character_id", Value::str("12")),
            ]),
        )
        .get("commander")
        .and_then(Value::as_bool)
        .unwrap()
    };
    let mut row = instance(WarPhase::Open);
    row.progress.commanders.insert(
        chief,
        cs_storage::WarCommander {
            clan: 2,
            nation: 1,
            duty: 3,
            previous: 1,
            clan_name: "Test".into(),
            name: "Chief".into(),
            appointed: true,
        },
    );
    world.state().set_instance(row.clone());
    assert!(marked());

    row.state = WarPhase::Closing;
    world.state().set_instance(row.clone());
    assert!(marked(), "WAR-062 may read this view before the demote step");
    assert!(!wars.commander_in(1, chief, |phase| phase == WarPhase::Open));

    row.progress.commanders.clear();
    world.state().set_instance(row);
    assert!(!marked());
}

/// WAR-062, TST-007: under a stepped war clock, the seconds a character spends in the war's
/// zones follow that clock's steps, never the time the process takes between them. A departure
/// and a periodic accrual of a second or more credit them and mark the war for saving.
#[cfg(feature = "test-hooks")]
#[tokio::test(start_paused = true)]
async fn war_062_participation_seconds_follow_the_war_clock() {
    let mut settings = Settings::default();
    let clock = settings.set_clock_for_test(1_000);
    let wars = Wars::with_worlds(
        Data {
            definitions: BTreeMap::from([(7, definition())]),
            ..Data::default()
        },
        settings,
        [1],
    );
    let world = &wars.worlds[&1];
    // A veteran's tally from before (a restart, say) is where its time goes on from.
    let veteran = CharId(7);
    let mut row = instance(WarPhase::Open);
    row.tallies.insert(
        veteran,
        cs_storage::WarTally {
            nation: 1,
            seconds: 10,
            ..Default::default()
        },
    );
    world.state().set_instance(row);
    let (visitor, fighter) = (CharId(5), CharId(6));
    let seconds = |id| {
        world
            .state()
            .instance(7)
            .and_then(|row| row.tallies.get(&id))
            .map(|tally| tally.seconds)
    };

    wars.war_present(1, 2, visitor, 1);
    wars.war_present(1, 3, fighter, 2);
    wars.war_present(1, 3, veteran, 1);
    tokio::time::advance(std::time::Duration::from_secs(30)).await;
    wars.war_departed(1, 2, visitor);
    assert_eq!(seconds(visitor), None, "process time alone is no participation");

    clock.set(1_004);
    tokio::time::advance(std::time::Duration::from_secs(30)).await;
    wars.accrue_time(world, 7, wars.instant(), true);
    assert_eq!(seconds(fighter), Some(4));

    // A departure credits the time since arrival, and a periodic accrual a second or more;
    // each marks the war for saving.
    wars.war_present(1, 2, visitor, 1);
    clock.set(1_006);
    let saved = |credit: &dyn Fn()| {
        world.state().dirty.clear();
        credit();
        world.state().dirty.contains(&7)
    };
    assert!(saved(&|| wars.war_departed(1, 2, visitor)));
    assert_eq!(seconds(visitor), Some(2));
    assert!(saved(&|| wars.accrue_time(world, 7, wars.instant(), false)));
    assert_eq!(seconds(fighter), Some(6));
    wars.war_departed(1, 3, veteran);
    assert_eq!(seconds(veteran), Some(16));
}

/// A world-1 runtime with event war 7 and a stepped war clock at 1,000 s.
#[cfg(feature = "test-hooks")]
fn wars_on_a_war_clock() -> (Wars, Arc<cs_storage::ManualClock>) {
    let mut settings = Settings::default();
    let clock = settings.set_clock_for_test(1_000);
    let wars = Wars::with_worlds(
        Data {
            definitions: BTreeMap::from([(7, definition())]),
            ..Data::default()
        },
        settings,
        [1],
    );
    (wars, clock)
}

/// WAR-012, WAR-013, TST-007: the head count is due at once and then every `count_interval`
/// (6 s) of the war clock; the time the process takes does not bring the next one closer.
#[cfg(feature = "test-hooks")]
#[tokio::test(start_paused = true)]
async fn war_012_head_count_interval_follows_the_war_clock() {
    let (wars, clock) = wars_on_a_war_clock();
    let war = definition();
    let mut counts = super::Clock::default();
    assert!(
        wars.count_due(&mut counts, &war),
        "the first count is due at once"
    );
    assert!(!wars.count_due(&mut counts, &war));
    tokio::time::advance(std::time::Duration::from_secs(60)).await;
    assert!(
        !wars.count_due(&mut counts, &war),
        "process time alone is no interval"
    );
    clock.set(1_005);
    assert!(!wars.count_due(&mut counts, &war));
    clock.set(1_006);
    assert!(wars.count_due(&mut counts, &war));
    assert!(!wars.count_due(&mut counts, &war));
}

/// WAR-081, WAR-013, TST-007: duel deadlines (`duel.answer_time`, `duel.max_seconds`) are on
/// the war clock, so a duel is cancelled or drawn only when that clock is stepped.
#[cfg(feature = "test-hooks")]
#[tokio::test(start_paused = true)]
async fn war_081_duel_deadlines_follow_the_war_clock() {
    let (wars, clock) = wars_on_a_war_clock();
    let answer = wars.duel_deadline(std::time::Duration::from_secs(30));
    let fight = wars.duel_deadline(std::time::Duration::from_secs(300));
    tokio::time::advance(std::time::Duration::from_secs(600)).await;
    assert!(
        !wars.duel_passed(answer),
        "process time alone does not cancel a challenge"
    );
    assert!(!wars.duel_passed(fight), "process time alone does not end a duel");
    clock.set(1_029);
    assert!(!wars.duel_passed(answer));
    clock.set(1_030);
    assert!(wars.duel_passed(answer));
    assert!(!wars.duel_passed(fight));
    clock.set(1_300);
    assert!(wars.duel_passed(fight));
}

/// WAR-041, WAR-013, TST-007: the kill-pair history in the kill rule's context counts the war
/// clock's seconds between kills, not the time the process takes.
#[cfg(feature = "test-hooks")]
#[tokio::test(start_paused = true)]
async fn war_041_kill_pair_history_follows_the_war_clock() {
    use cs_script::Value;

    let (wars, clock) = wars_on_a_war_clock();
    wars.worlds[&1].state().set_instance(instance(WarPhase::Open));
    let (a, b) = (CharId(1), CharId(2));
    let pair = |killer, victim| {
        let Some((7, _, _, _, pair)) = wars.player_death(1, 2, (victim, 2), Some((killer, 1))) else {
            panic!("a kill in war 7's zone")
        };
        (pair.field("killer_to_victim"), pair.field("victim_to_killer"))
    };
    assert_eq!(pair(a, b), (Some(Value::Nil), Some(Value::Nil)));
    tokio::time::advance(std::time::Duration::from_secs(60)).await;
    assert_eq!(
        pair(b, a),
        (Some(Value::Nil), Some(Value::Int(0))),
        "process time alone is no time between kills"
    );
    clock.set(1_007);
    tokio::time::advance(std::time::Duration::from_secs(60)).await;
    assert_eq!(pair(a, b), (Some(Value::Int(7)), Some(Value::Int(7))));
}

#[test]
fn q_977_closed_wars_replay_only_with_a_last_winner() {
    let wars = wars(Data {
        definitions: BTreeMap::from([(7, definition())]),
        ..Data::default()
    });
    let world = &wars.worlds[&1];
    world.state().set_instance(instance(WarPhase::Closed));

    let sent = std::cell::RefCell::new(Vec::new());
    let send = |message| {
        sent.borrow_mut().push(message);
        true
    };
    assert!(wars.on_enter_world(1, send));
    assert!(sent.borrow().is_empty());

    world.state().wars.last_winners.insert(7, Some(2));
    assert!(wars.on_enter_world(1, send));
    assert!(matches!(sent.borrow().as_slice(),
        [cs_proto::ServerMessage::WarState(state)] if state.war == 7
            && state.state == cs_proto::WarPhase::Closed && state.last_winner == Some(2)));
}

#[test]
fn t_war_03_leaving_timer_zones_clears_the_slot() {
    let wars = wars(Data {
        definitions: BTreeMap::from([(7, definition())]),
        ..Data::default()
    });
    wars.worlds[&1].state().set_instance(instance(WarPhase::Open));

    let sent = std::cell::RefCell::new(Vec::new());
    let send = |message| {
        sent.borrow_mut().push(message);
        true
    };
    assert!(wars.on_zone_departure(1, 1, 2, send));
    assert!(wars.on_zone_departure(1, 2, 3, send));
    assert!(sent.borrow().is_empty());
    assert!(wars.on_zone_departure(1, 3, 1, send));
    assert!(matches!(sent.borrow().as_slice(),
        [cs_proto::ServerMessage::Timer(timer)] if timer.slot == 0 && timer.kind == 0));
}

/// WAR-080, WKC-065: a player leaving an event war's zones gets an empty `EventMarks`, which
/// clears its marks (with the timer slot), and one moving between the war's zones keeps them.
#[test]
fn war_080_leaving_the_war_zones_clears_the_event_marks() {
    let wars = wars(Data {
        definitions: BTreeMap::from([(7, definition())]),
        ..Data::default()
    });
    {
        let mut state = wars.worlds[&1].state();
        state.set_instance(instance(WarPhase::Open));
        state.event_marks.insert(
            7,
            cs_proto::EventMarks {
                war: 7,
                npcs: vec![47],
                player: Some(57),
            },
        );
    }
    let sent = std::cell::RefCell::new(Vec::new());
    let send = |message| {
        sent.borrow_mut().push(message);
        true
    };
    assert!(wars.on_zone_departure(1, 2, 3, send));
    assert!(sent.borrow().is_empty());
    assert!(wars.on_zone_departure(1, 3, 1, send));
    assert!(matches!(sent.borrow().as_slice(),
        [cs_proto::ServerMessage::EventMarks(marks), cs_proto::ServerMessage::Timer(timer)]
            if marks.war == 7 && marks.npcs.is_empty() && marks.player.is_none() && timer.kind == 0));
}

/// WAR-011: a war with no end (`war open <war> 0`) never sent its timer, so a player leaving the
/// timer's zones gets no cleared slot.
#[test]
fn war_011_leaving_the_zones_of_a_war_without_an_end_clears_no_timer() {
    let wars = wars(Data {
        definitions: BTreeMap::from([(7, definition())]),
        ..Data::default()
    });
    let mut endless = instance(WarPhase::Open);
    endless.scheduled_end = None;
    wars.worlds[&1].state().set_instance(endless);
    let sent = std::cell::RefCell::new(Vec::new());
    let send = |message| {
        sent.borrow_mut().push(message);
        true
    };
    assert!(wars.on_zone_departure(1, 3, 1, send));
    assert!(sent.borrow().is_empty(), "{:?}", sent.borrow());
}

#[test]
fn t_war_04_entry_refusals_reserve_and_crossings() {
    let wars = wars(Data {
        definitions: BTreeMap::from([(7, definition())]),
        zones: BTreeMap::from([(
            4,
            Zone {
                home: 2,
                ..Zone::default()
            },
        )]),
        homes_closed: true,
        ..Data::default()
    });
    let world = &wars.worlds[&1];
    let a = Traveller {
        clans: None,
        id: CharId(1),
        nation: 1,
        level: 10,
        gm: GmLevel::Player,
        from: 1,
    };
    assert_eq!(wars.check_entry(1, a, 2, &[]).unwrap_err().warp().1, ["not_open"]);
    assert!(wars.releases_to_home(1, a, 2));
    world.state().set_instance(instance(WarPhase::Open));
    assert!(!wars.releases_to_home(1, a, 2));
    assert_eq!(
        wars.check_entry(1, Traveller { nation: 3, ..a }, 2, &[])
            .unwrap_err()
            .warp()
            .1,
        ["not_allowed"]
    );
    for level in [9, 21] {
        assert_eq!(
            wars.check_entry(1, Traveller { level, ..a }, 2, &[])
                .unwrap_err()
                .warp()
                .1,
            ["level"]
        );
    }
    let first = wars.reserve_entry(1, a, 2, &[]).unwrap().unwrap();
    let second = wars
        .reserve_entry(1, Traveller { id: CharId(2), ..a }, 3, &[])
        .unwrap()
        .unwrap();
    let inbound = Traveller { id: CharId(3), ..a };
    assert_eq!(
        wars.check_entry(1, inbound, 2, &[]).unwrap_err().warp().1,
        ["full"]
    );
    assert!(
        wars.reserve_entry(1, Traveller { nation: 2, ..inbound }, 2, &[])
            .is_ok()
    );
    assert!(
        wars.reserve_entry(
            1,
            Traveller {
                id: CharId(2),
                from: 3,
                ..a
            },
            2,
            &[]
        )
        .is_ok()
    );
    drop(second);
    assert!(wars.check_entry(1, inbound, 2, &[]).is_ok());
    drop(first);
    let invader = Traveller { from: 3, ..a };
    assert!(wars.check_entry(1, invader, 4, &[]).is_err());
    let mut row = instance(WarPhase::Closing);
    row.winner = Some(1);
    world.state().set_instance(row);
    assert!(wars.check_entry(1, invader, 4, &[]).is_ok());
    assert!(wars.check_entry(1, a, 4, &[]).is_err());
    assert!(wars.check_entry(1, a, 2, &[]).is_err());
    assert!(
        wars.check_entry(
            1,
            Traveller {
                gm: GmLevel::GameMaster,
                ..a
            },
            2,
            &[]
        )
        .is_ok()
    );
}

fn table(name: &str, contents: &str) -> Arc<Table> {
    let tables = cs_profile::engine::engine_tables().unwrap();
    let schema = tables.get(name).unwrap();
    let file = format!("tables/{name}.toml");
    let compiled = source::compile_with_schema(
        schema,
        &file,
        contents.as_bytes(),
        &|_: &str, _: KeyRef<'_>| Lookup::Found,
        &Default::default(),
    )
    .unwrap();
    Arc::new(Table::from_bytes(&compiled.bytes).unwrap())
}

fn fighter(id: u32, nation: u8) -> Fighter {
    Fighter {
        id,
        nation,
        gm: GmLevel::Player,
        alive: true,
        position: [0.0; 3],
    }
}

#[test]
fn t_war_02_hostile_players_npcs_areas_and_zone_values() {
    let hostility = table(
        "hostility",
        r#"
        [[row]]
        id=1
        players="other_nation"
        npcs="other_nation"
        neutral_nations=[3]
        [[row]]
        id=2
        players="all"
        npcs="all"
        [[row]]
        id=3
        players="not_clan"
        npcs="nation_zero"
        [[row]]
        id=4
        players="not_alliance"
        npcs="not_nation_npc"
        [[row]]
        id=5
        players="not_party"
        npcs="never"
        [[row]]
        id=6
        players="never"
        npcs="never"
    "#,
    );
    let areas = table(
        "hostility_areas",
        r#"
        [[row]]
        code=9
        players="all"
        npcs="all"
        friendly_npc_types=[4]
        outside="never"
        [[row]]
        code=10
        players="never"
        outside="zone"
    "#,
    );
    let data = Data {
        definitions: BTreeMap::from([(7, definition())]),
        zones: (1..=6)
            .map(|id| {
                (
                    id,
                    Zone {
                        hostility: Some(id as u8),
                        trade: id == 2,
                        talk: id == 2,
                        ..Zone::default()
                    },
                )
            })
            .collect(),
        hostility: Some(hostility),
        areas: Some(areas),
        ..Data::default()
    };
    let wars = wars(data);
    let attacker = fighter(1, 1);
    let enemy = fighter(2, 2);
    let same = fighter(2, 1);
    for (zone, other_nation, same_nation, party) in [
        (1, true, false, true),
        (2, true, true, true),
        (3, true, true, true),
        (4, true, true, true),
        (5, true, true, false),
        (6, false, false, false),
    ] {
        assert_eq!(
            wars.hostile_players(
                1,
                zone,
                ZoneAreas::client(&[]),
                attacker,
                enemy,
                (false, crate::clans::api::ClanRelation::None)
            ),
            other_nation
        );
        assert_eq!(
            wars.hostile_players(
                1,
                zone,
                ZoneAreas::client(&[]),
                attacker,
                same,
                (false, crate::clans::api::ClanRelation::None)
            ),
            same_nation
        );
        assert_eq!(
            wars.hostile_players(
                1,
                zone,
                ZoneAreas::client(&[]),
                attacker,
                enemy,
                (true, crate::clans::api::ClanRelation::None)
            ),
            party
        );
    }
    for (zone, wild, other_nation, same_nation) in [
        (1, true, true, false),
        (2, true, true, true),
        (3, true, false, false),
        (4, true, false, false),
        (5, false, false, false),
    ] {
        for (target, expected) in [(fighter(2, 0), wild), (enemy, other_nation), (same, same_nation)] {
            assert_eq!(
                wars.hostile_npc(1, zone, ZoneAreas::client(&[]), attacker, target, true, 0),
                expected
            );
        }
    }
    assert!(!wars.hostile_players(
        1,
        1,
        ZoneAreas::client(&[]),
        attacker,
        fighter(2, 3),
        (false, crate::clans::api::ClanRelation::None)
    ));
    assert!(!wars.hostile_players(
        1,
        2,
        ZoneAreas::client(&[]),
        attacker,
        Fighter {
            gm: GmLevel::GameMaster,
            ..enemy
        },
        (false, crate::clans::api::ClanRelation::None)
    ));
    assert!(!wars.hostile_players(
        1,
        2,
        ZoneAreas::client(&[]),
        attacker,
        Fighter {
            alive: false,
            ..enemy
        },
        (false, crate::clans::api::ClanRelation::None)
    ));
    assert!(!wars.hostile_players(
        1,
        2,
        ZoneAreas::client(&[]),
        attacker,
        attacker,
        (false, crate::clans::api::ClanRelation::None)
    ));
    let area = |code| Area {
        code,
        shape: AreaShape::Circle {
            center: [0.0; 2],
            radius: 1.0,
        },
        action: AreaAction::None,
        colour: 0,
        timing: [0.0; 3],
        keep_effect: false,
        text: String::new(),
    };
    assert!(wars.hostile_players(
        1,
        6,
        ZoneAreas::client(&[area(9), area(10)]),
        attacker,
        same,
        (false, crate::clans::api::ClanRelation::None)
    ));
    assert!(!wars.hostile_players(
        1,
        1,
        ZoneAreas::client(&[area(9)]),
        attacker,
        Fighter {
            position: [2.0; 3],
            ..enemy
        },
        (false, crate::clans::api::ClanRelation::None)
    ));
    assert!(wars.hostile_players(
        1,
        1,
        ZoneAreas::client(&[area(10)]),
        attacker,
        Fighter {
            position: [2.0; 3],
            ..enemy
        },
        (false, crate::clans::api::ClanRelation::None)
    ));
    assert!(!wars.hostile_npc(1, 6, ZoneAreas::client(&[area(9)]), attacker, enemy, true, 4));
    assert!(!wars.hostile_npc(1, 6, ZoneAreas::client(&[area(9)]), attacker, enemy, false, 0));
    let values = |zone| wars.zone_rules(1, zone);
    assert_eq!(values(2).hostility, Some(2));
    wars.worlds[&1].state().set_instance(instance(WarPhase::Open));
    let row = values(2);
    assert_eq!(
        (
            row.hostility,
            row.trade_other_nations,
            row.talk_other_nations,
            row.tax_percent,
            row.flags
        ),
        (Some(1), true, true, 0, 0)
    );
    assert_eq!(wars.arrival_protection(1, 2).as_secs(), 5);
    wars.worlds[&1].state().set_instance(instance(WarPhase::Closing));
    assert_eq!(values(2).hostility, Some(2));
    assert_eq!(wars.arrival_protection(1, 2).as_secs(), 0);
}

#[test]
fn t_war_04_event_join_checks_the_live_instance() {
    let wars = wars(Data {
        definitions: BTreeMap::from([(7, definition())]),
        ..Data::default()
    });
    let join = |player, nation, level, alive, add| wars.join(1, 7, CharId(player), nation, level, alive, add);
    assert_eq!(join(1, 1, 10, true, true), (WkcCode::NotOpen, false));
    assert_eq!(join(1, 1, 10, false, true), (WkcCode::Dead, false));
    wars.worlds[&1].state().set_instance(instance(WarPhase::Open));
    assert_eq!(join(1, 1, 10, false, true), (WkcCode::Dead, false));
    assert_eq!(join(1, 1, 9, true, true), (WkcCode::Level, false));
    assert_eq!(join(1, 9, 10, true, true), (WkcCode::NotAllowed, false));
    for id in 1..=4 {
        assert_eq!(join(id, 1, 10, true, true), (WkcCode::Ok, true));
    }
    assert_eq!(join(1, 1, 10, true, true), (WkcCode::Already, true));
    assert_eq!(join(5, 1, 10, true, true), (WkcCode::Full, false));
    assert_eq!(join(1, 1, 10, false, false), (WkcCode::Ok, false));
    assert_eq!(join(5, 1, 10, true, true), (WkcCode::Ok, true));
}

#[test]
fn t_war_01_profile_defaults_and_invalid_war_data() {
    use cs_profile::{MANIFEST_ID, MemorySource, Profile, engine};
    let schema = engine::profile_schema().unwrap();
    let tables = engine::engine_tables().unwrap();
    let load = |war: &str| {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='war_test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['war']",
            )
            .with("profile/war.toml", war);
        Profile::load(&source, &schema, &tables)
    };
    let prefix = "[[war]]\nid=7\nname='war.example'\n";
    let profile = load(&format!("{prefix}zones=[1]")).unwrap();
    let [row] = profile.list("war.definitions").unwrap() else {
        unreachable!()
    };
    let definition: Definition = super::data::toml_value(row).try_into().unwrap();
    assert_eq!(
        definition.closing.iter().map(|step| step.at).collect::<Vec<_>>(),
        [0, 18, 48, 60, 60, 60, 60, 120]
    );
    assert_eq!(definition.count_interval, 6.0);

    let fully_specified = load(&format!(
        "{prefix}{}",
        r#"
kind = 'event'
zones = [1, 2]
nations = [1, 2]
min_level = 10
max_level = 20
cap = 4
max_minutes = 5
hostility = 3
victory = ['captures', 'score']
captures_needed = 4
hold_points = 2
close_on_victory = false
closing = [{ at = 0, action = 'announce', text = 'war.example' }, { at = 30, action = 'end' }]
clear_on_open = [2]
crossings = [{ home = 1, from = [2], opens_on = 'victory' }]
commanders = 2
commanders_after = 10
count_interval = 2.5
show_counts = true
timer = { kind = 4, slot = 3, zones = [2] }
notices = { opened = 'war.example', won = { text = 'war.example', kind = 'war' } }
joinable = true
reward_min_seconds = 15
reward_online = true
arrival_protect = 6
waves_after = 20
"#
    ))
    .unwrap();
    let [row] = fully_specified.list("war.definitions").unwrap() else {
        unreachable!()
    };
    let definition: Definition = super::data::toml_value(row).try_into().unwrap();
    assert_eq!((definition.hostility, definition.arrival_protect), (Some(3), 6));
    assert_eq!(definition.crossings[0].from, [2]);
    assert_eq!(definition.closing[1].action, Action::End);
    assert_eq!(definition.timer.unwrap().slot, 3);

    for (fragment, key) in [
        ("zones=[1]\nunknown_key=1", "unknown_key"),
        ("zones=[1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17]", "zones"),
    ] {
        let error = load(&format!("{prefix}{fragment}")).unwrap_err().to_string();
        assert!(error.contains("war.toml") && error.contains(key), "{error}");
    }
    for (table, fragment, key) in [
        ("hostility", "[[row]]\nid=1\nplayers='unknown'", "players"),
        (
            "war_objectives",
            "[[row]]\nid=1\nwar=7\nindex=1\nkind='keeper'\nzone=1\n[[row]]\nid=2\nwar=7\nindex=1\nkind='gate'\nzone=1",
            "index",
        ),
    ] {
        let file = format!("tables/{table}.toml");
        let errors = source::compile_with_schema(
            tables.get(table).unwrap(),
            &file,
            fragment.as_bytes(),
            &|_: &str, _: KeyRef<'_>| Lookup::Found,
            &Default::default(),
        )
        .unwrap_err();
        let errors = format!("{errors:?}");
        assert!(errors.contains(&file) && errors.contains(key), "{errors}");
    }
    let error = cs_formats::zone_server::ZoneServer::from_slice(
        b"format=1\nstart={position=[0,0,0],heading=0}\n[[switch]]\nkind='flag'",
    )
    .unwrap_err();
    assert!(error.to_string().contains("object"), "{error}");
}

// T-WAR-08. A tie falls through in profile order and alone produces no winner.
#[test]
fn t_war_08_ordered_victory_kinds_and_ties() {
    use super::data::{Destroy, Objective, ObjectiveKind};
    use super::victory::{Trigger, Victory};
    use cs_storage::WarCount;

    let objective = |id, owner, kind| Objective {
        id: u32::from(id),
        owner,
        kind,
        zone: 2,
        link: u32::from(id),
        destroy: Destroy::Count,
        name: None,
        notice: None,
        points: 3,
    };
    let runtime = wars(Data {
        objectives: BTreeMap::from([(
            7,
            BTreeMap::from([
                (3, objective(3u8, 2, ObjectiveKind::Keeper)),
                (4, objective(4u8, 1, ObjectiveKind::Monument)),
            ]),
        )]),
        ..Default::default()
    });
    let mut war = definition();
    let mut row = instance(WarPhase::Open);
    row.owners = BTreeMap::from([(3, 0), (4, 1)]);
    row.captures.insert(2, 4);
    row.progress.losses.insert(2, 1);
    row.progress.scores.insert(2, 7);
    row.counts = BTreeMap::from([
        (1, WarCount { dead: 2, kills: 4 }),
        (2, WarCount { dead: 2, kills: 1 }),
    ]);
    war.hold_points = 3;
    for (kind, trigger, expected) in [
        (Victory::Keepers, Trigger::Keeper(1), Some(1)),
        (Victory::Captures, Trigger::Capture(2), Some(2)),
        (Victory::Hold, Trigger::Objective, Some(1)),
        (Victory::FewerLost, Trigger::Decide(None), Some(1)),
        (Victory::NotLastWinner, Trigger::Decide(Some(1)), Some(2)),
        (Victory::NotLastWinner, Trigger::Decide(Some(3)), None),
        (Victory::FewerDead, Trigger::Decide(None), None),
        (Victory::MoreKills, Trigger::Decide(None), Some(1)),
        (Victory::Score, Trigger::Decide(None), Some(2)),
    ] {
        war.victory = vec![kind];
        assert_eq!(
            runtime.decide(&war, &row, trigger),
            expected.map(|nation| (nation, kind))
        );
    }
    war.victory = vec![Victory::FewerDead, Victory::MoreKills, Victory::Score];
    assert_eq!(
        runtime.decide(&war, &row, Trigger::Decide(None)),
        Some((1, Victory::MoreKills))
    );
    row.winner = Some(2);
    assert_eq!(runtime.decide(&war, &row, Trigger::Decide(None)), None);
}

// T-WAR-06. Each direction reads the previous kill and histories reset per instance.
#[test]
fn t_war_06_pair_history_tracks_both_directions() {
    use cs_script::Value;
    use std::time::Duration;
    use tokio::time::Instant;

    let mut history = super::points::Pairs::default();
    let start = Instant::now();
    let (a, b) = (CharId(1), CharId(2));
    let first = history.record(a, b, start);
    assert_eq!(first.field("killer_to_victim"), Some(Value::Nil));
    let reverse = history.record(b, a, start + Duration::from_secs(3));
    assert_eq!(reverse.field("killer_to_victim"), Some(Value::Nil));
    assert_eq!(reverse.field("victim_to_killer"), Some(Value::Int(3)));
    let repeated = history.record(a, b, start + Duration::from_secs(8));
    assert_eq!(repeated.field("killer_to_victim"), Some(Value::Int(8)));
    assert_eq!(repeated.field("victim_to_killer"), Some(Value::Int(5)));
}

#[test]
fn war_083_conflicts_follow_the_effective_opponent_flag() {
    use crate::clans::api::ClanRelation;
    let data = Data {
        zones: BTreeMap::from([(
            1,
            Zone {
                hostility: Some(1),
                ..Zone::default()
            },
        )]),
        hostility: Some(table("hostility", "[[row]]\nid=1\nopponent=false")),
        areas: Some(table("hostility_areas", "[[row]]\ncode=7\nopponent=true")),
        ..Data::default()
    };
    let wars = wars(data);
    let area = Area {
        code: 7,
        shape: AreaShape::Circle {
            center: [0.0, 0.0],
            radius: 1.0,
        },
        action: AreaAction::None,
        colour: 0,
        timing: [0.0; 3],
        keep_effect: false,
        text: String::new(),
    };
    for relation in [ClanRelation::War, ClanRelation::Battle] {
        let attacker = fighter(1, 1);
        let defender = fighter(2, 1);
        assert!(!wars.hostile_players(
            1,
            1,
            ZoneAreas::client(&[]),
            attacker,
            defender,
            (false, relation)
        ));
        assert!(wars.hostile_players(
            1,
            1,
            ZoneAreas::client(std::slice::from_ref(&area)),
            attacker,
            defender,
            (false, relation)
        ));
        assert!(wars.hostile_players(
            1,
            2,
            ZoneAreas::client(&[]),
            attacker,
            defender,
            (false, relation)
        ));
    }
}

#[test]
fn war_110_ruler_announcements_use_every_applicable_definition() {
    let mut first = definition();
    first.notices.insert(
        "royal_order".into(),
        super::data::Notice::Text("order.first".into()),
    );
    let mut second = first.clone();
    second.id = 8;
    second.name = "war.second".into();
    second.notices.insert(
        "royal_order".into(),
        super::data::Notice::WithKind {
            text: "order.second".into(),
            kind: "war_chat".into(),
        },
    );
    let mut foreign = second.clone();
    foreign.id = 9;
    foreign.nations = vec![2];
    let wars = wars(Data {
        definitions: BTreeMap::from([(7, first), (8, second), (9, foreign)]),
        notice_kind: "war".into(),
        ..Data::default()
    });
    let text = "é".repeat(100);
    let notices = wars.ruler_notice_messages(
        "royal_order",
        1,
        &[crate::notice_args::string_id_arg("nation.one")],
        Some(&text),
    );
    assert_eq!(notices.len(), 2);
    assert_eq!(notices[0].args, ["@war.example", "@nation.one"]);
    assert_eq!(notices[0].kind, "war");
    assert_eq!(notices[1].args, ["@war.second", "@nation.one"]);
    assert_eq!(notices[1].kind, "war_chat");
    assert!(
        notices
            .iter()
            .all(|notice| notice.literal.as_deref() == Some(text.as_str()))
    );
}

#[test]
fn war_113_typed_schedule_refuses_the_65th_entry_and_invalid_days_and_warnings() {
    let schedule = super::Schedule::new(7, vec![0], "23:59", "00:00", vec![0, 3, 7, 10]).unwrap();
    let mut settings = Settings {
        schedule: vec![schedule.clone(); 64],
        ..Default::default()
    };
    let definitions = BTreeMap::from([(7, definition())]);
    assert!(settings.validate_schedule(&definitions).is_ok());
    assert!(settings.validate_schedule(&BTreeMap::new()).is_err());
    settings.schedule.push(schedule);
    assert!(settings.validate_schedule(&definitions).is_err());

    assert!(super::Schedule::new(7, vec![0], "23:59", "00:00", vec![0; 5]).is_err());
    assert!(super::Schedule::new(7, vec![7], "23:59", "00:00", vec![]).is_err());
    assert!(super::Schedule::new(7, vec![0], "24:00", "00:00", vec![]).is_err());
}

/// CHA-002 (Q-2084): `characters.start_points` defaults to 0; a start above `points.max` (default
/// 2,147,483,647, the `SelfStats` width) is refused at start-up, one at or below it is accepted.
#[test]
fn cha_002_q_2084_start_points_refused_above_points_max() {
    use cs_profile::{MANIFEST_ID, MemorySource, Profile, engine};
    let schema = engine::profile_schema().unwrap();
    let tables = engine::engine_tables().unwrap();
    let load = |characters: &str, war: &str| {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='points_test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['characters', 'war']",
            )
            .with("profile/characters.toml", characters)
            .with("profile/war.toml", war);
        Profile::load(&source, &schema, &tables).unwrap()
    };
    let defaults = load("", "");
    assert_eq!(super::points::start_points(&defaults), 0);
    assert!(super::points::validate_start_points(&defaults).is_ok());
    for (characters, war) in [
        ("start_points = 250", ""),
        ("start_points = 2147483647", ""),
        ("start_points = 65", "[points]\nmax = 65"),
    ] {
        let profile = load(characters, war);
        assert!(
            super::points::validate_start_points(&profile).is_ok(),
            "{characters} {war}"
        );
    }
    assert_eq!(super::points::start_points(&load("start_points = 250", "")), 250);
    for (characters, war) in [
        ("start_points = 2147483648", ""),
        ("start_points = 4294967295", ""),
        ("start_points = 66", "[points]\nmax = 65"),
    ] {
        let error = super::points::validate_start_points(&load(characters, war))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("characters.start_points") && error.contains("points.max"),
            "{error}"
        );
    }
}

/// WAR-005's `invaded_home` source over one fresh world with `rows` as its war instances:
/// nation 1's home is zone 1 (rows at (20, 4) there and at (30, 4) in zone 2), zone 3 has no
/// home nation, and nation 0 has a row in zone 3. Wars: 1 nation `open` crossing into home 1,
/// 2 event war with the same crossing, 3 nation `open` crossing into home 2, 4 nation `victory`
/// crossing into home 1, 5 nation `objective:3` crossing into home 1, 6 nation `open` crossing
/// into home 0. The zone and the x, z drawn.
fn invaded(rows: &[WarInstance], nation: u8, zone: u16) -> Option<(u16, f32, f32)> {
    use super::data::Kind;
    let war = |id: u16, kind: Kind, home: u8, opens_on: &str| {
        let mut war = definition();
        war.id = id;
        war.kind = kind;
        war.crossings = vec![super::data::Crossing {
            home,
            opens_on: opens_on.into(),
            from: Vec::new(),
        }];
        (id, war)
    };
    let home = |zone, x| super::data::Home {
        zone,
        area: [x, 4.0, x, 4.0],
        heading: 0.0,
    };
    let wars = wars(Data {
        definitions: BTreeMap::from([
            war(1, Kind::Nation, 1, "open"),
            war(2, Kind::Event, 1, "open"),
            war(3, Kind::Nation, 2, "open"),
            war(4, Kind::Nation, 1, "victory"),
            war(5, Kind::Nation, 1, "objective:3"),
            war(6, Kind::Nation, 0, "open"),
        ]),
        zones: BTreeMap::from([
            (
                1,
                Zone {
                    home: 1,
                    ..Zone::default()
                },
            ),
            (2, Zone::default()),
            (3, Zone::default()),
        ]),
        homes: BTreeMap::from([(0, vec![home(3, 40.0)]), (1, vec![home(2, 30.0), home(1, 20.0)])]),
        ..Data::default()
    });
    for row in rows {
        wars.worlds[&1].state().set_instance(row.clone());
    }
    // One flat map serves every zone: building it is the slow part.
    static MAPS: std::sync::OnceLock<crate::zone::ZoneMaps> = std::sync::OnceLock::new();
    let maps = MAPS.get_or_init(|| {
        let map = crate::zone::test_flat_map();
        crate::zone::ZoneMaps::from([(1, map.clone()), (2, map.clone()), (3, map)])
    });
    wars.invaded_home(1, nation, zone, maps)
        .map(|placement| (placement.zone, placement.position[0], placement.position[2]))
}

/// A war instance of war `war` in `phase`.
fn row(war: u16, phase: WarPhase) -> WarInstance {
    WarInstance {
        war,
        ..instance(phase)
    }
}

#[test]
fn war_005_invaded_home_needs_an_open_nation_war_crossing_into_the_players_own_home() {
    let open = |war| row(war, WarPhase::Open);
    let at_home = Some((1, 20.0, 4.0));
    // No war, then an open nation war whose `open` crossing names home 1: a home row of the
    // player's nation in this zone, never its row elsewhere.
    assert_eq!(invaded(&[], 1, 1), None);
    assert_eq!(invaded(&[open(1)], 1, 1), at_home);
    // Only in the player's own home zone, and never for nation 0 or a zone without a home.
    assert_eq!(invaded(&[open(1)], 2, 1), None);
    assert_eq!(invaded(&[open(1)], 1, 2), None);
    assert_eq!(invaded(&[open(6)], 0, 3), None);
    // The war must be open (not closing or closed) and of kind `nation`, and its crossing must
    // name this home.
    assert_eq!(invaded(&[row(1, WarPhase::Closing)], 1, 1), None);
    assert_eq!(invaded(&[row(1, WarPhase::Closed)], 1, 1), None);
    assert_eq!(invaded(&[open(2)], 1, 1), None);
    assert_eq!(invaded(&[open(3)], 1, 1), None);
    assert_eq!(invaded(&[row(3, WarPhase::Closed), open(1)], 1, 1), at_home);
    // A `victory` crossing is open once the war has a winner.
    assert_eq!(invaded(&[open(4)], 1, 1), None);
    let won = WarInstance {
        winner: Some(2),
        ..open(4)
    };
    assert_eq!(invaded(&[won], 1, 1), at_home);
    // An `objective:<index>` crossing is open once that objective's crossing is taken.
    assert_eq!(invaded(&[open(5)], 1, 1), None);
    let mut other = open(5);
    other.progress.crossings.insert(4, 2);
    assert_eq!(invaded(&[other], 1, 1), None);
    let mut taken = open(5);
    taken.progress.crossings.insert(3, 2);
    assert_eq!(invaded(&[taken], 1, 1), at_home);
}

/// WAR-020: the level range is inclusive: `min_level` and `max_level` themselves enter, one
/// level outside does not; `max_level` 0 sets no upper bound.
#[test]
fn war_020_entry_admits_the_level_bounds_themselves() {
    let war = definition();
    assert_eq!(war.eligibility(1, 10), Ok(()));
    assert_eq!(war.eligibility(1, 20), Ok(()));
    assert_eq!(war.eligibility(1, 9), Err(WkcCode::Level));
    assert_eq!(war.eligibility(1, 21), Err(WkcCode::Level));
    let open = Definition { max_level: 0, ..war };
    assert_eq!(open.eligibility(1, u16::MAX), Ok(()));
}

/// WAR-087: a detention holds until its release. A detained character's zone change into
/// any zone but the detention's is refused (`not_allowed`), even with no war, and one into the
/// detention's own zone is not refused by it.
#[test]
fn war_087_a_detained_character_enters_only_its_detention_zone() {
    let wars = wars(Data::default());
    let jailed = Traveller {
        clans: None,
        id: CharId(5),
        nation: 1,
        level: 10,
        gm: GmLevel::Player,
        from: 1,
    };
    assert!(wars.check_entry(1, jailed, 4, &[]).is_ok());
    wars.worlds[&1].state().detentions.insert(
        jailed.id,
        cs_storage::moderation::Detention {
            character: jailed.id,
            zone: 3,
            position: [8.0, 0.0, 4.0],
            heading: 0.0,
        },
    );
    assert_eq!(
        wars.check_entry(1, jailed, 4, &[]).unwrap_err().warp().1,
        ["not_allowed"]
    );
    assert!(wars.check_entry(1, jailed, 3, &[]).is_ok());
    // Another character is not held by it.
    assert!(
        wars.check_entry(
            1,
            Traveller {
                id: CharId(6),
                ..jailed
            },
            4,
            &[]
        )
        .is_ok()
    );
}

/// WAR-021: an `open` crossing lets the named home be entered while its war is open and closes
/// when the war starts closing. An `objective:<index>` crossing opens only while the war is open
/// and that objective is taken by the entering player's nation, not by another nation.
#[test]
fn war_021_open_and_objective_crossings_admit_only_while_the_war_is_open() {
    let enters = |opens_on: &str, row: WarInstance| {
        let mut war = definition();
        war.crossings[0].opens_on = opens_on.to_owned();
        let wars = wars(Data {
            definitions: BTreeMap::from([(7, war)]),
            zones: BTreeMap::from([(
                4,
                Zone {
                    home: 2,
                    ..Zone::default()
                },
            )]),
            homes_closed: true,
            ..Data::default()
        });
        wars.worlds[&1].state().set_instance(row);
        let invader = Traveller {
            clans: None,
            id: CharId(1),
            nation: 1,
            level: 10,
            gm: GmLevel::Player,
            from: 3,
        };
        wars.check_entry(1, invader, 4, &[]).is_ok()
    };
    let taken = |phase, nation| {
        let mut row = instance(phase);
        row.progress.crossings.insert(1, nation);
        row
    };
    assert!(enters("open", instance(WarPhase::Open)));
    assert!(!enters("open", instance(WarPhase::Closing)));
    assert!(!enters("objective:1", instance(WarPhase::Open)));
    assert!(!enters("objective:1", taken(WarPhase::Open, 2)));
    assert!(enters("objective:1", taken(WarPhase::Open, 1)));
    assert!(!enters("objective:1", taken(WarPhase::Closing, 1)));
}

/// WAR-020, WAR-022, WAR-102: an open siege's zones admit only the castle's defenders and
/// challengers, so a clanless player below GM level 2 placed in one is sent home; a GM of
/// level 2 or above is not.
#[test]
fn war_022_102_an_open_siege_zone_sends_home_players_below_gm_level_2() {
    let castle: super::castles::Definition = toml::from_str(
        r#"
        id = 1
        name = "castle.example"
        war = 7
        challengers = 1
        rate_max = 10
        tax_max = 100
        fee_step = 1
        rate_default = 1
        fee_zones = []
    "#,
    )
    .unwrap();
    let mut data = Data {
        definitions: BTreeMap::from([(7, definition())]),
        ..Data::default()
    };
    data.castles.definitions.insert(1, castle);
    data.castles.war_castles.insert(7, 1);
    let wars = wars(data);
    wars.worlds[&1].state().set_instance(instance(WarPhase::Open));
    let sent_home = |gm| {
        let player = Traveller {
            clans: None,
            id: CharId(1),
            nation: 1,
            level: 10,
            gm,
            from: 1,
        };
        wars.releases_to_home(1, player, 2)
    };
    assert!(sent_home(GmLevel::Player));
    assert!(sent_home(GmLevel::Helper));
    assert!(!sent_home(GmLevel::GameMaster));
    assert!(!sent_home(GmLevel::Administrator));
}

/// WAR-005: a nation without a `nation_homes` row is sent to the start of the first zone whose
/// home nation it is (a zone without a map is passed over), else to its current zone's start.
#[test]
fn war_005_a_nation_without_home_rows_starts_in_its_home_zone() {
    let zone = |home| Zone {
        home,
        ..Zone::default()
    };
    let wars = wars(Data {
        zones: BTreeMap::from([(1, zone(2)), (3, zone(1)), (5, zone(1))]),
        ..Data::default()
    });
    let map = crate::zone::test_flat_map();
    let maps = crate::zone::ZoneMaps::from([(1, map.clone()), (5, map)]);
    let home_zone = |nation, from| wars.home(1, nation, from, &maps).map(|placement| placement.zone);
    assert_eq!(home_zone(1, 1), Some(5));
    assert_eq!(home_zone(2, 5), Some(1));
    assert_eq!(home_zone(3, 5), Some(5));
}

/// WAR-014: banish takes the players in the war's zones and in an enemy home without an open
/// crossing of another running war (the banishing war's own crossing does not keep them).
/// Players elsewhere, and in their own home, stay.
#[test]
fn war_014_banish_takes_the_war_zones_and_enemy_homes_without_another_crossing() {
    let mut own = definition();
    own.crossings[0].opens_on = "open".into();
    let other = Definition {
        id: 8,
        zones: vec![6],
        ..own.clone()
    };
    let wars = wars(Data {
        definitions: BTreeMap::from([(7, own), (8, other)]),
        zones: BTreeMap::from([
            (
                4,
                Zone {
                    home: 2,
                    ..Zone::default()
                },
            ),
            (5, Zone::default()),
        ]),
        ..Data::default()
    });
    let war = &wars.data.definitions[&7];
    wars.worlds[&1].state().set_instance(instance(WarPhase::Open));
    assert!(wars.banish_from(1, war, 1, 2));
    assert!(wars.banish_from(1, war, 1, 4));
    assert!(!wars.banish_from(1, war, 2, 4));
    assert!(!wars.banish_from(1, war, 1, 5));
    assert!(!wars.banish_from(1, war, 1, 9));
    wars.worlds[&1].state().set_instance(row(8, WarPhase::Open));
    assert!(!wars.banish_from(1, war, 1, 4));
}

/// WAR-081, WAR-082 (Q-2490, Q-2508): `duel.mode` and `clan_battle.mode` default to `fight`, as before. A
/// duel that only moves needs no shared hostility row, and `duel.max_seconds` or `duel.hostility` set
/// beside `move` is refused at start, even at its default value. A clan battle that only moves takes two
/// ordered `clan_battle.places` rectangles in metres or none and one `clan_battle.members_place` or none
/// (a point being a rectangle of size 0), ignores the stands and refuses `clan_battle.areas` whatever its
/// value; `fight` refuses `places` and `members_place` whatever their value and keeps its area codes.
#[test]
fn war_081_082_q_2490_modes_that_only_move_and_their_startup_refusals() {
    use cs_profile::{MANIFEST_ID, MemorySource, Profile, engine};
    let schema = engine::profile_schema().unwrap();
    let tables = engine::engine_tables().unwrap();
    let load = |war: &str| {
        let source = MemorySource::new()
            .with(
                MANIFEST_ID,
                "name='move_test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['war']",
            )
            .with("profile/war.toml", war);
        Profile::load(&source, &schema, &tables).unwrap()
    };
    let defaults = load("");
    assert_eq!(defaults.str("duel.mode"), Some("fight"));
    assert_eq!(defaults.str("clan_battle.mode"), Some("fight"));
    assert_eq!(
        defaults.get("clan_battle.places"),
        Some(&cs_profile::ProfileValue::List(Vec::new()))
    );
    assert_eq!(
        defaults.get("clan_battle.members_place"),
        Some(&cs_profile::ProfileValue::Unset)
    );
    let duels = |text: &str| super::duels::Settings::load(&load(text), None).map(|_| ());
    let arena = "[duel]\narenas = [2]\nareas = [[4,4,5,5],[6,4,7,5]]\n";
    // `fight` still needs a shared row with players = all (none in this profile) or `duel.hostility`.
    assert!(duels(arena).is_err());
    assert!(duels(&format!("{arena}mode = 'fight'\n")).is_err());
    assert!(duels(&format!("{arena}mode = 'move'\n")).is_ok());
    for (key, value) in [("max_seconds", "300"), ("max_seconds", "60"), ("hostility", "4")] {
        let error = duels(&format!("{arena}mode = 'move'\n{key} = {value}\n"))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&format!("duel.{key}")) && error.contains("duel.mode = move"),
            "{error}"
        );
    }
    let battles = |text: &str| {
        super::battles::Settings::load(&load(&format!("[clan_battle]\nzones = [2]\n{text}"))).map(|_| ())
    };
    let refusal = |text: &str| battles(text).unwrap_err().to_string();
    // `move`: the area codes of `fight` are refused whatever their value, an empty list included.
    for areas in ["[7, 8]", "[7]", "[]"] {
        let error = refusal(&format!("mode = 'move'\nareas = {areas}\n"));
        assert!(
            error.contains("clan_battle.areas") && error.contains("clan_battle.mode = move"),
            "{error}"
        );
    }
    // `fight`: areas and stands as a pair, as before.
    assert!(battles("areas = [7, 8]\n").is_err());
    assert!(battles("areas = [7, 8]\nstands = 9\n").is_ok());
    assert!(battles("").is_ok());
    // `fight`, by default or named: the places in metres are refused whatever their value.
    for mode in ["", "mode = 'fight'\n"] {
        for (key, value) in [
            ("places", "[[6, 4, 6, 4], [8, 4, 8, 4]]"),
            ("places", "[]"),
            ("members_place", "[10, 4, 10, 4]"),
        ] {
            for areas in ["", "areas = [7, 8]\nstands = 9\n"] {
                let error = refusal(&format!("{mode}{areas}{key} = {value}\n"));
                assert!(
                    error.contains(&format!("clan_battle.{key}"))
                        && error.contains("clan_battle.mode = fight"),
                    "{error}"
                );
            }
        }
    }
    for text in [
        "",
        "places = []\n",
        "places = [[6, 4, 6, 4], [8.5, 4, 9, 4.5]]\n",
        "places = [[6, 4, 6, 4], [8, 4, 8, 4]]\nmembers_place = [10, 4, 10, 4]\n",
        "members_place = [10.0, 4.0, 11.5, 5.0]\n",
        "stands = 9\n",
    ] {
        assert!(battles(&format!("mode = 'move'\n{text}")).is_ok(), "{text}");
    }
    for (text, key) in [
        ("places = [[6, 4, 6, 4]]\n", "clan_battle.places"),
        ("places = [[6, 4, 5, 4], [8, 4, 8, 4]]\n", "clan_battle.places"),
        ("members_place = [10, 4, 9, 4]\n", "clan_battle.members_place"),
    ] {
        let error = refusal(&format!("mode = 'move'\n{text}"));
        assert!(error.contains(key), "{text}: {error}");
    }
}

/// A profile of the `war` part `war` over the engine schema (no other part).
fn war_profile(war: &str) -> cs_profile::Profile {
    use cs_profile::{MANIFEST_ID, MemorySource, Profile, engine};
    let source = MemorySource::new()
        .with(
            MANIFEST_ID,
            "name='war_test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['war']",
        )
        .with("profile/war.toml", war);
    Profile::load(
        &source,
        &engine::profile_schema().unwrap(),
        &engine::engine_tables().unwrap(),
    )
    .unwrap()
}

/// WAR-082: a `fight` battle's `clan_battle.areas` and `clan_battle.stands` are optional as a pair of
/// two distinct areas and the stands; equal areas, or the stands without the areas, are refused at start.
#[test]
fn war_082_fight_refuses_equal_areas_and_stands_without_areas() {
    let battles = |text: &str| {
        super::battles::Settings::load(&war_profile(&format!("[clan_battle]\nzones = [2]\n{text}")))
    };
    assert!(battles("areas = [7, 8]\nstands = 9\n").is_ok());
    assert!(battles("areas = [8, 7]\nstands = 9\n").is_ok());
    for text in [
        "areas = [7, 7]\nstands = 9\n",
        "stands = 9\n",
        "areas = [7]\nstands = 9\n",
    ] {
        let error = battles(text).map(|_| ()).unwrap_err().to_string();
        assert!(error.contains("two distinct areas"), "{text}: {error}");
    }
}
