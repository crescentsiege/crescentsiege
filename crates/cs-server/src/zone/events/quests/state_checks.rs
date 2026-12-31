//! In-process checks of the quest record rules in `state.rs`: repeat resets (NQS-049), kill credit
//! (NQS-045) and the inventory readiness pass (NQS-046).

use std::collections::BTreeMap;

use cs_proto::{QuestCode, QuestUpdateReason, ServerMessage};
use cs_storage::{CharId, Character, CharacterState, ItemInstance, ItemPlace, QuestRecord, QuestStatus};

use super::{
    Misses, Shown, can_repeat, character_giver, giver_list_text, inventory_readiness, kill_progress, misses,
    shown, start_variant, terminal_step,
};
use crate::data::ServerData;
use crate::data::quests::{Auto, Config, Filters, Giver, Kill, Need, Offer, Quest, Repeat, Scripts, Step};
use crate::inventory::{InventoryProfile, Places};

/// 2026-12-23 12:00:00 UTC, a Wednesday.
const WEDNESDAY_NOON: u64 = 1_798_027_200;
/// 2026-12-24 05:00:00 UTC, the Thursday after.
const THURSDAY_0500: u64 = 1_798_088_400;
/// 2026-12-26 05:00:00 UTC, the Saturday after.
const SATURDAY_0500: u64 = 1_798_261_200;
/// 2026-12-28 05:00:00 UTC, the Monday after.
const MONDAY_0500: u64 = 1_798_434_000;

