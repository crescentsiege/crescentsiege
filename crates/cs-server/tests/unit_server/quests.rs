//! Quests (specs/48 §4) on the running server: the ports of `tests/zone/quests.rs`'s socket
//! tests. Quest times are UTC seconds of the harness's storage clock, so records are seeded
//! relative to it and a test steps it instead of waiting.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use cs_bot::proto::{
    ClientMessage, DialogStyle, InventoryReason, ItemDrop, NpcAnswer, NpcDialog, NpcQuestChoose,
    NpcQuestList, PartyAnswer, PartyInvite, QuestAction, QuestCode, QuestList, QuestRequest, QuestRewardKind,
    QuestStatus, QuestUpdate, QuestUpdateReason,
};
use cs_storage::{QuestRecord, QuestStatus as StoredStatus};

use super::npc_events::{NPCS, talk_content};
use super::*;

const QUESTS: &str = "
[[row]]
id=41
title='test.quest'
summary='test.summary'
giver=[{template=4}]
classes=[1]
repeat='unlimited'
max_completions=2

[[row]]
id=42
title='test.quest'
level_min=3
[[row]]
id=43
title='test.quest'
requires=[41]
[[row]]
id=44
title='test.quest'
nations=[2]
[[row]]
id=45
title='test.quest'
[[row]]
id=46
title='test.quest'
giver=[{template=4}]
repeat='cooldown'
cooldown=2
[[row]]
id=47
title='test.quest'
repeat='daily'
[[row]]
id=48
title='test.quest'
repeat='weekly'
[[row]]
id=49
title='test.quest'
giver=[{template=4}]
repeat='once'
[[row]]
id=50
title='test.quest'
auto_offer='popup'
offer_priority=8
offer_text='test.auto'
offer_close=20
[[row]]
id=51
title='test.quest'
auto_offer='start'
offer_priority=7
[[row]]
id=52
title='test.quest'
auto_offer='popup'
offer_priority=7
[[row]]
id=53
title='test.quest'
summary='test.summary'
giver=[{template=4}]
";

const STEPS: &str = "
[[row]]
quest=41
step=1
variant=0
classes=[2]
npc=4
[[row]]
quest=41
step=1
variant=1
classes=[1]
npc=4
text_offer='test.offer'
text_active='test.active'
text_ready='test.ready'
text_done='test.done'
kills=[{templates=[18], count=2},{templates=[18], count=1}]
needs=[{kind='item',item=501,count=2}]
rewards=[{kind='money',count=-5},{kind='item',item=501,count=2147483647,pick=1},{kind='experience',count=100,pick=1},{kind='item',item=502,count=1,pick=1}]
[[row]]
quest=41
step=2
variant=0
npc=4
text_active='test.second'
auto_ready=false
needs=[{kind='money',count=10,consume=false}]
[[row]]
quest=41
step=3
variant=0
npc=4
text_ready='test.third'
[[row]]
quest=42
step=1
variant=0
[[row]]
quest=43
step=1
variant=0
[[row]]
quest=44
step=1
variant=0
[[row]]
quest=45
step=1
variant=0
classes=[2]
[[row]]
quest=46
step=1
variant=0
npc=4
[[row]]
quest=47
step=1
variant=0
[[row]]
quest=48
step=1
variant=0
[[row]]
quest=49
step=1
variant=0
npc=4
text_done='test.done'
[[row]]
quest=50
step=1
variant=0
[[row]]
quest=51
step=1
variant=0
[[row]]
quest=52
step=1
variant=0
[[row]]
quest=53
step=1
variant=0
npc=4
";

const SCRIPTS: &str = "
[[row]]
quest=41
start_event=1
complete_event=3
abandon_event=5
";

const EVENTS: &str = "
[[event]]
id=1
when=[{op='quest',quest=41,status=['active'],step_min=1,step_max=1}]
do=[{op='set_var',name='started',add=1}]
[[event]]
id=3
when=[{op='quest',quest=41,status=['done']},{op='completions',quest=41,min=1}]
do=[{op='set_var',name='finished',add=1}]
[[event]]
id=5
when=[{op='quest',quest=41,status=['done','none']}]
do=[{op='set_var',name='abandoned',add=1}]
";

const RULES: &str = "
return {
    quest_reward_amount = function(character, kind, code)
        assert(kind == 'money' and code == -5)
        return 12
    end,
    carry_capacity = function() return 8 end,
    hit_chance = function() return 'normal' end,
    damage = function() return { hp = 1, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0 } end,
}
";

const CLASSES: &str = "[[row]]\nid=1\nname='test.quest'\n[[row]]\nid=2\nname='test.quest'\n[[row]]\nid=11\nline=1\nname='test.quest'";

/// The quest release of the socket suite; `settings` is appended to the quest profile values.
fn quest_content(auto_offers: bool, settings: &str) -> Content {
    let settings = format!(
        "[quests]\nnpc_more=false\nmax_active=3\n{settings}\n[party]\nshare_range=5.0\ninvite_interval=0.0"
    );
    let quests = if auto_offers {
        QUESTS.to_owned()
    } else {
        QUESTS
            .replace("auto_offer='popup'", "")
            .replace("auto_offer='start'", "")
            .replace("id=46\n", "id=46\nlist='hidden'\n")
            .replace("id=49\n", "id=49\nlist='hidden'\n")
            .replace("id=53\n", "id=53\nlist='hidden'\n")
    };
    talk_content(EVENTS, RULES, &settings, "")
        .file(
            "profile/profile.toml",
            "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks','quests_party','items']",
        )
        .file("profile/items.toml", "[ground]\nplayer_drop=true")
        .file("tables/quests.toml", &quests)
        .file("tables/quest_steps.toml", STEPS)
        .file("tables/quest_scripts.toml", SCRIPTS)
        .file(
            "tables/levels.toml",
            "[[row]]\nlevel=1\nexperience=50\n[[row]]\nlevel=2\nexperience=1000",
        )
        .file(
            "tables/items.toml",
            "[[row]]\nid=501\nname='test.item'\nweight=0\nstack_max=99\n[[row]]\nid=502\nname='test.item'\nweight=9",
        )
        .file("tables/classes.toml", CLASSES)
}

/// A quest release with only `quests` and `steps` (and `events`, `settings`) of its own.
fn small_content(events: &str, settings: &str, quests: &str, steps: &str) -> Content {
    talk_content(events, "return {}", settings, "")
        .file("tables/quests.toml", quests)
        .file("tables/quest_steps.toml", steps)
        .file("tables/classes.toml", CLASSES)
}

/// A GM character of `class` at (4, 0, 4) holding `records`.
async fn seed_player(world: &World, name: &str, class: u16, records: BTreeMap<u32, QuestRecord>) -> CharId {
    let account = world.account(name, GmLevel::GameMaster).await;
    let id = world
        .storage()
        .create_character(NewCharacter {
            account_id: account,
            world: WORLD,
            slot: 0,
            name: name.to_owned(),
            nation: 1,
            race: 1,
            class,
            appearance: vec![],
            state: CharacterState {
                zone: 1,
                position: [4.0, 0.0, 4.0],
                hp: 100,
                mp: 50,
                ..CharacterState::default()
            },
        })
        .unwrap()
        .await
        .unwrap()
        .id;
    if !records.is_empty() {
        let mut state = world.saved(id).await;
        state.events.quests = records;
        world
            .storage()
            .save_character_state(id, state)
            .unwrap()
            .await
            .unwrap();
    }
    id
}

async fn quest_world(content: Content) -> World {
    World::start_with(content, |config| {
        config.worlds[0].simulation_seed = Some(10_407);
    })
    .await
}

