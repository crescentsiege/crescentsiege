//! T-NQS-17 and T-NQS-18 server sessions (TST-004).

#![allow(
    clippy::panic,
    reason = "acceptance failures must identify the packet or fixture"
)]

mod fixture;
mod oracle;
mod presentation;

use std::{collections::BTreeSet, path::Path};

use cs_bot::{Bot, proto::*};
use cs_formats::table::Value as Cell;
use cs_profile::engine::items::{
    DEFAULT_LEFT_HAND, DEFAULT_RIGHT_HAND, EQUIPMENT_SLOTS, ITEM_VARIANTS, ITEMS, MISSING_VARIANT,
    VARIANT_DIVISOR,
};
use cs_server::{
    content::ContentBundle,
    server::{CombatTestCommand as Command, CombatTestReply as Reply, Server},
};
use cs_storage::{
    CharId, GmLevel, SqliteStorage, Storage,
    world::{WorldRequest, WorldResponse},
};
use cs_world::items::resolve_rows;
use tokio::time::timeout;

use super::{
    BuiltRelease, WAIT, login_network,
    m6_exit::{join_as, profile_release},
    m9_exit::starting_character,
    network_support::{Audit, recv_without_server_clock},
};
use fixture::{Npc, Scenario};
use oracle::{Oracle, Step};

const WORLD: u16 = 1;
const A: &str = "QuestAlpha";
const B: &str = "QuestBeta";
const GM: &str = "QuestGuide";

#[derive(Clone, Copy)]
enum Exit {
    Kill,
    Milestone,
}

impl Exit {
    fn name(self) -> &'static str {
        match self {
            Self::Kill => "T-NQS-17",
            Self::Milestone => "T-NQS-18",
        }
    }

    fn milestone(self) -> bool {
        matches!(self, Self::Milestone)
    }
}

struct Peer {
    bot: Bot,
    name: &'static str,
    character: u64,
    entity: EntityId,
    trace: Vec<ServerMessage>,
    snapshot: Vec<QuestList>,
    xp: u64,
    money: u64,
    class: u16,
    level: u16,
}

impl Peer {
    async fn receive<T>(&mut self, step: &str, mut select: impl FnMut(&ServerMessage) -> Option<T>) -> T {
        timeout(WAIT, async {
            loop {
                let message = recv_without_server_clock(&mut self.bot)
                    .await
                    .unwrap_or_else(|error| panic!("{}: {step}: {error}", self.name));
                let result = select(&message);
                self.trace.push(message);
                if let Some(value) = result {
                    return value;
                }
            }
        })
        .await
        .unwrap_or_else(|_| {
            let recent: Vec<_> = self.trace.iter().rev().take(6).collect();
            panic!("{}: waiting for {step}, last replies: {recent:?}", self.name)
        })
    }

    async fn sync(&mut self) {
        let id = self.entity;
        self.bot.class_change_query(id).unwrap();
        self.receive("zone barrier", |msg| match msg {
            ServerMessage::ClassChangeOffer(offer) if offer.npc == id => Some(()),
            _ => None,
        })
        .await;
        self.trace.pop();
    }

    async fn dialogue(
        &mut self,
        npc: EntityId,
        first: Window,
        quest: u32,
        status: Option<QuestStatus>,
    ) -> NpcDialog {
        let dialog = match first {
            Window::List(list) => {
                assert_eq!(list.npc, npc);
                let matches: Vec<_> = list.quests.iter().filter(|entry| entry.quest == quest).collect();
                assert_eq!(matches.len(), 1, "{quest} in {list:?}");
                assert_eq!(matches[0].status, status, "{quest} in {list:?}");
                self.bot.npc_quest_choose(NpcQuestChoose { npc, quest }).unwrap();
                self.receive("quest viewer", |msg| match msg {
                    ServerMessage::NpcDialog(dialog) => Some(dialog.clone()),
                    _ => None,
                })
                .await
            }
            Window::Dialog(dialog) => dialog,
            Window::Menu(menu) => panic!("unexpected native menu {menu:?} for quest {quest}"),
        };
        assert_eq!((dialog.npc, dialog.style), (Some(npc), DialogStyle::Viewer));
        assert!(
            matches!(&dialog.quest, Some(row) if (row.quest, row.step, row.variant) == (quest, 1, 0)),
            "{dialog:?}"
        );
        assert_eq!(dialog.choices.len(), 1, "{dialog:?}");
        dialog
    }

    fn answer(&self, dialogue: &NpcDialog, index: usize) {
        self.bot
            .npc_answer(NpcAnswer {
                token: dialogue.token,
                choice: index.try_into().unwrap(),
                pick: None,
            })
            .unwrap();
    }

    async fn window(&mut self) -> Window {
        self.receive("NPC window", |msg| match msg {
            ServerMessage::NpcQuestList(list) => Some(Window::List(list.clone())),
            ServerMessage::NpcDialog(dialog) => Some(Window::Dialog(dialog.clone())),
            ServerMessage::NpcMenu(menu) => Some(Window::Menu(menu.clone())),
            _ => None,
        })
        .await
    }

    async fn interact(&mut self, npc: EntityId) -> Window {
        self.bot.interact(npc).unwrap();
        self.window().await
    }

    async fn arrive(&mut self, zone: ZoneId) {
        let entry = self.bot.zone_ready(zone).await.unwrap();
        assert_eq!(entry.entered.zone, zone);
        assert_eq!(entry.stats.unwrap().experience, self.xp);
    }

    fn check_xp(&mut self, cursor: usize, oracle: &Oracle, amount: u64) {
        let stats: Vec<_> = self.trace[cursor..]
            .iter()
            .filter_map(|msg| match msg {
                ServerMessage::SelfStats(stats) => Some(stats),
                _ => None,
            })
            .collect();
        assert!(stats.iter().all(|stats| stats.hp > 0), "{} died", self.name);
        let experience = stats
            .last()
            .expect("missing SelfStats after awarding XP")
            .experience;
        let changes: Vec<_> = self.trace[cursor..]
            .iter()
            .filter_map(|msg| match msg {
                ServerMessage::LevelChange(change) if change.id == self.entity => {
                    Some((change.level, change.own.as_ref().unwrap().experience))
                }
                _ => None,
            })
            .collect();
        let level = match changes.as_slice() {
            [] => self.level,
            [(level, xp)] if *level > self.level && *xp == experience => *level,
            _ => panic!(
                "{} invalid level change after awarding {amount}: {changes:?}",
                self.name
            ),
        };
        assert_eq!(
            oracle.xp_gain((self.level, self.xp), (level, experience)),
            amount,
            "{} XP after awarding {amount}",
            self.name
        );
        self.xp = experience;
        self.level = level;
    }
}

