//! Companion requests over the ordinary world session.

#![allow(clippy::panic, reason = "report unexpected acceptance-test packet order")]

use std::collections::BTreeMap;

use cs_bot::{Bot, proto::*};
use cs_server::server::Server;
use cs_storage::{CharacterState, GmLevel, InventorySlot, ItemInstance, ItemPlace};

use super::{
    BuiltRelease, ReleaseOverrides, build_synthetic_release,
    login_network::{fixture_with_toml, seed},
    skill_requests::{gm, login, receive, seed_player},
};

#[cfg(feature = "test-hooks")]
#[path = "familiars/combat.rs"]
mod combat;
#[cfg(feature = "test-hooks")]
#[path = "familiars/durability.rs"]
mod durability;
#[path = "familiars/lifecycle.rs"]
mod lifecycle;

const KINDS: &str = "
[[row]]
id=1
key='hare'
role='familiar'
template=1
item=600
level_max=40
hp=100
hp_level=0.7
mp=20
attack=12
attack_level=0.7
defence=7
resists=[2, 4]
[[row]]
id=2
key='hound'
role='familiar'
template=1
item=601
level_max=40
[[row]]
id=3
key='sentry'
role='guard'
template=1
stances=['guard', 'hold', 'watch', 'hide', 'rest', 'formation']
";

const ITEMS: &str = "
[[row]]
id=600
name='item.hare'
slots=[1]
familiar='familiar'
familiar_kind=1
[[row]]
id=601
name='item.hound'
slots=[1]
familiar='familiar'
familiar_kind=2
[[row]]
id=602
name='item.egg'
familiar='egg'
familiar_kind=1
[[row]]
id=603
name='item.feed'
stack_max=10
familiar_food=50
[[row]]
id=604
name='item.supply'
stack_max=10
[[row]]
id=605
name='item.charm'
category='accessory'
attack=3
";

const AREAS: &str = "
[[row]]
id=0
key='equipment'
kind='worn'
[[row]]
id=1
key='bag'
kind='bag'
size=16
[[row]]
id=5
key='places'
kind='companion'
size=3
place_accept=['number = 604', 'number = 605']
distinct='category'
";

const SKILLS: &str = "
[[row]]
id=1
name='skill.call_hare'
aim='self'
affects='self'
[[row]]
id=2
name='skill.dismiss_hare'
aim='self'
affects='self'
[[row]]
id=3
name='skill.call_guard'
aim='self'
affects='self'
[[row]]
id=4
name='skill.familiar_spell'
caster='familiar'
page=0
required=10
aim='self'
affects='self'
mp_cost=5
cooldown=30
item=604
item_count=1
";

const EFFECTS: &str = "
[[row]]
skill=1
order=0
kind='familiar'
familiar_action='summon'
[[row]]
skill=2
order=0
kind='familiar'
familiar_action='dismiss'
[[row]]
skill=3
order=0
kind='summon'
companion=3
duration=2
";

const SERVICE: &str = "
[[row]]
id=1
key='caretaker'
text='optional'
inputs=[{role=0, key='companion', slots=1, required=1, accept='number = 602'}]
outcomes=[{id=1, key='hatched', animation='success'}, {id=2, key='no_change', animation='failure'}]
";

const RECIPES: &str = "
[[row]]
service=1
id=1
text='required'
match=[{role=0, condition='number = 602'}]
materials=[]
cost=0
chance=1000000
success={outcome=1, target='keep', consume=[], familiar='hatch'}
failure={outcome=2, target='keep', consume=[]}
";

fn release() -> BuiltRelease {
    release_with(BTreeMap::new(), None)
}

pub(super) fn release_with(overrides: BTreeMap<&'static str, &str>, zones: Option<String>) -> BuiltRelease {
    let mut files = BTreeMap::from([
        ("tables/companion_kinds.toml", KINDS),
        ("tables/items.toml", ITEMS),
        ("tables/inventory_areas.toml", AREAS),
        ("tables/skills.toml", SKILLS),
        ("tables/skill_effects.toml", EFFECTS),
        ("tables/item_services.toml", SERVICE),
        ("tables/service_recipes.toml", RECIPES),
        (
            "zones/synthetic.cszsrv",
            "format=1\nstart={position=[4.0, 0.0, 4.0], heading=0.0}\n[[spawn]]\ntemplate=1\nposition=[5.0, 0.0, 4.0]\nheading=0.0",
        ),
        (
            "tables/npc_templates.toml",
            "[[row]]\nid=1\nkind='npc'\nname='npc.sentry'",
        ),
        (
            "tables/npc_combat.toml",
            "[[row]]\nid=1\nhp_max=100\nmp_max=20\nattack=11\ndefence=1\naggression='peaceful'\nservice=1",
        ),
    ]);
    if overrides.contains_key("profile/world/companions.toml") {
        files.insert("profile/profile.toml", "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks', 'companions', 'companions_world']");
    }
    files.extend(overrides);
    build_synthetic_release(ReleaseOverrides {
        zone_rows: zones,
        profile_values: Some((
            "companions",
            "[familiars]
slot=1
loot_supply='number = 604'",
        )),
        extra_files: files,
        asset_roles: BTreeMap::from([("profile/world/companions.toml", cs_pack_core::Role::Server)]),
        ..Default::default()
    })
}

fn bag_slot(index: u16, serial: u64, item: u32, count: u32) -> InventorySlot {
    InventorySlot {
        place: ItemPlace { area: 1, index },
        item: ItemInstance {
            serial,
            item,
            count,
            durability: 0,
            state: 0,
            expires: None,
            props: vec![],
        },
    }
}

async fn find_item(bot: &mut Bot, number: u32) -> ItemSlot {
    inventory_snapshot(bot)
        .await
        .slots
        .into_iter()
        .find(|slot| slot.inst.item == number)
        .unwrap()
}

async fn inventory_snapshot(bot: &mut Bot) -> Inventory {
    // InventoryRequest has its own five-second wall-clock interval, including in manual zones.
    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
    bot.request_inventory().unwrap();
    receive(bot, |message| match message {
        ServerMessage::Inventory(inventory) => Some(inventory),
        _ => None,
    })
    .await
}

