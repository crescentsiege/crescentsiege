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
            "name='synthetic'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['looks','quests_party','items']",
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
pub(super) fn small_content(events: &str, settings: &str, quests: &str, steps: &str) -> Content {
    talk_content(events, "return {}", settings, "")
        .file("tables/quests.toml", quests)
        .file("tables/quest_steps.toml", steps)
        .file("tables/classes.toml", CLASSES)
}

/// A GM character of `class` at (4, 0, 4) holding `records`.
pub(super) async fn seed_player(
    world: &World,
    name: &str,
    class: u16,
    records: BTreeMap<u32, QuestRecord>,
) -> CharId {
    seed_player_of(world, name, 1, class, records).await
}

/// As [`seed_player`], of `nation`.
async fn seed_player_of(
    world: &World,
    name: &str,
    nation: u8,
    class: u16,
    records: BTreeMap<u32, QuestRecord>,
) -> CharId {
    let account = world.account(name, GmLevel::GameMaster).await;
    let id = world
        .storage()
        .create_character(NewCharacter {
            account_id: account,
            world: WORLD,
            slot: 0,
            name: name.to_owned(),
            nation,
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

pub(super) async fn quest_world(content: Content) -> World {
    World::start_with(content, |config| {
        config.worlds[0].simulation_seed = Some(10_407);
    })
    .await
}

pub(super) fn stored(
    status: StoredStatus,
    step: u8,
    completions: u32,
    completed_at: Option<u64>,
) -> QuestRecord {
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
pub(super) fn recv<T>(
    bot: &mut Bot,
    mut pick: impl FnMut(ServerMessage) -> Option<T>,
) -> impl Future<Output = T> {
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

pub(super) fn request(
    bot: &Bot,
    seq: u16,
    quest: u32,
    action: QuestAction,
    npc: Option<EntityId>,
    pick: Option<u8>,
) {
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
pub(super) fn result(bot: &mut Bot, seq: Option<u16>, code: QuestCode) -> impl Future<Output = ()> + '_ {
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
pub(super) fn update(bot: &mut Bot, quest: u32) -> impl Future<Output = QuestUpdate> + '_ {
    recv(bot, move |message| match message {
        ServerMessage::QuestUpdate(update) if update.record.quest == quest => Some(update),
        _ => None,
    })
}

/// The GM command `line`, which must succeed, and the `QuestUpdate` of `quest` it causes, read
/// in whichever order they arrive.
///
/// The two come from different tasks: the session sends the `GmResult` once the zone has
/// answered the command, and the zone sends a readiness update (NQS-046) from its transfer loop
/// once the save that the command started has committed (NQS-024, NQS-121). Nothing orders one
/// before the other, and under load the update can be queued first; a reply wait that skips
/// other messages ([`gm`]) would then drop it.
#[track_caller]
pub(super) fn gm_update<'a>(
    bot: &'a mut Bot,
    line: &str,
    quest: u32,
) -> impl Future<Output = QuestUpdate> + 'a {
    bot.gm_command(line).unwrap();
    let line = line.to_owned();
    let mut replied = false;
    let mut found = None;
    recv(bot, move |message| {
        match message {
            ServerMessage::GmResult(result) => {
                assert!(result.ok, "{line}: {result:?}");
                replied = true;
            }
            ServerMessage::QuestUpdate(update) if update.record.quest == quest && found.is_none() => {
                found = Some(update);
            }
            _ => {}
        }
        if replied { found.take() } else { None }
    })
}

pub(super) async fn dialog(bot: &mut Bot, npc: Option<EntityId>) -> NpcDialog {
    if let Some(npc) = npc {
        bot.interact(npc).unwrap();
    }
    recv(bot, |message| match message {
        ServerMessage::NpcDialog(dialogue) => Some(dialogue),
        _ => None,
    })
    .await
}

pub(super) async fn npc_quest_list(bot: &mut Bot, npc: EntityId) -> NpcQuestList {
    bot.interact(npc).unwrap();
    recv(bot, |message| match message {
        ServerMessage::NpcQuestList(list) => Some(list),
        _ => None,
    })
    .await
}

pub(super) fn accept(bot: &Bot, token: u32, choice: u8, pick: Option<u8>) {
    bot.npc_answer(NpcAnswer { token, choice, pick }).unwrap();
}

/// Two ticks around a storage round trip. A readiness update (NQS-046) does not wait for them:
/// the zone starts its save when the request that changed the inventory ends and sends the
/// update once the save commits (NQS-024), between ticks, so it can arrive before a reply the
/// session sends for that request ([`gm_update`]).
pub(super) async fn settle(world: &World) {
    world.tick(1).await.unwrap();
    world.storage().list_accounts().unwrap().await.unwrap();
    world.tick(1).await.unwrap();
}

pub(super) async fn records(world: &World, id: CharId) -> BTreeMap<u32, QuestRecord> {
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

/// NQS-045: a damager that logged out before the death is still credited: the kill's counters
/// are written to its stored record, which turns `ready` when the needs are met, and its next
/// login lists the record so.
#[tokio::test]
async fn nqs_045_a_damager_that_logged_out_keeps_its_kill_credit() {
    let _timed = Timed::start("nqs_045_logged_out");
    let world = quest_world(quest_content(false, "")).await;
    let record = QuestRecord {
        variant: 1,
        counters: [1, 0, 0, 0],
        ..stored(StoredStatus::Active, 1, 0, None)
    };
    let departed = seed_player(&world, "QuestDeparted", 11, BTreeMap::from([(41, record)])).await;
    let finisher = seed_player(&world, "QuestFinisher", 11, BTreeMap::new()).await;
    let (mut gone, gone_entity, entry) = world.join("QuestDeparted", departed).await;
    let monster = entry.npcs().find(|npc| npc.template == 18).unwrap().id;
    let (mut closer, _, _) = world.join("QuestFinisher", finisher).await;
    gm(&mut gone, "give 501 2").await;
    world
        .zone(CombatTestCommand::Strike {
            attacker: gone_entity,
            target: monster,
        })
        .await;
    // Combat updates already on the wire can come before the logout's end.
    gone.send(ClientMessage::Logout(cs_bot::proto::Logout {}))
        .unwrap();
    assert_eq!(closed(&mut gone).await, cs_bot::proto::DisconnectReason::Other);
    drop(gone);
    closer
        .send(ClientMessage::Target(cs_bot::proto::Target {
            target: Some(monster),
        }))
        .unwrap();
    gm(&mut closer, "kill").await;
    // The offline credit's write was queued before this read.
    world.storage().list_accounts().unwrap().await.unwrap();
    let saved = records(&world, departed).await[&41];
    assert_eq!(
        (saved.counters, saved.status),
        ([2, 1, 0, 0], StoredStatus::Ready)
    );
    let (_back, _, entry) = world.join("QuestDeparted", departed).await;
    let listed = &entry.quest_lists[0].records[0];
    assert_eq!((listed.quest, listed.status), (41, QuestStatus::Ready));
    assert_eq!(listed.counters, [2, 1, 0, 0]);
    world.end().await;
}

/// NQS-045, ARCH-081, on a database file: the kill credit of a damager that logged out, which
/// storage turns away because its retry backlog is full (`queue_full`), is kept and offered
/// again until storage takes it, and the character's next selection waits for it: with storage
/// busy, the owner selects the character again before the credit is written, and it still
/// enters with the credit (the step `ready`), never with the record as it was before the kill.
#[tokio::test]
async fn nqs_045_arch_081_a_credit_turned_away_by_full_storage_is_written_before_the_next_entry() {
    let _timed = Timed::start("nqs_045_queue_full");
    let work = tempfile::tempdir().unwrap();
    let db = work.path().join("cs.db");
    let world = World::start_on_file(
        quest_content(false, ""),
        |config| {
            config.worlds[0].simulation_seed = Some(10_407);
            config.storage.busy_timeout = Duration::from_millis(30);
            config.storage.task.max_pending_retries = 1;
            config.storage.task.max_write_retries = u32::MAX;
            config.storage.task.initial_retry_backoff = Duration::from_millis(10);
            config.storage.task.max_retry_backoff = Duration::from_millis(20);
        },
        &db,
    )
    .await;
    let record = QuestRecord {
        variant: 1,
        counters: [1, 0, 0, 0],
        ..stored(StoredStatus::Active, 1, 0, None)
    };
    let departed = seed_player(&world, "QuestDeparted", 11, BTreeMap::from([(41, record)])).await;
    let finisher = seed_player(&world, "QuestFinisher", 11, BTreeMap::new()).await;
    let spare = seed_player(&world, "QuestSpare", 11, BTreeMap::new()).await;
    let (mut gone, gone_entity, entry) = world.join("QuestDeparted", departed).await;
    let monster = entry.npcs().find(|npc| npc.template == 18).unwrap().id;
    let (mut closer, _, _) = world.join("QuestFinisher", finisher).await;
    gm(&mut gone, "give 501 2").await;
    world
        .zone(CombatTestCommand::Strike {
            attacker: gone_entity,
            target: monster,
        })
        .await;
    gone.send(ClientMessage::Logout(cs_bot::proto::Logout {}))
        .unwrap();
    assert_eq!(closed(&mut gone).await, cs_bot::proto::DisconnectReason::Other);
    drop(gone);
    // Back at character selection before storage is made busy.
    let back = world.relogged("QuestDeparted").await;

    // Storage busy, and its retry backlog full with one write waiting.
    let busy = rusqlite::Connection::open(&db).unwrap();
    busy.execute_batch("BEGIN IMMEDIATE").unwrap();
    let spare_state = world.saved(spare).await;
    let parked = world.storage().save_character_state(spare, spare_state).unwrap();
    timeout(WATCHDOG, async {
        while world.storage().pending_retries_len() == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the parked write never waited for a retry");

    closer
        .send(ClientMessage::Target(cs_bot::proto::Target {
            target: Some(monster),
        }))
        .unwrap();
    gm(&mut closer, "kill").await;
    let mut back = back;
    back.send(ClientMessage::SelectCharacter(cs_bot::proto::SelectCharacter {
        id: departed.0,
    }))
    .unwrap();
    busy.execute_batch("ROLLBACK").unwrap();
    drop(busy);
    parked.await.unwrap();

    let entered = message(&mut back, |message| match message {
        ServerMessage::EnterWorld(entered) => Some(entered),
        _ => None,
    })
    .await;
    let entry = back.zone_ready(entered.zone).await.unwrap();
    let listed = &entry.quest_lists[0].records[0];
    assert_eq!((listed.quest, listed.status), (41, QuestStatus::Ready));
    assert_eq!(listed.counters, [2, 1, 0, 0]);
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
    let ready = gm_update(&mut sage, "give 501 2", 41).await;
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
    assert_eq!(
        gm_update(&mut sage, "give 501 1", 41).await.reason,
        QuestUpdateReason::Ready
    );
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

/// REF-020A (Q-1801): quests the replay hook counts as offered for a character's next login are not offered
/// automatically on that login's entry (NQS-051), and nothing is recorded for them.
#[tokio::test]
async fn q1801_offer_on_next_login_hook_skips_those_automatic_offers() {
    let _timed = Timed::start("q1801_offer_on_next_login");
    let world = quest_world(quest_content(true, "")).await;
    let id = seed_player(&world, "QuestSkipper", 11, BTreeMap::new()).await;
    world
        .server()
        .offer_on_next_login_for_test(WORLD, id, [50, 51, 52])
        .unwrap();
    let (mut bot, entity, entry) = world.join("QuestSkipper", id).await;
    assert!(entry.quest_lists.iter().all(|list| list.records.is_empty()));
    let seen = zone_barrier(&mut bot, entity).await;
    assert!(
        !seen.iter().any(|message| matches!(
            message,
            ServerMessage::NpcDialog(_) | ServerMessage::QuestUpdate(_)
        )),
        "{seen:?}"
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

/// The phase of the next `TradeState`.
async fn trade_state(bot: &mut Bot) -> cs_bot::proto::TradePhase {
    recv(bot, |message| match message {
        ServerMessage::TradeState(state) => Some(state.state),
        _ => None,
    })
    .await
}

/// NQS-051 (Q-1140): while `quests.offer_requires` is unmet (no record, or one of another status)
/// only the gate quest itself is offered, even below a quest of higher `offer_priority`; once the
/// gate quest has that status the others are offered. A trigger while the character is in a
/// trade makes no offer and leaves the quest unoffered, so the next trigger after the trade
/// offers it.
#[tokio::test]
async fn nqs_051_offer_requires_gates_other_offers_and_a_trade_holds_them_back() {
    let _timed = Timed::start("nqs_051_gate");
    let quests = "
[[row]]
id=90
title='test.quest'
auto_offer='popup'
offer_priority=255
[[row]]
id=91
title='test.quest'
auto_offer='popup'
offer_priority=1
[[row]]
id=92
title='test.quest'
auto_offer='popup'
level_min=2
";
    let steps = "[[row]]\nquest=90\nstep=1\nvariant=0\n[[row]]\nquest=91\nstep=1\nvariant=0\n[[row]]\nquest=92\nstep=1\nvariant=0";
    let content = small_content("", "[quests]\noffer_requires={quest=91,status='done'}", quests, steps).file(
        "tables/levels.toml",
        "[[row]]\nlevel=1\nexperience=50\n[[row]]\nlevel=2\nexperience=100\n[[row]]\nlevel=3\nexperience=1000",
    );
    let world = quest_world(content).await;
    let gated = seed_player(&world, "QuestGated", 1, BTreeMap::new()).await;
    let trader = seed_player(
        &world,
        "QuestTrader",
        1,
        BTreeMap::from([(91, stored(StoredStatus::Active, 1, 0, None))]),
    )
    .await;

    // No record of the gate quest: only the gate quest is offered.
    let (mut bot, entity, _) = world.join("QuestGated", gated).await;
    let first = dialog(&mut bot, None).await;
    assert_eq!(first.quest.unwrap().quest, 91);
    accept(&bot, first.token, 0, None);
    assert_eq!(update(&mut bot, 91).await.reason, QuestUpdateReason::Start);
    // The gate quest done: the completion offers the other quest.
    // The offer can come before the GM reply.
    bot.gm_command("quest 91 done 1").unwrap();
    assert_eq!(dialog(&mut bot, None).await.quest.unwrap().quest, 90);

    // A gate record of another status: nothing but the gate quest, which is under way.
    let (mut other, other_entity, _) = world.join("QuestTrader", trader).await;
    let seen = zone_barrier(&mut other, other_entity).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::NpcDialog(_))),
        "{seen:?}"
    );
    other.gm_command("quest 91 done 1").unwrap();
    let unlocked = dialog(&mut other, None).await;
    assert_eq!(unlocked.quest.unwrap().quest, 90);
    accept(&other, unlocked.token, 1, None);

    // A level-up in a trade offers nothing; the next one after the trade offers quest 92.
    other.ask_trade(entity).unwrap();
    assert_eq!(trade_state(&mut other).await, cs_bot::proto::TradePhase::Waiting);
    assert_eq!(trade_state(&mut bot).await, cs_bot::proto::TradePhase::Asked);
    bot.answer_trade(true).unwrap();
    assert_eq!(trade_state(&mut other).await, cs_bot::proto::TradePhase::Open);
    other.gm_command("level 2").unwrap();
    let mut seen = until(&mut other, |message| {
        matches!(message, ServerMessage::GmResult(_))
    })
    .await;
    seen.extend(zone_barrier(&mut other, other_entity).await);
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::NpcDialog(_))),
        "{seen:?}"
    );
    other.cancel_trade().unwrap();
    assert_eq!(trade_state(&mut other).await, cs_bot::proto::TradePhase::None);
    other.gm_command("level 3").unwrap();
    assert_eq!(dialog(&mut other, None).await.quest.unwrap().quest, 92);
    drop((bot, other));
    world.end().await;
}

/// NQS-051: with `quests.offer_below` 1, a level 3 character is offered only quests whose
/// `level_min` is at least 2: one at 2 wins over one at 1 of higher `offer_priority`.
#[tokio::test]
async fn nqs_051_offer_below_skips_quests_too_far_below_the_level() {
    let _timed = Timed::start("nqs_051_below");
    let quests = "
[[row]]
id=70
title='test.quest'
auto_offer='popup'
offer_priority=9
level_min=1
[[row]]
id=71
title='test.quest'
auto_offer='popup'
offer_priority=1
level_min=2
";
    let steps = "[[row]]\nquest=70\nstep=1\nvariant=0\n[[row]]\nquest=71\nstep=1\nvariant=0";
    let content = small_content("", "[quests]\noffer_below=1", quests, steps).file(
        "tables/levels.toml",
        "[[row]]\nlevel=1\nexperience=50\n[[row]]\nlevel=2\nexperience=100\n[[row]]\nlevel=3\nexperience=1000",
    );
    let world = quest_world(content).await;
    let id = seed_player(&world, "QuestVeteran", 1, BTreeMap::new()).await;
    let mut state = world.saved(id).await;
    state.level = 3;
    world
        .storage()
        .save_character_state(id, state)
        .unwrap()
        .await
        .unwrap();
    let (mut bot, _, _) = world.join("QuestVeteran", id).await;
    assert_eq!(dialog(&mut bot, None).await.quest.unwrap().quest, 71);
    drop(bot);
    world.end().await;
}

/// NQS-048: a quest dialogue's portrait is its step's `portrait`, and the quest's `portrait`
/// when the step's is 0.
#[tokio::test]
async fn nqs_048_a_quest_dialogue_shows_the_step_portrait_else_the_quest_portrait() {
    let _timed = Timed::start("nqs_048_portrait");
    let quests = "
[[row]]
id=41
title='test.quest'
giver=[{template=4}]
portrait=5
[[row]]
id=42
title='test.quest'
giver=[{template=4}]
portrait=5
";
    let steps = "[[row]]\nquest=41\nstep=1\nvariant=0\n[[row]]\nquest=42\nstep=1\nvariant=0\nportrait=8";
    let world = quest_world(small_content("", "", quests, steps)).await;
    let id = seed_player(&world, "QuestPainter", 1, BTreeMap::new()).await;
    let (mut bot, _, entry) = world.join("QuestPainter", id).await;
    let npc = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
    for (quest, portrait) in [(41, 5), (42, 8)] {
        npc_quest_list(&mut bot, npc).await;
        bot.npc_quest_choose(NpcQuestChoose { npc, quest }).unwrap();
        let shown = dialog(&mut bot, None).await;
        assert_eq!((shown.quest.unwrap().quest, shown.portrait), (quest, portrait));
    }
    drop(bot);
    world.end().await;
}

/// The login offer of each of `players` (name, nation, class) in a world of `quests`, each with
/// one first step, as (name, quest, text, portrait).
async fn login_offers(
    quests: &str,
    ids: &[u32],
    players: &[(&'static str, u8, u16)],
) -> Vec<(&'static str, u32, String, u32)> {
    let steps: String = ids
        .iter()
        .map(|id| format!("[[row]]\nquest={id}\nstep=1\nvariant=0\n"))
        .collect();
    let world = quest_world(small_content("", "", quests, &steps)).await;
    let mut offers = Vec::new();
    for &(name, nation, class) in players {
        let id = seed_player_of(&world, name, nation, class, BTreeMap::new()).await;
        let (mut bot, _, _) = world.join(name, id).await;
        let popup = dialog(&mut bot, None).await;
        assert_eq!(popup.style, DialogStyle::Popup, "{name}");
        offers.push((name, popup.quest.unwrap().quest, popup.text, popup.portrait));
        drop(bot);
    }
    world.end().await;
    offers
}

/// NQS-051 (Q-2620, engine#253): an automatic offer's summary and portrait are those of the first
/// `giver` entry, by `list_order`, that fits the character, whatever its template, not the quest's
/// (its first entry's): each nation, two classes of nation 1 and a class of line 1 (11) get their
/// own entry's. Class 1's entry has no `list_order` and takes the quest's (20), so it comes before
/// the nation-wide entry (30) listed first; class 2's entry is for another NPC (16). A nation that
/// no entry fits gets the quest's own.
#[tokio::test]
async fn nqs_051_q_2620_an_automatic_offer_shows_the_fitting_giver_entrys_summary_and_portrait() {
    let _timed = Timed::start("nqs_051_q_2620_offer");
    let quests = "
[[row]]
id=130
title='test.quest'
summary='test.summary'
portrait=5
list_order=20
auto_offer='popup'
giver=[{template=4,nations=[1],list_order=30,summary='test.fallback',portrait=39},{template=4,nations=[1],classes=[1],summary='test.second',portrait=31},{template=16,nations=[1],classes=[2],list_order=10,summary='test.third',portrait=32},{template=4,nations=[2],list_order=10,summary='test.offer',portrait=33}]
";
    let offers = login_offers(
        quests,
        &[130],
        &[
            ("FirstClass", 1, 1),
            ("SecondClass", 1, 2),
            ("LineClass", 1, 11),
            ("OtherNation", 2, 1),
            ("NoEntry", 3, 1),
        ],
    )
    .await;
    assert_eq!(
        offers,
        [
            ("FirstClass", 130, "test.second".to_owned(), 31),
            ("SecondClass", 130, "test.third".to_owned(), 32),
            ("LineClass", 130, "test.second".to_owned(), 31),
            ("OtherNation", 130, "test.offer".to_owned(), 33),
            ("NoEntry", 130, "test.summary".to_owned(), 5),
        ]
    );
}

/// NQS-051 (Q-1495, Q-2620): without `offer_text` or a summary the offer shows the title, the
/// fitting entry's where it gives one; an entry's summary still comes before any title; each field
/// the entry leaves out (here the portrait) is the quest's. A nation no entry fits gets the
/// quest's title and portrait, and a step portrait still wins over the entry's (NQS-042).
#[tokio::test]
async fn nqs_051_q_2620_an_offer_without_a_summary_shows_the_fitting_entrys_title() {
    let _timed = Timed::start("nqs_051_q_2620_title");
    let quests = "
[[row]]
id=131
title='test.quest'
portrait=6
auto_offer='popup'
giver=[{template=4,nations=[1],title='test.second'},{template=4,nations=[2],title='test.third',summary='test.offer',portrait=34}]
";
    let offers = login_offers(
        quests,
        &[131],
        &[("TitleOne", 1, 1), ("TitleTwo", 2, 1), ("TitleThree", 3, 1)],
    )
    .await;
    assert_eq!(
        offers,
        [
            ("TitleOne", 131, "test.second".to_owned(), 6),
            ("TitleTwo", 131, "test.offer".to_owned(), 34),
            ("TitleThree", 131, "test.quest".to_owned(), 6),
        ]
    );
    let steps = "[[row]]\nquest=131\nstep=1\nvariant=0\nportrait=8";
    let world = quest_world(small_content("", "", quests, steps)).await;
    let id = seed_player_of(&world, "Stepped", 2, 1, BTreeMap::new()).await;
    let (mut bot, _, _) = world.join("Stepped", id).await;
    let popup = dialog(&mut bot, None).await;
    assert_eq!((popup.text.as_str(), popup.portrait), ("test.offer", 8));
    drop(bot);
    world.end().await;
}

/// NQS-051, NQS-040 (Q-2620): giver entries without the new fields, a source written before them,
/// leave the offer as it was: the quest's summary and portrait for each nation, though an entry
/// fits each.
#[tokio::test]
async fn nqs_051_q_2620_giver_entries_without_the_fields_offer_the_quests_own() {
    let _timed = Timed::start("nqs_051_q_2620_legacy");
    let quests = "
[[row]]
id=132
title='test.quest'
summary='test.summary'
portrait=7
auto_offer='popup'
giver=[{template=4,nations=[1],list_order=1},{template=16,nations=[2]}]
";
    let offers = login_offers(quests, &[132], &[("PlainOne", 1, 1), ("PlainTwo", 2, 2)]).await;
    assert_eq!(
        offers,
        [
            ("PlainOne", 132, "test.summary".to_owned(), 7),
            ("PlainTwo", 132, "test.summary".to_owned(), 7),
        ]
    );
}

/// NQS-048 (Q-2620): a quest chosen at an NPC, whose step has no `text_offer` and no portrait,
/// shows the summary and portrait of the giver entry that fits the character, else the quest's.
#[tokio::test]
async fn nqs_048_q_2620_a_quest_dialogue_at_an_npc_follows_the_fitting_giver_entry() {
    let _timed = Timed::start("nqs_048_q_2620");
    let quests = "
[[row]]
id=133
title='test.quest'
summary='test.summary'
portrait=5
giver=[{template=4,nations=[1],summary='test.second',portrait=31},{template=4,nations=[2],summary='test.third'},{template=4,nations=[3]}]
";
    let steps = "[[row]]\nquest=133\nstep=1\nvariant=0";
    let world = quest_world(small_content("", "", quests, steps)).await;
    for (name, nation, text, portrait) in [
        ("AskOne", 1, "test.second", 31),
        ("AskTwo", 2, "test.third", 5),
        ("AskThree", 3, "test.summary", 5),
    ] {
        let id = seed_player_of(&world, name, nation, 1, BTreeMap::new()).await;
        let (mut bot, _, entry) = world.join(name, id).await;
        let npc = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
        // The list, or with its one quest the dialogue at once (NQS-005).
        bot.interact(npc).unwrap();
        let first = recv(&mut bot, |message| match message {
            ServerMessage::NpcQuestList(_) => Some(None),
            ServerMessage::NpcDialog(dialogue) => Some(Some(dialogue)),
            _ => None,
        })
        .await;
        let shown = match first {
            Some(dialogue) => dialogue,
            None => {
                bot.npc_quest_choose(NpcQuestChoose { npc, quest: 133 }).unwrap();
                dialog(&mut bot, None).await
            }
        };
        assert_eq!(
            (
                shown.style,
                shown.quest.unwrap().quest,
                shown.text.as_str(),
                shown.portrait
            ),
            (DialogStyle::Viewer, 133, text, portrait),
            "{name}"
        );
        drop(bot);
    }
    world.end().await;
}

/// NQS-005 and NQS-040 (a candidate question, the shape of a reported capture): a promoted
/// class (112, whose `classes` row names the line 104) of nation 1, race 2, level 80, holding
/// eight `done` records of other NPCs' quests, clicks an NPC whose quests are unfiltered (one start
/// variant with `classes = []`) or filtered by line (a giver entry for the lines 101 to 104 and 201
/// to 204, and one start variant per pair of lines, four or eight of them). The `done` records
/// count toward neither `max_active` nor the list, and the list holds all four quests: the giver
/// entry and the start variant both match the class through its line. Two more line-filtered
/// quests whose giver entry also names the nation 1 and whose quest row names `nations = [1]`,
/// `races = []` (and for one the lines) are listed too.
#[tokio::test]
async fn nqs_005_a_promoted_class_sees_its_line_filtered_quests() {
    let _timed = Timed::start("nqs_005_promoted");
    let lines = "[101,102,103,104,201,202,203,204]";
    let quest = |id: u32, giver: &str| {
        format!(
            "[[row]]\nid={id}\ntitle='test.quest'\nlevel_min=16\nexperience_min=1000\nlist='shown'\n\
             repeat='once'\ngiver=[{giver}]\n"
        )
    };
    let mut quests = String::new();
    let mut steps = String::new();
    // Eight finished quests of another NPC (template 16), as the character's records.
    let done = [500, 54, 518, 519, 520, 521, 522, 523];
    for id in done {
        quests.push_str(&quest(id, "{template=16}"));
        writeln!(steps, "[[row]]\nquest={id}\nstep=1\nvariant=0").unwrap();
    }
    // Two unfiltered quests and two filtered by line, at template 4 (talk `quests`).
    for id in [600, 601] {
        quests.push_str(&quest(id, "{template=4}"));
        writeln!(steps, "[[row]]\nquest={id}\nstep=1\nvariant=0").unwrap();
    }
    for (id, repeats) in [(602, 1), (603, 2)] {
        quests.push_str(&quest(id, &format!("{{template=4,classes={lines}}}")));
        let mut variant = 0;
        for _ in 0..repeats {
            for line in [101, 102, 103, 104] {
                writeln!(
                    steps,
                    "[[row]]\nquest={id}\nstep=1\nvariant={variant}\nclasses=[{line},{}]",
                    line + 100
                )
                .unwrap();
                variant += 1;
            }
        }
    }
    // The same two shapes with the giver entry and quest-level filters a converted table may
    // carry: the entry also names `nations = [1]`, the quest `nations = [1]` and `races = []`, and
    // 605 also the lines at quest level.
    for (id, quest_classes) in [(604, "[]"), (605, lines)] {
        quests.push_str(&quest(id, &format!("{{template=4,classes={lines},nations=[1]}}")));
        writeln!(quests, "nations=[1]\nraces=[]\nclasses={quest_classes}").unwrap();
        for (variant, line) in [101, 102, 103, 104].into_iter().enumerate() {
            writeln!(
                steps,
                "[[row]]\nquest={id}\nstep=1\nvariant={variant}\nclasses=[{line},{}]\nraces=[]\nnations=[]",
                line + 100
            )
            .unwrap();
        }
    }
    let mut classes = String::new();
    for nation in [100, 200] {
        for id in 1..=12 {
            // 105 and 106 of the line 101, ..., 111 and 112 of the line 104.
            let line = if id > 4 {
                format!("line={}\n", nation + (id - 5) / 2 + 1)
            } else {
                String::new()
            };
            writeln!(classes, "[[row]]\nid={}\n{line}name='test.quest'", nation + id).unwrap();
        }
    }
    let mut levels = String::new();
    for level in 1..=81 {
        writeln!(levels, "[[row]]\nlevel={level}\nexperience={}", level * 10_000).unwrap();
    }
    let content = talk_content("", "return {}", "[quests]\nnpc_more=false", "")
        .file("tables/quests.toml", &quests)
        .file("tables/quest_steps.toml", &steps)
        .file("tables/classes.toml", &classes)
        .file("tables/levels.toml", &levels);
    let world = quest_world(content).await;
    let account = world.account("Promoted", GmLevel::GameMaster).await;
    let id = world
        .storage()
        .create_character(NewCharacter {
            account_id: account,
            world: WORLD,
            slot: 0,
            name: "Promoted".to_owned(),
            nation: 1,
            race: 2,
            class: 112,
            appearance: vec![],
            state: CharacterState {
                zone: 1,
                position: [4.0, 0.0, 4.0],
                level: 80,
                // 20% of level 80's experience.
                experience: 160_000,
                hp: 100,
                mp: 50,
                ..CharacterState::default()
            },
        })
        .unwrap()
        .await
        .unwrap()
        .id;
    let mut state = world.saved(id).await;
    state.events.quests = done
        .into_iter()
        .map(|quest| (quest, stored(StoredStatus::Done, 1, 1, Some(1))))
        .collect();
    world
        .storage()
        .save_character_state(id, state)
        .unwrap()
        .await
        .unwrap();
    let (mut bot, _, entry) = world.join("Promoted", id).await;
    let giver = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
    // The click: `Interact` reaches NQS-002's talk dispatch, which sends NQS-005's list.
    let list = npc_quest_list(&mut bot, giver).await;
    assert_eq!(
        list.quests
            .iter()
            .map(|row| (row.quest, row.status))
            .collect::<Vec<_>>(),
        [
            (600, None),
            (601, None),
            (602, None),
            (603, None),
            (604, None),
            (605, None)
        ]
    );
    world.end().await;
}

/// NQS-005, Q-2200: a quest offered at an NPC sorts by the `list_order` of its first `giver` entry
/// for that NPC that fits the character, not by its first entry's: 120's entries for class groups
/// 2, 5, 7 and 11 carry 1, 2, 3 and 40, so the class-11 character sees it after 121 (20, its one
/// entry fitting by class line). 122's fitting entry has no `list_order` and uses the quest's (30);
/// 123 is listed from its own `active` record and uses the quest's (35), not its giver entry's (1).
#[tokio::test]
async fn nqs_005_q_2200_list_sorts_by_the_fitting_giver_entrys_list_order() {
    let _timed = Timed::start("nqs_005_q_2200");
    let quests = "
[[row]]
id=120
title='test.quest'
list_order=50
giver=[{template=4,classes=[2],list_order=1},{template=4,classes=[5],list_order=2},{template=4,classes=[7],list_order=3},{template=4,classes=[11],list_order=40}]
[[row]]
id=121
title='test.quest'
list_order=50
giver=[{template=4,classes=[1],list_order=20}]
[[row]]
id=122
title='test.quest'
list_order=30
giver=[{template=4,classes=[2],list_order=5},{template=4,classes=[11]}]
[[row]]
id=123
title='test.quest'
list_order=35
giver=[{template=4,classes=[11],list_order=1}]
";
    let mut steps = String::new();
    for id in 120..=123 {
        writeln!(
            steps,
            "[[row]]\nquest={id}\nstep=1\nvariant=0\nnpc=4\ntext_offer='test.offer'"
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
        "Ranked",
        11,
        BTreeMap::from([(123, stored(StoredStatus::Active, 1, 0, None))]),
    )
    .await;
    let (mut bot, _, entry) = world.join("Ranked", id).await;
    let giver = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
    let list = npc_quest_list(&mut bot, giver).await;
    assert_eq!(
        list.quests.iter().map(|row| row.quest).collect::<Vec<_>>(),
        [121, 122, 123, 120]
    );
    world.end().await;
}

/// NQS-005, Q-2201: the NPC quest list's `text` is the first listed quest's first fitting `giver`
/// entry's `text`; when that has none, the first non-null `text` of a fitting entry of the other
/// listed quests in list order; else the template's `quest_text`. The class-2 character's first
/// quest (130) fits by its first entry ('test.first'); the class-11 character's 130 fits by an
/// entry without one, so 131's ('test.second') is used over 132's and the unlisted 133's; the
/// class-1 character's quests (134, 135) carry none for it (134's text is on an entry that does
/// not fit), so the template's `quest_text` stays.
#[tokio::test]
async fn nqs_005_q_2201_list_text_comes_from_the_fitting_giver_entries() {
    let _timed = Timed::start("nqs_005_q_2201");
    let quests = "
[[row]]
id=130
title='test.quest'
list_order=1
giver=[{template=4,classes=[2],text='test.first'},{template=4,classes=[11]}]
[[row]]
id=131
title='test.quest'
list_order=2
giver=[{template=4,classes=[11],text='test.second'}]
[[row]]
id=132
title='test.quest'
list_order=3
giver=[{template=4,classes=[11],text='test.third'}]
[[row]]
id=133
title='test.quest'
level_min=50
giver=[{template=4,classes=[11],text='test.unlisted'}]
[[row]]
id=134
title='test.quest'
list_order=4
giver=[{template=4,classes=[1]},{template=4,classes=[2],text='test.unfit'}]
[[row]]
id=135
title='test.quest'
list_order=5
giver=[{template=4}]
";
    let mut steps = String::new();
    for id in 130..=135 {
        writeln!(
            steps,
            "[[row]]\nquest={id}\nstep=1\nvariant=0\ntext_offer='test.offer'"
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
    let mut seen = Vec::new();
    for (name, class) in [("Second", 2), ("Eleventh", 11), ("First", 1)] {
        let id = seed_player(&world, name, class, BTreeMap::new()).await;
        let (mut bot, _, entry) = world.join(name, id).await;
        let giver = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
        let list = npc_quest_list(&mut bot, giver).await;
        seen.push((
            list.quests.iter().map(|row| row.quest).collect::<Vec<_>>(),
            list.text,
        ));
    }
    assert_eq!(
        seen,
        [
            (vec![130, 134, 135], "test.first".to_owned()),
            (vec![130, 131, 132, 134, 135], "test.second".to_owned()),
            (vec![134, 135], "test.quest_text".to_owned()),
        ]
    );
    world.end().await;
}

/// NQS-005 diagnostics: with `cs_server::quest_list` at `debug`, the list logs, for each quest the
/// NPC's `givers` index names but the list leaves out, the first reason: `giver` (the entry
/// fields that fail, the class and its line), `hidden`, or `start_variant` with the code (and for
/// `Class` whether the quest row or every start variant left the character out).
#[tokio::test]
async fn nqs_005_the_list_logs_why_it_leaves_out_each_quest() {
    let _timed = Timed::start("nqs_005_why");
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::nqs_005_the_list_logs_why_it_leaves_out_each_quest"
    )) {
        return;
    }
    let capture = super::gm_commands::Audit::default();
    let _logs = tracing::subscriber::set_default(capture.subscriber("cs_server::quest_list"));
    let quests = "
[[row]]
id=700
title='test.quest'
giver=[{template=4,classes=[2],nations=[1]}]
[[row]]
id=701
title='test.quest'
list='hidden'
giver=[{template=4}]
[[row]]
id=702
title='test.quest'
level_min=90
giver=[{template=4}]
[[row]]
id=703
title='test.quest'
giver=[{template=4}]
[[row]]
id=704
title='test.quest'
nations=[2]
giver=[{template=4}]
[[row]]
id=705
title='test.quest'
classes=[2]
giver=[{template=4}]
[[row]]
id=706
title='test.quest'
giver=[{template=4}]
[[row]]
id=707
title='test.quest'
giver=[{template=4}]
";
    let mut steps = String::new();
    for id in 700..=707 {
        let classes = if id == 703 { "\nclasses=[2,3]" } else { "" };
        writeln!(steps, "[[row]]\nquest={id}\nstep=1\nvariant=0{classes}").unwrap();
    }
    let world = quest_world(small_content("", "[quests]\nnpc_more=false", quests, &steps)).await;
    let id = seed_player(&world, "Diagnosed", 11, BTreeMap::new()).await;
    let (mut bot, _, entry) = world.join("Diagnosed", id).await;
    let giver = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
    let list = npc_quest_list(&mut bot, giver).await;
    assert_eq!(
        list.quests.iter().map(|row| row.quest).collect::<Vec<_>>(),
        [706, 707]
    );
    world.end().await;
    let logs = capture.text();
    let line = |quest: u32| {
        logs.lines()
            .find(|line| line.contains(&format!("quest={quest} ")))
            .unwrap_or_else(|| panic!("no line for {quest} in {logs}"))
            .to_owned()
    };
    for (quest, parts) in [
        (
            700,
            &[
                "reason=\"giver\"",
                "class=11",
                "line=1",
                "entries=classes=[2] races=[] nations=[1] fails classes",
            ][..],
        ),
        (701, &["reason=\"hidden\""][..]),
        (
            702,
            &["reason=\"start_variant\"", "code=Level", "level_min=90"][..],
        ),
        (
            703,
            &[
                "code=Class",
                "scope=\"variant\"",
                "variants=1",
                "line=1",
                "fails=0: classes=[2, 3] races=[] nations=[] fails classes",
            ][..],
        ),
        (704, &["reason=\"start_variant\"", "code=Nation"][..]),
        (
            705,
            &["code=Class", "scope=\"quest\"", "fails=classes", "class=11"][..],
        ),
    ] {
        let line = line(quest);
        assert!(line.contains("template=4"), "{line}");
        for part in parts {
            assert!(line.contains(part), "{part} not in {line}");
        }
    }
    assert!(
        !logs.contains("quest=706 ") && !logs.contains("quest=707 "),
        "{logs}"
    );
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
            "name='synthetic'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['looks','quests_party','entities']",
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
    assert_eq!(
        gm_update(bot, "give 501 2", 41).await.reason,
        QuestUpdateReason::Ready
    );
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

/// NQS-041 (Q-1935): a quest's `offer_event` replaces the built-in offer while its conditions pass;
/// when they fail and it has no `else`, the built-in offer shows as if no `offer_event` were set (at
/// the NPC: the `viewer` with `text_offer` and the accept choice; automatic: NQS-051's popup); when
/// they fail and it has an `else`, the `else` runs.
#[tokio::test]
async fn nqs_041_an_offer_event_whose_conditions_fail_without_else_shows_the_built_in_offer() {
    let _timed = Timed::start("nqs_041_fallback");
    let events = "
[[event]]
id=20
when=[{op='item',item=501}]
do=[{op='say',text='test.answer'}]
[[event]]
id=21
when=[{op='item',item=501}]
else=22
do=[{op='say',text='test.answer'}]
[[event]]
id=22
do=[{op='say',text='test.fallback'}]
[[event]]
id=23
when=[{op='item',item=501}]
do=[{op='say',text='test.prompt'}]
";
    let quests = "
[[row]]
id=60
title='test.quest'
giver=[{template=4}]
[[row]]
id=61
title='test.quest'
giver=[{template=4}]
[[row]]
id=62
title='test.quest'
auto_offer='popup'
offer_text='test.auto'
";
    let steps = "
[[row]]
quest=60
step=1
variant=0
text_offer='test.offer'
[[row]]
quest=61
step=1
variant=0
text_offer='test.offer'
[[row]]
quest=62
step=1
variant=0
";
    let scripts = "
[[row]]
quest=60
offer_event=20
[[row]]
quest=61
offer_event=21
[[row]]
quest=62
offer_event=23
";
    let world = quest_world(
        small_content(events, "[quests]\nnpc_more=false", quests, steps)
            .file("tables/quest_scripts.toml", scripts),
    )
    .await;
    let without = seed_player(&world, "OfferPlain", 1, BTreeMap::new()).await;
    let holder = seed_player(&world, "OfferHolder", 1, BTreeMap::new()).await;
    let mut state = world.saved(holder).await;
    state.inventory = vec![instance(1, 0, 701, 501, 1)].into();
    world
        .storage()
        .save_character_state(holder, state)
        .unwrap()
        .await
        .unwrap();

    let choose = |bot: &Bot, npc, quest| bot.npc_quest_choose(NpcQuestChoose { npc, quest }).unwrap();
    // Conditions failing, no `else`: the built-in offers.
    let (mut bot, _, entry) = world.join("OfferPlain", without).await;
    let giver = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
    let popup = dialog(&mut bot, None).await;
    assert_eq!(
        (
            popup.style,
            popup.text.as_str(),
            popup.quest.map(|quest| quest.quest)
        ),
        (DialogStyle::Popup, "test.auto", Some(62))
    );
    accept(&bot, popup.token, 1, None);
    npc_quest_list(&mut bot, giver).await;
    choose(&bot, giver, 60);
    let offer = dialog(&mut bot, None).await;
    assert_eq!(
        (
            offer.style,
            offer.text.as_str(),
            offer.quest.map(|quest| quest.quest),
            offer.choices.len()
        ),
        (DialogStyle::Viewer, "test.offer", Some(60), 1)
    );
    // Conditions failing with an `else`: the `else` runs.
    npc_quest_list(&mut bot, giver).await;
    choose(&bot, giver, 61);
    let otherwise = dialog(&mut bot, None).await;
    assert_eq!(
        (otherwise.text.as_str(), otherwise.quest),
        ("test.fallback", None)
    );
    drop(bot);

    // Conditions passing: the event runs instead of the built-in offers.
    let (mut bot, _, _) = world.join("OfferHolder", holder).await;
    let automatic = dialog(&mut bot, None).await;
    assert_eq!((automatic.text.as_str(), automatic.quest), ("test.prompt", None));
    for quest in [60, 61] {
        npc_quest_list(&mut bot, giver).await;
        choose(&bot, giver, quest);
        let replaced = dialog(&mut bot, None).await;
        assert_eq!(
            (replaced.text.as_str(), replaced.quest),
            ("test.answer", None),
            "{quest}"
        );
    }
    drop(bot);
    world.end().await;
}

fn choice_labels(dialogue: &NpcDialog) -> Vec<&str> {
    dialogue
        .choices
        .iter()
        .map(|choice| choice.label.as_str())
        .collect()
}

/// NQS-048 (Q-1946): with `quests.label_npc_accept` and `quests.label_npc_decline` set, an offer at an NPC the
/// character may start has the start choice labelled with the first, then a decline choice labelled with the
/// second; the decline closes the dialogue without starting the quest (its token is spent), the start choice
/// starts it. NQS-051's automatic offer keeps `quests.label_accept` and `quests.label_decline`.
#[tokio::test]
async fn q1946_npc_offer_labels_give_a_start_and_a_closing_decline_choice() {
    let _timed = Timed::start("q1946_npc_offer_labels");
    let world = quest_world(quest_content(true, "").file(
        "profile/quests_party.toml",
        "[quests]\nlabel_npc_accept='test.npc_accept'\nlabel_npc_decline='test.npc_decline'",
    ))
    .await;
    let id = seed_player(&world, "OfferPair", 11, BTreeMap::new()).await;
    let (mut bot, entity, entry) = world.join("OfferPair", id).await;
    let giver = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
    let popup = dialog(&mut bot, None).await;
    assert_eq!(
        (popup.style, popup.quest.as_ref().map(|quest| quest.quest)),
        (DialogStyle::Popup, Some(50))
    );
    assert_eq!(choice_labels(&popup), ["quests.accept", "quests.decline"]);
    accept(&bot, popup.token, 1, None);

    let choose = |bot: &Bot| {
        bot.npc_quest_choose(NpcQuestChoose {
            npc: giver,
            quest: 41,
        })
        .unwrap();
    };
    npc_quest_list(&mut bot, giver).await;
    choose(&bot);
    let offer = dialog(&mut bot, None).await;
    assert_eq!(
        (
            offer.style,
            offer.text.as_str(),
            offer.quest.as_ref().map(|quest| quest.quest)
        ),
        (DialogStyle::Viewer, "test.offer", Some(41))
    );
    assert_eq!(choice_labels(&offer), ["test.npc_accept", "test.npc_decline"]);
    accept(&bot, offer.token, 1, None);
    // The decline closed the dialogue: its start choice is no longer answered.
    accept(&bot, offer.token, 0, None);
    let seen = zone_barrier(&mut bot, entity).await;
    assert!(
        !seen.iter().any(|message| matches!(
            message,
            ServerMessage::NpcDialog(_) | ServerMessage::QuestUpdate(_) | ServerMessage::QuestResult(_)
        )),
        "{seen:?}"
    );
    assert!(!records(&world, id).await.contains_key(&41));

    npc_quest_list(&mut bot, giver).await;
    choose(&bot);
    let offer = dialog(&mut bot, None).await;
    assert_eq!(choice_labels(&offer), ["test.npc_accept", "test.npc_decline"]);
    accept(&bot, offer.token, 0, None);
    assert_eq!(update(&mut bot, 41).await.reason, QuestUpdateReason::Start);
    result(&mut bot, None, QuestCode::Ok).await;
    assert_eq!(records(&world, id).await[&41].status, StoredStatus::Active);
    world.end().await;
}

/// NQS-048 (Q-1946): with neither `quests.label_npc_accept` nor `quests.label_npc_decline` set, an offer at an
/// NPC has one choice, labelled `quests.label_accept`, that starts the quest.
#[tokio::test]
async fn q1946_without_npc_offer_labels_the_npc_offer_has_one_accept_choice() {
    let _timed = Timed::start("q1946_npc_offer_default");
    let world = quest_world(quest_content(false, "")).await;
    let id = seed_player(&world, "OfferSingle", 11, BTreeMap::new()).await;
    let (mut bot, _, entry) = world.join("OfferSingle", id).await;
    let giver = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
    // Quest 41 is the giver's only quest here, so talking shows its offer at once (NQS-005).
    let offer = dialog(&mut bot, Some(giver)).await;
    assert_eq!(
        (
            offer.style,
            offer.text.as_str(),
            offer.quest.as_ref().map(|quest| quest.quest)
        ),
        (DialogStyle::Viewer, "test.offer", Some(41))
    );
    assert_eq!(choice_labels(&offer), ["quests.accept"]);
    accept(&bot, offer.token, 0, None);
    assert_eq!(update(&mut bot, 41).await.reason, QuestUpdateReason::Start);
    result(&mut bot, None, QuestCode::Ok).await;
    world.end().await;
}

/// NQS-047, NQS-048, BLS-020: a hand-in chosen in the NPC's quest dialogue (`NpcAnswer` on the
/// complete choice of a `talk = quests` NPC with no other talk, which opens its one quest at once)
/// whose `complete_event` runs `story_scene` sends the character, in order and nothing in between:
/// the completion's `InventoryUpdate { quest }`, `LevelChange`, `SelfStats`, `SkillPoints` (the reward's
/// level), `QuestUpdate { complete, done }`, `QuestReward`, then `StoryScene` (an effect of the completion's run, published in run
/// order), then `QuestResult` without a seq. No `NpcDialogClose` follows the answer: the answer spends
/// the dialogue's token.
#[tokio::test]
async fn bls_020_a_hand_in_complete_event_scene_comes_after_the_reward_and_before_the_result() {
    let _timed = Timed::start("bls_020_hand_in_scene");
    let quests = "[[row]]\nid=130\ntitle='test.quest'\ngiver=[{template=4}]\nrepeat='once'";
    let steps = "[[row]]\nquest=130\nstep=1\nvariant=0\nnpc=4\ntext_ready='test.ready'\n\
                 text_done='test.done'\nneeds=[{kind='item',item=501,count=1,consume=true}]\n\
                 rewards=[{kind='experience',count=100},{kind='money',count=16}]";
    let events = "[[event]]\nid=30\ndo=[{op='story_scene',scene=21,to='self'}]";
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
    let content = small_content(events, "[quests]\nnpc_list_done=false", quests, steps)
        .combat(&combat)
        .file(
            "profile/profile.toml",
            "name='synthetic'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['looks','quests_party','items']",
        )
        .file("profile/items.toml", "")
        .file("tables/quest_scripts.toml", "[[row]]\nquest=130\ncomplete_event=30")
        .file(
            "tables/levels.toml",
            "[[row]]\nlevel=1\nexperience=50\n[[row]]\nlevel=2\nexperience=1000",
        )
        .file(
            "tables/items.toml",
            "[[row]]\nid=501\nname='test.item'\nweight=0\nstack_max=99",
        );
    let world = quest_world(content).await;
    let record = stored(StoredStatus::Ready, 1, 0, None);
    let id = seed_player(&world, "HandIn", 1, BTreeMap::from([(130, record)])).await;
    let mut state = world.saved(id).await;
    state.inventory = vec![instance(1, 0, 701, 501, 1)].into();
    world
        .storage()
        .save_character_state(id, state)
        .unwrap()
        .await
        .unwrap();
    let (mut bot, entity, entry) = world.join("HandIn", id).await;
    let npc = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
    zone_barrier(&mut bot, entity).await;

    let hand_in = dialog(&mut bot, Some(npc)).await;
    assert_eq!(
        (
            hand_in.style,
            hand_in.text.as_str(),
            choice_labels(&hand_in),
            hand_in.quest.as_ref().map(|quest| quest.quest)
        ),
        (
            DialogStyle::Viewer,
            "test.ready",
            vec!["quests.complete"],
            Some(130)
        )
    );
    zone_barrier(&mut bot, entity).await;
    accept(&bot, hand_in.token, 0, None);
    let mut seen = until(&mut bot, |message| {
        matches!(message, ServerMessage::QuestResult(_))
    })
    .await;
    seen.extend(zone_barrier(&mut bot, entity).await);
    let order: Vec<String> = seen
        .iter()
        .map(|message| match message {
            ServerMessage::InventoryUpdate(update) => format!("InventoryUpdate {:?}", update.reason),
            ServerMessage::QuestUpdate(update) => format!(
                "QuestUpdate {} {:?} {:?}",
                update.record.quest, update.reason, update.record.status
            ),
            ServerMessage::QuestReward(reward) => format!("QuestReward {}", reward.quest),
            ServerMessage::StoryScene(scene) => format!("StoryScene {}", scene.scene),
            ServerMessage::QuestResult(result) => format!("QuestResult {:?} {:?}", result.seq, result.code),
            other => format!("{other:?}")
                .split(['(', ' ', '{'])
                .next()
                .unwrap()
                .to_owned(),
        })
        .collect();
    assert_eq!(
        order,
        [
            "InventoryUpdate Quest",
            "LevelChange",
            "SelfStats",
            "SkillPoints",
            "QuestUpdate 130 Complete Done",
            "QuestReward 130",
            "StoryScene 21",
            "QuestResult None Ok",
        ],
        "{seen:#?}"
    );
    assert_eq!(records(&world, id).await[&130].status, StoredStatus::Done);
    drop(bot);
    world.end().await;
}

/// NQS-024, NQS-046: taking a ground item that makes a quest step ready starts the readiness save at
/// once and sends `QuestUpdate { ready }` as soon as it commits, without waiting for a zone tick (an
/// event run's update does the same). Each round drops one of the needed items (unready), takes it back
/// from the ground and counts the manual ticks until the update: none, every time.
#[tokio::test]
async fn nqs_024_046_a_looted_quest_item_sends_ready_the_tick_after_the_pickup() {
    use cs_bot::proto::ItemCode;

    let _timed = Timed::start("nqs_024_loot");
    let world = quest_world(quest_content(false, "")).await;
    let record = QuestRecord {
        variant: 1,
        counters: [2, 1, 0, 0],
        ..stored(StoredStatus::Active, 1, 0, None)
    };
    let id = seed_player(&world, "QuestLooter", 11, BTreeMap::from([(41, record)])).await;
    let (mut looter, _, _) = world.join("QuestLooter", id).await;
    assert_eq!(
        gm_update(&mut looter, "give 501 2", 41).await.reason,
        QuestUpdateReason::Ready
    );
    // The taken item stacks back onto the same slot, so the slot is read once.
    looter.request_inventory().unwrap();
    let slot = recv(&mut looter, |message| match message {
        ServerMessage::Inventory(value) => value.slots.into_iter().find(|slot| slot.inst.item == 501),
        _ => None,
    })
    .await;
    let mut ticks = Vec::new();
    for round in 0..20u16 {
        let seq = 100 + round * 2;
        looter
            .drop_item(ItemDrop {
                seq,
                at: slot.pos.clone(),
                serial: slot.inst.serial,
                count: 1,
            })
            .unwrap();
        let mut bundle = None;
        let code = recv(&mut looter, |message| match message {
            ServerMessage::LootAvailable(available) => {
                bundle = Some(available.bundle);
                None
            }
            ServerMessage::ItemResult(result) if result.seq == seq => Some(result.code),
            _ => None,
        })
        .await;
        assert_eq!(code, ItemCode::Ok);
        settle(&world).await;
        assert_eq!(update(&mut looter, 41).await.reason, QuestUpdateReason::Unready);
        let bundle = bundle.expect("the dropped item's bundle");
        looter.open_loot(bundle).unwrap();
        looter.take_loot(seq + 1, bundle, Some(0)).unwrap();
        let code = recv(&mut looter, |message| match message {
            ServerMessage::ItemResult(result) if result.seq == seq + 1 => Some(result.code),
            _ => None,
        })
        .await;
        assert_eq!(code, ItemCode::Ok, "round {round}");
        let mut waited = 0;
        loop {
            let ready = timeout(Duration::from_millis(100), async {
                loop {
                    if let ServerMessage::QuestUpdate(update) = looter.recv().await.unwrap()
                        && update.record.quest == 41
                    {
                        break update.reason;
                    }
                }
            })
            .await;
            if let Ok(reason) = ready {
                assert_eq!(reason, QuestUpdateReason::Ready, "round {round}");
                break;
            }
            assert!(
                waited < 40,
                "round {round}: no QuestUpdate after {waited} ticks; storage holds {:?}",
                records(&world, id).await.get(&41).map(|record| record.status)
            );
            world.tick(1).await.unwrap();
            waited += 1;
        }
        ticks.push(waited);
    }
    assert!(
        ticks.iter().all(|&waited| waited == 0),
        "ticks to Ready per round: {ticks:?}"
    );
}

/// SVD-012 (Q-2007): NPC and monster copies take 10000 plus a running index in creation order,
/// the zone's start-up copies in file order; a GM `spawn` continues it; the player's id is below
/// 10000; a ground bundle takes an id above the NPC range.
#[tokio::test]
async fn svd_012_npc_ids_follow_the_spawn_file_and_later_copies_continue_the_index() {
    use cs_bot::proto::{EntityKind, ItemCode};

    let _timed = Timed::start("svd_012_ids");
    let world = quest_world(quest_content(false, "")).await;
    let id = seed_player(&world, "IdKeeper", 11, BTreeMap::new()).await;
    let (mut keeper, keeper_entity, entry) = world.join("IdKeeper", id).await;
    assert!((1..10_000).contains(&keeper_entity), "{keeper_entity}");
    let mut seen: Vec<_> = entry.npcs().map(|npc| (npc.id, npc.template)).collect();
    seen.sort_unstable();
    let expected: Vec<_> = NPCS
        .iter()
        .enumerate()
        .map(|(index, &(template, _, _))| (10_000 + index as u32, template))
        .collect();
    assert_eq!(seen, expected);

    keeper.gm_command("spawn 18 2").unwrap();
    let mut spawned = Vec::new();
    recv(&mut keeper, |message| {
        if let ServerMessage::EntitySpawn(spawn) = message
            && matches!(spawn.kind, EntityKind::Npc | EntityKind::Monster)
        {
            spawned.push(spawn.id);
        }
        (spawned.len() == 2).then_some(())
    })
    .await;
    spawned.sort_unstable();
    let next = 10_000 + NPCS.len() as u32;
    assert_eq!(spawned, [next, next + 1]);

    gm(&mut keeper, "give 501 1").await;
    keeper.request_inventory().unwrap();
    let slot = recv(&mut keeper, |message| match message {
        ServerMessage::Inventory(value) => value.slots.into_iter().find(|slot| slot.inst.item == 501),
        _ => None,
    })
    .await;
    keeper
        .drop_item(ItemDrop {
            seq: 7,
            at: slot.pos,
            serial: slot.inst.serial,
            count: 1,
        })
        .unwrap();
    let mut bundle = None;
    let code = recv(&mut keeper, |message| match message {
        ServerMessage::LootAvailable(available) => {
            bundle = Some(available.bundle);
            None
        }
        ServerMessage::ItemResult(result) if result.seq == 7 => Some(result.code),
        _ => None,
    })
    .await;
    assert_eq!(code, ItemCode::Ok);
    let bundle = bundle.expect("the dropped item's bundle");
    assert!(bundle >= 0x8000_0000, "{bundle}");
    world.end().await;
}
