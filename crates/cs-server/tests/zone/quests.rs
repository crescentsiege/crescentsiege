//! Seeded quest acceptance through normal TLS world sessions.

use std::fmt::Write as _;

use cs_bot::ZoneEntry;
use cs_bot::proto::{
    DialogStyle, EntityId, InventoryReason, ItemDrop, NpcAnswer, NpcDialog, NpcQuestChoose, NpcQuestList,
    PartyAnswer, PartyInvite, QuestAction, QuestCode, QuestList, QuestRequest, QuestRewardKind, QuestStatus,
    QuestUpdate, QuestUpdateReason,
};
use cs_storage::{GmLevel, QuestRecord, QuestStatus as StoredStatus};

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

fn release(auto_offers: bool) -> BuiltRelease {
    release_with_settings(auto_offers, "")
}

/// `settings` is appended to the quest and party profile values.
fn release_with_settings(auto_offers: bool, settings: &str) -> BuiltRelease {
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
    dialogues::release_with_files(
        EVENTS,
        RULES,
        &settings,
        [
            (
                "profile/profile.toml",
                "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks','quests_party','items']",
            ),
            ("profile/items.toml", "[ground]\nplayer_drop=true"),
            ("tables/quests.toml", quests.as_str()),
            ("tables/quest_steps.toml", STEPS),
            ("tables/quest_scripts.toml", SCRIPTS),
            (
                "tables/levels.toml",
                "[[row]]\nlevel=1\nexperience=50\n[[row]]\nlevel=2\nexperience=1000",
            ),
            (
                "tables/items.toml",
                "[[row]]
id=501
name='test.item'
weight=0
stack_max=99
[[row]]
id=502
name='test.item'
weight=9",
            ),
            (
                "tables/classes.toml",
                "[[row]]\nid=1\nname='test.quest'\n[[row]]\nid=2\nname='test.quest'\n[[row]]\nid=11\nline=1\nname='test.quest'",
            ),
        ],
    )
}

fn seed_player(db: &SqliteStorage, name: &str, class: u16, records: BTreeMap<u32, QuestRecord>) -> CharId {
    let account = db.get_account_by_name(name).unwrap().unwrap();
    db.set_gm_level(account.id, GmLevel::GameMaster).unwrap();
    let id = db
        .create_character(&cs_storage::NewCharacter {
            account_id: account.id,
            world: WORLD,
            slot: 0,
            name: name.into(),
            race: 1,
            nation: 1,
            class,
            appearance: vec![],
            state: cs_storage::CharacterState {
                zone: 1,
                position: [4.0, 0.0, 4.0],
                hp: 100,
                mp: 50,
                ..Default::default()
            },
        })
        .unwrap()
        .id;
    let mut state = db.load_character(id).unwrap().unwrap().state;
    state.events.quests = records;
    db.save_character_state(id, &state).unwrap();
    id
}

async fn login(server: &Server, tls: BotTls, name: &str, id: CharId) -> (Bot, EntityId, ZoneEntry) {
    timeout(WAIT, async {
        let mut bot = world(server, tls, name).await;
        let entered = bot.select_character(id.0).await.unwrap();
        let joined = bot.zone_ready(entered.zone).await.unwrap();
        (bot, entered.entity, joined)
    })
    .await
    .unwrap()
}