async fn equip(bot: &mut Bot, seq: u16, number: u32) -> u64 {
    let slot = find_item(bot, number).await;
    bot.move_item(ItemMove {
        seq,
        from: slot.pos,
        to: Pos { area: 0, index: 1 },
        serial: slot.inst.serial,
        count: 0,
    })
    .unwrap();
    assert_eq!(item_result(bot, seq).await.code, ItemCode::Ok);
    slot.inst.serial
}

async fn summon(bot: &mut Bot, seq: u16, spell: u32) -> CompanionInfo {
    bot.skill_cast(skill(seq, spell)).unwrap();
    receive(bot, |message| match message {
        ServerMessage::CompanionInfo(info) => Some(info),
        ServerMessage::SkillFailed(failure) if failure.seq == Some(seq) => {
            panic!("summon {spell} was refused: {failure:?}")
        }
        _ => None,
    })
    .await
}

fn skill(seq: u16, skill: u32) -> SkillCast {
    SkillCast {
        seq,
        skill,
        target: None,
        point: None,
        power: None,
        status: None,
        familiar: None,
    }
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_fms_04_06_11_familiar_leash_death_revival_and_speech() {
    use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply};

    let release = release();
    let (_dir, _, mut config, tls) = fixture_with_toml(&release, "");
    config.manual_zone_ticks_for_test = true;
    let ticks = u64::from(config.worlds[0].tick_rate_hz);
    seed(&config, &["Keeper", "Viewer"]);
    let id = seed_player(&config, "Keeper", GmLevel::Administrator, Default::default());
    let viewer = seed_player(&config, "Viewer", GmLevel::Player, Default::default());
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, _) = login(&server, &tls, "Keeper", id).await;
    let (mut viewer, _, _) = login(&server, &tls, "Viewer", viewer).await;
    let run = |command| server.test_combat(1, 1, command);
    gm(&mut bot, "familiarmake hare Flint", true).await;
    bot.request_inventory().unwrap();
    let current = bot.inventory().await.unwrap();
    let item = current.slots.iter().find(|slot| slot.inst.item == 600).unwrap();
    bot.move_item(ItemMove {
        seq: 1,
        from: item.pos.clone(),
        to: Pos { area: 0, index: 1 },
        serial: item.inst.serial,
        count: 0,
    })
    .unwrap();
    assert_eq!(item_result(&mut bot, 1).await.code, ItemCode::Ok);
    bot.skill_cast(skill(2, 1)).unwrap();
    let info = receive(&mut bot, |message| match message {
        ServerMessage::CompanionInfo(info) => Some(info),
        _ => None,
    })
    .await;
    let read_position = || async {
        match run(Command::InspectBrain(info.id)).await.unwrap() {
            Reply::Brain { position, .. } => position,
            reply => panic!("expected companion position, got {reply:?}"),
        }
    };
    let spawn_position = read_position().await;
    run(Command::MoveNpc(info.id, [45.0, 0.0, 4.0])).await.unwrap();
    run(Command::AdvanceTicks(ticks)).await.unwrap();
    assert_eq!(read_position().await, spawn_position);

    bot.familiar_speak(FamiliarSpeak { message: 143 }).unwrap();
    let speech = receive(&mut viewer, |message| match message {
        ServerMessage::CompanionSpeech(speech) => Some(speech),
        _ => None,
    })
    .await;
    assert_eq!(
        (speech.id, speech.message, speech.owner.as_str()),
        (info.id, 143, "Keeper")
    );
    bot.familiar_speak(FamiliarSpeak { message: 144 }).unwrap();
    gm(&mut bot, "familiar", true).await;
    run(Command::AdvanceTicks(ticks * 5)).await.unwrap();
    bot.familiar_speak(FamiliarSpeak { message: 145 }).unwrap();
    let speech = receive(&mut viewer, |message| match message {
        ServerMessage::CompanionSpeech(speech) => Some(speech),
        _ => None,
    })
    .await;
    assert_eq!(speech.message, 145);

    run(Command::Kill(info.id)).await.unwrap();
    let gone = receive(&mut bot, |message| match message {
        ServerMessage::CompanionGone(gone) => Some(gone),
        _ => None,
    })
    .await;
    assert_eq!((gone.id, gone.reason), (info.id, CompanionGoneReason::Died));
    bot.skill_cast(skill(3, 1)).unwrap();
    failure(&mut bot, 3, SkillCode::NotAllowed, Some("familiars.resting")).await;
    run(Command::AdvanceTicks(ticks * 30)).await.unwrap();
    bot.skill_cast(skill(4, 1)).unwrap();
    let restored = receive(&mut bot, |message| match message {
        ServerMessage::CompanionInfo(info) => Some(info),
        _ => None,
    })
    .await;
    assert_ne!(restored.id, info.id);
    assert_eq!(restored.serial, info.serial);
    server.shutdown().await.unwrap();
}