fn stored(status: StoredStatus, step: u8, completions: u32, completed_at: Option<u64>) -> QuestRecord {
    QuestRecord {
        status,
        step,
        variant: 0,
        counters: [0; 4],
        completions,
        started_at: None,
        completed_at,
    }
}

/// UTC seconds now, as the server's quest clock (the harness's storage clock) reads them.
fn utc_now(world: &World) -> u64 {
    u64::try_from(world.storage_now()).unwrap()
}

/// The next message that `pick` accepts; on the watchdog, the test fails naming the caller and
/// the last messages seen.
#[track_caller]
fn recv<T>(bot: &mut Bot, mut pick: impl FnMut(ServerMessage) -> Option<T>) -> impl Future<Output = T> {
    let caller = std::panic::Location::caller();
    async move {
        let mut seen = std::collections::VecDeque::new();
        timeout(WATCHDOG, async {
            loop {
                let message = bot.recv().await.unwrap();
                if seen.len() == 8 {
                    seen.pop_front();
                }
                seen.push_back(message.clone());
                if let Some(value) = pick(message) {
                    return value;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no matching message at {caller} after {seen:?}"))
    }
}

fn request(bot: &Bot, seq: u16, quest: u32, action: QuestAction, npc: Option<EntityId>, pick: Option<u8>) {
    bot.quest_request(QuestRequest {
        seq,
        action,
        quest,
        npc,
        pick,
    })
    .unwrap();
}

#[track_caller]
fn result(bot: &mut Bot, seq: Option<u16>, code: QuestCode) -> impl Future<Output = ()> + '_ {
    let caller = std::panic::Location::caller();
    let reply = recv(bot, |message| match message {
        ServerMessage::QuestResult(result) => Some(result),
        _ => None,
    });
    async move {
        let message = reply.await;
        assert_eq!(
            (message.seq, message.code),
            (seq, code),
            "{message:?} at {caller}"
        );
    }
}

#[track_caller]
fn update(bot: &mut Bot, quest: u32) -> impl Future<Output = QuestUpdate> + '_ {
    recv(bot, move |message| match message {
        ServerMessage::QuestUpdate(update) if update.record.quest == quest => Some(update),
        _ => None,
    })
}

async fn dialog(bot: &mut Bot, npc: Option<EntityId>) -> NpcDialog {
    if let Some(npc) = npc {
        bot.interact(npc).unwrap();
    }
    recv(bot, |message| match message {
        ServerMessage::NpcDialog(dialogue) => Some(dialogue),
        _ => None,
    })
    .await
}

async fn npc_quest_list(bot: &mut Bot, npc: EntityId) -> NpcQuestList {
    bot.interact(npc).unwrap();
    recv(bot, |message| match message {
        ServerMessage::NpcQuestList(list) => Some(list),
        _ => None,
    })
    .await
}

fn accept(bot: &Bot, token: u32, choice: u8, pick: Option<u8>) {
    bot.npc_answer(NpcAnswer { token, choice, pick }).unwrap();
}

/// Readiness changes from an inventory change are saved and sent on the zone's ticks: two ticks
/// around the save.
async fn settle(world: &World) {
    world.tick(1).await.unwrap();
    world.storage().list_accounts().unwrap().await.unwrap();
    world.tick(1).await.unwrap();
}

async fn records(world: &World, id: CharId) -> BTreeMap<u32, QuestRecord> {
    world.saved(id).await.events.quests
}

/// NQS-043: the start checks in order, each with its code (unknown quest, a giver's session, level,
/// requirements, nation, class); the giver's offer starts the quest at step 1 with the variant
/// whose filters fit (class 11 of line 1 takes variant 1), counters 0 and `started_at`, runs the
/// `start_event` (NQS-041) and sends `QuestUpdate { start }`; a second start is `wrong_state`;
/// more than `quests.max_active` under way is `too_many`. NQS-044: `QuestList` after entry.
#[tokio::test]
async fn nqs_043_044_start_checks_in_order_and_the_started_record() {
    let _timed = Timed::start("nqs_043");
    let world = quest_world(quest_content(false, "")).await;
    let id = seed_player(&world, "QuestSage", 11, BTreeMap::new()).await;
    let (mut sage, entity, entry) = world.join("QuestSage", id).await;
    assert_eq!(
        entry.quest_lists,
        [QuestList {
            part: 0,
            parts: 1,
            records: vec![]
        }]
    );
    let giver = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
    for (seq, quest, code) in [
        (1, 99, QuestCode::NotAllowed),
        (2, 41, QuestCode::TooFar),
        (3, 42, QuestCode::Level),
        (4, 43, QuestCode::Requirements),
        (5, 44, QuestCode::Nation),
        (6, 45, QuestCode::Class),
    ] {
        request(&sage, seq, quest, QuestAction::Start, None, None);
        result(&mut sage, Some(seq), code).await;
    }
    let before = utc_now(&world);
    let offer = dialog(&mut sage, Some(giver)).await;
    assert_eq!(
        (offer.style, offer.text.as_str(), offer.quest.unwrap().variant),
        (DialogStyle::Viewer, "test.offer", 1)
    );
    accept(&sage, offer.token, 0, None);
    let started = update(&mut sage, 41).await;
    assert_eq!(
        (
            started.reason,
            started.record.status,
            started.record.step,
            started.record.counters.as_slice()
        ),
        (QuestUpdateReason::Start, QuestStatus::Active, 1, &[0u32; 4][..])
    );
    result(&mut sage, None, QuestCode::Ok).await;
    let record = records(&world, id).await[&41];
    assert_eq!((record.variant, record.step), (1, 1));
    assert_eq!(record.started_at, Some(before), "{record:?}");
    assert_eq!(world.saved(id).await.events.vars["started"], 1);
    assert_eq!(dialog(&mut sage, Some(giver)).await.text, "test.active");
    request(&sage, 7, 41, QuestAction::Start, Some(giver), None);
    result(&mut sage, Some(7), QuestCode::WrongState).await;

    // `max_active` is 3: two more start, the fourth is refused.
    for (seq, quest, code) in [
        (8, 47, QuestCode::Ok),
        (9, 48, QuestCode::Ok),
        (10, 53, QuestCode::TooMany),
    ] {
        request(&sage, seq, quest, QuestAction::Start, Some(giver), None);
        result(&mut sage, Some(seq), code).await;
    }
    let seen = zone_barrier(&mut sage, entity).await;
    assert!(
        !seen.iter().any(
            |message| matches!(message, ServerMessage::QuestUpdate(update) if update.record.quest == 53)
        )
    );
    world.end().await;
}

/// NQS-044: at `quests.max_records` (its minimum, 64) no start, forced start, `quest_set` or GM
/// set may add a record, while a restart that reuses a record succeeds, and an abandon that
/// deletes one frees a place.
#[tokio::test]
async fn nqs_044_record_limit_refuses_one_more_record() {
    let _timed = Timed::start("nqs_044");
    let mut quests = String::new();
    let mut steps = String::new();
    let mut held = BTreeMap::new();
    for id in 200..=264 {
        writeln!(quests, "[[row]]\nid={id}\ntitle='test.quest'").unwrap();
        if id == 200 {
            writeln!(quests, "repeat='unlimited'").unwrap();
        }
        writeln!(steps, "[[row]]\nquest={id}\nstep=1\nvariant=0").unwrap();
        if id < 263 {
            held.insert(id, stored(StoredStatus::Done, 1, 1, Some(1)));
        }
    }
    let events = "
[[event]]
id=90
do=[{op='quest_start',quest=264,force=true},{op='set_var',name='forced',value=1}]
[[event]]
id=91
do=[{op='quest_set',quest=264,status='active',step=1},{op='set_var',name='set',value=1}]
";
    let world = quest_world(small_content(events, "[quests]\nmax_records=64", &quests, &steps)).await;
    let id = seed_player(&world, "QuestHoarder", 1, held).await;
    let (mut bot, _, _) = world.join("QuestHoarder", id).await;
    request(&bot, 1, 263, QuestAction::Start, None, None);
    result(&mut bot, Some(1), QuestCode::Ok).await;
    request(&bot, 2, 264, QuestAction::Start, None, None);
    result(&mut bot, Some(2), QuestCode::TooMany).await;
    assert_eq!(gm(&mut bot, "event 90").await, "event stopped");
    assert_eq!(gm(&mut bot, "event 91").await, "event stopped");
    assert!(!gm_reply(&mut bot, "quest 264 active 1").await.ok);
    let saved = world.saved(id).await.events;
    assert_eq!(saved.quests.len(), 64);
    assert!(!saved.quests.contains_key(&264));
    assert!(saved.vars.is_empty(), "{:?}", saved.vars);

    request(&bot, 3, 200, QuestAction::Start, None, None);
    result(&mut bot, Some(3), QuestCode::Ok).await;
    request(&bot, 4, 263, QuestAction::Abandon, None, None);
    result(&mut bot, Some(4), QuestCode::Ok).await;
    request(&bot, 5, 264, QuestAction::Start, None, None);
    result(&mut bot, Some(5), QuestCode::Ok).await;
    let saved = records(&world, id).await;
    assert_eq!(saved.len(), 64);
    // Steps without needs or kills are met as soon as they start.
    assert_eq!(saved[&200].status, StoredStatus::Ready);
    assert_eq!(saved[&264].status, StoredStatus::Ready);
    assert!(!saved.contains_key(&263));
    world.end().await;
}

async fn join_party(leader: &mut Bot, member: &mut Bot, name: &str) {
    leader.party_invite(PartyInvite { name: name.into() }).unwrap();
    let invite = recv(member, |message| match message {
        ServerMessage::PartyInvited(invite) => Some(invite),
        _ => None,
    })
    .await;
    member
        .party_answer(PartyAnswer {
            from: invite.from,
            accept: true,
            blocked: false,
        })
        .unwrap();
    recv(member, |message| {
        matches!(message, ServerMessage::PartyInfo(_)).then_some(())
    })
    .await;
}

/// The two `QuestCounter`s of quest 41 a credited kill sends, by index, each at 1: among
/// `read`, the messages already read from `bot`, then among the next ones.
async fn counters(bot: &mut Bot, read: Vec<ServerMessage>) {
    let mut index = 0;
    let mut counted = |message: ServerMessage| {
        if let ServerMessage::QuestCounter(counter) = message {
            assert_eq!((counter.quest, counter.index, counter.value), (41, index, 1));
            index += 1;
        }
        (index == 2).then_some(())
    };
    if read.into_iter().any(|message| counted(message).is_some()) {
        return;
    }
    recv(bot, counted).await;
}

/// NQS-045: with `quests.kill_credit = party`, a death credits the damagers and their party
/// members alive in the zone within `party.share_range` (5 m) of the victim, once each even when a
/// damager is also a party recipient; each matching kills entry of an active quest rises by 1,
/// sent as `QuestCounter` by index; a member beyond the range gets nothing. NQS-121: the counters
/// reach storage within `quests.counter_flush`.
#[tokio::test]
async fn nqs_045_kill_credit_reaches_damagers_and_party_members_in_range() {
    let _timed = Timed::start("nqs_045");
    let world = quest_world(quest_content(false, "")).await;
    let names = ["QuestSage", "QuestWarden", "QuestAlly", "QuestScout"];
    let mut ids = Vec::new();
    for name in names {
        let record = QuestRecord {
            variant: 1,
            ..stored(StoredStatus::Active, 1, 0, None)
        };
        ids.push(seed_player(&world, name, 11, BTreeMap::from([(41, record)])).await);
    }
    let (mut sage, sage_entity, entry) = world.join(names[0], ids[0]).await;
    let monster = entry.npcs().find(|npc| npc.template == 18).unwrap().id;
    let (mut warden, warden_entity, _) = world.join(names[1], ids[1]).await;
    let (mut ally, _, _) = world.join(names[2], ids[2]).await;
    let (mut scout, scout_entity, _) = world.join(names[3], ids[3]).await;
    join_party(&mut sage, &mut warden, names[1]).await;
    join_party(&mut sage, &mut ally, names[2]).await;
    join_party(&mut sage, &mut scout, names[3]).await;
    gm(&mut scout, "goto 1 16 4").await;
    for attacker in [sage_entity, warden_entity] {
        world
            .zone(CombatTestCommand::Strike {
                attacker,
                target: monster,
            })
            .await;
    }
    sage.send(ClientMessage::Target(cs_bot::proto::Target {
        target: Some(monster),
    }))
    .unwrap();
    // The zone sends the kill's counters on its own, once their commit is done, and that can be
    // before the session has passed on the GM reply: the messages read while waiting for the
    // reply count too.
    sage.gm_command("kill").unwrap();
    let mut before_reply = until(&mut sage, |message| matches!(message, ServerMessage::GmResult(_))).await;
    match before_reply.pop() {
        Some(ServerMessage::GmResult(result)) => assert!(result.ok, "{result:?}"),
        other => panic!("{other:?}"),
    }
    counters(&mut sage, before_reply).await;
    counters(&mut warden, Vec::new()).await;
    counters(&mut ally, Vec::new()).await;
    let seen = zone_barrier(&mut scout, scout_entity).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::QuestCounter(_))),
        "{seen:?}"
    );
    // NQS-121: counters are written within `quests.counter_flush` (10 s) of the change. Each
    // credited character once: the counters stand at 1, not 2.
    world.advance(Duration::from_secs(11)).await.unwrap();
    world.tick(1).await.unwrap();
    for (index, id) in ids.iter().enumerate() {
        let expected = if index == 3 { [0; 4] } else { [1, 1, 0, 0] };
        let saved = records(&world, *id).await[&41];
        assert_eq!(saved.counters, expected, "{}", names[index]);
    }
    world.end().await;
}