enum Window {
    List(NpcQuestList),
    Dialog(NpcDialog),
    Menu(NpcMenu),
}

fn choice(dialog: &NpcDialog, label: &str) -> usize {
    dialog
        .choices
        .iter()
        .position(|choice| choice.label == label)
        .unwrap_or_else(|| panic!("missing {label:?} in {dialog:?}"))
}

async fn command(server: &Server, zone: ZoneId, request: Command) -> Option<Reply> {
    timeout(WAIT, server.test_combat(WORLD, zone, request))
        .await
        .unwrap()
}

async fn advance(server: &Server, zone: ZoneId, ticks: u64) {
    assert!(matches!(
        command(server, zone, Command::AdvanceTicks(ticks)).await,
        Some(Reply::TickTimes { .. })
    ));
}

fn distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.into_iter()
        .zip(b)
        .map(|(a, b)| (a - b).powi(2))
        .sum::<f32>()
        .sqrt()
}

async fn locate(server: &Server, zone: ZoneId, npc: Npc) -> (EntityId, [f32; 3]) {
    let Some(Reply::NpcSpawn { id, position, .. }) =
        command(server, zone, Command::SpawnedNpc(npc.template)).await
    else {
        panic!("NPC template {} has no spawn in zone {zone}", npc.template);
    };
    if let Some(expected) = npc.position {
        assert!(
            distance(position, expected) < 3.0,
            "NPC {} is at {position:?}, expected near {expected:?}",
            npc.template
        );
    }
    (id, position)
}

async fn gm(helper: &mut Peer, audit: &Audit, line: &str) {
    let result = gm_result(helper, audit, line).await;
    assert!(result.ok, "{line}: {result:?}");
}

async fn gm_result(helper: &mut Peer, audit: &Audit, line: &str) -> GmResult {
    helper.bot.gm_command(line).unwrap();
    let result = helper
        .receive(line, |msg| match msg {
            ServerMessage::GmResult(result) => Some(result.clone()),
            _ => None,
        })
        .await;
    assert!(
        audit.contains(&format!("character={GM} command={line:?} ok={}", result.ok)),
        "GM audit for {line}"
    );
    result
}

async fn form(players: &mut [Peer; 2]) -> u32 {
    let [a, b] = players;
    a.bot.party_invite(PartyInvite { name: b.name.into() }).unwrap();
    let invite = b
        .receive("party invitation", |msg| match msg {
            ServerMessage::PartyInvited(invite) => Some(invite.clone()),
            _ => None,
        })
        .await;
    assert_eq!(
        (invite.from, invite.name.as_str(), invite.level),
        (a.character, a.name, a.level)
    );
    b.bot
        .party_answer(PartyAnswer {
            from: invite.from,
            accept: true,
            blocked: false,
        })
        .unwrap();
    let ids = [a.character, b.character];
    let mut expected = None;
    for peer in players {
        let info = peer
            .receive("party info before members", |msg| match msg {
                ServerMessage::PartyInfo(info) => Some(info.clone()),
                ServerMessage::PartyMember(_) => panic!("party member before PartyInfo"),
                _ => None,
            })
            .await;
        assert_eq!(info.leader, ids[0]);
        if let Some(id) = expected.replace(info.party) {
            assert_eq!(id, info.party);
        }
        for id in ids {
            let member = peer
                .receive("party member", |msg| match msg {
                    ServerMessage::PartyMember(reply) => Some(reply.member.clone()),
                    _ => None,
                })
                .await;
            assert_eq!(
                (member.id, member.leader, member.online, member.level),
                (id, id == ids[0], true, peer.level)
            );
        }
    }
    expected.unwrap()
}

async fn leave(players: &mut [Peer; 2]) {
    let member = players[1].character;
    players[1].bot.party_leave().unwrap();
    for peer in players.iter_mut() {
        let removed = peer
            .receive("party member leaves", |msg| match msg {
                ServerMessage::PartyRemoved(removed) => Some(removed.clone()),
                _ => None,
            })
            .await;
        assert_eq!(
            (removed.member, removed.reason),
            (member, PartyRemovedReason::Left)
        );
    }
    let disbanded = players[0]
        .receive("remaining party disbands", |msg| match msg {
            ServerMessage::PartyDisbanded(reply) => Some(reply.reason),
            _ => None,
        })
        .await;
    assert_eq!(disbanded, PartyDisbandedReason::TooFew);
}

fn record(
    update: &QuestUpdate,
    quest: u32,
    status: QuestStatus,
    reason: QuestUpdateReason,
    completions: u32,
) {
    assert_eq!(
        (update.record.quest, update.record.step, update.record.variant),
        (quest, 1, 0)
    );
    assert_eq!(
        (update.record.status, update.reason, update.deleted),
        (status, reason, false)
    );
    assert_eq!(update.record.completions, completions);
    assert_eq!(update.record.completed_at.is_some(), completions != 0);
}

async fn start_quest(peer: &mut Peer, giver: EntityId, quest: u32, exit: Exit, accept: &str) {
    let window = peer.interact(giver).await;
    if exit.milestone() {
        assert!(
            matches!(window, Window::List(_)),
            "T-NQS-18 requires NpcQuestChoose at the giver"
        );
    }
    let dialog = peer.dialogue(giver, window, quest, None).await;
    assert_eq!(
        peer.snapshot,
        [QuestList {
            part: 0,
            parts: 1,
            records: vec![]
        }]
    );
    peer.answer(&dialog, choice(&dialog, accept));
    let update = peer
        .receive("quest start update", |msg| match msg {
            ServerMessage::QuestUpdate(update) => Some(update.clone()),
            ServerMessage::QuestResult(result) => panic!("quest start ended before its update: {result:?}"),
            _ => None,
        })
        .await;
    record(&update, quest, QuestStatus::Active, QuestUpdateReason::Start, 0);
    assert!(update.record.counters.iter().all(|&counter| counter == 0));
    let result = peer
        .receive("quest start result", |msg| match msg {
            ServerMessage::QuestResult(result) => Some(result.clone()),
            _ => None,
        })
        .await;
    assert_eq!(
        (result.quest, result.seq, result.code),
        (quest, None, QuestCode::Ok)
    );
}