/// Every strike hits for exactly 1 hp, so the companion's hp tells which strike it reflects.
#[cfg(feature = "test-hooks")]
const STRIKE_FOR_ONE: &str = r#"
return {
    hit_chance = function(attacker, target, action, rng) return "normal" end,
    damage = function(attacker, target, action, rng)
        return {hp = 1, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
}
"#;

/// T-MSG-67 (MSG-097): a companion struck 20 times a second (by the zone's NPC), and fed and GM-fed inside the rate window, gets
/// `CompanionVitals` at most 4 times a second; each carries the latest values, the feed's reply waits for its
/// vitals, and the final values arrive.
#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_msg_67_struck_companion_vitals_arrive_four_times_a_second_with_final_values() {
    use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply};

    const HZ: u64 = 20;
    const STRIKES: u64 = 2 * HZ;
    // Half a second without strikes: long enough for the final send, before any regeneration tick.
    const TAIL: u64 = HZ / 2;
    let release = release_with(
        BTreeMap::from([("profile/rules/vitals.luau", STRIKE_FOR_ONE)]),
        None,
    );
    let (_dir, _, mut config, tls) = fixture_with_toml(
        &release,
        "[limits]\nrate_gm_per_sec=200\nrate_gm_burst=200\nrate_items_burst=40",
    );
    config.manual_zone_ticks_for_test = true;
    config.worlds[0].tick_rate_hz = HZ as u16;
    seed(&config, &["Keeper"]);
    let keeper = seed_player(
        &config,
        "Keeper",
        GmLevel::Administrator,
        CharacterState {
            inventory: vec![bag_slot(4, 80, 603, 10)].into(),
            ..CharacterState::default()
        },
    );
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, _) = login(&server, &tls, "Keeper", keeper).await;
    let run = async |command| server.test_combat(1, 1, command).await;
    gm(&mut bot, "familiarmake hare Flint", true).await;
    bot.request_inventory().unwrap();
    let current = bot.inventory().await.unwrap();
    let item = current.slots.iter().find(|slot| slot.inst.item == 600).unwrap();
    bot.move_item(ItemMove {
        seq: 1,
        from: item.pos.clone(),
        to: Pos { area: 0, index: 1 },
        serial: item.inst.serial,
        count: 0,
    })
    .unwrap();
    assert_eq!(item_result(&mut bot, 1).await.code, ItemCode::Ok);
    gm(&mut bot, "familiarfeed 50", true).await;
    bot.skill_cast(skill(2, 1)).unwrap();
    let info = receive(&mut bot, |message| match message {
        ServerMessage::CompanionInfo(info) => Some(info),
        _ => None,
    })
    .await;
    assert_eq!(info.satiety, Some(5_000));
    let start = info.hp;
    let Some(Reply::NpcSpawn { id: striker, .. }) = run(Command::SpawnedNpc(1)).await else {
        panic!("the zone's NPC did not spawn")
    };

    // After every tick, a session round trip collects what the tick sent: the companion's vitals and the
    // feed's reply, in wire order.
    let mut sent: Vec<(u64, CompanionVitals)> = Vec::new();
    let mut order: Vec<(u64, &str)> = Vec::new();
    let mut collect = async |bot: &mut Bot, tick: u64, last: &dyn Fn(&ServerMessage) -> bool| {
        receive(bot, |message| {
            match &message {
                ServerMessage::CompanionVitals(vitals) if vitals.id == info.id => {
                    sent.push((tick, vitals.clone()));
                    order.push((tick, "vitals"));
                }
                ServerMessage::FamiliarFeedResult(reply) => {
                    assert_eq!((reply.seq, reply.code, reply.satiety), (3, ItemCode::Ok, 5_050));
                    order.push((tick, "feed"));
                }
                _ => {}
            }
            last(&message).then_some(message)
        })
        .await
    };
    let barrier = |message: &ServerMessage| matches!(message, ServerMessage::GmResult(_));
    // The companion's hp after each tick (index 0: at summon).
    let mut hp_at = vec![start];
    for tick in 1..=STRIKES + TAIL {
        if tick <= STRIKES {
            run(Command::NpcStrike {
                attacker: striker,
                target: info.id,
                skill: None,
            })
            .await;
        }
        assert!(run(Command::AdvanceTicks(1)).await.is_some());
        let Some(Reply::Npc { hp, .. }) = run(Command::Inspect(info.id)).await else {
            panic!("companion {} is gone", info.id)
        };
        hp_at.push(hp);
        // A feed and a GM change inside the window (a send at tick 6 and at tick 21) must wait for it.
        if tick == 7 {
            bot.familiar_feed(FamiliarFeed {
                seq: 3,
                at: Pos { area: 1, index: 4 },
                serial: 80,
            })
            .unwrap();
            // A zone round trip: the feed has been handled when its reply arrives.
            bot.gm_command("familiar").unwrap();
            collect(&mut bot, tick, &barrier).await;
        }
        if tick == 23 {
            bot.gm_command("familiarfeed 60").unwrap();
            let reply = collect(&mut bot, tick, &barrier).await;
            assert!(matches!(reply, ServerMessage::GmResult(result) if result.ok));
        }
        bot.gm_command(crate::network_support::BARRIER_COMMAND).unwrap();
        collect(&mut bot, tick, &barrier).await;
    }

    let end = *hp_at.last().unwrap();
    for (tick, hp) in hp_at.iter().enumerate() {
        assert_eq!(
            *hp,
            start - (tick as u32).min(STRIKES as u32),
            "every strike hit for 1: {hp_at:?}"
        );
    }
    let ticks: Vec<u64> = sent.iter().map(|(tick, _)| *tick).collect();
    // At most 4 a second: consecutive sends at least 250 ms (5 ticks) apart, and never 5 in one second.
    assert!(
        ticks.windows(2).all(|pair| pair[1] - pair[0] >= HZ / 4),
        "{ticks:?}"
    );
    for first in 1..=STRIKES + TAIL {
        let count = ticks
            .iter()
            .filter(|&&t| (first..first + HZ).contains(&t))
            .count();
        assert!(
            count <= 4,
            "{count} sends in the second from tick {first}: {ticks:?}"
        );
    }
    // Sustained changes keep flowing at the cap rather than being suppressed.
    assert!(ticks.iter().filter(|&&t| t <= STRIKES).count() >= 8, "{ticks:?}");
    // The latest values win: each send carries the hp and satiety current at its tick.
    for (tick, vitals) in &sent {
        let satiety = match tick {
            ..=7 => 5_000,
            8..=23 => 5_050,
            _ => 6_000,
        };
        assert_eq!(
            (vitals.hp, vitals.satiety),
            (hp_at[*tick as usize], Some(satiety)),
            "tick {tick}"
        );
    }
    // The fed satiety is not lost: it is sent at the window's end, and the feed's one reply waits for it
    // (MSG-093: the change before the reply).
    let fed = sent.iter().position(|(_, v)| v.satiety == Some(5_050)).unwrap();
    let fed_tick = sent[fed].0;
    assert!((8..=12).contains(&fed_tick), "{ticks:?}");
    let feed = order.iter().position(|&(_, what)| what == "feed").unwrap();
    assert_eq!(order.iter().filter(|&&(_, what)| what == "feed").count(), 1);
    assert_eq!(order[feed], (fed_tick, "feed"), "{order:?}");
    assert_eq!(order[feed - 1], (fed_tick, "vitals"), "{order:?}");
    // The final values arrive once changes stop.
    let (last_tick, last) = sent.last().unwrap();
    assert!(*last_tick <= STRIKES + HZ / 4, "{ticks:?}");
    assert_eq!((last.hp, last.satiety), (end, Some(6_000)));
    server.shutdown().await.unwrap();
}

async fn failure(bot: &mut Bot, seq: u16, code: SkillCode, detail: Option<&str>) -> SkillFailed {
    let failure = receive(bot, |message| match message {
        ServerMessage::SkillFailed(failure) if failure.seq == Some(seq) => Some(failure),
        _ => None,
    })
    .await;
    assert_eq!(failure.code, code);
    assert_eq!(failure.detail.as_ref().map(|d| d.text.as_str()), detail);
    failure
}