/// NQS-046, NQS-047, NQS-048, NQS-052: an inventory change that meets the needs makes the step
/// `ready`, one that unmeets them `unready`; the ready step's dialogue is a `viewer_pick` with the
/// ready text; a completion checks the pick (`choose`), the free places (`no_space`), the weight
/// (`too_heavy`), the money limit (`money_limit`) and the step's NPC (`too_far`); a failed commit
/// changes nothing; a completion takes the needs and gives the picked reward and the rule's
/// amount, sending the inventory, level, stats, quest, reward and result in that order; a step
/// without `auto_ready` completes only when its needs are met; the last step makes the quest
/// `done` and runs its `complete_event`. `QuestRequest check` is evaluated once per second.
#[tokio::test]
async fn nqs_046_047_048_052_requirements_hand_in_and_quest_dialogues() {
    let _timed = Timed::start("nqs_047");
    let world = quest_world(quest_content(false, "")).await;
    let record = QuestRecord {
        variant: 1,
        counters: [2, 1, 0, 0],
        ..stored(StoredStatus::Active, 1, 0, None)
    };
    let id = seed_player(&world, "QuestSage", 11, BTreeMap::from([(41, record)])).await;
    let (mut sage, sage_entity, entry) = world.join("QuestSage", id).await;
    let giver = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
    let monster = entry.npcs().find(|npc| npc.template == 18).unwrap().id;
    let active = dialog(&mut sage, Some(giver)).await;
    assert_eq!((active.text.as_str(), active.choices.len()), ("test.active", 0));
    gm(&mut sage, "give 501 2").await;
    settle(&world).await;
    let ready = update(&mut sage, 41).await;
    assert_eq!(
        (ready.reason, ready.record.status),
        (QuestUpdateReason::Ready, QuestStatus::Ready)
    );
    let ready = dialog(&mut sage, Some(giver)).await;
    assert_eq!(
        (ready.style, ready.text.as_str(), ready.choices.len()),
        (DialogStyle::ViewerPick, "test.ready", 1)
    );
    for (seq, pick, code) in [
        (9, Some(0), QuestCode::Choose),
        (90, Some(1), QuestCode::NoSpace),
        (91, Some(3), QuestCode::TooHeavy),
    ] {
        request(&sage, seq, 41, QuestAction::Complete, Some(giver), pick);
        result(&mut sage, Some(seq), code).await;
    }
    gm(&mut sage, "money 1000000000000").await;
    request(&sage, 92, 41, QuestAction::Complete, Some(giver), Some(2));
    result(&mut sage, Some(92), QuestCode::MoneyLimit).await;
    gm(&mut sage, "money 0").await;

    // Dropping one of the needed items makes the step unready.
    sage.request_inventory().unwrap();
    let slot = recv(&mut sage, |message| match message {
        ServerMessage::Inventory(value) => value.slots.into_iter().find(|slot| slot.inst.item == 501),
        _ => None,
    })
    .await;
    sage.drop_item(ItemDrop {
        seq: 10,
        at: slot.pos,
        serial: slot.inst.serial,
        count: 1,
    })
    .unwrap();
    let code = recv(&mut sage, |message| match message {
        ServerMessage::ItemResult(result) if result.seq == 10 => Some(result.code),
        _ => None,
    })
    .await;
    assert_eq!(code, cs_bot::proto::ItemCode::Ok);
    settle(&world).await;
    let unready = update(&mut sage, 41).await;
    assert_eq!(
        (unready.reason, unready.record.status),
        (QuestUpdateReason::Unready, QuestStatus::Active)
    );
    request(&sage, 11, 41, QuestAction::Check, None, None);
    result(&mut sage, Some(11), QuestCode::Requirements).await;
    // Within the second: answered `ok` without work.
    request(&sage, 12, 41, QuestAction::Check, None, None);
    result(&mut sage, Some(12), QuestCode::Ok).await;
    gm(&mut sage, "give 501 1").await;
    settle(&world).await;
    assert_eq!(update(&mut sage, 41).await.reason, QuestUpdateReason::Ready);
    request(&sage, 13, 41, QuestAction::Complete, Some(monster), Some(2));
    result(&mut sage, Some(13), QuestCode::TooFar).await;

    // A commit that fails (the character's row is gone) leaves everything as it was.
    world.storage().delete_character(id).unwrap().await.unwrap();
    request(&sage, 14, 41, QuestAction::Complete, Some(giver), Some(2));
    result(&mut sage, Some(14), QuestCode::Failed).await;
    world
        .storage()
        .restore_character(id, Some(0))
        .unwrap()
        .await
        .unwrap();
    let after_failure = world.saved(id).await;
    assert_eq!(after_failure.events.quests[&41].step, 1);
    assert_eq!((after_failure.money, after_failure.experience), (0, 0));

    request(&sage, 15, 41, QuestAction::Complete, Some(giver), Some(2));
    let mut order = Vec::new();
    recv(&mut sage, |message| match message {
        ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Quest => {
            order.push("inventory");
            None
        }
        ServerMessage::LevelChange(change) if change.id == sage_entity => {
            order.push("level");
            None
        }
        ServerMessage::SelfStats(_) => {
            order.push("stats");
            None
        }
        ServerMessage::QuestUpdate(update) if update.reason == QuestUpdateReason::Step => {
            assert_eq!(
                (update.record.step, update.record.status),
                (2, QuestStatus::Active)
            );
            order.push("quest");
            None
        }
        ServerMessage::QuestReward(reward) => {
            assert_eq!(
                reward
                    .rewards
                    .iter()
                    .map(|entry| (entry.kind, entry.count))
                    .collect::<Vec<_>>(),
                [(QuestRewardKind::Money, 12), (QuestRewardKind::Experience, 100)]
            );
            order.push("reward");
            None
        }
        ServerMessage::QuestResult(result) => {
            assert_eq!((result.seq, result.code), (Some(15), QuestCode::Ok));
            Some(())
        }
        _ => None,
    })
    .await;
    assert_eq!(order, ["inventory", "level", "stats", "quest", "reward"]);
    let committed = world.saved(id).await;
    assert_eq!(committed.money, 12);
    assert_eq!(committed.events.quests[&41].step, 2);
    assert!(!committed.inventory.iter().any(|slot| slot.item.item == 501));

    // Step 2 has no `auto_ready`: its money need is tested at completion and not consumed.
    let manual = dialog(&mut sage, Some(giver)).await;
    assert_eq!((manual.text.as_str(), manual.choices.len()), ("test.second", 1));
    gm(&mut sage, "money 0").await;
    accept(&sage, manual.token, 0, None);
    result(&mut sage, None, QuestCode::Requirements).await;
    gm(&mut sage, "money 12").await;
    request(&sage, 16, 41, QuestAction::Complete, Some(giver), None);
    assert_eq!(update(&mut sage, 41).await.record.step, 3);
    result(&mut sage, Some(16), QuestCode::Ok).await;
    let last = dialog(&mut sage, Some(giver)).await;
    assert_eq!(last.text, "test.third");
    accept(&sage, last.token, 0, None);
    assert_eq!(update(&mut sage, 41).await.reason, QuestUpdateReason::Complete);
    result(&mut sage, None, QuestCode::Ok).await;
    let done = world.saved(id).await;
    assert_eq!(done.money, 12);
    assert_eq!(done.events.quests[&41].completions, 1);
    assert_eq!(done.events.vars["finished"], 1);
    // An unlimited quest offers itself again at step 1.
    let offer = dialog(&mut sage, Some(giver)).await;
    assert_eq!(
        (offer.text.as_str(), offer.quest.unwrap().step),
        ("test.offer", 1)
    );
    world.end().await;
}