async fn hand_in(
    peer: &mut Peer,
    target: EntityId,
    step: &Step,
    content: &ContentBundle,
    scenario: &Scenario,
    oracle: &Oracle,
) {
    let window = match peer.interact(target).await {
        Window::Menu(menu) => {
            assert_eq!(menu.npc, target);
            let menus = &content.tables["npc_menus"];
            let row = menus.get(u32::from(menu.menu)).unwrap();
            let options = oracle::list(row.get("choices"));
            let index = options
                .iter()
                .position(|option| oracle::label(oracle::field(option, "action")) == "quests")
                .expect("missing quests action in hand-in menu");
            peer.bot
                .npc_menu_choice(target, menu.menu, index.try_into().unwrap())
                .unwrap();
            peer.window().await
        }
        Window::Dialog(dialog) if dialog.quest.is_none() => {
            assert_eq!((dialog.npc, dialog.style), (Some(target), DialogStyle::Menu));
            peer.answer(&dialog, choice(&dialog, &scenario.contracts_label));
            peer.window().await
        }
        window => window,
    };
    let dialog = peer
        .dialogue(target, window, step.quest, Some(QuestStatus::Ready))
        .await;
    assert_eq!(dialog.npc, Some(target));
    let cursor = peer.trace.len();
    let complete = content
        .profile
        .str("quests.label_complete")
        .unwrap_or("quests.complete");
    peer.answer(&dialog, choice(&dialog, complete));
    peer.receive("hand-in QuestResult", |msg| {
        matches!(msg, ServerMessage::QuestResult(_)).then_some(())
    })
    .await;
    peer.sync().await;

    let ordered: Vec<_> = peer.trace[cursor..]
        .iter()
        .filter(|msg| match msg {
            ServerMessage::LevelChange(change) => change.id == peer.entity,
            ServerMessage::InventoryUpdate(_)
            | ServerMessage::SelfStats(_)
            | ServerMessage::QuestUpdate(_)
            | ServerMessage::QuestCounter(_)
            | ServerMessage::QuestReward(_)
            | ServerMessage::QuestResult(_) => true,
            _ => false,
        })
        .collect();
    let [
        ServerMessage::InventoryUpdate(inventory),
        before_update @ ..,
        ServerMessage::QuestUpdate(update),
        ServerMessage::QuestReward(reward),
        ServerMessage::QuestResult(result),
    ] = ordered.as_slice()
    else {
        panic!(
            "{}: NQS-047 completion reply order for {}: {ordered:?}",
            peer.name, step.quest
        );
    };
    assert!(
        matches!(
            before_update,
            [ServerMessage::SelfStats(_)] | [ServerMessage::LevelChange(_), ServerMessage::SelfStats(_)]
        ),
        "{}: NQS-047 progression reply order for {}: {ordered:?}",
        peer.name,
        step.quest
    );
    assert_eq!(inventory.reason, InventoryReason::Quest);
    peer.money += step.money;
    assert_eq!(inventory.money, Some(peer.money));
    if step.quest == scenario.item_quest {
        assert_eq!(inventory.changes.len(), 1);
        assert!(inventory.changes[0].inst.is_none(), "{inventory:?}");
    }
    record(
        update,
        step.quest,
        QuestStatus::Done,
        QuestUpdateReason::Complete,
        1,
    );
    assert_eq!((reward.quest, &reward.rewards), (step.quest, &step.rewards));
    assert_eq!(
        (result.quest, result.seq, result.code),
        (step.quest, None, QuestCode::Ok)
    );
    peer.check_xp(cursor, oracle, step.xp);
}

async fn summon_here(helper: &mut Peer, peer: &mut Peer, zone: ZoneId, point: [f32; 3], audit: &Audit) {
    gm(helper, audit, &format!("summon {}", peer.name)).await;
    let teleport = peer
        .receive("same-zone summon", |msg| match msg {
            ServerMessage::Teleport(teleport) => Some(teleport.clone()),
            _ => None,
        })
        .await;
    assert!(
        distance(teleport.position, point) < 2.5,
        "{teleport:?}, NPC at {point:?} in zone {zone}"
    );
}

async fn town_return(session: &mut Session<'_>) -> [f32; 3] {
    let scenario = session.scenario;
    let helper = &mut session.helper;
    let a = &mut session.players[0];
    let cursor = helper.trace.len();
    gm(helper, session.audit, &format!("zone {}", scenario.field)).await;
    let zone_change = |msg: &ServerMessage| match msg {
        ServerMessage::ZoneChange(change) => Some(change.zone),
        _ => None,
    };
    let field = match helper.trace[cursor..].iter().find_map(zone_change) {
        Some(zone) => zone,
        None => helper.receive("GM enters the field", zone_change).await,
    };
    assert_eq!(field, scenario.field);
    helper.arrive(field).await;
    gm(helper, session.audit, &format!("summon {A}")).await;
    let field = a
        .receive("summon to field", |msg| match msg {
            ServerMessage::ZoneChange(change) => Some(change.zone),
            _ => None,
        })
        .await;
    assert_eq!(field, scenario.field);
    a.arrive(field).await;
    let cursor = a.trace.len();
    a.bot.town_return(TownReturn { seq: 1 }).unwrap();
    a.receive("TownResult", |msg| {
        matches!(msg, ServerMessage::TownResult(_)).then_some(())
    })
    .await;
    let ordered: Vec<_> = a.trace[cursor..]
        .iter()
        .filter(|msg| {
            matches!(
                msg,
                ServerMessage::ZoneChange(_) | ServerMessage::Teleport(_) | ServerMessage::TownResult(_)
            )
        })
        .collect();
    let [
        ServerMessage::ZoneChange(change),
        ServerMessage::TownResult(result),
    ] = ordered.as_slice()
    else {
        panic!("HLS-002 expected cross-zone ZoneChange followed by TownResult: {ordered:?}");
    };
    assert_eq!(change.zone, scenario.town);
    assert_eq!(
        *result,
        TownResult {
            seq: 1,
            code: TownCode::Ok
        }
    );
    let position = change.position;
    let [min_x, min_z, max_x, max_z] = scenario.town_area;
    let [x, _, z] = position;
    assert!(
        (min_x..=max_x).contains(&x) && (min_z..=max_z).contains(&z),
        "town arrival {position:?} outside {:?}",
        scenario.town_area
    );
    a.arrive(scenario.town).await;
    a.sync().await;
    assert_eq!(
        a.trace[cursor..]
            .iter()
            .filter(|msg| matches!(msg, ServerMessage::TownResult(_)))
            .count(),
        1
    );
    position
}