/// The synthetic inventory profile: item 501 stacks to 10; area 1 is an 8-place bag.
fn inventory_rules() -> InventoryProfile {
    use std::sync::Arc;

    use cs_formats::table::{NoResolver, SourceFormat, source};
    use cs_profile::{
        MemorySource,
        engine::{engine_tables, profile_schema},
    };
    use cs_world::items::{ItemAudience, ItemCatalog, ItemProfile};

    let mut assets = MemorySource::new().with(
        cs_profile::MANIFEST_ID,
        "name = 'quest-state-test'\nversion = '1.0.0'\nprofile_api = '3.0'\n",
    );
    let profile = ItemProfile::load(&assets, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap();
    for (name, text) in [
        (
            "items",
            "[[row]]\nid = 501\nname = 'item.token'\nstack_max = 10\n",
        ),
        (
            "inventory_areas",
            "[[row]]\nid = 0\nkey = 'worn'\nkind = 'worn'\n\
             [[row]]\nid = 1\nkey = 'bag'\nkind = 'bag'\nsize = 8\n",
        ),
    ] {
        let schema = profile.profile().tables().schema(name).unwrap();
        let compiled = source::compile_format(
            schema,
            name,
            text.as_bytes(),
            SourceFormat::Toml,
            &NoResolver,
            &source::SourceOptions {
                table_name: Some(name.to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
        assets.insert(cs_profile::compiled_table_id(name), compiled.bytes);
    }
    let areas = profile
        .profile()
        .tables()
        .open_from(&assets, "inventory_areas")
        .unwrap();
    let catalog = ItemCatalog::open(profile, &assets, ItemAudience::Server).unwrap();
    InventoryProfile::load(
        catalog,
        &BTreeMap::from([("inventory_areas".into(), Arc::new(areas))]),
    )
    .unwrap()
}

/// A one-step quest with `repeat`, whose step needs `items` of item 501 (none when 0) and counts
/// `kills` kills of template 9001 (none when 0).
fn quest(repeat: Repeat, auto_ready: bool, items: u64, kills: u32) -> Quest {
    let step = Step {
        filters: Filters::default(),
        npc: None,
        offer: None,
        active: None,
        ready: None,
        done: None,
        portrait: 0,
        auto_ready,
        needs: (items > 0)
            .then_some(Need {
                item: Some(501),
                count: items,
                consume: true,
            })
            .into_iter()
            .collect(),
        kills: (kills > 0)
            .then(|| Kill {
                templates: vec![9001],
                count: kills,
            })
            .into_iter()
            .collect(),
        rewards: Vec::new(),
    };
    Quest {
        filters: Filters::default(),
        givers: Vec::new(),
        list_order: 0,
        requires: Vec::new(),
        start_anywhere: false,
        hidden: false,
        level_min: 1,
        level_max: 0,
        experience_min: 0,
        abandon: true,
        repeat,
        max_completions: 0,
        offer: Offer {
            mode: Auto::None,
            priority: 0,
            order: 0,
            text: None,
            close: None,
            sound: 0,
        },
        portrait: 0,
        title: "test.quest".into(),
        summary: None,
        scripts: Scripts::default(),
        steps: BTreeMap::from([(1, BTreeMap::from([(0, step)]))]),
    }
}

fn record(status: QuestStatus, counters: [u32; 4], completed_at: Option<u64>) -> QuestRecord {
    QuestRecord {
        status,
        step: 1,
        variant: 0,
        counters,
        completions: u32::from(completed_at.is_some()),
        started_at: None,
        completed_at,
    }
}

fn done_at(completed: u64) -> QuestRecord {
    record(QuestStatus::Done, [0; 4], Some(completed))
}

/// NQS-049: a `daily` quest done on Wednesday at noon may start again from the next
/// `quests.reset_hour` (05:00 UTC) on Thursday, and not a second before.
#[test]
fn nqs_049_a_daily_quest_repeats_from_the_next_reset_hour() {
    let config = Config {
        reset_hour: 5,
        ..Config::default()
    };
    let daily = quest(Repeat::Daily, true, 1, 0);
    let record = done_at(WEDNESDAY_NOON);
    assert_eq!(
        can_repeat(&config, &daily, &record, THURSDAY_0500 - 1),
        Err(QuestCode::Cooldown)
    );
    assert_eq!(can_repeat(&config, &daily, &record, THURSDAY_0500), Ok(()));
}

/// NQS-049: a `weekly` quest repeats from the next `quests.reset_weekday` (0 Sunday – 6) at
/// `quests.reset_hour` UTC after `completed_at`: done on Wednesday, Monday 05:00 for weekday 1,
/// Saturday 05:00 for weekday 6, and Thursday 05:00 for weekday 4.
#[test]
fn nqs_049_a_weekly_quest_repeats_from_the_next_reset_weekday_and_hour() {
    let weekly = quest(Repeat::Weekly, true, 1, 0);
    let record = done_at(WEDNESDAY_NOON);
    for (weekday, reset) in [(1, MONDAY_0500), (6, SATURDAY_0500), (4, THURSDAY_0500)] {
        let config = Config {
            reset_hour: 5,
            reset_weekday: weekday,
            ..Config::default()
        };
        assert_eq!(
            can_repeat(&config, &weekly, &record, reset - 1),
            Err(QuestCode::Cooldown),
            "weekday {weekday}"
        );
        assert_eq!(
            can_repeat(&config, &weekly, &record, reset),
            Ok(()),
            "weekday {weekday}"
        );
    }
}

/// NQS-045: a kill counts only for a kill entry that names the killed template, and a counter
/// stops at its count: no counter message once it is reached.
#[test]
fn nqs_045_a_kill_counts_only_its_own_template_and_only_up_to_the_count() {
    let mut data = ServerData::default();
    // Not `auto_ready`, so the record stays `active` and keeps receiving kills.
    data.quests.entries.insert(31, quest(Repeat::Once, false, 0, 2));
    let profile = inventory_rules();
    let places = Places::new();
    let mut records = BTreeMap::from([(31, record(QuestStatus::Active, [0; 4], None))]);
    let mut sent = Vec::new();

    assert!(!kill_progress(
        &data,
        &profile,
        &places,
        0,
        &mut records,
        9002,
        |msg| sent.push(msg)
    ));
    assert_eq!(records[&31].counters, [0; 4]);
    assert!(sent.is_empty(), "{sent:?}");

    for expected in [1, 2] {
        assert!(kill_progress(
            &data,
            &profile,
            &places,
            0,
            &mut records,
            9001,
            |msg| sent.push(msg)
        ));
        assert_eq!(records[&31].counters[0], expected);
    }
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(
        matches!(&sent[1], ServerMessage::QuestCounter(counter) if counter.quest == 31 && counter.value == 2),
        "{sent:?}"
    );

    sent.clear();
    assert!(!kill_progress(
        &data,
        &profile,
        &places,
        0,
        &mut records,
        9001,
        |msg| sent.push(msg)
    ));
    assert_eq!(records[&31].counters[0], 2);
    assert!(sent.is_empty(), "{sent:?}");
    assert_eq!(records[&31].status, QuestStatus::Active);
}

/// NQS-046: an inventory change re-evaluates only the quests whose step names the changed item:
/// a token arriving readies the step that needs it, and leaves alone an `auto_ready` kill step
/// whose counter is met but which names no item (its readiness comes with the next counter
/// change).
#[test]
fn nqs_046_an_inventory_change_reevaluates_only_the_quests_naming_the_item() {
    let mut data = ServerData::default();
    data.quests.entries.insert(41, quest(Repeat::Once, true, 1, 0));
    data.quests.entries.insert(42, quest(Repeat::Once, true, 0, 1));
    let profile = inventory_rules();
    let current = Places::from([(
        ItemPlace { area: 1, index: 0 },
        ItemInstance {
            serial: 1,
            item: 501,
            count: 1,
            durability: 0,
            state: 0,
            expires: None,
            props: Vec::new(),
        },
    )]);
    let mut records = BTreeMap::from([
        (41, record(QuestStatus::Active, [0; 4], None)),
        (42, record(QuestStatus::Active, [1, 0, 0, 0], None)),
    ]);
    let updates = inventory_readiness(&data, &profile, &[], 0, &current, 0, &mut records);
    let changed: Vec<_> = updates
        .iter()
        .map(|update| (update.record.quest, update.reason))
        .collect();
    assert_eq!(changed, [(41, QuestUpdateReason::Ready)]);
    assert_eq!(records[&41].status, QuestStatus::Ready);
    assert_eq!(records[&42].status, QuestStatus::Active);
}

fn character(level: u16, experience: u64) -> Character {
    Character {
        id: CharId(7),
        account_id: None,
        world: 1,
        slot: Some(0),
        name: "Tester".into(),
        nation: 1,
        race: 1,
        class: 1,
        appearance: Vec::new(),
        state: CharacterState {
            level,
            experience,
            ..CharacterState::default()
        },
        deleted_at: None,
        created_at: 0,
        last_saved_at: 0,
        storage_serial_conflicts: Vec::new(),
        blocked_characters: Vec::new(),
    }
}

/// NQS-043 (specs/48 `experience_min`, `level_max`): `experience_min` counts only at `level_min`
/// exactly; a character above `level_min` starts whatever its experience, one at `level_min`
/// needs the experience, one below `level_min` or above `level_max` is refused `level`, and one at
/// `level_max` starts.
#[test]
fn nqs_043_experience_min_counts_only_at_level_min() {
    let mut data = ServerData::default();
    let mut quest = quest(Repeat::Once, true, 1, 0);
    quest.level_min = 10;
    quest.experience_min = 500;
    quest.level_max = 20;
    data.quests.entries.insert(51, quest);
    let quest = &data.quests.entries[&51];
    for (level, experience, expected) in [
        (11, 0, Ok(0)),
        (10, 500, Ok(0)),
        (10, 499, Err(QuestCode::Level)),
        (9, 900, Err(QuestCode::Level)),
        (20, 0, Ok(0)),
        (21, 0, Err(QuestCode::Level)),
    ] {
        let character = character(level, experience);
        assert_eq!(
            start_variant(&data, &character, quest, 51, false, WEDNESDAY_NOON),
            expected,
            "level {level} experience {experience}"
        );
    }
}

/// NQS-005 (`quests.npc_list_done`) and NQS-048: only a `done` quest that cannot start again has a
/// terminal step (its last step, for the done text); a `done` quest that may repeat has none (it
/// is offered again), nor has a `once` quest that is still `active`.
#[test]
fn nqs_005_only_a_done_quest_that_cannot_repeat_has_a_terminal_step() {
    let data = ServerData::default();
    let character = character(10, 0);
    let done = done_at(WEDNESDAY_NOON);
    let once = quest(Repeat::Once, true, 1, 0);
    assert_eq!(terminal_step(&data, &character, &once, &done), Some((1, 0)));
    let unlimited = quest(Repeat::Unlimited, true, 1, 0);
    assert_eq!(terminal_step(&data, &character, &unlimited, &done), None);
    let mut capped = quest(Repeat::Unlimited, true, 1, 0);
    capped.max_completions = 1;
    assert_eq!(terminal_step(&data, &character, &capped, &done), Some((1, 0)));
    let active = record(QuestStatus::Active, [0; 4], None);
    assert_eq!(terminal_step(&data, &character, &once, &active), None);
}

fn giver(template: u32, nations: Vec<u8>, text: Option<&str>) -> Giver {
    Giver {
        template,
        filters: Filters {
            nations,
            ..Filters::default()
        },
        list_order: None,
        text: text.map(str::to_owned),
        title: None,
        summary: None,
        portrait: None,
    }
}

/// NQS-005 (Q-2201): when the first listed quest's fitting entry has no `text`, the list text is
/// the first non-null `text` of an entry of the other listed quests that is for this NPC
/// template and fits the character: an entry for another template, or one whose nations leave
/// the character out, does not count.
#[test]
fn nqs_005_q_2201_list_text_skips_other_templates_and_entries_that_do_not_fit() {
    let mut data = ServerData::default();
    let mut first = quest(Repeat::Once, true, 1, 0);
    first.givers = vec![giver(900, Vec::new(), None)];
    let mut second = quest(Repeat::Once, true, 1, 0);
    second.givers = vec![
        giver(901, Vec::new(), Some("quest.list.other_npc")),
        giver(900, vec![2], Some("quest.list.other_nation")),
        giver(900, Vec::new(), Some("quest.list.this_npc")),
    ];
    data.quests.entries.insert(61, first);
    data.quests.entries.insert(62, second);
    // The character is of nation 1.
    let character = character(10, 0);
    assert_eq!(
        giver_list_text(&data, &character, &[61, 62], 900),
        Some("quest.list.this_npc")
    );
    assert_eq!(giver_list_text(&data, &character, &[61, 62], 902), None);
}

/// NQS-005's list diagnostics: a quest is left out when any one of its classes, races or nations
/// misses, and the diagnostic names the fields that miss, or `none`.
#[test]
fn nqs_005_any_one_missing_filter_leaves_a_quest_out_and_is_named() {
    let miss = |classes, races, nations| Misses {
        classes,
        races,
        nations,
    };
    for (misses, any, named) in [
        (miss(false, false, false), false, "none"),
        (miss(true, false, false), true, "classes"),
        (miss(false, true, false), true, "races"),
        (miss(false, false, true), true, "nations"),
        (miss(true, false, true), true, "classes,nations"),
        (miss(true, true, true), true, "classes,races,nations"),
    ] {
        assert_eq!(misses.any(), any, "{misses:?}");
        assert_eq!(misses.to_string(), named, "{misses:?}");
    }
}

/// NQS-040: a quest's `classes`, `races` and `nations` leave a character out only when the list
/// is not empty and does not hold the character's value (the character is class 1, race 1,
/// nation 1; no `classes` table, so no class line).
#[test]
fn nqs_040_each_filter_misses_only_when_its_list_leaves_the_character_out() {
    let data = ServerData::default();
    let character = character(10, 0);
    let filters = |classes: Vec<u16>, races: Vec<u16>, nations: Vec<u8>| Filters {
        classes,
        races,
        nations,
    };
    let miss = |classes, races, nations| Misses {
        classes,
        races,
        nations,
    };
    for (given, expected) in [
        (filters(vec![], vec![], vec![]), miss(false, false, false)),
        (filters(vec![1, 3], vec![1], vec![1]), miss(false, false, false)),
        (filters(vec![3], vec![], vec![]), miss(true, false, false)),
        (filters(vec![], vec![2], vec![]), miss(false, true, false)),
        (filters(vec![], vec![], vec![2]), miss(false, false, true)),
    ] {
        assert_eq!(misses(&data, &character, &given), expected, "{given:?}");
    }
}

/// A giver entry of `template` for `nations` and `classes` with its own `list_order`, `title`,
/// `summary` and `portrait` (Q-2620).
fn offering(
    template: u32,
    nations: Vec<u8>,
    classes: Vec<u16>,
    list_order: Option<u32>,
    texts: (Option<&str>, Option<&str>, Option<u32>),
) -> Giver {
    let (title, summary, portrait) = texts;
    Giver {
        template,
        filters: Filters {
            classes,
            nations,
            ..Filters::default()
        },
        list_order,
        text: None,
        title: title.map(str::to_owned),
        summary: summary.map(str::to_owned),
        portrait,
    }
}

/// NQS-051, NQS-048 (Q-2620): a quest's title, summary and portrait for a character are those of
/// its first giver entry, by `list_order` (an entry without one has the quest's own, 20 here; ties
/// in their order), that fits the character's nation and class, whatever the entry's template;
/// each field the entry does not give, and every field when no entry fits, is the quest's own.
#[test]
fn nqs_051_q_2620_the_fitting_giver_entry_gives_the_title_summary_and_portrait() {
    let data = ServerData::default();
    let mut quest = quest(Repeat::Once, true, 1, 0);
    quest.list_order = 20;
    quest.summary = Some("test.own_summary".into());
    quest.portrait = 5;
    quest.givers = vec![
        // Fits nation 1 of any class but comes late by `list_order`.
        offering(
            900,
            vec![1],
            Vec::new(),
            Some(30),
            (Some("test.late"), Some("test.late"), Some(39)),
        ),
        // Class 2 of nation 1.
        offering(
            901,
            vec![1],
            vec![2],
            Some(10),
            (None, Some("test.second_summary"), Some(32)),
        ),
        // Class 1 of nation 1, without a `list_order` (the quest's 20).
        offering(
            902,
            vec![1],
            vec![1],
            None,
            (Some("test.first_title"), None, Some(31)),
        ),
        // Nation 2: the first two tie at 10, so the first of them counts.
        offering(
            903,
            vec![2],
            Vec::new(),
            Some(10),
            (Some("test.other_title"), Some("test.other_summary"), None),
        ),
        offering(
            904,
            vec![2],
            Vec::new(),
            Some(10),
            (Some("test.tie"), Some("test.tie"), Some(49)),
        ),
    ];
    let mut who = character(10, 0);
    let mut seen = |nation: u8, class: u16| {
        who.nation = nation;
        who.class = class;
        (
            character_giver(&data, &who, &quest).map(|giver| giver.template),
            shown(&data, &who, &quest),
        )
    };
    let own = |title, summary, portrait| Shown {
        title,
        summary,
        portrait,
    };
    assert_eq!(
        seen(1, 1),
        (Some(902), own("test.first_title", Some("test.own_summary"), 31))
    );
    assert_eq!(
        seen(1, 2),
        (Some(901), own("test.quest", Some("test.second_summary"), 32))
    );
    assert_eq!(seen(1, 3), (Some(900), own("test.late", Some("test.late"), 39)));
    assert_eq!(
        seen(2, 1),
        (Some(903), own("test.other_title", Some("test.other_summary"), 5))
    );
    // No entry fits nation 3: the quest's own.
    assert_eq!(seen(3, 1), (None, own("test.quest", Some("test.own_summary"), 5)));
    // Entries without the fields (a source written before them): the quest's own, as before.
    for giver in &mut quest.givers {
        (giver.title, giver.summary, giver.portrait) = (None, None, None);
    }
    for (nation, class) in [(1, 1), (1, 2), (2, 1), (3, 1)] {
        let mut who = character(10, 0);
        (who.nation, who.class) = (nation, class);
        assert_eq!(
            shown(&data, &who, &quest),
            own("test.quest", Some("test.own_summary"), 5),
            "{nation} {class}"
        );
    }
}