/// NQS-041, NQS-050, NQS-051: the automatic offers after entry, a completion and a level, in
/// priority order and once per login (`popup` with its text and `close_after`; `start` at once);
/// an abandon keeps a record with completions as `done` (`deleted` false) and deletes one
/// without (`deleted` true), running `abandon_event`; `start_event` and the repeat rules of the
/// restarts. NQS-048: a `done` quest's dialogue shows `text_done` without choices.
#[tokio::test]
async fn nqs_041_050_051_hooks_abandon_and_automatic_offers() {
    let _timed = Timed::start("nqs_051");
    let world = quest_world(quest_content(true, "")).await;
    let now = utc_now(&world);
    let id = seed_player(
        &world,
        "QuestRanger",
        11,
        BTreeMap::from([
            (41, stored(StoredStatus::Done, 3, 1, Some(now - 1))),
            (47, stored(StoredStatus::Done, 1, 1, Some(now - 86_400))),
            (48, stored(StoredStatus::Done, 1, 1, Some(now - 604_800))),
            (49, stored(StoredStatus::Done, 1, 1, Some(now - 604_800))),
            (53, stored(StoredStatus::Done, 1, 1, Some(now - 604_800))),
        ]),
    )
    .await;
    let (mut bot, entity, entry) = world.join("QuestRanger", id).await;
    assert_eq!(
        entry.quest_lists[0]
            .records
            .iter()
            .map(|record| record.quest)
            .collect::<Vec<_>>(),
        [41, 47, 48, 49, 53],
    );
    let giver = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
    // After entry: the highest priority offer (50) as a popup with its text and close time.
    let offered = dialog(&mut bot, None).await;
    assert_eq!(
        (offered.style, offered.text.as_str(), offered.close_after),
        (DialogStyle::Popup, "test.auto", Some(20))
    );
    assert_eq!(offered.quest.unwrap().quest, 50);
    accept(&bot, offered.token, 1, None);

    let list = npc_quest_list(&mut bot, giver).await;
    assert_eq!(
        list.quests
            .iter()
            .map(|quest| (quest.quest, quest.status))
            .collect::<Vec<_>>(),
        [
            (41, Some(QuestStatus::Done)),
            (46, None),
            (49, Some(QuestStatus::Done))
        ]
    );
    bot.npc_quest_choose(NpcQuestChoose {
        npc: giver,
        quest: 49,
    })
    .unwrap();
    let done = dialog(&mut bot, None).await;
    assert_eq!(
        (done.style, done.text.as_str(), done.quest.unwrap().quest),
        (DialogStyle::Viewer, "test.done", 49)
    );
    assert!(done.choices.is_empty());

    npc_quest_list(&mut bot, giver).await;
    bot.npc_quest_choose(NpcQuestChoose {
        npc: giver,
        quest: 41,
    })
    .unwrap();
    let repeat = dialog(&mut bot, None).await;
    assert_eq!(
        (
            repeat.style,
            repeat.text.as_str(),
            repeat.quest.unwrap().step,
            repeat.choices.len()
        ),
        (DialogStyle::Viewer, "test.offer", 1, 1)
    );
    accept(&bot, repeat.token, 0, None);
    // A restart keeps the completions.
    assert_eq!(update(&mut bot, 41).await.record.completions, 1);
    result(&mut bot, None, QuestCode::Ok).await;
    request(&bot, 1, 41, QuestAction::Abandon, None, None);
    let abandoned = update(&mut bot, 41).await;
    assert_eq!(
        (abandoned.reason, abandoned.record.status, abandoned.deleted),
        (QuestUpdateReason::Abandon, QuestStatus::Done, false)
    );
    result(&mut bot, Some(1), QuestCode::Ok).await;
    let vars = world.saved(id).await.events.vars;
    assert_eq!((vars.get("started"), vars.get("abandoned")), (Some(&1), Some(&1)));

    request(&bot, 2, 46, QuestAction::Start, Some(giver), None);
    assert_eq!(update(&mut bot, 46).await.record.status, QuestStatus::Ready);
    result(&mut bot, Some(2), QuestCode::Ok).await;
    request(&bot, 3, 46, QuestAction::Abandon, None, None);
    let deleted = update(&mut bot, 46).await;
    assert!(deleted.deleted, "{deleted:?}");
    result(&mut bot, Some(3), QuestCode::Ok).await;
    assert!(!records(&world, id).await.contains_key(&46));
    request(&bot, 4, 46, QuestAction::Start, Some(giver), None);
    update(&mut bot, 46).await;
    result(&mut bot, Some(4), QuestCode::Ok).await;
    // A completion is a trigger: quest 51 (`start`) starts at once.
    request(&bot, 5, 46, QuestAction::Complete, Some(giver), None);
    update(&mut bot, 46).await;
    result(&mut bot, Some(5), QuestCode::Ok).await;
    assert_eq!(update(&mut bot, 51).await.reason, QuestUpdateReason::Start);
    request(&bot, 6, 46, QuestAction::Start, Some(giver), None);
    result(&mut bot, Some(6), QuestCode::Cooldown).await;
    for (seq, quest) in [(7, 47), (8, 48)] {
        request(&bot, seq, quest, QuestAction::Start, None, None);
        assert_eq!(update(&mut bot, quest).await.record.completions, 1);
        result(&mut bot, Some(seq), QuestCode::Ok).await;
    }
    request(&bot, 88, 50, QuestAction::Start, None, None);
    result(&mut bot, Some(88), QuestCode::TooMany).await;
    request(&bot, 9, 49, QuestAction::Start, None, None);
    result(&mut bot, Some(9), QuestCode::WrongState).await;
    // 50 was offered since login, so the next completion offers 52.
    request(&bot, 10, 51, QuestAction::Complete, None, None);
    update(&mut bot, 51).await;
    result(&mut bot, Some(10), QuestCode::Ok).await;
    let next = dialog(&mut bot, None).await;
    assert_eq!(next.quest.unwrap().quest, 52);
    accept(&bot, next.token, 1, None);
    // `max_completions` 2 ends the repeating.
    gm(&mut bot, "quest 41 ready 3").await;
    request(&bot, 11, 41, QuestAction::Complete, Some(giver), None);
    assert_eq!(update(&mut bot, 41).await.record.completions, 2);
    result(&mut bot, Some(11), QuestCode::Ok).await;
    request(&bot, 12, 41, QuestAction::Start, Some(giver), None);
    result(&mut bot, Some(12), QuestCode::WrongState).await;
    // Everything was offered once: no further offer.
    let seen = zone_barrier(&mut bot, entity).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::NpcDialog(_))),
        "{seen:?}"
    );
    world.end().await;
}