#[track_caller]
fn recv<T>(bot: &mut Bot, mut filter: impl FnMut(ServerMessage) -> Option<T>) -> impl Future<Output = T> {
    let caller = std::panic::Location::caller();
    async move {
        let mut seen = std::collections::VecDeque::new();
        timeout(WAIT, async {
            loop {
                let message = bot.recv().await.unwrap();
                if seen.len() == 8 {
                    seen.pop_front();
                }
                seen.push_back(message.clone());
                if let Some(value) = filter(message) {
                    return value;
                }
            }
        })
        .await
        .unwrap_or_else(|_| unreachable!("expected quest wire message at {caller} after {seen:?}"))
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

async fn result(bot: &mut Bot, seq: Option<u16>, code: QuestCode) {
    let message = recv(bot, |msg| match msg {
        ServerMessage::QuestResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert_eq!((message.seq, message.code), (seq, code), "{message:?}");
}

async fn update(bot: &mut Bot, quest: u32) -> QuestUpdate {
    recv(bot, |msg| match msg {
        ServerMessage::QuestUpdate(update) if update.record.quest == quest => Some(update),
        _ => None,
    })
    .await
}

async fn dialog(bot: &mut Bot, npc: Option<EntityId>) -> NpcDialog {
    if let Some(npc) = npc {
        bot.interact(npc).unwrap();
    }
    recv(bot, |msg| match msg {
        ServerMessage::NpcDialog(dialogue) => Some(dialogue),
        _ => None,
    })
    .await
}

async fn npc_quest_list(bot: &mut Bot, npc: EntityId) -> NpcQuestList {
    bot.interact(npc).unwrap();
    recv(bot, |msg| match msg {
        ServerMessage::NpcQuestList(list) => Some(list),
        _ => None,
    })
    .await
}

async fn gm(bot: &mut Bot, command: &str) -> String {
    bot.gm_command(command).unwrap();
    let result = recv(bot, |msg| match msg {
        ServerMessage::GmResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert!(result.ok, "{command}: {result:?}");
    result.text
}

async fn join_party(leader: &mut Bot, member: &mut Bot, name: &str) {
    leader.party_invite(PartyInvite { name: name.into() }).unwrap();
    let invite = recv(member, |msg| match msg {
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
    recv(member, |msg| {
        matches!(msg, ServerMessage::PartyInfo(_)).then_some(())
    })
    .await;
}

async fn counters(bot: &mut Bot, await_gm: bool) {
    let mut index = 0;
    let mut got_gm = !await_gm;
    recv(bot, |msg| {
        match msg {
            ServerMessage::QuestCounter(counter) => {
                assert_eq!((counter.quest, counter.index, counter.value), (41, index, 1));
                index += 1;
            }
            ServerMessage::GmResult(result) if await_gm => {
                assert!(result.ok, "{result:?}");
                got_gm = true;
            }
            _ => {}
        }
        (index == 2 && got_gm).then_some(())
    })
    .await;
}

#[tokio::test]
async fn t_nqs_07_specialty_party_counters_and_atomic_hand_in() {
    let release = release(false);
    let (_work, _, mut config, tls) = fixture(&release);
    config.worlds[0].simulation_seed = Some(10_407);
    config.limits.rate_gm_burst = 32;
    config.limits.rate_social_burst = 100;
    let names = ["QuestSage", "QuestWarden", "QuestAlly", "QuestScout"];
    seed(&config, &names);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let ids = names.map(|name| seed_player(&db, name, 11, BTreeMap::new()));
    let database = config.storage.path.clone();
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut sage, sage_entity, entry) = login(&server, tls.clone(), names[0], ids[0]).await;
    assert_eq!(
        entry.quest_lists,
        [QuestList {
            part: 0,
            parts: 1,
            records: vec![]
        }]
    );
    let giver = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
    let monster = entry.npcs().find(|npc| npc.template == 18).unwrap().id;
    let (mut warden, warden_entity, _) = login(&server, tls.clone(), names[1], ids[1]).await;
    let (mut ally, _, _) = login(&server, tls.clone(), names[2], ids[2]).await;
    let (mut scout, scout_entity, _) = login(&server, tls, names[3], ids[3]).await;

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

    for bot in [&mut sage, &mut warden, &mut ally, &mut scout] {
        let offer = dialog(bot, Some(giver)).await;
        assert_eq!(
            (offer.text.as_str(), offer.quest.unwrap().variant),
            ("test.offer", 1)
        );
        bot.npc_answer(NpcAnswer {
            token: offer.token,
            choice: 0,
            pick: None,
        })
        .unwrap();
        assert_eq!(update(bot, 41).await.record.status, QuestStatus::Active);
        result(bot, None, QuestCode::Ok).await;
    }
    assert_eq!(dialog(&mut sage, Some(giver)).await.text, "test.active");
    request(&sage, 7, 41, QuestAction::Start, Some(giver), None);
    result(&mut sage, Some(7), QuestCode::WrongState).await;
    request(&sage, 8, 41, QuestAction::Complete, Some(giver), None);
    result(&mut sage, Some(8), QuestCode::WrongState).await;

    join_party(&mut sage, &mut warden, names[1]).await;
    join_party(&mut sage, &mut ally, names[2]).await;
    join_party(&mut sage, &mut scout, names[3]).await;
    gm(&mut scout, "goto 1 16 4").await;
    for (bot, entity) in [(&mut sage, sage_entity), (&mut warden, warden_entity)] {
        bot.attack_start(monster).unwrap();
        recv(bot, |msg| match msg {
            ServerMessage::AttackResult(hit)
                if hit.target == monster && hit.attacker == entity && hit.damage > 0 =>
            {
                Some(())
            }
            _ => None,
        })
        .await;
        bot.attack_stop().unwrap();
    }
    // Finishing the fight through the normal NPC death path preserves both damage entries.
    sage.send(ClientMessage::Target(cs_bot::proto::Target {
        target: Some(monster),
    }))
    .unwrap();
    sage.gm_command("kill").unwrap();
    counters(&mut sage, true).await;
    counters(&mut warden, false).await;
    counters(&mut ally, false).await;
    zone_barrier(&mut scout, scout_entity, |msg| {
        matches!(msg, ServerMessage::QuestCounter(_))
    })
    .await;
    let stored = server
        .storage()
        .load_character(ids[0])
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.state.events.quests[&41].counters, [1, 1, 0, 0]);
    assert_eq!(stored.state.events.vars["started"], 1);
    assert!(gm(&mut sage, "quests").await.contains("variant 1"));
    gm(&mut sage, "questcount 41 0 2").await;
    gm(&mut sage, "give 501 2").await;
    let ready = dialog(&mut sage, Some(giver)).await;
    assert_eq!(
        (ready.style, ready.text.as_str()),
        (DialogStyle::ViewerPick, "test.ready")
    );
    request(&sage, 9, 41, QuestAction::Complete, Some(giver), Some(0));
    result(&mut sage, Some(9), QuestCode::Choose).await;

    request(&sage, 90, 41, QuestAction::Complete, Some(giver), Some(1));
    result(&mut sage, Some(90), QuestCode::NoSpace).await;
    request(&sage, 91, 41, QuestAction::Complete, Some(giver), Some(3));
    result(&mut sage, Some(91), QuestCode::TooHeavy).await;
    gm(&mut sage, "money 1000000000000").await;
    request(&sage, 92, 41, QuestAction::Complete, Some(giver), Some(2));
    result(&mut sage, Some(92), QuestCode::MoneyLimit).await;
    gm(&mut sage, "money 0").await;

    sage.request_inventory().unwrap();
    let slot = recv(&mut sage, |msg| match msg {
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
    let mut drop_ok = false;
    let mut unready = false;
    recv(&mut sage, |message| {
        match message {
            ServerMessage::ItemResult(result) if result.seq == 10 => {
                assert_eq!(result.code, cs_bot::proto::ItemCode::Ok);
                drop_ok = true;
            }
            ServerMessage::QuestUpdate(update) if update.record.quest == 41 => {
                assert_eq!(update.reason, QuestUpdateReason::Unready);
                unready = true;
            }
            _ => {}
        }
        (drop_ok && unready).then_some(())
    })
    .await;
    request(&sage, 11, 41, QuestAction::Check, None, None);
    result(&mut sage, Some(11), QuestCode::Requirements).await;
    request(&sage, 12, 41, QuestAction::Check, None, None);
    result(&mut sage, Some(12), QuestCode::Ok).await;
    gm(&mut sage, "give 501 1").await;
    assert_eq!(
        dialog(&mut sage, Some(giver)).await.style,
        DialogStyle::ViewerPick
    );
    request(&sage, 13, 41, QuestAction::Complete, Some(monster), Some(2));
    result(&mut sage, Some(13), QuestCode::TooFar).await;

    // Force failure after the event transaction has written its new character state.
    let raw = rusqlite::Connection::open(&database).unwrap();
    raw.execute_batch(
        "CREATE TRIGGER reject_quest_write BEFORE INSERT ON character_quests
         WHEN NEW.quest=41 AND NEW.step=2 BEGIN SELECT RAISE(ABORT, 'quest test rollback'); END;",
    )
    .unwrap();
    request(&sage, 14, 41, QuestAction::Complete, Some(giver), Some(2));
    result(&mut sage, Some(14), QuestCode::Failed).await;
    let load = || server.storage().load_character(ids[0]).unwrap();
    let after_failure = load().await.unwrap().unwrap();
    assert_eq!(after_failure.state.events.quests[&41].step, 1);
    assert_eq!(after_failure.state.money, 0);
    assert_eq!(after_failure.state.experience, 0);
    // The normal save path may already have saved the two items, so inspect the live reply too.
    raw.execute_batch("DROP TRIGGER reject_quest_write;").unwrap();

    request(&sage, 15, 41, QuestAction::Complete, Some(giver), Some(2));
    let mut order = Vec::new();
    recv(&mut sage, |msg| match msg {
        ServerMessage::InventoryUpdate(message) if message.reason == InventoryReason::Quest => {
            order.push("inventory");
            None
        }
        ServerMessage::LevelChange(message) if message.id == sage_entity => {
            order.push("level");
            None
        }
        ServerMessage::SelfStats(_) => {
            order.push("stats");
            None
        }
        ServerMessage::QuestUpdate(message) if message.reason == QuestUpdateReason::Step => {
            assert_eq!(
                (message.record.step, message.record.status),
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
        ServerMessage::QuestResult(message) => {
            assert_eq!((message.seq, message.code), (Some(15), QuestCode::Ok));
            Some(())
        }
        _ => None,
    })
    .await;
    assert_eq!(order, ["inventory", "level", "stats", "quest", "reward"]);
    let committed = load().await.unwrap().unwrap();
    assert_eq!(committed.state.money, 12);
    assert_eq!(committed.state.events.quests[&41].step, 2);
    assert!(!committed.state.inventory.iter().any(|slot| slot.item.item == 501));

    let manual = dialog(&mut sage, Some(giver)).await;
    assert_eq!((manual.text.as_str(), manual.choices.len()), ("test.second", 1));
    gm(&mut sage, "money 0").await;
    sage.npc_answer(NpcAnswer {
        token: manual.token,
        choice: 0,
        pick: None,
    })
    .unwrap();
    result(&mut sage, None, QuestCode::Requirements).await;
    gm(&mut sage, "money 12").await;
    request(&sage, 16, 41, QuestAction::Complete, Some(giver), None);
    assert_eq!(update(&mut sage, 41).await.record.step, 3);
    result(&mut sage, Some(16), QuestCode::Ok).await;
    let final_step = dialog(&mut sage, Some(giver)).await;
    assert_eq!(final_step.text, "test.third");
    sage.npc_answer(NpcAnswer {
        token: final_step.token,
        choice: 0,
        pick: None,
    })
    .unwrap();
    assert_eq!(update(&mut sage, 41).await.reason, QuestUpdateReason::Complete);
    result(&mut sage, None, QuestCode::Ok).await;
    let done = load().await.unwrap().unwrap();
    assert_eq!(done.state.events.quests[&41].completions, 1);
    assert_eq!(done.state.events.vars["finished"], 1);
    let offer = dialog(&mut sage, Some(giver)).await;
    assert_eq!(
        (offer.text.as_str(), offer.quest.unwrap().step),
        ("test.offer", 1)
    );
    server.shutdown().await.unwrap();

    // ISV-110: the committed hand-in logs its consumed needs and money reward once each as `quest`; the
    // rolled-back attempt and the non-consuming money check log nothing.
    type Row = (Option<i64>, Option<i64>, i64, Option<i64>, Option<i64>);
    let mut rows: Vec<Row> = raw
        .prepare("SELECT item, count, money, from_character, to_character FROM item_log WHERE kind = 'quest'")
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?))
        })
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    rows.sort();
    let sage_id = Some(i64::try_from(ids[0].0).unwrap());
    assert_eq!(
        rows,
        [
            (None, None, 12, None, sage_id),
            (Some(501), Some(2), 0, sage_id, None),
        ]
    );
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

async fn stored_points(server: &Server, id: CharId, expected: i64) -> cs_storage::Character {
    timeout(WAIT, async {
        loop {
            let saved = server
                .storage()
                .load_character(id)
                .unwrap()
                .await
                .unwrap()
                .unwrap();
            if saved.state.standing.points == expected {
                return saved;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn q_1498_national_points_reward_applies_war_042_and_is_reported() {
    let release = dialogues::release_with_files(
        "",
        "return {
    quest_reward_amount = function(character, kind, code)
        assert(kind == 'national_points' and code == -7)
        return 3000000000
    end,
}",
        "",
        [
            (
                "profile/profile.toml",
                "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks','quests_party','war']",
            ),
            ("profile/war.toml", "[points]\nmin = 0\nmax = 300\n"),
            (
                "tables/quests.toml",
                "[[row]]\nid=60\ntitle='test.quest'\nrepeat='unlimited'\n[[row]]\nid=61\ntitle='test.quest'",
            ),
            (
                "tables/quest_steps.toml",
                "[[row]]
quest=60
step=1
variant=0
rewards=[{kind='money',count=3},{kind='national_points',count=250}]
[[row]]
quest=61
step=1
variant=0
rewards=[{kind='national_points',count=-7}]",
            ),
        ],
    );
    let (_work, _, config, tls) = fixture(&release);
    let name = "QuestPatriot";
    seed(&config, &[name]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let ready = stored(StoredStatus::Ready, 1, 0, None);
    let id = seed_player(&db, name, 1, BTreeMap::from([(60, ready), (61, ready)]));
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, _) = login(&server, tls, name, id).await;

    request(&bot, 1, 60, QuestAction::Complete, None, None);
    let reward = recv(&mut bot, |msg| match msg {
        ServerMessage::QuestReward(reward) => Some(reward),
        _ => None,
    })
    .await;
    assert_eq!(reward.quest, 60);
    assert_eq!(
        reward
            .rewards
            .iter()
            .map(|entry| (entry.kind, entry.count))
            .collect::<Vec<_>>(),
        [
            (QuestRewardKind::Money, 3),
            (QuestRewardKind::NationalPoints, 250)
        ]
    );
    result(&mut bot, Some(1), QuestCode::Ok).await;
    let saved = stored_points(&server, id, 250).await;
    assert_eq!(saved.state.standing.points_month, 250);
    assert_eq!(saved.state.money, 3);

    // Again: WAR-042 clamps both totals at `points.max`.
    request(&bot, 2, 60, QuestAction::Start, None, None);
    result(&mut bot, Some(2), QuestCode::Ok).await;
    request(&bot, 3, 60, QuestAction::Complete, None, None);
    result(&mut bot, Some(3), QuestCode::Ok).await;
    let saved = stored_points(&server, id, 300).await;
    assert_eq!(saved.state.standing.points_month, 300);
    assert_eq!(saved.state.events.quests[&60].completions, 2);

    // A computed amount the i32 WAR-042 delta cannot carry refuses the completion (Q).
    request(&bot, 4, 61, QuestAction::Complete, None, None);
    result(&mut bot, Some(4), QuestCode::Failed).await;
    let saved = stored_points(&server, id, 300).await;
    assert_eq!(saved.state.events.quests[&61].status, StoredStatus::Ready);
    server.shutdown().await.unwrap();
}

async fn quest_record(server: &Server, id: CharId, quest: u32) -> (StoredStatus, u32) {
    let saved = server
        .storage()
        .load_character(id)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    let record = saved.state.events.quests[&quest];
    (record.status, record.completions)
}

/// The messages of one completion up to its `QuestResult`, with the WAR-042 stat values of each
/// `SelfStats` (stats 31 and 32).
async fn completion_messages(bot: &mut Bot, seq: u16) -> Vec<String> {
    let mut seen = Vec::new();
    recv(bot, |message| {
        let stat = |stats: &[cs_bot::proto::StatValue], id| {
            stats
                .iter()
                .find(|stat| stat.id == id)
                .map_or(-1, |stat| stat.value)
        };
        match message {
            ServerMessage::SelfStats(stats) => {
                seen.push(format!(
                    "stats {} {}",
                    stat(&stats.stats, 31),
                    stat(&stats.stats, 32)
                ));
            }
            ServerMessage::QuestUpdate(update) => seen.push(format!("update {}", update.record.quest)),
            ServerMessage::QuestReward(reward) => seen.push(format!("reward {}", reward.quest)),
            ServerMessage::QuestResult(result) if result.seq == Some(seq) => {
                seen.push(format!("result {:?}", result.code));
                return Some(());
            }
            _ => {}
        }
        None
    })
    .await;
    seen
}

// Q-1498, NQS-047, WAR-042 and WAR-074: the completion, NP, monthly points and the clan share are one
// event commit; the open war's tally counts the delta; SelfStats comes before the quest messages; a
// failed commit leaves neither the completion nor the points nor the share.
#[tokio::test]
async fn q_1498_national_points_and_clan_share_commit_with_the_completion() {
    let release = dialogues::release_with_files(
        "",
        "return {clan_auto_share = function(character, clan, gain) return math.floor(gain / 3) end}",
        "",
        [
            (
                "profile/profile.toml",
                "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks','quests_party','social','war']",
            ),
            (
                "profile/social.toml",
                "[clans]\npoints_counter='war_credit'\ndonate_interval=0",
            ),
            (
                "profile/war.toml",
                "[points]
stat = 'war_credit'
min = 0
max = 1000
month_reset = false

[[war]]
id = 7
name = 'test.quest'
zones = [1]
nations = [1, 2]
victory = ['fewer_dead']
closing = [{ at = 0, action = 'end' }]
",
            ),
            (
                "tables/stats.toml",
                "[[row]]\nid=31\nkey='war_credit'\n[[row]]\nid=32\nkey='national_points_month'",
            ),
            (
                "tables/quests.toml",
                "[[row]]\nid=60\ntitle='test.quest'\nrepeat='unlimited'",
            ),
            (
                "tables/quest_steps.toml",
                "[[row]]\nquest=60\nstep=1\nvariant=0\nrewards=[{kind='money',count=3},{kind='national_points',count=30}]",
            ),
        ],
    );
    let (_work, _, config, tls) = fixture(&release);
    let names = ["QuestPatriot", "QuestComrade"];
    seed(&config, &names);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let ready = stored(StoredStatus::Ready, 1, 0, None);
    let id = seed_player(&db, names[0], 1, BTreeMap::from([(60, ready)]));
    let comrade = seed_player(&db, names[1], 1, BTreeMap::new());
    let account = db.get_account_by_name(names[0]).unwrap().unwrap();
    db.set_gm_level(account.id, GmLevel::Administrator).unwrap();
    super::clans::seed_clan(&db, &[id, comrade], "Blue");
    drop(db);
    let server = Server::start(config.clone()).await.unwrap();
    let (mut bot, _, _) = login(&server, tls, names[0], id).await;
    bot.clan_method_set(cs_bot::proto::ClanMethodSet {
        method: cs_bot::proto::ClanMethod::Auto,
    })
    .unwrap();
    recv(&mut bot, |msg| match msg {
        ServerMessage::SocialResult(result) if result.action == cs_bot::proto::SocialAction::ClanMethod => {
            assert_eq!(result.code, cs_bot::proto::SocialCode::Ok);
            Some(())
        }
        _ => None,
    })
    .await;
    bot.gm_command("war open 7").unwrap();
    let opened = recv(&mut bot, |msg| match msg {
        ServerMessage::GmResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert!(opened.ok, "{opened:?}");

    let sql = rusqlite::Connection::open(&config.storage.path).unwrap();
    let character = i64::try_from(id.0).unwrap();
    let stored_row = || {
        sql.query_row(
            "SELECT c.points, c.points_month, c.money, g.points, m.donated
             FROM characters c JOIN clan_members m ON m.character = c.id
             JOIN clans g ON g.id = m.clan WHERE c.id = ?1",
            [character],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    u64::from_be_bytes(row.get(3)?),
                    u64::from_be_bytes(row.get(4)?),
                ))
            },
        )
        .unwrap()
    };
    assert_eq!(stored_row(), (0, 0, 0, 0, 0));

    // 30 NP: a third (10) goes to the clan, NP 20, monthly points 30, in the completion's own commit.
    request(&bot, 1, 60, QuestAction::Complete, None, None);
    assert_eq!(
        completion_messages(&mut bot, 1).await,
        ["stats 20 30", "update 60", "reward 60", "result Ok"]
    );
    assert_eq!(stored_row(), (20, 30, 3, 10, 10));
    assert_eq!(quest_record(&server, id, 60).await, (StoredStatus::Done, 1));
    // WAR-042: the positive delta adds to the tally of the zone's open war.
    timeout(WAIT, async {
        loop {
            let wars = server.storage().stored_wars(WORLD).unwrap().await.unwrap();
            if wars
                .instances
                .iter()
                .any(|war| war.war == 7 && war.tallies.get(&id).is_some_and(|tally| tally.points == 30))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the quest points were not tallied");

    // A failed event commit (the clan write is refused inside it) leaves all of it unchanged.
    request(&bot, 2, 60, QuestAction::Start, None, None);
    result(&mut bot, Some(2), QuestCode::Ok).await;
    sql.execute_batch(
        "CREATE TRIGGER refuse_clan_points BEFORE UPDATE OF points ON clans
         BEGIN SELECT RAISE(ABORT, 'test clan write failure'); END;",
    )
    .unwrap();
    request(&bot, 3, 60, QuestAction::Complete, None, None);
    assert_eq!(completion_messages(&mut bot, 3).await, ["result Failed"]);
    assert_eq!(stored_row(), (20, 30, 3, 10, 10));
    assert_eq!(quest_record(&server, id, 60).await, (StoredStatus::Ready, 1));

    // The refused share released its clan reservation: the next completion commits.
    sql.execute_batch("DROP TRIGGER refuse_clan_points").unwrap();
    request(&bot, 4, 60, QuestAction::Complete, None, None);
    assert_eq!(
        completion_messages(&mut bot, 4).await,
        ["stats 40 60", "update 60", "reward 60", "result Ok"]
    );
    assert_eq!(stored_row(), (40, 60, 6, 20, 20));
    assert_eq!(quest_record(&server, id, 60).await, (StoredStatus::Done, 2));
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_nqs_07_disconnected_damager_gets_durable_kill_credit() {
    let release = release(false);
    let (_work, _, mut config, tls) = fixture(&release);
    config.worlds[0].simulation_seed = Some(10_457);
    let names = ["QuestDeparted", "QuestFinisher"];
    seed(&config, &names);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let record = QuestRecord {
        variant: 1,
        counters: [1, 0, 0, 0],
        ..stored(StoredStatus::Active, 1, 0, None)
    };
    let departed_id = seed_player(&db, names[0], 11, BTreeMap::from([(41, record)]));
    let finisher_id = seed_player(&db, names[1], 11, BTreeMap::new());
    drop(db);

    let server = Server::start(config).await.unwrap();
    let (mut departed, entity, entry) = login(&server, tls.clone(), names[0], departed_id).await;
    let monster = entry.npcs().find(|npc| npc.template == 18).unwrap().id;
    let (mut finisher, _, _) = login(&server, tls.clone(), names[1], finisher_id).await;
    gm(&mut departed, "give 501 2").await;
    departed.attack_start(monster).unwrap();
    recv(&mut departed, |msg| match msg {
        ServerMessage::AttackResult(hit)
            if hit.target == monster && hit.attacker == entity && hit.damage > 0 =>
        {
            Some(())
        }
        _ => None,
    })
    .await;
    departed.attack_stop().unwrap();
    departed
        .send(ClientMessage::Logout(cs_bot::proto::Logout {}))
        .unwrap();
    // Combat updates already on the wire can arrive before the logout acknowledgement.
    timeout(WAIT, async {
        loop {
            match departed.recv().await {
                Err(cs_bot::BotError::Disconnected(reason)) => {
                    assert_eq!(reason, cs_bot::proto::DisconnectReason::Other);
                    break;
                }
                Err(error) => panic!("expected a confirmed logout, got {error}"),
                Ok(ServerMessage::LogoutCountdown(countdown)) => {
                    panic!("unexpected combat logout countdown: {countdown:?}");
                }
                Ok(_) => {}
            }
        }
    })
    .await
    .unwrap();
    drop(departed);

    finisher
        .send(ClientMessage::Target(cs_bot::proto::Target {
            target: Some(monster),
        }))
        .unwrap();
    gm(&mut finisher, "kill").await;
    let saved = server
        .storage()
        .load_character(departed_id)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    let progress = saved.state.events.quests[&41];
    assert_eq!(progress.counters, [2, 1, 0, 0]);
    assert_eq!(progress.status, StoredStatus::Ready);

    let (_departed, _, entry) = login(&server, tls, names[0], departed_id).await;
    let progress = &entry.quest_lists[0].records[0];
    assert_eq!((progress.quest, progress.status), (41, QuestStatus::Ready));
    assert_eq!(progress.counters, [2, 1, 0, 0]);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn gm_level_survives_automatic_login_quest() {
    let release = release(true);
    let (_work, _, mut config, tls) = fixture(&release);
    config.storage.busy_timeout = Duration::from_secs(10);
    let name = "QuestSage";
    let guide = "QuestGuide";
    seed(&config, &[name, guide]);
    let store = SqliteStorage::open_default(&config.storage.path).unwrap();
    let guide_id = seed_player(&store, guide, 1, BTreeMap::new());
    let popup = stored(StoredStatus::Active, 1, 0, None);
    let id = seed_player(&store, name, 1, BTreeMap::from([(50, popup)]));
    let path = config.storage.path.clone();
    let server = Server::start(config).await.unwrap();
    let (mut helper, _, _) = login(&server, tls.clone(), guide, guide_id).await;
    let mut bot = world(&server, tls, name).await;
    let entered = bot.select_character(id.0).await.unwrap();
    let lock = rusqlite::Connection::open(path).unwrap();

    // Zone admission stages the automatic quest. Hold its write until the level command replies.
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    timeout(WAIT, bot.zone_ready(entered.zone))
        .await
        .unwrap()
        .unwrap();
    let command = format!("level 2 {name}");
    helper.gm_command(&command).unwrap();
    let reply = recv(&mut helper, |msg| match msg {
        ServerMessage::GmResult(result) => Some(result),
        _ => None,
    })
    .await;
    lock.execute_batch("ROLLBACK").unwrap();
    assert_eq!(
        (reply.ok, reply.text.as_str()),
        (false, "an item transfer is pending")
    );
    assert_eq!(update(&mut bot, 51).await.reason, QuestUpdateReason::Start);
    gm(&mut helper, &command).await;
    let level = recv(&mut bot, |msg| match msg {
        ServerMessage::LevelChange(change) if change.id == entered.entity && change.own.is_some() => {
            Some(change.level)
        }
        _ => None,
    })
    .await;
    assert_eq!(level, 2);
    server.shutdown().await.unwrap();
    assert_eq!(store.load_character(id).unwrap().unwrap().state.level, 2);
}

#[tokio::test]
async fn q_1140_intro_gate_commits_before_the_q_1154_popup() {
    let release = dialogues::release_with_files(
        "[[event]]\nid=1\ndo=[{op='quest_set',quest=91,status='done',step=1}]",
        "return {}",
        "[quests]\noffer_requires={quest=91,status='done'}",
        [
            (
                "tables/quests.toml",
                "[[row]]\nid=90\ntitle='test.quest'\nauto_offer='popup'\noffer_priority=255\noffer_text='test.offer'\noffer_close=20\noffer_sound=377\n\
                 [[row]]\nid=91\ntitle='test.quest'\nauto_offer='start'",
            ),
            (
                "tables/quest_steps.toml",
                "[[row]]\nquest=90\nstep=1\nvariant=0\n[[row]]\nquest=91\nstep=1\nvariant=0",
            ),
            ("tables/quest_scripts.toml", "[[row]]\nquest=91\nstart_event=1"),
        ],
    );
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Starter", "Waiting"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let starter = seed_player(&db, "Starter", 1, BTreeMap::new());
    let waiting = seed_player(
        &db,
        "Waiting",
        1,
        BTreeMap::from([(91, stored(StoredStatus::Active, 1, 0, None))]),
    );
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, entry) = login(&server, tls.clone(), "Starter", starter).await;
    assert!(entry.quest_lists[0].records.is_empty());
    for (reason, status) in [
        (QuestUpdateReason::Start, QuestStatus::Active),
        (QuestUpdateReason::Set, QuestStatus::Done),
    ] {
        let message = recv(&mut bot, |message| {
            matches!(
                message,
                ServerMessage::QuestUpdate(_) | ServerMessage::NpcDialog(_)
            )
            .then_some(message)
        })
        .await;
        assert!(
            matches!(message, ServerMessage::QuestUpdate(row) if row.record.quest == 91 && row.reason == reason && row.record.status == status)
        );
    }
    let popup = dialog(&mut bot, None).await;
    assert_eq!(
        (
            popup.quest.unwrap().quest,
            popup.style,
            popup.close_after,
            popup.sound
        ),
        (90, DialogStyle::Popup, Some(20), 377)
    );
    assert_eq!(
        db.load_character(starter).unwrap().unwrap().state.events.quests[&91].status,
        StoredStatus::Done
    );

    let (mut bot, _, _) = login(&server, tls, "Waiting", waiting).await;
    assert!(
        timeout(Duration::from_millis(150), dialog(&mut bot, None))
            .await
            .is_err()
    );
    bot.gm_command("quest 91 done 1").unwrap();
    assert_eq!(dialog(&mut bot, None).await.quest.unwrap().quest, 90);
    server.shutdown().await.unwrap();
}

/// NQS-051 (Q-1495): an automatic offer without `offer_text` shows the quest's summary, and without
/// a summary its title; the step's own `text_offer` is not the popup's text.
#[tokio::test]
async fn t_nqs_08_q_1495_offer_without_offer_text_shows_summary_else_title() {
    let release = dialogues::release_with_files(
        "",
        "return {}",
        "",
        [
            (
                "tables/quests.toml",
                "[[row]]\nid=94\ntitle='test.title_a'\nsummary='test.summary_a'\nauto_offer='popup'\noffer_priority=9\n\
                 [[row]]\nid=95\ntitle='test.title_b'\nauto_offer='popup'\noffer_priority=8",
            ),
            (
                "tables/quest_steps.toml",
                "[[row]]\nquest=94\nstep=1\nvariant=0\ntext_offer='test.step_offer'\n\
                 [[row]]\nquest=95\nstep=1\nvariant=0\ntext_offer='test.step_offer'",
            ),
        ],
    );
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Summary", "Title"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let summary = seed_player(&db, "Summary", 1, BTreeMap::new());
    let title = seed_player(
        &db,
        "Title",
        1,
        BTreeMap::from([(94, stored(StoredStatus::Done, 1, 1, Some(1)))]),
    );
    let server = Server::start(config).await.unwrap();
    for (name, id, quest, text) in [
        ("Summary", summary, 94, "test.summary_a"),
        ("Title", title, 95, "test.title_b"),
    ] {
        let (mut bot, _, _) = login(&server, tls.clone(), name, id).await;
        let popup = dialog(&mut bot, None).await;
        assert_eq!(
            (popup.style, popup.quest.unwrap().quest, popup.text.as_str()),
            (DialogStyle::Popup, quest, text),
            "{name}"
        );
    }
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn q_1142_npc_quests_filter_each_giver_and_sort_in_helper_order() {
    let quests = r#"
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
"#;
    let mut steps = String::new();
    for id in 90..=95 {
        writeln!(
            steps,
            "[[row]]\nquest={id}\nstep=1\nvariant=0\ntext_done='test.done'"
        )
        .unwrap();
    }
    let release = dialogues::release_with_files(
        "",
        "return {}",
        "[quests]\nnpc_more=false\nnpc_list_done=false",
        [
            ("tables/quests.toml", quests),
            ("tables/quest_steps.toml", steps.as_str()),
            (
                "tables/classes.toml",
                "[[row]]\nid=1\nname='test.quest'\n[[row]]\nid=11\nline=1\nname='test.quest'",
            ),
        ],
    );
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Specialist"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = seed_player(
        &db,
        "Specialist",
        11,
        BTreeMap::from([
            (91, stored(StoredStatus::Available, 1, 0, None)),
            (94, stored(StoredStatus::Done, 1, 1, Some(1))),
        ]),
    );
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, entry) = login(&server, tls, "Specialist", id).await;
    let giver = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
    let list = npc_quest_list(&mut bot, giver).await;
    assert_eq!(
        list.quests.iter().map(|row| row.quest).collect::<Vec<_>>(),
        [93, 95, 90]
    );
    request(&bot, 1, 91, QuestAction::Start, Some(giver), None);
    result(&mut bot, Some(1), QuestCode::TooFar).await;
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_nqs_08_repeat_reset_cooldown_abandon_and_automatic_offers() {
    let release = release(true);
    let (_work, _, mut config, tls) = fixture(&release);
    config.worlds[0].simulation_seed = Some(10_408);
    config.limits.rate_social_burst = 100;
    let name = "QuestRanger";
    seed(&config, &[name]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let id = seed_player(
        &db,
        name,
        11,
        BTreeMap::from([
            (41, stored(StoredStatus::Done, 3, 1, Some(now - 1))),
            (47, stored(StoredStatus::Done, 1, 1, Some(now - 86_400))),
            (48, stored(StoredStatus::Done, 1, 1, Some(now - 604_800))),
            (49, stored(StoredStatus::Done, 1, 1, Some(now - 604_800))),
            (53, stored(StoredStatus::Done, 1, 1, Some(now - 604_800))),
        ]),
    );
    drop(db);
    let server = Server::start(config.clone()).await.unwrap();
    let (mut bot, entity, entry) = login(&server, tls.clone(), name, id).await;
    assert_eq!(
        entry.quest_lists[0]
            .records
            .iter()
            .map(|record| record.quest)
            .collect::<Vec<_>>(),
        [41, 47, 48, 49, 53],
    );
    let giver = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
    let offered = dialog(&mut bot, None).await;
    assert_eq!(
        (offered.style, offered.text.as_str(), offered.close_after),
        (DialogStyle::Popup, "test.auto", Some(20))
    );
    assert_eq!(offered.quest.unwrap().quest, 50);
    bot.npc_answer(NpcAnswer {
        token: offered.token,
        choice: 1,
        pick: None,
    })
    .unwrap();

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
        (done.style, done.text.as_str()),
        (DialogStyle::Viewer, "test.done")
    );
    assert_eq!(done.quest.unwrap().quest, 49);
    assert!(done.choices.is_empty());

    npc_quest_list(&mut bot, giver).await;
    bot.npc_quest_choose(NpcQuestChoose {
        npc: giver,
        quest: 41,
    })
    .unwrap();
    let repeat = dialog(&mut bot, None).await;
    assert_eq!(
        (repeat.style, repeat.text.as_str(), repeat.quest.unwrap().step),
        (DialogStyle::Viewer, "test.offer", 1)
    );
    assert_eq!(repeat.choices.len(), 1);
    bot.npc_answer(NpcAnswer {
        token: repeat.token,
        choice: 0,
        pick: None,
    })
    .unwrap();
    assert_eq!(update(&mut bot, 41).await.record.completions, 1);
    result(&mut bot, None, QuestCode::Ok).await;
    request(&bot, 1, 41, QuestAction::Abandon, None, None);
    let abandoned = update(&mut bot, 41).await;
    assert_eq!(
        (abandoned.reason, abandoned.record.status, abandoned.deleted),
        (QuestUpdateReason::Abandon, QuestStatus::Done, false)
    );
    result(&mut bot, Some(1), QuestCode::Ok).await;

    request(&bot, 2, 46, QuestAction::Start, Some(giver), None);
    assert_eq!(update(&mut bot, 46).await.record.status, QuestStatus::Ready);
    result(&mut bot, Some(2), QuestCode::Ok).await;
    request(&bot, 3, 46, QuestAction::Abandon, None, None);
    assert!(update(&mut bot, 46).await.deleted);
    result(&mut bot, Some(3), QuestCode::Ok).await;
    request(&bot, 4, 46, QuestAction::Start, Some(giver), None);
    update(&mut bot, 46).await;
    result(&mut bot, Some(4), QuestCode::Ok).await;
    request(&bot, 5, 46, QuestAction::Complete, Some(giver), None);
    update(&mut bot, 46).await;
    result(&mut bot, Some(5), QuestCode::Ok).await;
    assert_eq!(update(&mut bot, 51).await.reason, QuestUpdateReason::Start);
    request(&bot, 6, 46, QuestAction::Start, Some(giver), None);
    result(&mut bot, Some(6), QuestCode::Cooldown).await;

    for (seq, id) in [(7, 47), (8, 48)] {
        request(&bot, seq, id, QuestAction::Start, None, None);
        assert_eq!(update(&mut bot, id).await.record.completions, 1);
        result(&mut bot, Some(seq), QuestCode::Ok).await;
    }
    request(&bot, 88, 50, QuestAction::Start, None, None);
    result(&mut bot, Some(88), QuestCode::TooMany).await;
    request(&bot, 9, 49, QuestAction::Start, None, None);
    result(&mut bot, Some(9), QuestCode::WrongState).await;
    request(&bot, 10, 51, QuestAction::Complete, None, None);
    update(&mut bot, 51).await;
    result(&mut bot, Some(10), QuestCode::Ok).await;
    let next = dialog(&mut bot, None).await;
    assert_eq!(next.quest.unwrap().quest, 52);
    bot.npc_answer(NpcAnswer {
        token: next.token,
        choice: 1,
        pick: None,
    })
    .unwrap();

    gm(&mut bot, "quest 41 ready 3").await;
    request(&bot, 11, 41, QuestAction::Complete, Some(giver), None);
    assert_eq!(update(&mut bot, 41).await.record.completions, 2);
    result(&mut bot, Some(11), QuestCode::Ok).await;
    request(&bot, 12, 41, QuestAction::Start, Some(giver), None);
    result(&mut bot, Some(12), QuestCode::WrongState).await;
    zone_barrier(&mut bot, entity, |msg| matches!(msg, ServerMessage::NpcDialog(_))).await;

    sleep(Duration::from_secs(2)).await;
    request(&bot, 13, 46, QuestAction::Start, Some(giver), None);
    assert_eq!(update(&mut bot, 46).await.record.completions, 1);
    result(&mut bot, Some(13), QuestCode::Ok).await;
    request(&bot, 14, 47, QuestAction::Abandon, None, None);
    update(&mut bot, 47).await;
    result(&mut bot, Some(14), QuestCode::Ok).await;
    drop(bot);
    server.shutdown().await.unwrap();
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, entry) = login(&server, tls, name, id).await;
    assert!(
        entry.quest_lists[0]
            .records
            .iter()
            .any(|record| record.quest == 41 && record.completions == 2)
    );
    assert_eq!(dialog(&mut bot, None).await.quest.unwrap().quest, 50);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_nqs_01_terminal_quest_routing_and_list_limit() {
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
id=102
title='test.quest'
giver=[{template=4}]
[[row]]
id=103
title='test.quest'
giver=[{template=4}]
repeat='cooldown'
cooldown=3600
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
quest=102
step=1
variant=0
npc=4
text_done='test.active'
[[row]]
quest=102
step=2
variant=0
npc=4
[[row]]
quest=103
step=1
variant=0
npc=4
text_done='test.done'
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
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let mut records = BTreeMap::from([
        (100, stored(StoredStatus::Available, 1, 0, None)),
        (
            101,
            QuestRecord {
                variant: 1,
                ..stored(StoredStatus::Done, 2, 1, Some(now))
            },
        ),
        (102, stored(StoredStatus::Done, 2, 1, Some(now))),
        (103, stored(StoredStatus::Done, 1, 1, Some(now))),
        (104, stored(StoredStatus::Done, 1, 1, Some(now))),
    ]);
    for id in (110..=141).rev() {
        writeln!(
            quests,
            "[[row]]\nid={id}\ntitle='test.quest'\ngiver=[{{template=4}}]"
        )
        .unwrap();
        writeln!(
            steps,
            "[[row]]\nquest={id}\nstep=1\nvariant=0\ntext_done='test.done'"
        )
        .unwrap();
        records.insert(id, stored(StoredStatus::Done, 1, 1, Some(now)));
    }
    let release = dialogues::release_with_files(
        "",
        "return {}",
        "[quests]\nnpc_more=false",
        [
            ("tables/quests.toml", quests.as_str()),
            ("tables/quest_steps.toml", steps.as_str()),
        ],
    );
    let (_work, _, config, tls) = fixture(&release);
    let name = "QuestArchivist";
    seed(&config, &[name]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = seed_player(&db, name, 1, records);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, entity, entry) = login(&server, tls, name, id).await;
    let hand_in = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
    let giver = entry.npcs().find(|npc| npc.template == 16).unwrap().id;

    let list = npc_quest_list(&mut bot, hand_in).await;
    let expected: Vec<_> = [100, 101].into_iter().chain(110..140).collect();
    assert_eq!(
        list.quests.iter().map(|quest| quest.quest).collect::<Vec<_>>(),
        expected
    );
    bot.npc_quest_choose(NpcQuestChoose {
        npc: hand_in,
        quest: 140,
    })
    .unwrap();
    zone_barrier(&mut bot, entity, |msg| matches!(msg, ServerMessage::NpcDialog(_))).await;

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
    zone_barrier(&mut bot, entity, |msg| matches!(msg, ServerMessage::NpcDialog(_))).await;

    let done = dialog(&mut bot, Some(giver)).await;
    let quest = done.quest.unwrap();
    assert_eq!((quest.quest, quest.step), (104, 2));
    assert_eq!(
        (done.style, done.text.as_str()),
        (DialogStyle::Viewer, "test.done")
    );
    assert!(done.choices.is_empty());
    server.shutdown().await.unwrap();
}

/// NQS-044: at `quests.max_records` (its minimum, 64) no start, forced start or set may add a
/// record, while one that reuses an existing record still succeeds.
#[tokio::test]
async fn nqs_044_record_limit_refuses_one_more_record() {
    let mut quests = String::new();
    let mut steps = String::new();
    let mut records = BTreeMap::new();
    for id in 200..=264 {
        writeln!(quests, "[[row]]\nid={id}\ntitle='test.quest'").unwrap();
        if id == 200 {
            writeln!(quests, "repeat='unlimited'").unwrap();
        }
        writeln!(steps, "[[row]]\nquest={id}\nstep=1\nvariant=0").unwrap();
        if id < 263 {
            records.insert(id, stored(StoredStatus::Done, 1, 1, Some(1)));
        }
    }
    let release = dialogues::release_with_files(
        "
[[event]]
id=90
do=[{op='quest_start',quest=264,force=true},{op='set_var',name='forced',value=1}]
[[event]]
id=91
do=[{op='quest_set',quest=264,status='active',step=1},{op='set_var',name='set',value=1}]
",
        "return {}",
        "[quests]\nmax_records=64",
        [
            ("tables/quests.toml", quests.as_str()),
            ("tables/quest_steps.toml", steps.as_str()),
        ],
    );
    let (_work, _, config, tls) = fixture(&release);
    let name = "QuestHoarder";
    seed(&config, &[name]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = seed_player(&db, name, 1, records);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, _) = login(&server, tls, name, id).await;
    let stored_records = || async {
        server
            .storage()
            .load_character(id)
            .unwrap()
            .await
            .unwrap()
            .unwrap()
            .state
            .events
    };

    // The 64th record is allowed.
    request(&bot, 1, 263, QuestAction::Start, None, None);
    result(&mut bot, Some(1), QuestCode::Ok).await;
    // A 65th is refused by a request, a forced start, an event set and a GM set.
    request(&bot, 2, 264, QuestAction::Start, None, None);
    result(&mut bot, Some(2), QuestCode::TooMany).await;
    assert_eq!(gm(&mut bot, "event 90").await, "event stopped");
    assert_eq!(gm(&mut bot, "event 91").await, "event stopped");
    bot.gm_command("quest 264 active 1").unwrap();
    let refused = recv(&mut bot, |msg| match msg {
        ServerMessage::GmResult(result) => Some(result),
        _ => None,
    })
    .await;
    assert!(!refused.ok, "{refused:?}");
    let events = stored_records().await;
    assert_eq!(events.quests.len(), 64);
    assert!(!events.quests.contains_key(&264));
    assert!(events.vars.is_empty(), "{:?}", events.vars);

    // Restarting a repeatable quest reuses its record.
    request(&bot, 3, 200, QuestAction::Start, None, None);
    result(&mut bot, Some(3), QuestCode::Ok).await;
    // Abandoning a quest never completed deletes its record and frees a place.
    request(&bot, 4, 263, QuestAction::Abandon, None, None);
    result(&mut bot, Some(4), QuestCode::Ok).await;
    request(&bot, 5, 264, QuestAction::Start, None, None);
    result(&mut bot, Some(5), QuestCode::Ok).await;
    let events = stored_records().await;
    assert_eq!(events.quests.len(), 64);
    // Steps without needs are ready at once.
    assert_eq!(events.quests[&200].status, StoredStatus::Ready);
    assert_eq!(events.quests[&264].status, StoredStatus::Ready);
    assert!(!events.quests.contains_key(&263));
    server.shutdown().await.unwrap();
}

struct ChildServer(std::process::Child);

impl Drop for ChildServer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Runs the server binary as a child process, so a test can kill it, and enters `id` in it.
async fn child_server(
    work: &TempDir,
    config_file: &std::path::Path,
    tls: BotTls,
    name: &str,
    id: CharId,
) -> (ChildServer, Bot, ZoneEntry) {
    use std::{fs, net::SocketAddr, process::Stdio};

    let config_bytes = fs::read_to_string(config_file)
        .unwrap()
        .replace("[world]\n", "[world]\nsimulation_seed = 10470\n");
    fs::write(config_file, config_bytes).unwrap();
    let log = work.path().join("audit.log");
    let ready = work.path().join("server.ready");
    let mut process = ChildServer(
        super::super::cmd_with_clean_env()
            .args(["run", "--config"])
            .arg(config_file)
            .arg("--ready-file")
            .arg(&ready)
            .stdout(Stdio::null())
            .stderr(fs::File::create(&log).unwrap())
            .spawn()
            .unwrap(),
    );
    let address: SocketAddr = timeout(WAIT, async {
        loop {
            let logs = fs::read_to_string(&log).unwrap();
            if ready.exists()
                && let Some(address) = logs.lines().find_map(|line| {
                    let (_, rest) = line.split_once("login_address=Some(")?;
                    rest.split_once(')')?.0.parse().ok()
                })
            {
                break address;
            }
            assert!(process.0.try_wait().unwrap().is_none(), "{logs}");
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let mut login = begin(address, tls.clone()).await;
    login.login(name, PASSWORD).await.unwrap().unwrap();
    let ticket = login.select_server(WORLD).await.unwrap();
    let mut bot = connect(SocketAddr::new(address.ip(), ticket.port), tls).await;
    bot.hello(Hello {
        role: Role::World,
        ..hello()
    })
    .await
    .unwrap()
    .unwrap();
    bot.ticket(&ticket.ticket).await.unwrap();
    let entered = bot.select_character(id.0).await.unwrap();
    let entry = bot.zone_ready(entered.zone).await.unwrap();
    (process, bot, entry)
}

#[tokio::test]
async fn t_nqs_07_killed_server_cannot_leave_a_partial_hand_in() {
    use rusqlite::ErrorCode;

    let release = release(false);
    let (work, config_file, config, tls) = fixture(&release);
    let name = "QuestCrash";
    seed(&config, &[name]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = seed_player(&db, name, 11, BTreeMap::new());
    drop(db);
    let (mut process, mut bot, entry) = child_server(&work, &config_file, tls, name, id).await;
    let giver = entry.npcs().find(|npc| npc.template == 4).unwrap().id;
    dialog(&mut bot, Some(giver)).await;
    request(&bot, 1, 41, QuestAction::Start, Some(giver), None);
    result(&mut bot, Some(1), QuestCode::Ok).await;
    gm(&mut bot, "questcount 41 0 2").await;
    gm(&mut bot, "questcount 41 1 1").await;
    gm(&mut bot, "give 501 2").await;
    let before = update(&mut bot, 41).await;
    assert_eq!(before.record.status, QuestStatus::Ready);

    // The trigger holds the writer after inventory, money and XP have been staged in SQLite.
    let raw = rusqlite::Connection::open(&config.storage.path).unwrap();
    raw.execute_batch(
        "CREATE TRIGGER delay_quest_commit BEFORE INSERT ON character_quests
         WHEN NEW.quest=41 AND NEW.step=2 BEGIN
           SELECT sum(i) FROM (
             WITH RECURSIVE delay(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM delay WHERE i < 1000000000)
             SELECT i FROM delay
           );
         END;",
    )
    .unwrap();
    raw.busy_timeout(Duration::ZERO).unwrap();
    request(&bot, 2, 41, QuestAction::Complete, Some(giver), Some(2));
    timeout(WAIT, async {
        let mut locked = 0;
        while locked < 3 {
            match raw.execute_batch("BEGIN IMMEDIATE") {
                Ok(()) => {
                    raw.execute_batch("ROLLBACK").unwrap();
                    locked = 0;
                }
                Err(error) if error.sqlite_error_code() == Some(ErrorCode::DatabaseBusy) => locked += 1,
                Err(error) => panic!("could not probe the quest transaction: {error}"),
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    process.0.kill().unwrap();
    assert!(!process.0.wait().unwrap().success());
    let storage = SqliteStorage::open_default(&config.storage.path).unwrap();
    let recovered = storage.load_character(id).unwrap().unwrap();
    assert_eq!(
        (
            recovered.state.money,
            recovered.state.experience,
            recovered.state.level
        ),
        (0, 0, 1)
    );
    assert_eq!(recovered.state.events.quests[&41].status, StoredStatus::Ready);
    assert_eq!(recovered.state.events.quests[&41].step, 1);
    assert_eq!(
        recovered
            .state
            .inventory
            .iter()
            .filter(|slot| slot.item.item == 501)
            .map(|slot| slot.item.count)
            .sum::<u32>(),
        2
    );
}

/// NQS-121, T-NQS-15: kill counters reach storage within `quests.counter_flush` (its minimum,
/// 1 s) of the change, so a killed process keeps them.
#[tokio::test]
async fn nqs_121_killed_server_keeps_kill_counters_within_the_flush_bound() {
    let release = release_with_settings(false, "counter_flush=1.0");
    let (work, config_file, config, tls) = fixture(&release);
    let name = "QuestCounter";
    seed(&config, &[name]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let record = QuestRecord {
        variant: 1,
        ..stored(StoredStatus::Active, 1, 0, None)
    };
    let id = seed_player(&db, name, 11, BTreeMap::from([(41, record)]));
    let (mut process, mut bot, entry) = child_server(&work, &config_file, tls, name, id).await;
    let monster = entry.npcs().find(|npc| npc.template == 18).unwrap().id;
    // A hit puts the character on the damage list, which is what credits the kill.
    bot.attack_start(monster).unwrap();
    recv(&mut bot, |msg| match msg {
        ServerMessage::AttackResult(hit) if hit.target == monster && hit.damage > 0 => Some(()),
        _ => None,
    })
    .await;
    bot.attack_stop().unwrap();
    bot.send(ClientMessage::Target(cs_bot::proto::Target {
        target: Some(monster),
    }))
    .unwrap();
    bot.gm_command("kill").unwrap();
    counters(&mut bot, true).await;
    let changed = std::time::Instant::now();
    let deadline = Duration::from_secs(1);
    let persisted = loop {
        let counters = db.load_character(id).unwrap().unwrap().state.events.quests[&41].counters;
        if counters == [1, 1, 0, 0] {
            break changed.elapsed();
        }
        assert!(
            changed.elapsed() <= deadline,
            "counters {counters:?} not written within the flush bound"
        );
        sleep(Duration::from_millis(10)).await;
    };
    assert!(persisted <= deadline, "{persisted:?}");
    process.0.kill().unwrap();
    assert!(!process.0.wait().unwrap().success());
    drop(db);
    let storage = SqliteStorage::open_default(&config.storage.path).unwrap();
    let recovered = storage.load_character(id).unwrap().unwrap();
    let progress = recovered.state.events.quests[&41];
    assert_eq!(
        (progress.status, progress.counters),
        (StoredStatus::Active, [1, 1, 0, 0])
    );
}