struct Session<'a> {
    server: &'a Server,
    scenario: &'a Scenario,
    audit: &'a Audit,
    players: [Peer; 2],
    helper: Peer,
}

impl Session<'_> {
    async fn equip_attackers(&mut self, exit: Exit, weapon: u32) {
        let content = self.server.content();
        let tables = &content.tables;
        let divisor = content
            .profile
            .int(VARIANT_DIVISOR)
            .unwrap_or(0)
            .try_into()
            .unwrap();
        let item = tables
            .get(ITEMS)
            .and_then(|items| {
                resolve_rows(
                    items,
                    tables.get(ITEM_VARIANTS).map(AsRef::as_ref),
                    divisor,
                    content.profile.str(MISSING_VARIANT) == Some("base"),
                    weapon,
                )
            })
            .unwrap_or_else(|| panic!("CS_M10_EXIT_WEAPON={weapon} is not an item in this release"));
        let slots = oracle::list(item.base.get("slots"));
        let accepts = |id: u8| slots.contains(&Cell::UInt(u64::from(id)));
        let hand = match tables.get(EQUIPMENT_SLOTS) {
            Some(table) => table
                .rows()
                .filter_map(|row| {
                    let role = oracle::label(row.get("role"));
                    let id = oracle::uint(row.get("id")).try_into().unwrap();
                    (matches!(role, "right_hand" | "left_hand") && accepts(id)).then_some((role, id))
                })
                .min_by_key(|(role, _)| *role != "right_hand")
                .map(|(_, id)| id),
            None => [DEFAULT_RIGHT_HAND, DEFAULT_LEFT_HAND]
                .into_iter()
                .find(|&id| accepts(id)),
        };
        let slot =
            hand.unwrap_or_else(|| panic!("CS_M10_EXIT_WEAPON={weapon} requires an eligible hand slot"));
        let worn = tables.get("inventory_areas").map_or(0, |areas| {
            let row = areas
                .rows()
                .find(|row| oracle::label(row.get("kind")) == "worn")
                .expect("inventory_areas requires a worn area");
            oracle::uint(row.get("id")).try_into().unwrap()
        });
        let position = Pos {
            area: worn,
            index: slot.into(),
        };
        let zone = self.scenario.zone;
        let helper = CharId(self.helper.character);
        // GM-002 runs can_equip at level 2. Level 3 bypasses the rule.
        assert!(
            self.server
                .set_character_gm_level_for_test(WORLD, zone, helper, GmLevel::GameMaster)
                .await,
            "set helper GM level for the weapon eligibility check"
        );
        let attackers = if exit.milestone() { 1 } else { 2 };
        for peer in self.players.iter_mut().take(attackers) {
            let result = gm_result(
                &mut self.helper,
                self.audit,
                &format!("equip {slot} {weapon} {}", peer.name),
            )
            .await;
            assert!(
                result.ok,
                "{} cannot equip CS_M10_EXIT_WEAPON={weapon} in slot {slot} for class {} at level {}: {}",
                peer.name, peer.class, peer.level, result.text
            );
            let update = peer
                .receive("InventoryUpdate for GM weapon equip", |msg| match msg {
                    ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Gm => {
                        Some(update.clone())
                    }
                    _ => None,
                })
                .await;
            assert!(
                update.changes.iter().any(|change| {
                    change.pos == position && change.inst.as_ref().is_some_and(|item| item.item == weapon)
                }),
                "{}: GM equip did not put CS_M10_EXIT_WEAPON={weapon} in slot {slot}: {update:?}",
                peer.name
            );
        }
        assert!(
            self.server
                .set_character_gm_level_for_test(WORLD, zone, helper, GmLevel::Administrator)
                .await,
            "restore helper GM level after weapon setup"
        );
    }

    async fn kill(&mut self, exit: Exit, oracle: &Oracle, party: u32, counter: u32) -> [u64; 2] {
        let zone = self.scenario.zone;
        let [a, b] = &mut self.players;
        let cursors = [a.trace.len(), b.trace.len()];
        gm(
            &mut self.helper,
            self.audit,
            &format!("spawn {}", self.scenario.monster),
        )
        .await;
        let target = a
            .receive("GM-spawned quest monster", |msg| match msg {
                ServerMessage::EntitySpawn(spawn) if spawn.template == self.scenario.monster => {
                    Some(spawn.id)
                }
                _ => None,
            })
            .await;
        assert!(matches!(
            command(
                self.server,
                zone,
                Command::WatchRuleInputs(vec!["experience".into()])
            )
            .await,
            Some(Reply::Applied)
        ));
        a.bot.attack_start(target).unwrap();
        if !exit.milestone() {
            b.bot.attack_start(target).unwrap();
        }
        a.sync().await;
        b.sync().await;

        let ticks = u64::from(self.server.config().worlds[0].tick_rate_hz);
        for _ in 0..120 {
            advance(self.server, zone, ticks).await;
            a.sync().await;
            if a.trace[cursors[0]..]
                .iter()
                .any(|msg| matches!(msg, ServerMessage::Death(dead) if dead.id == target))
            {
                break;
            }
        }
        a.bot.attack_stop().unwrap();
        if !exit.milestone() {
            b.bot.attack_stop().unwrap();
        }
        let ids = [a.character, b.character];
        let entities = [a.entity, b.entity];
        let Some(Reply::RuleInputs(mut calls)) = command(self.server, zone, Command::TakeRuleInputs).await
        else {
            panic!("missing experience rule inputs");
        };
        let inputs = calls.remove("experience").unwrap_or_default();
        assert_eq!(
            inputs.len(),
            1,
            "expected one resolved death for monster {target}"
        );
        let awards = oracle.awards(exit, ids, [a.level, b.level], party, &inputs[0]);
        for (index, peer) in self.players.iter_mut().enumerate() {
            // The death and XP can arrive before the quest transaction has
            // committed. A zone mailbox barrier alone does not wait for SQLite.
            let committed = |message: &ServerMessage| {
                if counter == self.scenario.kills {
                    matches!(message, ServerMessage::QuestUpdate(update)
                        if update.record.quest == self.scenario.kill_quest)
                } else {
                    matches!(message, ServerMessage::QuestCounter(update)
                        if update.quest == self.scenario.kill_quest)
                }
            };
            if !peer.trace[cursors[index]..].iter().any(committed) {
                peer.receive("quest credit after the kill", |msg| committed(msg).then_some(()))
                    .await;
            }
            peer.sync().await;
            let replies = &peer.trace[cursors[index]..];
            let deaths: Vec<_> = replies
                .iter()
                .filter_map(|msg| match msg {
                    ServerMessage::Death(dead) => Some(dead),
                    _ => None,
                })
                .collect();
            assert!(
                matches!(deaths.as_slice(), [dead]
                if dead.id == target && dead.killer.is_some_and(|killer| entities.contains(&killer))
                    && (!exit.milestone() || dead.killer == Some(entities[0]))),
                "kill {counter}: {deaths:?}"
            );
            let replies: Vec<_> = replies
                .iter()
                .filter(|msg| {
                    matches!(
                        msg,
                        ServerMessage::QuestCounter(_) | ServerMessage::QuestUpdate(_)
                    )
                })
                .collect();
            let expected_counter = QuestCounter {
                quest: self.scenario.kill_quest,
                index: 0,
                value: counter,
            };
            match replies.as_slice() {
                [ServerMessage::QuestCounter(actual)] if counter < self.scenario.kills => {
                    assert_eq!(*actual, expected_counter);
                }
                [
                    ServerMessage::QuestCounter(actual),
                    ServerMessage::QuestUpdate(update),
                ] if counter == self.scenario.kills => {
                    assert_eq!(*actual, expected_counter);
                    record(
                        update,
                        self.scenario.kill_quest,
                        QuestStatus::Ready,
                        QuestUpdateReason::Ready,
                        0,
                    );
                    assert_eq!(update.record.counters.first(), Some(&counter));
                }
                _ => panic!("{}: kill {counter} quest replies {replies:?}", peer.name),
            }

            peer.check_xp(cursors[index], oracle, awards[index]);
        }
        awards
    }

    async fn grant_items(&mut self) {
        let scenario = self.scenario;
        for peer in &mut self.players {
            gm(
                &mut self.helper,
                self.audit,
                &format!("give {} {} {}", scenario.item, scenario.item_count, peer.name),
            )
            .await;
            peer.receive("GM item grant", |msg| match msg {
                ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Gm => {
                    let count: u32 = update
                        .changes
                        .iter()
                        .filter_map(|change| change.inst.as_ref())
                        .filter(|item| item.item == scenario.item)
                        .map(|item| item.count)
                        .sum();
                    assert_eq!(count, scenario.item_count);
                    Some(())
                }
                _ => None,
            })
            .await;
            // Inventory readiness writes are submitted and published by the
            // inventory tick. Read behind the write on the character's storage key.
            advance(self.server, scenario.zone, 1).await;
            let character = timeout(
                WAIT,
                self.server
                    .storage()
                    .load_character(cs_storage::CharId(peer.character))
                    .unwrap(),
            )
            .await
            .unwrap()
            .unwrap()
            .unwrap();
            assert_eq!(
                character.state.events.quests[&scenario.item_quest].status,
                cs_storage::QuestStatus::Ready
            );
            advance(self.server, scenario.zone, 1).await;
            let update = peer
                .receive("item quest becomes ready", |msg| match msg {
                    ServerMessage::QuestUpdate(update) => Some(update.clone()),
                    _ => None,
                })
                .await;
            record(
                &update,
                scenario.item_quest,
                QuestStatus::Ready,
                QuestUpdateReason::Ready,
                0,
            );
        }
    }

    async fn visit(&mut self, point: [f32; 3], both: bool) {
        let [x, _, z] = point;
        let zone = self.scenario.zone;
        let window_range = self
            .server
            .content()
            .profile
            .float("npc.window_range")
            .unwrap_or(5.0);
        let offset = 1.0_f32.min(window_range as f32 / 3.0);
        gm(
            &mut self.helper,
            self.audit,
            &format!("goto {zone} {} {z}", x - offset),
        )
        .await;
        let count = if both { 2 } else { 1 };
        for peer in &mut self.players[..count] {
            summon_here(&mut self.helper, peer, zone, point, self.audit).await;
        }
    }

    async fn scene(&mut self, npc: EntityId, scene: u32) {
        async fn window_or_scene(peer: &mut Peer) -> Option<Window> {
            peer.receive("storyteller dialogue or scene", |msg| match msg {
                ServerMessage::NpcDialog(dialogue) => Some(Some(Window::Dialog(dialogue.clone()))),
                ServerMessage::NpcQuestList(list) => Some(Some(Window::List(list.clone()))),
                ServerMessage::StoryScene(_) => Some(None),
                _ => None,
            })
            .await
        }

        let [a, b] = &mut self.players;
        // Both party members are beside the storyteller for the unicast check.
        let b_start = b.trace.len();
        let helper_start = self.helper.trace.len();
        let a_start = a.trace.len();
        a.bot.interact(npc).unwrap();
        let mut window = window_or_scene(a).await;
        if let Some(Window::List(list)) = &window {
            assert_eq!(list.npc, npc);
            assert!(list.more, "expected the storyteller's More choice");
            a.bot.npc_quest_choose(NpcQuestChoose { npc, quest: 0 }).unwrap();
            window = window_or_scene(a).await;
        }
        if let Some(window) = window {
            let Window::Dialog(dialogue) = window else {
                panic!("expected the storyteller's dialogue");
            };
            assert_eq!((dialogue.npc, dialogue.style), (Some(npc), DialogStyle::Menu));
            a.answer(&dialogue, choice(&dialogue, &self.scenario.scene_label));
            a.receive("StoryScene to the speaker", |msg| {
                matches!(msg, ServerMessage::StoryScene(_)).then_some(())
            })
            .await;
        }
        a.sync().await;
        b.sync().await;
        self.helper.sync().await;
        assert_eq!(scene_ids(&a.trace[a_start..]), [scene]);
        assert!(
            scene_ids(&b.trace[b_start..]).is_empty(),
            "StoryScene leaked to B"
        );
        assert!(
            scene_ids(&self.helper.trace[helper_start..]).is_empty(),
            "StoryScene leaked to the GM"
        );
    }
}