/// NQS-040: a `giver` entry counts only when its `classes` (also by class line) and `nations` fit
/// the character; the list is in `list_order`, then id; a `QuestRequest start` of a quest whose
/// giver entries do not fit the character answers `too_far`. NQS-005 and NQS-048: the list holds
/// at most 32 distinct quests (an `available` one and `done` hand-ins among them); a `done`
/// quest's dialogue shows its last step's `text_done` with no choices, and the list is consumed.
#[tokio::test]
async fn nqs_040_giver_filters_list_order_and_terminal_dialogues() {
    let _timed = Timed::start("nqs_040");
    let quests = "
[[row]]
id=90
title='test.quest'
list_order=10
giver=[{template=4,classes=[1],nations=[1]}]
[[row]]
id=91
title='test.quest'
list_order=4
giver=[{template=4,classes=[1],nations=[2]},{template=16,classes=[1],nations=[1]}]
[[row]]
id=92
title='test.quest'
list_order=5
giver=[{template=4,classes=[2],nations=[1]},{template=4,classes=[1],nations=[2]}]
[[row]]
id=93
title='test.quest'
list_order=5
giver=[{template=4,classes=[1],nations=[1]},{template=4}]
[[row]]
id=94
title='test.quest'
list_order=4
giver=[{template=4}]
[[row]]
id=95
title='test.quest'
list_order=5
giver=[{template=4}]
";
    let mut steps = String::new();
    for id in 90..=95 {
        writeln!(
            steps,
            "[[row]]\nquest={id}\nstep=1\nvariant=0\ntext_done='test.done'"
        )
        .unwrap();
    }
    let world = quest_world(small_content(
        "",
        "[quests]\nnpc_more=false\nnpc_list_done=false",
        quests,
        &steps,
    ))
    .await;
    let id = seed_player(
        &world,
        "Specialist",
        11,
        BTreeMap::from([
            (91, stored(StoredStatus::Available, 1, 0, None)),
            (94, stored(StoredStatus::Done, 1, 1, Some(1))),
        ]),
    )
    .await;
    let (mut bot, _, entry) = world.join("Specialist", id).await;
    let giver = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
    let list = npc_quest_list(&mut bot, giver).await;
    assert_eq!(
        list.quests.iter().map(|row| row.quest).collect::<Vec<_>>(),
        [93, 95, 90]
    );
    request(&bot, 1, 91, QuestAction::Start, Some(giver), None);
    result(&mut bot, Some(1), QuestCode::TooFar).await;
    world.end().await;

    // The terminal routing and the list limit.
    let mut quests = String::from(
        "
[[row]]
id=100
title='test.quest'
giver=[{template=4},{template=4}]
[[row]]
id=101
title='test.quest'
giver=[{template=16}]
[[row]]
id=104
title='test.quest'
giver=[{template=16}]
repeat='unlimited'
max_completions=1
",
    );
    let mut steps = String::from(
        "
[[row]]
quest=100
step=1
variant=0
text_offer='test.offer'
[[row]]
quest=101
step=1
variant=0
npc=16
text_done='test.active'
[[row]]
quest=101
step=2
variant=0
npc=16
text_done='test.second'
[[row]]
quest=101
step=2
variant=1
npc=4
text_done='test.third'
[[row]]
quest=104
step=1
variant=0
[[row]]
quest=104
step=2
variant=0
text_done='test.done'
",
    );
    for quest in (110..=141).rev() {
        writeln!(
            quests,
            "[[row]]\nid={quest}\ntitle='test.quest'\ngiver=[{{template=4}}]"
        )
        .unwrap();
        writeln!(
            steps,
            "[[row]]\nquest={quest}\nstep=1\nvariant=0\ntext_done='test.done'"
        )
        .unwrap();
    }
    let world = quest_world(small_content("", "[quests]\nnpc_more=false", &quests, &steps)).await;
    let now = utc_now(&world);
    let mut held = BTreeMap::from([
        (100, stored(StoredStatus::Available, 1, 0, None)),
        (
            101,
            QuestRecord {
                variant: 1,
                ..stored(StoredStatus::Done, 2, 1, Some(now))
            },
        ),
        (104, stored(StoredStatus::Done, 1, 1, Some(now))),
    ]);
    held.extend((110..=141).map(|quest| (quest, stored(StoredStatus::Done, 1, 1, Some(now)))));
    let id = seed_player(&world, "QuestArchivist", 1, held).await;
    let (mut bot, entity, entry) = world.join("QuestArchivist", id).await;
    let hand_in = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
    let other = entry.npcs().find(|npc| npc.template == 16).unwrap().id;
    let list = npc_quest_list(&mut bot, hand_in).await;
    let expected: Vec<_> = [100, 101].into_iter().chain(110..140).collect();
    assert_eq!(
        list.quests.iter().map(|quest| quest.quest).collect::<Vec<_>>(),
        expected
    );
    // Beyond the 32 sent: ignored.
    bot.npc_quest_choose(NpcQuestChoose {
        npc: hand_in,
        quest: 140,
    })
    .unwrap();
    let seen = zone_barrier(&mut bot, entity).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::NpcDialog(_))),
        "{seen:?}"
    );
    let choice = NpcQuestChoose {
        npc: hand_in,
        quest: 101,
    };
    bot.npc_quest_choose(choice.clone()).unwrap();
    let done = dialog(&mut bot, None).await;
    let quest = done.quest.unwrap();
    assert_eq!((quest.quest, quest.step, quest.variant), (101, 2, 1));
    assert_eq!(
        (done.style, done.text.as_str()),
        (DialogStyle::Viewer, "test.third")
    );
    assert!(done.choices.is_empty());
    bot.npc_quest_choose(choice).unwrap();
    let seen = zone_barrier(&mut bot, entity).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::NpcDialog(_))),
        "{seen:?}"
    );
    // The one relevant quest of the other NPC opens at once: its last step's `text_done`.
    let done = dialog(&mut bot, Some(other)).await;
    assert_eq!(done.quest.map(|quest| (quest.quest, quest.step)), Some((104, 2)));
    assert_eq!(
        (done.style, done.text.as_str()),
        (DialogStyle::Viewer, "test.done")
    );
    assert!(done.choices.is_empty());
    world.end().await;
}