async fn item_result(bot: &mut Bot, seq: u16) -> ItemResult {
    receive(bot, |message| match message {
        ServerMessage::ItemResult(result) if result.seq == seq => Some(result),
        _ => None,
    })
    .await
}

async fn companion_places(bot: &mut Bot) -> InventoryUpdate {
    receive(bot, |message| match message {
        ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Companion => Some(update),
        ServerMessage::CompanionInfo(info) => panic!("companion info before its places: {info:?}"),
        ServerMessage::EntityDespawn(gone) => panic!("companion despawn before its places closed: {gone:?}"),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn t_sks_089_skill_failed_distinguishes_familiar_and_player_casts() {
    let release = release();
    let (_dir, _, config, tls) = fixture_with_toml(&release, "");
    seed(&config, &["Keeper"]);
    let id = seed_player(&config, "Keeper", GmLevel::Administrator, Default::default());
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, _) = login(&server, &tls, "Keeper", id).await;

    bot.familiar_cast(skill(1, 4)).unwrap();
    let absent = failure(&mut bot, 1, SkillCode::NotAllowed, Some("familiars.none")).await;
    assert_eq!(absent.caster, None);

    gm(&mut bot, "familiarmake hare Flint", true).await;
    equip(&mut bot, 2, 600).await;
    let familiar = summon(&mut bot, 3, 1).await;

    bot.familiar_cast(skill(4, u32::MAX)).unwrap();
    let familiar_failure = failure(&mut bot, 4, SkillCode::Unknown, None).await;
    assert_eq!(familiar_failure.caster, Some(familiar.id));

    bot.skill_cast(skill(5, u32::MAX)).unwrap();
    let player_failure = failure(&mut bot, 5, SkillCode::Unknown, None).await;
    assert_eq!(player_failure.caster, None);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_fms_03_06_07_09_familiar_lifecycle_food_places_and_cast_cooldown() {
    let release = release();
    let (_dir, _, config, tls) = fixture_with_toml(
        &release,
        "[limits]
rate_gm_burst=20
rate_items_burst=20
",
    );
    seed(&config, &["Keeper"]);
    let slot = |index, serial, item| InventorySlot {
        place: ItemPlace { area: 1, index },
        item: ItemInstance {
            serial,
            item,
            count: 2,
            durability: 0,
            state: 0,
            expires: None,
            props: vec![],
        },
    };
    let id = seed_player(
        &config,
        "Keeper",
        GmLevel::Administrator,
        CharacterState {
            inventory: vec![
                slot(4, 80, 603),
                slot(5, 81, 604),
                slot(6, 82, 604),
                slot(7, 83, 605),
            ]
            .into(),
            ..CharacterState::default()
        },
    );
    let server = Server::start(config).await.unwrap();
    let (mut bot, entered, entry) = login(&server, &tls, "Keeper", id).await;
    assert!(
        matches!(entry.companion_state.first(), Some(ServerMessage::FamiliarRecords(records)) if records.full && records.records.is_empty())
    );
    bot.skill_cast(skill(1, 1)).unwrap();
    failure(&mut bot, 1, SkillCode::NotAllowed, Some("familiars.none_worn")).await;
    gm(&mut bot, "familiarmake hare Swift", true).await;
    bot.request_inventory().unwrap();
    let current = bot.inventory().await.unwrap();
    let familiar = current.slots.iter().find(|slot| slot.inst.item == 600).unwrap();
    bot.move_item(ItemMove {
        seq: 2,
        from: familiar.pos.clone(),
        to: Pos { area: 0, index: 1 },
        serial: familiar.inst.serial,
        count: 0,
    })
    .unwrap();
    assert_eq!(item_result(&mut bot, 2).await.code, ItemCode::Ok);
    gm(&mut bot, "familiarlevel 11", true).await;
    gm(&mut bot, "familiarfeed 99.9", true).await;
    bot.skill_cast(skill(3, 1)).unwrap();
    let spawn = receive(&mut bot, |message| match message {
        ServerMessage::EntitySpawn(spawn) if spawn.companion.is_some() => Some(spawn),
        _ => None,
    })
    .await;
    assert_eq!(spawn.companion.unwrap().owner, entered.entity);
    let update = companion_places(&mut bot).await;
    assert_eq!(update.reason, InventoryReason::Companion);
    assert!(
        update
            .areas
            .unwrap()
            .iter()
            .any(|area| area.area == 5 && area.size == 3)
    );
    let info = receive(&mut bot, |message| match message {
        ServerMessage::CompanionInfo(info) => Some(info),
        _ => None,
    })
    .await;
    assert_eq!(
        (info.name.as_str(), info.level, info.hp_max, info.attack),
        ("Swift", 11, 107, 19)
    );
    bot.skill_cast(skill(4, 1)).unwrap();
    failure(&mut bot, 4, SkillCode::Already, None).await;
    bot.familiar_feed(FamiliarFeed {
        seq: 5,
        at: Pos { area: 1, index: 4 },
        serial: 80,
    })
    .unwrap();
    let vitals = receive(&mut bot, |message| match message {
        ServerMessage::CompanionVitals(vitals) if vitals.satiety == Some(10_000) => Some(vitals),
        ServerMessage::FamiliarFeedResult(reply) => panic!("feed result before vitals: {reply:?}"),
        _ => None,
    })
    .await;
    assert_eq!(vitals.id, info.id);
    let reply = receive(&mut bot, |message| match message {
        ServerMessage::FamiliarFeedResult(reply) => Some(reply),
        _ => None,
    })
    .await;
    assert_eq!(
        (reply.code, reply.gain, reply.satiety),
        (ItemCode::Ok, 10, 10_000)
    );
    for (seq, source, serial, index, code) in [
        (6, 5, 81, 1, ItemCode::NotAllowed),
        (7, 5, 81, 0, ItemCode::Ok),
        (8, 6, 82, 2, ItemCode::NotAllowed),
    ] {
        bot.move_item(ItemMove {
            seq,
            from: Pos {
                area: 1,
                index: source,
            },
            to: Pos { area: 5, index },
            serial,
            count: 0,
        })
        .unwrap();
        assert_eq!(item_result(&mut bot, seq).await.code, code);
    }
    bot.familiar_cast(skill(9, 4)).unwrap();
    let fired = receive(&mut bot, |message| match message {
        ServerMessage::SkillFire(fired) if fired.seq == Some(9) => Some(fired),
        _ => None,
    })
    .await;
    assert_eq!(fired.caster, info.id);
    let vitals = receive(&mut bot, |message| match message {
        ServerMessage::CompanionVitals(vitals) if vitals.mp == 15 => Some(vitals),
        _ => None,
    })
    .await;
    assert_eq!(vitals.id, info.id);
    let serial = info.serial.unwrap();
    let supplies = server
        .storage()
        .load_familiar_places(serial, 5)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(
        supplies.first().map(|slot| (slot.item.serial, slot.item.count)),
        Some((81, 1))
    );
    bot.familiar_cast(skill(10, 4)).unwrap();
    failure(&mut bot, 10, SkillCode::Cooldown, None).await;
    bot.skill_cast(skill(11, 2)).unwrap();
    let gone = receive(&mut bot, |message| match message {
        ServerMessage::CompanionGone(gone) => Some(gone),
        _ => None,
    })
    .await;
    assert_eq!((gone.id, gone.reason), (info.id, CompanionGoneReason::Dismissed));
    let closed = companion_places(&mut bot).await;
    assert!(
        closed
            .areas
            .unwrap()
            .iter()
            .any(|area| area.area == 5 && area.size == 0)
    );
    let destroy = |seq| ItemDestroy {
        seq,
        at: Pos { area: 0, index: 1 },
        serial,
        count: 0,
    };
    bot.destroy_item(destroy(12)).unwrap();
    let result = item_result(&mut bot, 12).await;
    assert_eq!(result.code, ItemCode::NotAllowed);
    assert_eq!(result.detail.unwrap().text, "familiars.not_empty");
    bot.skill_cast(skill(13, 1)).unwrap();
    let summoned = receive(&mut bot, |message| match message {
        ServerMessage::CompanionInfo(info) => Some(info),
        _ => None,
    })
    .await;
    assert_eq!(summoned.serial, Some(serial));
    bot.familiar_cast(skill(14, 4)).unwrap();
    failure(&mut bot, 14, SkillCode::Cooldown, None).await;
    bot.companion_command(CompanionCommand {
        seq: 15,
        companion: summoned.id,
        command: CompanionCommandKind::Stance,
        stance: Some(Stance::Loot),
        target: None,
        status: None,
    })
    .unwrap();
    let result = receive(&mut bot, |message| match message {
        ServerMessage::CompanionCommandResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert_eq!(
        (result.code, result.stance),
        (CompanionCode::Ok, Some(Stance::Loot))
    );
    bot.move_item(ItemMove {
        seq: 16,
        from: Pos { area: 5, index: 0 },
        to: Pos { area: 1, index: 12 },
        serial: 81,
        count: 0,
    })
    .unwrap();
    let fallback = receive(&mut bot, |message| match message {
        ServerMessage::CompanionStanceChanged(change) if change.reason == CompanionStanceReason::Supply => {
            Some(change)
        }
        ServerMessage::ItemResult(result) => panic!("item result before supply fallback: {result:?}"),
        _ => None,
    })
    .await;
    assert_eq!(fallback.stance, Stance::Protect);
    assert_eq!(item_result(&mut bot, 16).await.code, ItemCode::Ok);
    bot.destroy_item(destroy(17)).unwrap();
    assert_eq!(item_result(&mut bot, 17).await.code, ItemCode::Ok);
    assert!(
        server
            .storage()
            .load_familiars(id)
            .unwrap()
            .await
            .unwrap()
            .is_empty()
    );
    server.shutdown().await.unwrap();
}

async fn familiar_fires(bot: &mut Bot, seq: u16, caster: EntityId) {
    bot.familiar_cast(skill(seq, 4)).unwrap();
    let fired = receive(bot, |message| match message {
        ServerMessage::SkillFire(fired) if fired.seq == Some(seq) => Some(fired),
        ServerMessage::SkillFailed(failure) if failure.seq == Some(seq) => {
            panic!("familiar cast {seq} was refused: {failure:?}")
        }
        _ => None,
    })
    .await;
    assert_eq!(fired.caster, caster);
}

async fn move_and_wait(bot: &mut Bot, seq: u16, from: Pos, to: Pos, serial: u64) {
    bot.move_item(ItemMove {
        seq,
        from,
        to,
        serial,
        count: 0,
    })
    .unwrap();
    assert_eq!(item_result(bot, seq).await.code, ItemCode::Ok);
}

/// SKS-087: a familiar's cooldowns belong to its serial. They survive dismissal and a new
/// summon of the same serial (the owner's `Cooldowns` carries them again), do not touch another
/// familiar, and are gone after a server restart.
#[tokio::test]
async fn sks_087_familiar_cooldowns_follow_the_serial_and_clear_at_restart() {
    let skills = SKILLS.replace("cooldown=30", "cooldown=600");
    let release = release_with(BTreeMap::from([("tables/skills.toml", skills.as_str())]), None);
    let (_dir, _, config, tls) = fixture_with_toml(
        &release,
        "[limits]
rate_gm_burst=20
rate_items_burst=20
",
    );
    seed(&config, &["Keeper"]);
    let id = seed_player(
        &config,
        "Keeper",
        GmLevel::Administrator,
        CharacterState {
            inventory: vec![bag_slot(4, 81, 604, 10)].into(),
            ..CharacterState::default()
        },
    );
    let worn = || Pos { area: 0, index: 1 };
    let bag = |index| Pos { area: 1, index };
    let server = Server::start(config.clone()).await.unwrap();
    let (mut bot, _, _) = login(&server, &tls, "Keeper", id).await;
    gm(&mut bot, "familiarmake hare Swift", true).await;
    gm(&mut bot, "familiarmake hound Rex", true).await;
    bot.request_inventory().unwrap();
    let current = bot.inventory().await.unwrap();
    let place = |number| {
        let slot = current
            .slots
            .iter()
            .find(|slot| slot.inst.item == number)
            .unwrap();
        (slot.pos.clone(), slot.inst.serial)
    };
    let ((hare_at, hare), (hound_at, hound)) = (place(600), place(601));

    // The hare casts and is on cooldown.
    move_and_wait(&mut bot, 1, hare_at, worn(), hare).await;
    gm(&mut bot, "familiarlevel 11", true).await;
    let swift = summon(&mut bot, 2, 1).await;
    familiar_fires(&mut bot, 3, swift.id).await;
    bot.familiar_cast(skill(4, 4)).unwrap();
    failure(&mut bot, 4, SkillCode::Cooldown, None).await;

    // Another familiar's serial is not on the hare's cooldown.
    move_and_wait(&mut bot, 5, worn(), bag(10), hare).await;
    let gone = receive(&mut bot, |message| match message {
        ServerMessage::CompanionGone(gone) => Some(gone),
        _ => None,
    })
    .await;
    assert_eq!(
        (gone.serial, gone.reason),
        (Some(hare), CompanionGoneReason::Unequipped)
    );
    move_and_wait(&mut bot, 6, hound_at, worn(), hound).await;
    gm(&mut bot, "familiarlevel 11", true).await;
    let rex = summon(&mut bot, 7, 1).await;
    assert_eq!(rex.serial, Some(hound));
    familiar_fires(&mut bot, 8, rex.id).await;

    // The hare, summoned again, still carries its cooldown and the owner is told so.
    move_and_wait(&mut bot, 9, worn(), bag(11), hound).await;
    move_and_wait(&mut bot, 10, bag(10), worn(), hare).await;
    bot.skill_cast(skill(11, 1)).unwrap();
    let again = receive(&mut bot, |message| match message {
        ServerMessage::CompanionInfo(info) => Some(info),
        _ => None,
    })
    .await;
    assert_eq!(again.serial, Some(hare));
    let cooldowns = receive(&mut bot, |message| match message {
        ServerMessage::Cooldowns(cooldowns) => Some(cooldowns),
        ServerMessage::SkillFire(fired) => panic!("fire before the familiar's cooldowns: {fired:?}"),
        _ => None,
    })
    .await;
    assert!(!cooldowns.full);
    assert!(
        cooldowns
            .entries
            .iter()
            .any(|entry| entry.key == CooldownKey::Skill && entry.id == 4 && entry.remaining > 500.0),
        "{cooldowns:?}"
    );
    bot.familiar_cast(skill(12, 4)).unwrap();
    failure(&mut bot, 12, SkillCode::Cooldown, None).await;

    // A restart forgets every familiar cooldown.
    drop(bot);
    server.shutdown().await.unwrap();
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, _) = login(&server, &tls, "Keeper", id).await;
    let swift = summon(&mut bot, 1, 1).await;
    assert_eq!(swift.serial, Some(hare));
    familiar_fires(&mut bot, 2, swift.id).await;
    server.shutdown().await.unwrap();
}

/// FMS-021: a summoned familiar spawns `companions.spawn_offset` m behind its owner with the
/// owner's heading, or at the owner's position when that point is off the walkable ground; its
/// hp and mp are its record's (`familiars.revive_hp` percent of hp_max when the record's hp is 0,
/// mp capped at mp_max) and its stance the record's, or the kind's when the kind does not accept it.
#[tokio::test]
async fn fms_021_summon_placement_heading_vitals_and_stance() {
    // 50 m behind an owner at (4, 4) facing -z is (4, 54), inside the synthetic terrain; facing +z
    // it is (4, -46), past the terrain's edge. A long leash keeps the far familiar in place.
    let release = release_with(
        BTreeMap::from([(
            "profile/world/companions.toml",
            "[companions]\nspawn_offset=50.0\nleash=1000.0",
        )]),
        None,
    );
    let (_dir, _, config, tls) = fixture_with_toml(&release, "");
    seed(&config, &["Front", "Edge"]);
    let owners = [
        ("Front", std::f32::consts::PI, 700, 0, 7, "protect"),
        ("Edge", 0.0, 701, 40, 50, "hold"),
    ];
    let mut ids = Vec::new();
    for (name, heading, serial, hp, mp, stance) in owners {
        let worn = InventorySlot {
            place: ItemPlace { area: 0, index: 1 },
            ..bag_slot(0, serial, 600, 1)
        };
        let id = seed_player(
            &config,
            name,
            GmLevel::Player,
            CharacterState {
                heading,
                inventory: vec![worn].into(),
                ..CharacterState::default()
            },
        );
        let db = cs_storage::SqliteStorage::open_default(&config.storage.path).unwrap();
        cs_storage::Storage::write_familiar(
            &db,
            &cs_storage::FamiliarWrite {
                record: cs_storage::FamiliarRecord {
                    serial,
                    kind: 1,
                    name: format!("{name}Pet"),
                    name_key: format!("{name}pet").to_lowercase(),
                    level: 1,
                    experience: 0,
                    satiety: 10_000,
                    hp,
                    mp,
                    stance: Some(stance.to_owned()),
                    holder: Some(id),
                    created_at: 0,
                    died_at: None,
                    summon_at_login: false,
                    has_contents: false,
                },
                unique_name: true,
                places: None,
            },
        )
        .unwrap();
        ids.push(id);
    }
    let server = Server::start(config).await.unwrap();
    let mut seen = Vec::new();
    for ((name, heading, serial, ..), id) in owners.into_iter().zip(ids) {
        let (mut bot, entered, _) = login(&server, &tls, name, id).await;
        assert_eq!(entered.heading, heading, "{name} enters with its stored heading");
        let owner_at = entered.position;
        bot.skill_cast(skill(1, 1)).unwrap();
        let spawn = receive(&mut bot, |message| match message {
            ServerMessage::EntitySpawn(spawn) if spawn.companion.is_some() => Some(spawn),
            ServerMessage::SkillFailed(failure) => panic!("{name}'s summon was refused: {failure:?}"),
            _ => None,
        })
        .await;
        let info = receive(&mut bot, |message| match message {
            ServerMessage::CompanionInfo(info) => Some(info),
            _ => None,
        })
        .await;
        assert_eq!((info.id, info.serial), (spawn.id, Some(serial)));
        assert_eq!(
            spawn.heading, heading,
            "{name}'s familiar takes the owner's heading"
        );
        seen.push((
            owner_at,
            spawn.position,
            info.hp,
            info.hp_max,
            info.mp,
            info.mp_max,
            info.stance,
        ));
        drop(bot);
    }
    let close = |a: [f32; 3], b: [f32; 3]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3);

    let (owner, at, hp, hp_max, mp, _, stance) = seen[0];
    assert!(
        close(at, [owner[0], owner[1], owner[2] + 50.0]),
        "spawned at {at:?}, 50 m behind an owner at {owner:?} facing -z"
    );
    assert_eq!(
        (hp, mp, stance),
        (hp_max / 10, 7, Stance::Protect),
        "a dead record revives at 10 percent"
    );

    let (owner, at, hp, _, mp, mp_max, stance) = seen[1];
    assert!(
        close(at, owner),
        "off the walkable ground: {at:?} instead of the owner's {owner:?}"
    );
    assert_eq!(
        (hp, mp, stance),
        (40, mp_max, Stance::Assist),
        "the record's hp, mp capped at mp_max, and the kind's stance for a guard-only stance"
    );
    server.shutdown().await.unwrap();
}

/// FMS-034: a companion is not a participant. Whispering or inviting its name finds no player,
/// asking it to trade is refused `not_allowed`, and an `Interact` with it opens no NPC service
/// (and so no quest list), although a whisper and a trade reach a player and the same `Interact`
/// opens an ordinary NPC of the same template. The engine has no entity-to-entity collision, and companions never reserve the
/// chase slots monsters share (WLD), so there is nothing a companion could block.
#[tokio::test]
async fn fms_034_companion_is_not_a_party_trade_chat_or_service_participant() {
    let release = release();
    let (_dir, _, config, tls) = fixture_with_toml(&release, "");
    seed(&config, &["Keeper", "Peer"]);
    let worn = InventorySlot {
        place: ItemPlace { area: 0, index: 1 },
        ..bag_slot(0, 700, 600, 1)
    };
    let id = seed_player(
        &config,
        "Keeper",
        GmLevel::Player,
        CharacterState {
            inventory: vec![worn].into(),
            ..CharacterState::default()
        },
    );
    let peer_id = seed_player(&config, "Peer", GmLevel::Player, Default::default());
    let db = cs_storage::SqliteStorage::open_default(&config.storage.path).unwrap();
    cs_storage::Storage::write_familiar(
        &db,
        &cs_storage::FamiliarWrite {
            record: cs_storage::FamiliarRecord {
                serial: 700,
                kind: 1,
                name: "Fluff".into(),
                name_key: "fluff".into(),
                level: 1,
                experience: 0,
                satiety: 10_000,
                hp: 100,
                mp: 20,
                stance: None,
                holder: Some(id),
                created_at: 0,
                died_at: None,
                summon_at_login: false,
                has_contents: false,
            },
            unique_name: true,
            places: None,
        },
    )
    .unwrap();
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, entry) = login(&server, &tls, "Keeper", id).await;
    let (mut peer, peer_entered, _) = login(&server, &tls, "Peer", peer_id).await;
    let keeper_npc = entry
        .entities
        .iter()
        .find(|spawn| spawn.template == 1 && spawn.companion.is_none())
        .map(|spawn| spawn.id)
        .expect("the zone's own template-1 NPC");
    let fluff = summon(&mut bot, 1, 1).await;
    assert_eq!(fluff.name, "Fluff");

    let whisper = |to: &str| ChatSend {
        channel: ChatChannel::Whisper,
        to: Some(to.into()),
        text: "hello".into(),
    };
    bot.send_chat(whisper("Fluff")).unwrap();
    let failed = receive(&mut bot, |message| match message {
        ServerMessage::ChatFail(failed) => Some(failed),
        _ => None,
    })
    .await;
    assert_eq!(
        failed.reason,
        ChatFailReason::NoSuchPlayer,
        "a companion's name is no whisper target"
    );
    bot.send_chat(whisper("Peer")).unwrap();
    let heard = receive(&mut peer, |message| match message {
        ServerMessage::ChatReceive(heard) => Some(heard),
        _ => None,
    })
    .await;
    assert_eq!(heard.text, "hello");

    bot.party_invite(PartyInvite { name: "Fluff".into() }).unwrap();
    let refused = receive(&mut bot, |message| match message {
        ServerMessage::PartyRefused(refused) => Some(refused),
        _ => None,
    })
    .await;
    assert_eq!(
        (refused.name.as_str(), refused.code),
        ("Fluff", PartyCode::NotFound),
        "a companion is not invited to a party"
    );

    bot.ask_trade(fluff.id).unwrap();
    let refused = receive(&mut bot, |message| match message {
        ServerMessage::TradeState(state) => Some(state),
        _ => None,
    })
    .await;
    assert_eq!(refused.reason, Some(TradeReason::NotAllowed), "{refused:?}");
    bot.ask_trade(peer_entered.entity).unwrap();
    receive(&mut peer, |message| match message {
        ServerMessage::TradeAsked(asked) => Some(asked),
        _ => None,
    })
    .await;
    bot.cancel_trade().unwrap();

    // The companion's template has a service (as the zone's NPC of the same template does);
    // only the ordinary NPC opens it, and its reply follows the companion's ignored one in order.
    bot.interact(fluff.id).unwrap();
    bot.interact(keeper_npc).unwrap();
    let opened = receive(&mut bot, |message| match message {
        ServerMessage::ServiceOpen(open) => Some(open),
        ServerMessage::QuestList(list) => panic!("quest list before the service: {list:?}"),
        _ => None,
    })
    .await;
    assert_eq!(
        (opened.npc, opened.service),
        (keeper_npc, 1),
        "only the ordinary NPC serves"
    );
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_fms_11_guard_duration_limit_and_stance() {
    let release = release();
    let (_dir, _, config, tls) = fixture_with_toml(&release, "");
    seed(&config, &["GuardOwner"]);
    let id = seed_player(&config, "GuardOwner", GmLevel::Player, Default::default());
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, _) = login(&server, &tls, "GuardOwner", id).await;
    bot.skill_cast(skill(1, 3)).unwrap();
    let info = receive(&mut bot, |message| match message {
        ServerMessage::CompanionInfo(info) => Some(info),
        _ => None,
    })
    .await;
    assert_eq!(
        (info.role, info.stance, info.expires, info.name.as_str()),
        (CompanionRole::Guard, Stance::Guard, Some(2), "")
    );
    bot.skill_cast(skill(2, 3)).unwrap();
    failure(&mut bot, 2, SkillCode::Already, Some("guards.limit")).await;
    bot.companion_command(CompanionCommand {
        seq: 3,
        companion: info.id,
        command: CompanionCommandKind::Stance,
        stance: Some(Stance::Hide),
        target: None,
        status: None,
    })
    .unwrap();
    let result = receive(&mut bot, |message| match message {
        ServerMessage::CompanionCommandResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert_eq!(
        (result.code, result.stance),
        (CompanionCode::Ok, Some(Stance::Hide))
    );
    let gone = receive(&mut bot, |message| match message {
        ServerMessage::CompanionGone(gone) => Some(gone),
        _ => None,
    })
    .await;
    assert_eq!((gone.id, gone.reason), (info.id, CompanionGoneReason::Expired));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_fms_10_hatch_stacked_egg_replies_with_record_first_and_refuses_bad_names() {
    let release = release();
    let (_dir, _, config, tls) = fixture_with_toml(
        &release,
        "[limits]
rate_items_burst=20
",
    );
    seed(&config, &["Breeder"]);
    let id = seed_player(
        &config,
        "Breeder",
        GmLevel::Player,
        CharacterState {
            inventory: vec![InventorySlot {
                place: ItemPlace { area: 1, index: 7 },
                item: ItemInstance {
                    serial: 91,
                    item: 602,
                    count: 2,
                    durability: 0,
                    state: 0,
                    expires: None,
                    props: vec![],
                },
            }]
            .into(),
            ..CharacterState::default()
        },
    );
    let database = config.storage.path.clone();
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, entry) = login(&server, &tls, "Breeder", id).await;
    let npc = entry.npcs().find(|npc| npc.template == 1).unwrap().id;
    bot.interact(npc).unwrap();
    let opened = receive(&mut bot, |message| match message {
        ServerMessage::ServiceOpen(service) => Some(service),
        _ => None,
    })
    .await;
    assert_eq!(opened.service, 1);
    let request = |seq, name: &str| {
        ClientMessage::ServiceRequest(ServiceRequest {
            seq,
            npc,
            service: 1,
            action: ServiceAction::Perform,
            inputs: vec![ServiceInput {
                role: 0,
                pos: Pos { area: 1, index: 7 },
                serial: 91,
                count: 1,
            }],
            text: Some(name.to_owned()),
        })
    };
    for (seq, name, detail) in [
        (1, "", "items.service.text_missing"),
        (2, "bad name", "familiars.name_invalid"),
    ] {
        bot.send(request(seq, name)).unwrap();
        let result = receive(&mut bot, |message| match message {
            ServerMessage::ServiceResult(result) => Some(result),
            _ => None,
        })
        .await;
        assert_eq!((result.seq, result.code), (seq, ItemCode::Requirements));
        assert_eq!(result.detail.unwrap().text, detail);
    }
    bot.send(request(3, "Fleet")).unwrap();
    let records = receive(&mut bot, |message| match message {
        ServerMessage::FamiliarRecords(records) => Some(records),
        ServerMessage::ServiceResult(result) => panic!("service result before record: {result:?}"),
        _ => None,
    })
    .await;
    let record = records.records.first().unwrap();
    assert!(!records.full);
    assert_ne!(record.serial, 91);
    assert_eq!(
        (record.name.as_str(), record.level, record.satiety),
        ("Fleet", 1, 10_000)
    );
    let result = receive(&mut bot, |message| match message {
        ServerMessage::ServiceResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert_eq!(result.code, ItemCode::Ok);
    assert_eq!(result.result.unwrap().inst.serial, record.serial);
    bot.send(request(4, "fleet")).unwrap();
    let result = receive(&mut bot, |message| match message {
        ServerMessage::ServiceResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert_eq!(result.code, ItemCode::Requirements);
    assert_eq!(result.detail.unwrap().text, "familiars.name_taken");
    use cs_storage::Storage;
    let stored = cs_storage::SqliteStorage::open_default(&database)
        .unwrap()
        .load_character(id)
        .unwrap()
        .unwrap();
    let egg = stored
        .state
        .inventory
        .iter()
        .find(|slot| slot.item.serial == 91)
        .unwrap();
    assert_eq!(egg.item.count, 1);
    server.shutdown().await.unwrap();
}

#[test]
fn t_fms_01_companion_rows_validate_roles_items_and_kind_references() {
    use cs_formats::table::{NoResolver, SourceOptions, Table, compile_with_schema};
    use cs_profile::Profile;
    use cs_profile::engine::{
        companion_tables::{COMPANION_KINDS, validate_kind_references},
        engine_tables,
        items::ITEMS as ITEMS_TABLE,
        npcs::NPC_TEMPLATES,
        profile_schema,
    };

    let tables = engine_tables().unwrap();
    let profile = Profile::defaults(&profile_schema().unwrap(), &tables);
    let open = |name: &str, rows: &str| -> Result<Table, String> {
        let source = compile_with_schema(
            tables.get(name).unwrap(),
            &format!("tables/{name}.toml"),
            rows.as_bytes(),
            &NoResolver,
            &SourceOptions::default(),
        )
        .unwrap();
        profile
            .tables()
            .open(name, &source.bytes)
            .map_err(|error| error.to_string())
    };
    let kinds = open(COMPANION_KINDS, KINDS).unwrap();
    let items = open(ITEMS_TABLE, ITEMS).unwrap();
    let templates = open(NPC_TEMPLATES, "[[row]]\nid=1\nkind='npc'").unwrap();
    assert_eq!(kinds.len(), 3);
    for (name, table) in [(COMPANION_KINDS, &kinds), (ITEMS_TABLE, &items)] {
        validate_kind_references(name, name, table, |target, id| {
            Some(match target {
                COMPANION_KINDS => kinds.get(id),
                ITEMS_TABLE => items.get(id),
                NPC_TEMPLATES => templates.get(id),
                _ => None,
            })
        })
        .unwrap();
    }
    for (rows, column) in [
        (KINDS.replace("item=600\n", ""), "item"),
        (
            KINDS.replace("item=600\n", "item=600\nstances=['hold']\n"),
            "stances",
        ),
    ] {
        let error = open(COMPANION_KINDS, &rows).unwrap_err();
        assert!(error.contains(column) && error.contains("row"), "{error}");
    }
    let invalid = open(ITEMS_TABLE, &ITEMS.replace("familiar_kind=2", "familiar_kind=99")).unwrap();
    let error = validate_kind_references(ITEMS_TABLE, ITEMS_TABLE, &invalid, |target, id| {
        (target == COMPANION_KINDS).then(|| kinds.get(id))
    })
    .unwrap_err()
    .to_string();
    assert!(
        error.contains("601") && error.contains("familiar_kind"),
        "{error}"
    );
}