fn scene_ids(messages: &[ServerMessage]) -> Vec<u32> {
    messages
        .iter()
        .filter_map(|msg| match msg {
            ServerMessage::StoryScene(scene) => Some(scene.scene),
            _ => None,
        })
        .collect()
}

async fn run(
    release: &BuiltRelease,
    external: Option<&Path>,
    scenario: &Scenario,
    exit: Exit,
) -> [Vec<ServerMessage>; 2] {
    let audit = Audit::default();
    // The current-thread test keeps the subscriber on the zone actor as well as
    // the TLS world session.
    let _audit = tracing::subscriber::set_default(audit.subscriber("cs_server::gm"));
    let (_work, _, mut config, tls) = login_network::fixture(release);
    if let Some(root) = external {
        profile_release(&mut config.content, root);
        if config.content.realm_file.is_some() {
            config.content.release_dir = Some(root.to_owned());
        }
    }
    let db_path = config.storage.path.clone();
    config.manual_zone_ticks_for_test = true;
    config.worlds[0].simulation_seed = Some(scenario.seed);
    config.worlds[0].outbound_capacity = 4096;
    config.limits.rate_gm_burst = 128;
    config.limits.rate_social_burst = 128;
    config.limits.rate_other_burst = 256;
    config.limits.rate_items_burst = 256;
    let server = Server::start(config).await.unwrap();
    let content = server.content();
    let require_all = external.is_none()
        || content
            .profile
            .manifest()
            .is_some_and(|profile| profile.name == "crescent");
    let oracle = Oracle::new(content, scenario, exit, require_all);
    let kill = Step::load(content, scenario, true);
    let item = exit.milestone().then(|| Step::load(content, scenario, false));
    let scene = if item.is_some() {
        presentation::verify_tip(content, scenario, require_all);
        presentation::verify_scene(content, scenario, require_all)
    } else {
        None
    };
    let zone = scenario.zone;
    let (giver, site) = locate(&server, zone, scenario.giver).await;
    let (kill_handin, kill_site) = locate(&server, zone, scenario.kill_handin).await;

    // Keep the release's quest NPCs and clear ambient combat actors so the
    // observed deaths and XP come from the helper's fresh spawns.
    let keep = [scenario.giver, scenario.kill_handin, scenario.item_handin].map(|npc| npc.template);
    let storyteller = scenario.storyteller.map(|npc| npc.template);
    let ambient: BTreeSet<_> = content
        .server_data
        .spawns(zone)
        .map(|spawn| spawn.npc.template.id)
        .filter(|template| !keep.contains(template) && Some(*template) != storyteller)
        .collect();
    for template in ambient {
        while let Some(Reply::NpcSpawn { id, .. }) =
            command(&server, zone, Command::SpawnedNpc(template)).await
        {
            assert!(matches!(
                command(&server, zone, Command::DespawnNpc(id)).await,
                Some(Reply::Applied)
            ));
        }
    }
    let [x, y, z] = site;
    let mut peers = Vec::new();
    for (name, gm_level, position) in [
        (A, GmLevel::Player, [x - 1.0, y, z]),
        (B, GmLevel::Player, [x - 1.0, y, z + 0.6]),
        (GM, GmLevel::Administrator, [x - 1.5, y, z + 0.3]),
    ] {
        let Some(Reply::GroundPoint(position)) = command(&server, zone, Command::GroundPoint(position)).await
        else {
            panic!("no walkable ground for {name} at {position:?}");
        };
        let setup = starting_character(content, zone, scenario.nation, name, gm_level, position);
        let (bot, entered, entry) = timeout(WAIT, join_as(&server, &tls, setup)).await.unwrap();
        assert_eq!(entered.self_state.nation, scenario.nation);
        assert_eq!(entered.self_state.experience, 0);
        let account = server
            .storage()
            .get_account_by_name(name)
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(account.gm_level, gm_level);
        peers.push(Peer {
            bot,
            name,
            character: entered.self_state.id,
            entity: entered.entity,
            trace: Vec::new(),
            snapshot: entry.quest_lists,
            xp: 0,
            money: entry.inventory.unwrap().money,
            class: entered.self_state.class,
            level: entered.self_state.level,
        });
    }
    let [a, b, helper]: [Peer; 3] = peers.try_into().ok().unwrap();
    let mut session = Session {
        server: &server,
        scenario,
        audit: &audit,
        players: [a, b],
        helper,
    };
    for player in &mut session.players {
        if player.level != scenario.level {
            gm(
                &mut session.helper,
                &audit,
                &format!("level {} {}", scenario.level, player.name),
            )
            .await;
            let entity = player.entity;
            let level = player
                .receive("GM level before questing", |msg| match msg {
                    ServerMessage::LevelChange(value) if value.id == entity => Some(value.clone()),
                    _ => None,
                })
                .await;
            assert_eq!(level.level, scenario.level);
            assert_eq!(level.own.unwrap().experience, 0);
            player.level = level.level;
        }
    }
    if let Some(weapon) = scenario.weapon {
        session.equip_attackers(exit, weapon).await;
    }
    let party = form(&mut session.players).await;
    let accept = content
        .profile
        .str("quests.label_accept")
        .unwrap_or("quests.accept");
    for player in &mut session.players {
        start_quest(player, giver, kill.quest, exit, accept).await;
        if let Some(item) = &item {
            start_quest(player, giver, item.quest, exit, accept).await;
        }
    }
    let mut kill_xp = [0_u64; 2];
    for counter in 1..=scenario.kills {
        let awards = session.kill(exit, &oracle, party, counter).await;
        for (total, award) in kill_xp.iter_mut().zip(awards) {
            *total = total.checked_add(award).unwrap();
        }
    }
    if item.is_some() {
        session.grant_items().await;
    }
    session.visit(kill_site, true).await;
    for peer in &mut session.players {
        hand_in(peer, kill_handin, &kill, content, scenario, &oracle).await;
    }
    if let Some(item) = &item {
        let (target, point) = locate(&server, zone, scenario.item_handin).await;
        session.visit(point, true).await;
        for peer in &mut session.players {
            hand_in(peer, target, item, content, scenario, &oracle).await;
        }
    }

    let arrived = if exit.milestone() {
        if let Some(scene) = scene {
            let (storyteller, point) = locate(&server, zone, scene.npc).await;
            session.visit(point, true).await;
            session.scene(storyteller, scene.id).await;
        }
        Some(town_return(&mut session).await)
    } else {
        leave(&mut session.players).await;
        None
    };
    for peer in &mut session.players {
        peer.sync().await;
    }
    let Session { players, helper, .. } = session;
    drop(helper.bot);
    let checks = players.map(|peer| {
        let trace = acceptance_trace(peer.trace, scenario.weapon);
        (peer.character, peer.level, peer.xp, peer.money, trace)
    });
    server.shutdown().await.unwrap();
    let db = SqliteStorage::open_default(&db_path).unwrap();
    for (index, (character, level, xp, money, _)) in checks.iter().enumerate() {
        let id = cs_storage::CharId(*character);
        let state = db.load_character(id).unwrap().unwrap().state;
        let WorldResponse::Quests(records) = db.world_request(&WorldRequest::Quests(id)).unwrap() else {
            panic!("expected persisted quest records");
        };
        let total_xp = kill_xp[index] + kill.xp + item.as_ref().map_or(0, |item| item.xp);
        let steps: Vec<_> = std::iter::once(&kill).chain(item.iter()).collect();
        // T-NQS-18 checks the scenario's quests. A packaged profile's own events may start
        // other quests during the session (a level or kill trigger); those are reported, not failed.
        let others: Vec<_> = records
            .iter()
            .filter(|record| steps.iter().all(|step| step.quest != record.quest))
            .map(|record| (record.quest, record.status.as_str()))
            .collect();
        if !others.is_empty() {
            println!("T-NQS-18 bot {index}: quests outside the scenario, not checked: {others:?}");
        }
        for step in steps {
            let mut rows = records.iter().filter(|record| record.quest == step.quest);
            let row = rows
                .next()
                .unwrap_or_else(|| panic!("quest {} has no record: {records:?}", step.quest));
            assert!(
                rows.next().is_none(),
                "quest {} has two records: {records:?}",
                step.quest
            );
            assert_eq!(
                (row.status.as_str(), row.step, row.variant, row.completions),
                ("done", 1, 0, 1)
            );
            assert!(
                row.started_at.is_some() && row.completed_at >= row.started_at,
                "{row:?}"
            );
            let count = if step.quest == kill.quest {
                scenario.kills
            } else {
                0
            };
            assert_eq!(row.counters, [count, 0, 0, 0]);
        }
        if item.is_some() {
            assert!(!state.inventory.iter().any(|slot| slot.item.item == scenario.item));
        }
        assert_eq!(
            (state.experience, state.level, state.money),
            (*xp, *level, *money)
        );
        assert_eq!(
            oracle.xp_gain((scenario.level, 0), (state.level, state.experience)),
            total_xp,
            "persisted XP earned by character {character}"
        );
        if index == 0
            && let Some(position) = arrived
        {
            assert_eq!((state.zone, state.position), (scenario.town, position));
        }
    }
    checks.map(|(.., trace)| trace)
}