/// NQS-043, NQS-049 on the stepped storage clock: `started_at` and `completed_at` are the
/// storage clock's seconds; a `daily` quest refuses a start (`cooldown`) until the next reset hour
/// after `completed_at` and accepts one at that second; a `cooldown` quest likewise until
/// `completed_at` + `cooldown`.
#[tokio::test]
async fn nqs_043_049_quest_times_and_repeats_follow_the_stepped_storage_clock() {
    let _timed = Timed::start("nqs_049_clock");
    let world = quest_world(quest_content(false, "")).await;
    let now = utc_now(&world);
    let id = seed_player(
        &world,
        "QuestTimer",
        1,
        BTreeMap::from([(47, stored(StoredStatus::Done, 1, 1, Some(now)))]),
    )
    .await;
    let (mut bot, _, entry) = world.join("QuestTimer", id).await;
    let giver = entry.npcs().find(|npc| npc.template == 4).unwrap().id;

    // Daily, reset hour 0: open at the first midnight UTC after the seeded completion.
    let reset = now + 86_400 - now % 86_400;
    world.advance(Duration::from_secs(reset - now - 1)).await.unwrap();
    request(&bot, 1, 47, QuestAction::Start, None, None);
    result(&mut bot, Some(1), QuestCode::Cooldown).await;
    world.advance(Duration::from_secs(1)).await.unwrap();
    assert_eq!(utc_now(&world), reset);
    request(&bot, 2, 47, QuestAction::Start, None, None);
    assert_eq!(update(&mut bot, 47).await.reason, QuestUpdateReason::Start);
    result(&mut bot, Some(2), QuestCode::Ok).await;
    assert_eq!(records(&world, id).await[&47].started_at, Some(reset));

    // Cooldown 2 s from the completion, which is the clock's second 5 s after the start. The
    // giver's dialogue is open for the requests that name it.
    bot.interact(giver).unwrap();
    recv(&mut bot, |message| {
        matches!(
            message,
            ServerMessage::NpcQuestList(_) | ServerMessage::NpcDialog(_)
        )
        .then_some(())
    })
    .await;
    request(&bot, 3, 46, QuestAction::Start, Some(giver), None);
    update(&mut bot, 46).await;
    result(&mut bot, Some(3), QuestCode::Ok).await;
    assert_eq!(records(&world, id).await[&46].started_at, Some(reset));
    world.advance(Duration::from_secs(5)).await.unwrap();
    request(&bot, 4, 46, QuestAction::Complete, Some(giver), None);
    let done = update(&mut bot, 46).await;
    assert_eq!(
        (done.record.status, done.record.completed_at),
        (QuestStatus::Done, Some(reset + 5))
    );
    result(&mut bot, Some(4), QuestCode::Ok).await;
    assert_eq!(records(&world, id).await[&46].completed_at, Some(reset + 5));
    world.advance(Duration::from_secs(1)).await.unwrap();
    request(&bot, 5, 46, QuestAction::Start, Some(giver), None);
    result(&mut bot, Some(5), QuestCode::Cooldown).await;
    world.advance(Duration::from_secs(1)).await.unwrap();
    request(&bot, 6, 46, QuestAction::Start, Some(giver), None);
    update(&mut bot, 46).await;
    result(&mut bot, Some(6), QuestCode::Ok).await;
    assert_eq!(records(&world, id).await[&46].started_at, Some(reset + 7));
    world.end().await;
}

/// The `state` an `EntityState` about `id` carries, from the next one.
#[track_caller]
fn entity_state(bot: &mut Bot, id: EntityId) -> impl Future<Output = u32> + '_ {
    recv(bot, move |message| match message {
        ServerMessage::EntityState(state) if state.id == id => Some(state.state),
        _ => None,
    })
}