fn acceptance_trace(trace: Vec<ServerMessage>, weapon: Option<u32>) -> Vec<ServerMessage> {
    trace
        .into_iter()
        .filter_map(|mut msg| match &mut msg {
            ServerMessage::QuestUpdate(update) => {
                // Storage uses UTC wall-clock time. Presence and persistence are
                // checked separately from the seeded scenario's wire trace.
                update.record.completed_at = update.record.completed_at.map(|_| 0);
                Some(msg)
            }
            ServerMessage::InventoryUpdate(update) => {
                // A GM-created timed weapon's expiry is relative to wall-clock time.
                for item in update
                    .changes
                    .iter_mut()
                    .filter_map(|change| change.inst.as_mut())
                {
                    if Some(item.item) == weapon {
                        item.expires = item.expires.map(|_| 0);
                    }
                }
                Some(msg)
            }
            ServerMessage::NpcQuestList(_)
            | ServerMessage::NpcDialog(_)
            | ServerMessage::NpcMenu(_)
            | ServerMessage::PartyInvited(_)
            | ServerMessage::PartyInfo(_)
            | ServerMessage::PartyMember(_)
            | ServerMessage::PartyRemoved(_)
            | ServerMessage::PartyDisbanded(_)
            | ServerMessage::QuestCounter(_)
            | ServerMessage::LevelChange(_)
            | ServerMessage::QuestReward(_)
            | ServerMessage::QuestResult(_)
            | ServerMessage::Death(_)
            | ServerMessage::StoryScene(_)
            | ServerMessage::ZoneChange(_)
            | ServerMessage::TownResult(_) => Some(msg),
            _ => None,
        })
        .collect()
}