/// A GM command's reply text and the `state` of the `EntityState` about `id` it causes, in either order.
async fn gm_state(bot: &mut Bot, line: &str, id: EntityId) -> (String, u32) {
    bot.gm_command(line).unwrap();
    let (mut reply, mut state) = (None, None);
    let (result, state) = recv(bot, move |message| {
        match message {
            ServerMessage::GmResult(result) => reply = Some(result),
            ServerMessage::EntityState(entity) if entity.id == id => state = Some(entity.state),
            _ => {}
        }
        reply.clone().zip(state)
    })
    .await;
    assert!(result.ok, "{line}: {result:?}");
    (result.text, state)
}

/// NQS-070 (Q-1667, Q-1669, MSG-010): `entities.quest_state_bits` sets each row's bit while the player's record of
/// its quest has the row's status name: on entering (`EnterWorld.self_state.flags` and the spawn the view gets)
/// and on every record change (start, GM set, deletion), with `EntityState` to the viewer and to the player itself.
/// Other bits (here `sitting`) stay; a quest that is not in the content never matches; each row keeps its own bit.
#[tokio::test]
async fn nqs_070_quest_state_bits_follow_the_record_on_entry_and_change() {
    use cs_bot::proto::entity_state_bits::SITTING;
    const ACTIVE_60: u32 = 1 << 16;
    const DONE_61: u32 = 1 << 17;
    const UNKNOWN: u32 = 1 << 18;
    const DONE_60: u32 = 1 << 19;
    const QUEST_BITS: u32 = ACTIVE_60 | DONE_61 | UNKNOWN | DONE_60;
    let _timed = Timed::start("nqs_070");
    let quests = "[[row]]\nid=60\ntitle='test.quest'\n[[row]]\nid=61\ntitle='test.quest'";
    let steps =
        "[[row]]\nquest=60\nstep=1\nvariant=0\nauto_ready=false\n[[row]]\nquest=61\nstep=1\nvariant=0";
    let content = small_content("", "", quests, steps)
        .file(
            "profile/profile.toml",
            "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks','quests_party','entities']",
        )
        .file(
            "profile/entities/entities.toml",
            "quest_state_bits = [{ bit = 16, quest = 60, status = 'active' }, \
             { bit = 17, quest = 61, status = 'done' }, { bit = 18, quest = 999, status = 'active' }, \
             { bit = 19, quest = 60, status = 'done' }]",
        );
    let world = quest_world(content).await;
    let id = seed_player(
        &world,
        "QuestBearer",
        1,
        BTreeMap::from([
            (61, stored(StoredStatus::Done, 1, 1, Some(1))),
            (999, stored(StoredStatus::Active, 1, 0, None)),
        ]),
    )
    .await;
    let viewer_id = seed_player(&world, "QuestViewer", 1, BTreeMap::new()).await;

    // Entering: the player's own flags and its spawn carry the record's bit, and only that one.
    let (mut world_bot, _) = world.world_session("QuestBearer").await;
    let entered = world_bot.select_character(id.0).await.unwrap();
    assert_eq!(entered.self_state.flags & QUEST_BITS, DONE_61);
    let mut bearer = world_bot;
    bearer.zone_ready(entered.zone).await.unwrap();
    let entity = entered.entity;
    let (mut viewer, _, entry) = world.join("QuestViewer", viewer_id).await;
    let spawn = entry.entities.iter().find(|spawn| spawn.id == entity).unwrap();
    assert_eq!(spawn.state & QUEST_BITS, DONE_61);
    // The bits that are not quest bits (whatever entry gives) stay through every change.
    let other = (spawn.state & !QUEST_BITS) | SITTING;

    bearer
        .send(ClientMessage::Posture(cs_bot::proto::Posture { sitting: true }))
        .unwrap();
    assert_eq!(entity_state(&mut viewer, entity).await, other | DONE_61);
    assert_eq!(entity_state(&mut bearer, entity).await, other | DONE_61);

    // Changing into the status sets the bit, for the view and the player.
    request(&bearer, 1, 60, QuestAction::Start, None, None);
    assert_eq!(update(&mut bearer, 60).await.record.status, QuestStatus::Active);
    let expected = other | DONE_61 | ACTIVE_60;
    assert_eq!(entity_state(&mut bearer, entity).await, expected);
    assert_eq!(entity_state(&mut viewer, entity).await, expected);

    // Changing away clears it; the row on the same quest's other status sets its own bit.
    let expected = other | DONE_61 | DONE_60;
    assert_eq!(
        gm_state(&mut bearer, "quest 60 done 1", entity).await,
        ("Quest updated".to_owned(), expected)
    );
    assert_eq!(entity_state(&mut viewer, entity).await, expected);

    // Deleting the record clears its bits.
    let expected = other | DONE_61;
    assert_eq!(
        gm_state(&mut bearer, "quest 60 none", entity).await,
        ("Quest updated".to_owned(), expected)
    );
    assert_eq!(entity_state(&mut viewer, entity).await, expected);
    world.end().await;
}

/// The quest replies among `seen`, in order: the completion's `InventoryUpdate { quest }`,
/// `LevelChange`, `SelfStats`, each `QuestUpdate` and `QuestCounter`, `QuestReward` and every
/// `QuestResult` with its seq and code.
fn quest_replies(seen: &[ServerMessage]) -> Vec<String> {
    seen.iter()
        .filter_map(|message| match message {
            ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Quest => {
                Some("inventory".to_owned())
            }
            ServerMessage::LevelChange(_) => Some("level".to_owned()),
            ServerMessage::SelfStats(_) => Some("stats".to_owned()),
            ServerMessage::QuestUpdate(update) => Some(format!(
                "update {} {:?} {:?} {}",
                update.record.quest, update.reason, update.record.status, update.deleted
            )),
            ServerMessage::QuestCounter(counter) => Some(format!("counter {}", counter.quest)),
            ServerMessage::QuestReward(reward) => Some(format!("reward {}", reward.quest)),
            ServerMessage::QuestResult(result) => Some(format!("result {:?} {:?}", result.seq, result.code)),
            _ => None,
        })
        .collect()
}

/// Sends a `QuestRequest` once everything before it has been read; the quest replies through its
/// `QuestResult` and up to a zone round trip after it.
async fn quest_exchange(
    bot: &mut Bot,
    entity: EntityId,
    seq: u16,
    (quest, action): (u32, QuestAction),
    npc: Option<EntityId>,
    pick: Option<u8>,
) -> Vec<String> {
    zone_barrier(bot, entity).await;
    request(bot, seq, quest, action, npc, pick);
    let mut seen = until(
        bot,
        |message| matches!(message, ServerMessage::QuestResult(result) if result.seq == Some(seq)),
    )
    .await;
    seen.extend(zone_barrier(bot, entity).await);
    quest_replies(&seen)
}