async fn replay(
    release: &BuiltRelease,
    root: Option<&Path>,
    scenario: &Scenario,
    exit: Exit,
) -> [Vec<ServerMessage>; 2] {
    let first = run(release, root, scenario, exit).await;
    let second = run(release, root, scenario, exit).await;
    for ((left, right), name) in first.iter().zip(&second).zip([A, B]) {
        assert_eq!(left.len(), right.len(), "{} {name} trace length", exit.name());
        for (index, (left, right)) in left.iter().zip(right).enumerate() {
            assert_eq!(left, right, "{} {name} trace packet {index}", exit.name());
        }
    }
    first
}

async fn exercise(exit: Exit) {
    let release = fixture::release();
    replay(&release, None, &Scenario::synthetic(), exit).await;
    if let Some((root, scenario)) = Scenario::external() {
        replay(&release, Some(&root), &scenario, exit).await;
    } else {
        eprintln!(
            "{} packaged release skipped: CS_M10_EXIT_RELEASE is unset",
            exit.name()
        );
    }
}

#[tokio::test]
async fn t_nqs_17_m10_exit_bot_session() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(module_path!(), "::t_nqs_17_m10_exit_bot_session")) {
        return;
    }
    exercise(Exit::Kill).await;
}

#[tokio::test]
async fn t_nqs_18_m10_exit_bot_session() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(module_path!(), "::t_nqs_18_m10_exit_bot_session")) {
        return;
    }
    exercise(Exit::Milestone).await;
}

#[tokio::test]
async fn m10_exit_replays_with_an_optional_weapon() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::m10_exit_replays_with_an_optional_weapon"
    )) {
        return;
    }
    let release = fixture::release_with_weapons();
    let mut scenario = Scenario::synthetic();
    scenario.weapon = Some(502);
    for exit in [Exit::Kill, Exit::Milestone] {
        let equipped = replay(&release, None, &scenario, exit).await.map(|trace| {
            trace.iter().any(|msg| {
                matches!(msg, ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Gm
                && update.changes.iter().any(|change| {
                    change.inst.as_ref().is_some_and(|item| Some(item.item) == scenario.weapon)
                }))
            })
        });
        assert_eq!(equipped, [true, !exit.milestone()], "{} attackers", exit.name());
    }
}

#[tokio::test]
#[should_panic(expected = "cannot equip CS_M10_EXIT_WEAPON=503 in slot 0 for class")]
async fn m10_exit_refuses_a_weapon_above_the_bots_level() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process). Its own process
    // panicked as expected, so this one does too.
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::m10_exit_refuses_a_weapon_above_the_bots_level"
    )) {
        panic!("cannot equip CS_M10_EXIT_WEAPON=503 in slot 0 for class: checked in its own process");
    }
    let release = fixture::release_with_weapons();
    let mut scenario = Scenario::synthetic();
    scenario.weapon = Some(503);
    run(&release, None, &scenario, Exit::Milestone).await;
}

fn load_fixture_content(release: &BuiltRelease) -> ContentBundle {
    let (_work, _, config, _) = login_network::fixture(release);
    cs_server::content::load_content(&config.content).unwrap()
}

#[test]
fn m10_exit_override_experience_and_missing_presentation_rows() {
    use cs_script::{Value, View};

    let release = fixture::release_with_experience_override();
    let content = load_fixture_content(&release);
    let mut scenario = Scenario::synthetic();
    scenario.tip = None;
    scenario.storyteller = None;
    scenario.dialogue = None;
    scenario.scene_event = None;
    scenario.scene = None;
    assert!(!presentation::verify_tip(&content, &scenario, false));
    assert!(presentation::verify_scene(&content, &scenario, false).is_none());

    let exit = Exit::Kill;
    let oracle = Oracle::new(&content, &scenario, exit, false);
    let ids = [101_u64, 102];
    let party = 1_u32;
    let victim = Value::View(View::new([
        ("id", Value::Int(33)),
        ("kind", Value::enum_name("monster")),
        ("level", Value::Int(1)),
        ("nation", Value::Int(2)),
        ("hp", Value::Int(0)),
        ("hp_max", Value::Int(6)),
        ("mp", Value::Int(0)),
        ("mp_max", Value::Int(0)),
        ("zone", Value::Int(1)),
        ("gm", Value::Int(0)),
        ("protected", Value::Bool(false)),
        ("posture", Value::enum_name("standing")),
        ("state", Value::enum_name("dead")),
        ("stats", Value::map::<&str>([])),
        ("base_values", Value::map::<&str>([])),
        (
            "template",
            Value::View(View::new([("experience", Value::Int(21))])),
        ),
    ]));
    let inputs = |levels: [u16; 2]| {
        let members = ids
            .into_iter()
            .zip(levels)
            .map(|(id, level)| {
                Value::record([
                    ("id", Value::Str(id.to_string())),
                    ("level", Value::Int(level.into())),
                    ("online", Value::Bool(true)),
                    ("alive", Value::Bool(true)),
                    ("same_zone", Value::Bool(true)),
                    ("distance", Value::Real(1.0)),
                    ("entity", Value::Nil),
                ])
            })
            .collect();
        let group = Value::record([
            ("id", Value::Int(party.into())),
            ("leader", Value::Str(ids[0].to_string())),
            ("members", Value::List(members)),
        ]);
        let damagers = ids
            .map(|id| {
                Value::record([
                    ("id", Value::Str(id.to_string())),
                    ("player", Value::Nil),
                    ("damage", Value::Int(3)),
                    ("distance", Value::Real(1.0)),
                    ("party", Value::Int(party.into())),
                ])
            })
            .to_vec();
        [
            victim.clone(),
            Value::Int(6),
            Value::List(damagers),
            Value::List(vec![group]),
        ]
    };
    let levels = [6, 6];
    let first = oracle.awards(exit, ids, levels, party, &inputs(levels));
    assert_eq!(first, [291, 451]);
    let progression = [(6, 291), (7, 51)];
    assert_eq!(progression.map(|after| oracle.xp_gain((6, 0), after)), first);
    let levels = progression.map(|(level, _)| level);
    let second = oracle.awards(exit, ids, levels, party, &inputs(levels));
    assert_eq!(second, [291, 496]);
    let totals = std::array::from_fn(|i| first[i] + second[i]);
    assert_eq!(totals, [582, 947]);
    let final_progression = [(7, 182), (7, 547)];
    assert_eq!(
        std::array::from_fn(|i| oracle.xp_gain(progression[i], final_progression[i])),
        second
    );
    assert_eq!(
        final_progression.map(|after| oracle.xp_gain((6, 0), after)),
        totals
    );
}

#[test]
#[should_panic(expected = "configure CS_M10_EXIT_TIP=1 with CS_M10_EXIT_KILL_QUEST=41")]
fn m10_exit_reports_a_done_tip_for_an_unconfigured_kill_quest() {
    let release = fixture::release();
    let content = load_fixture_content(&release);
    let mut scenario = Scenario::synthetic();
    scenario.tip = None;
    scenario.kill_quest = scenario.item_quest;
    presentation::verify_tip(&content, &scenario, false);
}

#[test]
#[should_panic(
    expected = "CS_M10_EXIT_STORY_NPC=2, CS_M10_EXIT_DIALOGUE=2, CS_M10_EXIT_SCENE_EVENT=4, CS_M10_EXIT_SCENE=1"
)]
fn m10_exit_reports_an_unconfigured_event_scene() {
    let release = fixture::release();
    let content = load_fixture_content(&release);
    let mut scenario = Scenario::synthetic();
    scenario.storyteller = None;
    presentation::verify_scene(&content, &scenario, false);
}