/// T-MSG-52 (MSG-062, the note "48, order of replies"): each `QuestRequest` action (start,
/// check, complete, abandon), accepted and refused, gets exactly one `QuestResult` carrying its
/// `seq`, after the updates it caused: an accepted completion sends `InventoryUpdate { quest }`,
/// `LevelChange`, `SelfStats`, `QuestUpdate`, `QuestReward`, then the result, after its storage
/// commit; a refusal changes nothing and gets the result alone.
#[tokio::test]
async fn t_msg_52_each_quest_request_gets_one_result_with_its_seq_after_its_updates() {
    use QuestAction::{Abandon, Check, Complete, Start};
    let _timed = Timed::start("t_msg_52");
    let world = quest_world(quest_content(false, "")).await;
    let record = QuestRecord {
        variant: 1,
        counters: [2, 1, 0, 0],
        ..stored(StoredStatus::Active, 1, 0, None)
    };
    let id = seed_player(&world, "QuestSage", 11, BTreeMap::from([(41, record)])).await;
    let (mut sage, entity, entry) = world.join("QuestSage", id).await;
    let giver = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
    let bot = &mut sage;

    // Start: refused (level 3 needed), then accepted (a step with no needs is met at its start,
    // NQS-043, NQS-046, so the started record is already `ready`).
    assert_eq!(
        quest_exchange(bot, entity, 1, (42, Start), None, None).await,
        ["result Some(1) Level"]
    );
    assert_eq!(
        quest_exchange(bot, entity, 2, (47, Start), None, None).await,
        ["update 47 Start Ready false", "result Some(2) Ok"]
    );
    // Check: refused (41's items are missing), then accepted.
    assert_eq!(
        quest_exchange(bot, entity, 3, (41, Check), None, None).await,
        ["result Some(3) Requirements"]
    );
    assert_eq!(
        quest_exchange(bot, entity, 4, (47, Check), None, None).await,
        ["result Some(4) Ok"]
    );
    // Complete: refused (41 is not ready), then 47 accepted (no rewards).
    assert_eq!(
        quest_exchange(bot, entity, 5, (41, Complete), Some(giver), Some(2)).await,
        ["result Some(5) WrongState"]
    );
    assert_eq!(
        quest_exchange(bot, entity, 6, (47, Complete), None, None).await,
        ["update 47 Complete Done false", "reward 47", "result Some(6) Ok"]
    );

    // 41 made ready: a refused pick, then the completion with every update of the note.
    gm(bot, "give 501 2").await;
    settle(&world).await;
    assert_eq!(update(bot, 41).await.reason, QuestUpdateReason::Ready);
    let session = dialog(bot, Some(giver)).await;
    assert_eq!(session.style, DialogStyle::ViewerPick);
    let before = world.saved(id).await;
    assert_eq!(
        quest_exchange(bot, entity, 7, (41, Complete), Some(giver), Some(0)).await,
        ["result Some(7) Choose"]
    );
    assert_eq!(world.saved(id).await, before);
    assert_eq!(
        quest_exchange(bot, entity, 8, (41, Complete), Some(giver), Some(2)).await,
        [
            "inventory",
            "level",
            "stats",
            "update 41 Step Active false",
            "reward 41",
            "result Some(8) Ok"
        ]
    );
    let committed = world.saved(id).await;
    assert_eq!((committed.money, committed.events.quests[&41].step), (12, 2));

    // Abandon: accepted (41 has no completions, so its record is deleted), then refused (no
    // record any more).
    assert_eq!(
        quest_exchange(bot, entity, 9, (41, Abandon), None, None).await,
        ["update 41 Abandon Active true", "result Some(9) Ok"]
    );
    assert_eq!(
        quest_exchange(bot, entity, 10, (41, Abandon), None, None).await,
        ["result Some(10) WrongState"]
    );
    assert!(!records(&world, id).await.contains_key(&41));
    drop(sage);
    world.end().await;
}

/// NQS-005: with `quests.npc_first = 'pending'` an `auto` NPC lists its quests first only when
/// the character holds a `ready` quest whose current step names that NPC: Ready at NPC 16, talking
/// to 16 opens its quest at once (one quest, `npc_more` false); Ready at NPC 4 only, talking to 16
/// goes to its other talk. A `talk = quests` NPC with `talk_arg` 0 has no other talk, so `more`
/// is off whatever `npc_more` says and its single quest opens at once.
#[tokio::test]
async fn nqs_005_pending_first_needs_a_ready_step_at_this_npc_and_talk_quests_without_arg_has_no_more() {
    let _timed = Timed::start("nqs_005_pending");
    let quests = "[[row]]\nid=120\ntitle='test.quest'\ngiver=[{template=16}]\n\
                  [[row]]\nid=121\ntitle='test.quest'\ngiver=[{template=4}]\n";
    let steps = "[[row]]\nquest=120\nstep=1\nvariant=0\nnpc=16\ntext_offer='test.offer'\ntext_done='test.done'\n\
                 [[row]]\nquest=121\nstep=1\nvariant=0\nnpc=4\ntext_offer='test.offer'\ntext_done='test.done'\n";
    let pending = "[quests]\nnpc_first='pending'\nnpc_more=false";
    // What talking to `template` first answers: a dialogue, a quest list or the NPC's own action.
    async fn first_answer(
        world: &World,
        name: &str,
        held: BTreeMap<u32, QuestRecord>,
        template: u32,
    ) -> &'static str {
        let id = seed_player(world, name, 1, held).await;
        let (mut bot, _, entry) = world.join(name, id).await;
        let npc = entry.npcs().find(|npc| npc.template == template).unwrap().id;
        bot.interact(npc).unwrap();
        recv(&mut bot, |message| match message {
            ServerMessage::NpcDialog(_) => Some("dialogue"),
            ServerMessage::NpcQuestList(_) => Some("list"),
            ServerMessage::EntityAction(action) if action.id == npc => Some("action"),
            _ => None,
        })
        .await
    }
    let ready = || stored(StoredStatus::Ready, 1, 0, None);

    let world = quest_world(small_content("", pending, quests, steps)).await;
    assert_eq!(
        first_answer(&world, "QuestReady", BTreeMap::from([(120, ready())]), 16).await,
        "dialogue"
    );
    assert_eq!(
        first_answer(&world, "QuestElsewhere", BTreeMap::from([(121, ready())]), 16).await,
        "action"
    );
    world.end().await;

    let mut combat = String::new();
    for (id, talk, column) in NPCS {
        let column = if id == 4 { "talk_arg=0" } else { column };
        let aggression = if id == 18 { "aggressive" } else { "peaceful" };
        writeln!(
            combat,
            "[[row]]\nid={id}\naggression='{aggression}'\nsearch_range=0.0\ntalk='{talk}'\n{column}"
        )
        .unwrap();
    }
    let content = small_content("", "[quests]\nnpc_more=true", quests, steps).combat(&combat);
    let world = quest_world(content).await;
    assert_eq!(
        first_answer(&world, "QuestSeeker", BTreeMap::new(), 4).await,
        "dialogue"
    );
    world.end().await;
}

/// NQS-006: a listed quest is checked again when chosen: one that is no longer relevant (done in
/// between, here by `quest 41 done 1`) is ignored and the list stays live, so `0` then runs the
/// NPC's fallback event.
#[tokio::test]
async fn nqs_006_a_listed_quest_no_longer_relevant_is_ignored() {
    let _timed = Timed::start("nqs_006_relevant");
    let quests = "[[row]]\nid=41\ntitle='test.quest'\ngiver=[{template=4}]";
    let steps = "[[row]]\nquest=41\nstep=1\nvariant=0\ntext_offer='test.offer'";
    let world = quest_world(small_content("", "", quests, steps)).await;
    let id = seed_player(&world, "QuestLate", 1, BTreeMap::new()).await;
    let (mut bot, entity, entry) = world.join("QuestLate", id).await;
    let npc = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
    let list = npc_quest_list(&mut bot, npc).await;
    assert_eq!(
        (
            list.quests.iter().map(|quest| quest.quest).collect::<Vec<_>>(),
            list.more
        ),
        (vec![41], true)
    );
    gm(&mut bot, "quest 41 done 1").await;
    bot.npc_quest_choose(NpcQuestChoose { npc, quest: 41 }).unwrap();
    let seen = zone_barrier(&mut bot, entity).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::NpcDialog(_))),
        "{seen:?}"
    );
    bot.npc_quest_choose(NpcQuestChoose { npc, quest: 0 }).unwrap();
    let fallback = recv(&mut bot, |message| match message {
        ServerMessage::NpcDialog(dialogue) => Some(dialogue),
        _ => None,
    })
    .await;
    assert_eq!(fallback.text, "test.local");
    drop(bot);
    world.end().await;
}
