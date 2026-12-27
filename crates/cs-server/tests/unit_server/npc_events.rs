//! NPC talk, dialogues and event scripts (specs/48 §1 – §3) on the running server: the ports of
//! `tests/zone/dialogues.rs`'s socket tests, with stepped ticks in place of the tick timer.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use cs_bot::proto::{
    DialogCloseReason, DialogStyle, NpcAnswer, NpcDialog, NpcDialogClose, NpcPrompt, NpcPromptAnswer,
    NpcQuestChoose,
};
use cs_formats::strings;
use cs_pack_core::{AssetKind, Role as AssetRole};

use super::*;

pub(super) const TALK: &str = "
[[event]]
id=1
do=[{op='menu', text='test.menu', choices=[{label='test.pick', event=21}]}]
[[event]]
id=2
do=[{op='say', text='test.fallback'}]
[[event]]
id=3
do=[{op='prompt',kind='text',text='test.prompt',max_len=2,event=23}]
[[event]]
id=23
when=[{op='answer',in=['É'],case='ignore'}]
do=[{op='say',text='test.answer'}]
[[event]]
id=21
do=[{op='prompt', kind='number', text='test.prompt', min=-2, max=2, event=22}]
[[event]]
id=22
when=[{op='number',min=-2,max=-2}]
do=[{op='say',text='test.answer'}]
";

/// The talk NPCs of `tests/zone/dialogues.rs`, by template: (template, `talk`, other columns).
pub(super) const NPCS: [(u32, &str, &str); 18] = [
    (1, "event", "talk_arg=1\ndialogue_title='test.npc_title'"),
    (2, "none", ""),
    (3, "action", ""),
    (
        4,
        "quests",
        "talk_arg=2\ndialogue_title='test.npc_title'\nquest_text='test.quest_text'\nquest_portrait=77",
    ),
    (5, "class_change", ""),
    (6, "warp_list", "talk_arg=9"),
    (7, "auto", "menu=1"),
    (8, "auto", "shop=1"),
    (9, "auto", ""),
    (10, "event", "talk_arg=3"),
    (11, "event", "talk_arg=4"),
    (12, "event", "talk_arg=5"),
    (13, "event", "talk_arg=6"),
    (14, "event", "talk_arg=7"),
    (15, "event", "talk_arg=8"),
    (16, "auto", ""),
    (17, "event", "talk_arg=1"),
    (18, "event", "talk_arg=1"),
];

const STRINGS: [&str; 22] = [
    "menu",
    "pick",
    "prompt",
    "answer",
    "fallback",
    "local",
    "warp",
    "popup",
    "rules",
    "failed",
    "quest",
    "summary",
    "offer",
    "item",
    "active",
    "ready",
    "done",
    "auto",
    "second",
    "third",
    "npc_title",
    "quest_text",
];

/// The release of `tests/zone/dialogues.rs`: the global event set `events`, the rule script
/// `rules`, `profile/world/quests_party.toml` = `settings`, the talk NPCs (all at (4, 0, 4)
/// except template 17 at (16, 0, 4); 18 an aggressive monster), quest 41 offered by templates 4
/// and 16, item 501, shop 1, menu 1 (an `event` choice), warp 91 of group 9, the zone's own event
/// set (event 2 says `test.local`). `server` is appended to the zone's server file.
pub(super) fn talk_content(events: &str, rules: &str, settings: &str, server: &str) -> Content {
    let mut templates = String::new();
    let mut combat = String::new();
    let mut zone = String::from("events = 'events/zone.csevt'\n");
    zone.push_str(server);
    zone.push_str("\n[[warp]]\nid=91\ngroup=9\nname='test.warp'\nto_zone=1\nto_position=[4.0,0.0,4.0]\n");
    for (id, talk, column) in NPCS {
        let (kind, aggression) = if id == 18 {
            ("monster", "aggressive")
        } else {
            ("npc", "peaceful")
        };
        writeln!(
            templates,
            "[[row]]\nid={id}\nkind='{kind}'\nnation=2\nrun_speed=0.0"
        )
        .unwrap();
        writeln!(
            combat,
            "[[row]]\nid={id}\naggression='{aggression}'\nsearch_range=0.0\ntalk='{talk}'\n{column}"
        )
        .unwrap();
        let x = if id == 17 { 16 } else { 4 };
        writeln!(
            zone,
            "[[spawn]]\ntemplate={id}\nposition=[{x}.0,0.0,4.0]\nheading=0.0"
        )
        .unwrap();
    }
    let text = STRINGS.map(|key| format!("test.{key}='{key}'")).join("\n");
    let strings = strings::parse_source("en", "test", text.as_bytes()).unwrap();
    // Every talk NPC's event exists, as the build requires.
    let empty_roots = (1..=8)
        .filter(|id| !events.lines().any(|line| line.trim() == format!("id={id}")))
        .fold(String::new(), |mut rows, id| {
            writeln!(rows, "[[event]]\nid={id}").unwrap();
            rows
        });
    Content::new()
        .file(
            "profile/profile.toml",
            "name='synthetic'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['looks','quests_party']",
        )
        .file("profile/world/quests_party.toml", settings)
        .rules(rules)
        .templates(&templates)
        .combat(&combat)
        .file(
            "tables/npc_menus.toml",
            "[[row]]\nid=1\nchoices=[{control='event',action='event',arg=1}]",
        )
        .file("tables/shops.toml", "[[row]]\nid=1")
        .file(
            "tables/items.toml",
            "[[row]]\nid=501\nname='test.item'\nweight=0\nstack_max=99",
        )
        .file(
            "tables/shop_items.toml",
            "[[row]]\nshop=1\nitem=501\npage=0\nplace=0\nprice=1",
        )
        .file(
            "tables/quests.toml",
            "[[row]]\nid=41\ntitle='test.quest'\nsummary='test.summary'\ngiver=[{template=4},{template=16}]",
        )
        .file(
            "tables/quest_steps.toml",
            "[[row]]\nquest=41\nstep=1\nvariant=0\ntext_offer='test.offer'",
        )
        .zone(&zone)
        .file(
            "events/global.csevt",
            &format!("format=1\n{events}\n{empty_roots}"),
        )
        .file(
            "events/zone.csevt",
            "format=1\n[[event]]\nid=2\ndo=[{op='say', text='test.local'}]",
        )
        .asset(
            "strings/en/test.csstr",
            AssetKind::Strings,
            AssetRole::Client,
            strings::write(&strings).unwrap(),
        )
}

/// One character, `StorySage` at (4, 0, 4), in the world of [`talk_content`].
pub(super) struct Talk {
    pub(super) world: World,
    pub(super) bot: Bot,
    pub(super) id: EntityId,
    pub(super) character: CharId,
    pub(super) npcs: BTreeMap<u32, EntityId>,
}

impl Talk {
    pub(super) async fn start(content: Content) -> Self {
        Self::start_as(content, GmLevel::Player).await
    }

    pub(super) async fn start_as(content: Content, gm: GmLevel) -> Self {
        let world = Self::world(content).await;
        let character = world.player(Seed::new("StorySage").at(4.0, 4.0).gm(gm)).await;
        Self::enter(world, "StorySage", character).await
    }

    /// The server on `content`, for a test that seeds its character itself.
    pub(super) async fn world(content: Content) -> World {
        World::start_with(content, |config| {
            config.worlds[0].simulation_seed = Some(10_002);
        })
        .await
    }

    /// `character` of the account `account` enters the world.
    pub(super) async fn enter(world: World, account: &str, character: CharId) -> Self {
        let (mut bot, id, entry) = world.join(account, character).await;
        let npcs = entry.npcs().map(|npc| (npc.template, npc.id)).collect();
        // The login's runs and item serials settle before the test starts.
        zone_barrier(&mut bot, id).await;
        world.storage().list_accounts().unwrap().await.unwrap();
        Self {
            world,
            bot,
            id,
            character,
            npcs,
        }
    }

    pub(super) fn talk(&self, template: u32) {
        self.bot.interact(self.npcs[&template]).unwrap();
    }

    /// The next message that `pick` accepts; a failed run's notice fails the test.
    pub(super) async fn receive<T>(&mut self, mut pick: impl FnMut(&ServerMessage) -> Option<T>) -> T {
        message(&mut self.bot, |message| {
            assert!(
                !matches!(&message, ServerMessage::Notice(notice) if notice.text.as_deref() == Some("events.failed")),
                "a run's commit failed: {message:?}"
            );
            pick(&message)
        })
        .await
    }

    pub(super) async fn dialogue(&mut self) -> NpcDialog {
        self.receive(|message| match message {
            ServerMessage::NpcDialog(dialogue) => Some(dialogue.clone()),
            _ => None,
        })
        .await
    }

    pub(super) async fn prompt(&mut self) -> NpcPrompt {
        self.receive(|message| match message {
            ServerMessage::NpcPrompt(prompt) => Some(prompt.clone()),
            _ => None,
        })
        .await
    }

    pub(super) fn answer(&self, token: u32, choice: u8) {
        self.bot
            .npc_answer(NpcAnswer {
                token,
                choice,
                pick: None,
            })
            .unwrap();
    }

    pub(super) fn number(&self, token: u32, number: i64) {
        self.bot
            .npc_prompt_answer(NpcPromptAnswer {
                token,
                number: Some(number),
                text: None,
            })
            .unwrap();
    }

    pub(super) fn choose(&self, template: u32, quest: u32) {
        self.bot
            .npc_quest_choose(NpcQuestChoose {
                npc: self.npcs[&template],
                quest,
            })
            .unwrap();
    }

    /// The messages up to a zone round trip; none of them is a dialogue or a prompt.
    pub(super) async fn no_dialogue(&mut self) -> Vec<ServerMessage> {
        let seen = zone_barrier(&mut self.bot, self.id).await;
        assert!(
            !seen.iter().any(dialogue_response),
            "an ignored request was answered: {seen:?}"
        );
        seen
    }

    /// A GM command's reply and the messages before it.
    pub(super) async fn gm(&mut self, line: &str) -> (cs_bot::proto::GmResult, Vec<ServerMessage>) {
        self.bot.gm_command(line).unwrap();
        let mut seen = until(&mut self.bot, |message| {
            matches!(message, ServerMessage::GmResult(_))
        })
        .await;
        let Some(ServerMessage::GmResult(result)) = seen.pop() else {
            unreachable!()
        };
        (result, seen)
    }

    /// One second of zone ticks.
    pub(super) async fn second(&self) {
        let hz = u64::from(self.world.server().config().worlds[0].tick_rate_hz);
        self.world.tick(hz).await.unwrap();
    }

    pub(super) async fn stored(&self) -> CharacterState {
        self.world.saved(self.character).await
    }

    pub(super) async fn end(self) {
        self.world.end().await;
    }
}

pub(super) fn dialogue_response(message: &ServerMessage) -> bool {
    matches!(message, ServerMessage::NpcDialog(_) | ServerMessage::NpcPrompt(_))
}

/// NQS-001, NQS-002, NQS-004: each `talk` value and each case of the dispatch, in a release whose
/// NPC templates carry the talk columns. `event` runs `talk_arg` with the NPC as the run's NPC and
/// sends its `dialogue_title` beside the dialogue; `none`, an NPC out of range and a monster that
/// may attack answer nothing; `action` and `auto` without a window send the talk action;
/// `class_change`, `warp_list`, `auto` with a menu or a shop open those windows; a menu's `event`
/// choice runs its event; `quests` lists the NPC's quests under its `quest_text` and title.
#[tokio::test]
async fn nqs_001_002_004_talk_columns_choose_each_dispatch_case() {
    use cs_bot::proto::ClassChangeOffer;

    let _timed = Timed::start("nqs_001_002_004");
    let mut talk = Talk::start(talk_content(TALK, "return {}", "[warp]\nalways_list=true", "")).await;
    talk.talk(1);
    let menu = talk.dialogue().await;
    assert_eq!(
        (
            menu.npc,
            menu.style,
            menu.text.as_str(),
            menu.title.as_deref(),
            menu.fallback_title.as_deref()
        ),
        (
            Some(talk.npcs[&1]),
            DialogStyle::Menu,
            "test.menu",
            None,
            Some("test.npc_title")
        )
    );
    // `none`, out of `npc.window_range`, a monster that may attack: nothing at all.
    for template in [2, 17, 18] {
        talk.talk(template);
        let seen = talk.no_dialogue().await;
        let npc = talk.npcs[&template];
        assert!(
            !seen
                .iter()
                .any(|message| matches!(message, ServerMessage::EntityAction(action) if action.id == npc)),
            "{template}: {seen:?}"
        );
    }
    // `action`, and `auto` with neither a menu, a shop nor a service: the talk action.
    for template in [3, 9] {
        talk.talk(template);
        let npc = talk.npcs[&template];
        talk.receive(|message| {
            matches!(message, ServerMessage::EntityAction(action) if action.id == npc).then_some(())
        })
        .await;
    }
    talk.talk(5);
    let offer: ClassChangeOffer = talk
        .receive(|message| match message {
            ServerMessage::ClassChangeOffer(offer) => Some(offer.clone()),
            _ => None,
        })
        .await;
    assert_eq!(offer.npc, talk.npcs[&5]);
    talk.talk(6);
    let warps = talk
        .receive(|message| match message {
            ServerMessage::WarpList(list) => {
                Some(list.entries.iter().map(|warp| warp.id).collect::<Vec<_>>())
            }
            _ => None,
        })
        .await;
    assert_eq!(warps, [91]);
    talk.talk(7);
    talk.receive(|message| matches!(message, ServerMessage::NpcMenu(menu) if menu.menu == 1).then_some(()))
        .await;
    // NQS-004: the menu's `event` choice runs event 1 with this NPC.
    talk.bot.npc_menu_choice(talk.npcs[&7], 1, 0).unwrap();
    let chosen = talk.dialogue().await;
    assert_eq!(
        (chosen.text.as_str(), chosen.npc),
        ("test.menu", Some(talk.npcs[&7]))
    );
    talk.talk(8);
    talk.receive(|message| matches!(message, ServerMessage::ShopOpen(shop) if shop.shop == 1).then_some(()))
        .await;
    talk.talk(4);
    let list = talk
        .receive(|message| match message {
            ServerMessage::NpcQuestList(list) => Some(list.clone()),
            _ => None,
        })
        .await;
    assert_eq!(list.npc, talk.npcs[&4]);
    assert_eq!(
        (list.text.as_str(), list.title.as_deref(), list.more),
        ("test.quest_text", Some("test.npc_title"), true)
    );
    assert_eq!(
        list.quests.iter().map(|quest| quest.quest).collect::<Vec<_>>(),
        [41]
    );
    talk.end().await;
}

/// NQS-005 (Q-1938): the quest list at an NPC carries its template's `quest_portrait` in the
/// trailing `portrait`, every time it is sent.
#[tokio::test]
async fn q1938_npc_quest_list_carries_the_template_portrait() {
    let _timed = Timed::start("q1938_quest_portrait");
    let mut talk = Talk::start(talk_content(TALK, "return {}", "", "")).await;
    for _ in 0..2 {
        talk.talk(4);
        let list = talk
            .receive(|message| match message {
                ServerMessage::NpcQuestList(list) => Some(list.clone()),
                _ => None,
            })
            .await;
        assert_eq!((list.npc, list.portrait), (talk.npcs[&4], Some(77)));
    }
    talk.end().await;
}

/// NQS-002: a character with a trade open is refused talk silently.
#[tokio::test]
async fn nqs_002_talk_is_refused_during_a_trade() {
    use cs_bot::proto::TradePhase;

    let _timed = Timed::start("nqs_002_trade");
    let mut talk = Talk::start(talk_content(TALK, "return {}", "", "")).await;
    let partner_id = talk.world.player(Seed::new("StoryPartner").at(4.5, 4.0)).await;
    let (mut partner, partner_entity, _) = talk.world.join("StoryPartner", partner_id).await;
    talk.bot.ask_trade(partner_entity).unwrap();
    message(&mut partner, |message| {
        matches!(message, ServerMessage::TradeAsked(_)).then_some(())
    })
    .await;
    partner.answer_trade(true).unwrap();
    talk.receive(|message| {
        matches!(message, ServerMessage::TradeState(state) if state.state == TradePhase::Open).then_some(())
    })
    .await;
    talk.talk(1);
    let seen = talk.no_dialogue().await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::EntityAction(_))),
        "{seen:?}"
    );
    // The same talk without the trade opens the dialogue.
    talk.bot.cancel_trade().unwrap();
    talk.receive(|message| {
        matches!(message, ServerMessage::TradeState(state) if state.state != TradePhase::Open).then_some(())
    })
    .await;
    talk.talk(1);
    assert_eq!(talk.dialogue().await.text, "test.menu");
    talk.end().await;
}

/// ISV-074: a character with an NPC dialogue open is in an NPC session, so a trade ask from it
/// or to it answers `busy`; once the dialogue is closed the same ask invites.
#[tokio::test]
async fn isv_074_a_character_in_a_dialogue_is_busy_for_trade() {
    use cs_bot::proto::{TradePhase, TradeReason};

    let _timed = Timed::start("isv_074_dialogue");
    let mut talk = Talk::start(talk_content(TALK, "return {}", "", "")).await;
    let partner_id = talk.world.player(Seed::new("StoryPartner").at(4.5, 4.0)).await;
    let (mut partner, partner_entity, _) = talk.world.join("StoryPartner", partner_id).await;
    let trade_state = |message: &ServerMessage| match message {
        ServerMessage::TradeState(state) => Some((state.state, state.reason)),
        _ => None,
    };
    talk.talk(1);
    let token = talk.dialogue().await.token;
    partner.ask_trade(talk.id).unwrap();
    assert_eq!(
        message(&mut partner, |message| trade_state(&message)).await,
        (TradePhase::None, Some(TradeReason::Busy))
    );
    talk.bot.ask_trade(partner_entity).unwrap();
    assert_eq!(
        talk.receive(trade_state).await,
        (TradePhase::None, Some(TradeReason::Busy))
    );
    talk.bot
        .npc_dialog_close(NpcDialogClose {
            token,
            reason: DialogCloseReason::Closed,
        })
        .unwrap();
    talk.no_dialogue().await;
    partner.ask_trade(talk.id).unwrap();
    assert_eq!(
        message(&mut partner, |message| trade_state(&message)).await,
        (TradePhase::Waiting, None)
    );
    talk.end().await;
}

/// ISV-074: an open NPC quest list is an NPC session, so a trade ask to its character answers
/// `busy`. NQS-010: a dialogue sent while the list is open replaces it, so a choice from the
/// replaced list is ignored (NQS-006).
#[tokio::test]
async fn isv_074_nqs_010_an_open_quest_list_is_busy_and_a_dialogue_replaces_it() {
    use cs_bot::proto::{TradePhase, TradeReason};

    let _timed = Timed::start("isv_074_quest_list");
    let events = format!("{TALK}\n[[event]]\nid=9\ndo=[{{op='say',text='test.answer'}}]");
    let mut talk = Talk::start_as(talk_content(&events, "return {}", "", ""), GmLevel::GameMaster).await;
    let partner_id = talk.world.player(Seed::new("StoryPartner").at(4.5, 4.0)).await;
    let (mut partner, _, _) = talk.world.join("StoryPartner", partner_id).await;
    talk.talk(4);
    let list = talk
        .receive(|message| match message {
            ServerMessage::NpcQuestList(list) => Some(list.clone()),
            _ => None,
        })
        .await;
    assert_eq!(
        list.quests.iter().map(|quest| quest.quest).collect::<Vec<_>>(),
        [41]
    );
    partner.ask_trade(talk.id).unwrap();
    let state = message(&mut partner, |message| match message {
        ServerMessage::TradeState(state) => Some((state.state, state.reason)),
        _ => None,
    })
    .await;
    assert_eq!(state, (TradePhase::None, Some(TradeReason::Busy)));

    // A dialogue tied to no NPC replaces the list; the list's choice is then ignored.
    let (result, mut seen) = talk.gm("event 9").await;
    assert!(result.ok, "{result:?}");
    if !seen.iter().any(dialogue_response) {
        seen.push(ServerMessage::NpcDialog(talk.dialogue().await));
    }
    assert!(
        seen.iter().any(
            |message| matches!(message, ServerMessage::NpcDialog(dialogue) if dialogue.text == "test.answer")
        ),
        "{seen:?}"
    );
    talk.choose(4, 41);
    talk.no_dialogue().await;
    drop(partner);
    talk.end().await;
}

/// NQS-003: the 1 s session check closes a dialogue whose NPC is out of range with `too_far`, and
/// an open shop window with `NpcWindowClose`; death closes the session at once with `dead`, and a
/// dead character's talk opens nothing.
#[tokio::test]
async fn nqs_003_session_check_closes_too_far_and_death_closes_at_once() {
    let _timed = Timed::start("nqs_003");
    let mut talk = Talk::start(talk_content(TALK, "return {}", "", "")).await;
    talk.talk(4);
    talk.receive(|message| matches!(message, ServerMessage::NpcQuestList(_)).then_some(()))
        .await;
    talk.choose(4, 41);
    let offer = talk.dialogue().await;
    talk.world
        .zone(CombatTestCommand::MoveNpc(talk.npcs[&4], [16.0, 0.0, 4.0]))
        .await;
    talk.second().await;
    talk.world.tick(1).await.unwrap();
    let close = talk
        .receive(|message| match message {
            ServerMessage::NpcDialogClose(close) => Some(close.clone()),
            _ => None,
        })
        .await;
    assert_eq!(
        close,
        NpcDialogClose {
            token: offer.token,
            reason: DialogCloseReason::TooFar
        }
    );

    // A window other than a dialogue gets `NpcWindowClose` with its kind.
    talk.talk(8);
    talk.receive(|message| matches!(message, ServerMessage::ShopOpen(_)).then_some(()))
        .await;
    talk.world
        .zone(CombatTestCommand::MoveNpc(talk.npcs[&8], [16.0, 0.0, 4.0]))
        .await;
    talk.second().await;
    talk.world.tick(1).await.unwrap();
    talk.receive(|message| matches!(message, ServerMessage::NpcWindowClose(_)).then_some(()))
        .await;

    // Death closes the open dialogue at once, without waiting for the check.
    talk.talk(1);
    let token = talk.dialogue().await.token;
    talk.world.zone(CombatTestCommand::Kill(talk.id)).await;
    let close = talk
        .receive(|message| match message {
            ServerMessage::NpcDialogClose(close) => Some(close.clone()),
            _ => None,
        })
        .await;
    assert_eq!(
        close,
        NpcDialogClose {
            token,
            reason: DialogCloseReason::Dead
        }
    );
    talk.talk(1);
    let seen = session_barrier(&mut talk.bot).await;
    assert!(!seen.iter().any(dialogue_response), "{seen:?}");
    talk.end().await;
}

/// NQS-003: an open quest list is a window of the NPC session: the failed range check closes it
/// with `NpcWindowClose { quests, too_far }`, and death closes it at once with `dead`.
#[tokio::test]
async fn nqs_003_a_quest_list_closes_too_far_and_on_death() {
    use cs_bot::proto::{ItemCode, NpcWindow, NpcWindowClose};

    let _timed = Timed::start("nqs_003_list");
    let mut talk = Talk::start(talk_content(TALK, "return {}", "", "")).await;
    let npc = talk.npcs[&4];
    let list_closed = async |talk: &mut Talk| {
        talk.receive(|message| match message {
            ServerMessage::NpcWindowClose(close) => Some(close.clone()),
            _ => None,
        })
        .await
    };
    talk.talk(4);
    talk.receive(|message| matches!(message, ServerMessage::NpcQuestList(_)).then_some(()))
        .await;
    talk.world
        .zone(CombatTestCommand::MoveNpc(npc, [16.0, 0.0, 4.0]))
        .await;
    talk.second().await;
    talk.world.tick(1).await.unwrap();
    assert_eq!(
        list_closed(&mut talk).await,
        NpcWindowClose {
            npc,
            window: NpcWindow::Quests,
            code: Some(ItemCode::TooFar),
            detail: None
        }
    );

    talk.world
        .zone(CombatTestCommand::MoveNpc(npc, [4.0, 0.0, 4.0]))
        .await;
    talk.talk(4);
    talk.receive(|message| matches!(message, ServerMessage::NpcQuestList(_)).then_some(()))
        .await;
    talk.world.zone(CombatTestCommand::Kill(talk.id)).await;
    assert_eq!(
        list_closed(&mut talk).await,
        NpcWindowClose {
            npc,
            window: NpcWindow::Quests,
            code: Some(ItemCode::Dead),
            detail: None
        }
    );
    talk.end().await;
}

/// NQS-005, NQS-006: the quest list offers `more`; a choice not on the list is ignored; 0 runs the
/// fallback event (found in the zone's set before the global one) and consumes the list, so a
/// second choice is ignored; a listed quest opens its offer viewer for step 1.
#[tokio::test]
async fn nqs_005_006_quest_list_choices_are_checked_and_single_use() {
    let _timed = Timed::start("nqs_005_006");
    let mut talk = Talk::start(talk_content(TALK, "return {}", "", "")).await;
    talk.talk(4);
    let list = talk
        .receive(|message| match message {
            ServerMessage::NpcQuestList(list) => Some(list.clone()),
            _ => None,
        })
        .await;
    assert!(list.more);
    talk.choose(4, 99);
    talk.no_dialogue().await;
    talk.choose(4, 0);
    assert_eq!(talk.dialogue().await.text, "test.local");
    talk.choose(4, 0);
    talk.no_dialogue().await;
    talk.choose(4, 41);
    talk.no_dialogue().await;
    talk.talk(4);
    talk.receive(|message| matches!(message, ServerMessage::NpcQuestList(_)).then_some(()))
        .await;
    talk.choose(4, 41);
    let offer = talk.dialogue().await;
    assert_eq!(
        (
            offer.style,
            offer.text.as_str(),
            offer.quest.map(|quest| (quest.quest, quest.step))
        ),
        (DialogStyle::Viewer, "test.offer", Some((41, 1)))
    );
    // A choice for another NPC's session is ignored.
    talk.choose(16, 41);
    talk.no_dialogue().await;
    talk.end().await;
}

/// NQS-006: a quest choice is the open session's: one naming another NPC (16, also a giver of
/// quest 41 and in range) is ignored and leaves NPC 4's list live, so the same choice for NPC 4
/// then opens the offer.
#[tokio::test]
async fn nqs_006_a_choice_naming_another_npc_leaves_the_list_live() {
    let _timed = Timed::start("nqs_006_other_npc");
    let mut talk = Talk::start(talk_content(TALK, "return {}", "", "")).await;
    talk.talk(4);
    talk.receive(|message| matches!(message, ServerMessage::NpcQuestList(_)).then_some(()))
        .await;
    talk.choose(16, 41);
    talk.no_dialogue().await;
    talk.choose(4, 41);
    let offer = talk.dialogue().await;
    assert_eq!(
        (offer.text.as_str(), offer.npc),
        ("test.offer", Some(talk.npcs[&4]))
    );
    talk.end().await;
}

/// NQS-005: `quests.npc_first` decides whether an `auto` NPC lists its quests before its other
/// talk (`always`) or not (`pending` with nothing ready, `never`); with `npc_more` false a single
/// relevant quest skips the list and opens its dialogue at once.
#[tokio::test]
async fn nqs_005_npc_first_and_the_single_quest_shortcut() {
    let _timed = Timed::start("nqs_005_npc_first");
    for first in ["always", "pending", "never"] {
        let settings = format!("[quests]\nnpc_first='{first}'\nnpc_more=false");
        let mut talk = Talk::start(talk_content(TALK, "return {}", &settings, "")).await;
        let npc = talk.npcs[&16];
        talk.talk(16);
        if first == "always" {
            let offer = talk.dialogue().await;
            assert_eq!((offer.text.as_str(), offer.npc), ("test.offer", Some(npc)));
            // The shortcut sent no list offering `more`: 0 is ignored.
            talk.choose(16, 0);
            talk.no_dialogue().await;
        } else {
            talk.receive(|message| {
                matches!(message, ServerMessage::EntityAction(action) if action.id == npc).then_some(())
            })
            .await;
        }
        // `talk = quests` lists whatever `npc_first` says.
        talk.talk(4);
        assert_eq!(talk.dialogue().await.text, "test.offer", "{first}");
        talk.end().await;
    }
}

const DEAD_EVENTS: &str = "
[[event]]
id=1
do=[{op='menu',style='popup',text='test.menu',choices=[{label='test.pick',event=51}]}]
[[event]]
id=50
do=[
  {op='menu',style='popup',text='test.popup',choices=[{label='test.pick',event=51}]},
  {op='menu',style='popup',text='test.second',choices=[{label='test.pick',event=52}]},
  {op='prompt',kind='number',text='test.prompt',min=1,max=9,event=53},
]
[[event]]
id=51
do=[{op='say',text='test.answer'}]
[[event]]
id=52
do=[{op='say',text='test.third'}]
[[event]]
id=53
when=[{op='number',min=5,max=5}]
do=[{op='say',text='test.done'}]
";

/// NQS-007: a dead character's `NpcAnswer` and `NpcPromptAnswer` are dropped with their tokens
/// left live; its close kills the token; `NpcQuestChoose` and `WarpChoose` are stale (death
/// closed the session); `StatReset` gets `too_far`; `ObjectUse` gets `failed`; a quest start or
/// completion gets `not_allowed`; a quest check, an abandon and a party invite answer as for a
/// living character.
#[tokio::test]
async fn nqs_007_dead_character_allow_drop_and_refuse_matrix() {
    use cs_bot::proto::{
        ObjectCode, ObjectUse, PartyCode, PartyInvite, QuestAction, QuestCode, QuestRequest, StatReset,
        StatResetCode, WarpChoose,
    };

    let _timed = Timed::start("nqs_007");
    let content = talk_content(DEAD_EVENTS, "return {}", "[party]\ninvite_interval=0.0", "");
    let mut talk = Talk::start_as(content, GmLevel::GameMaster).await;
    // A GM-started run has no NPC, so these tokens belong to no NPC session.
    talk.bot.gm_command("event 50").unwrap();
    let first = talk.dialogue().await;
    let second = talk.dialogue().await;
    let prompt = talk.prompt().await;
    assert_eq!(
        (first.npc, second.npc, prompt.npc, first.style),
        (None, None, None, DialogStyle::Popup)
    );
    talk.talk(1);
    let npc_menu = talk.dialogue().await.token;
    talk.world.zone(CombatTestCommand::Kill(talk.id)).await;
    let closed = talk
        .receive(|message| match message {
            ServerMessage::NpcDialogClose(close) => Some(close.clone()),
            _ => None,
        })
        .await;
    assert_eq!(
        closed,
        NpcDialogClose {
            token: npc_menu,
            reason: DialogCloseReason::Dead
        }
    );

    // Dropped without a reply; their tokens stay live.
    talk.answer(first.token, 0);
    talk.number(prompt.token, 5);
    // Handled as for a living character: the close kills the token, stale choices are ignored.
    talk.bot
        .npc_dialog_close(NpcDialogClose {
            token: second.token,
            reason: DialogCloseReason::Closed,
        })
        .unwrap();
    talk.choose(4, 41);
    talk.bot
        .warp_choose(WarpChoose {
            token: npc_menu,
            id: 91,
        })
        .unwrap();
    // TargetHp is not answered for the dead, so the zone's StatReset reply is the barrier.
    talk.bot
        .stat_reset(StatReset {
            npc: talk.npcs[&4],
            query: true,
            price: 0,
        })
        .unwrap();
    let reset = talk
        .receive(|message| {
            assert!(
                !dialogue_response(message)
                    && !matches!(
                        message,
                        ServerMessage::NpcDialogClose(_)
                            | ServerMessage::NpcQuestList(_)
                            | ServerMessage::WarpResult(_)
                            | ServerMessage::ZoneChange(_)
                    ),
                "a dead character's dropped or stale request was answered: {message:?}"
            );
            match message {
                ServerMessage::StatResetResult(reset) => Some(reset.code),
                _ => None,
            }
        })
        .await;
    assert_eq!(reset, StatResetCode::TooFar);
    talk.bot.object_use(ObjectUse { event_id: 1 }).unwrap();
    let object = talk
        .receive(|message| match message {
            ServerMessage::ObjectResult(object) => Some((object.event_id, object.code)),
            _ => None,
        })
        .await;
    assert_eq!(object, (1, ObjectCode::Failed));

    async fn quest_code(talk: &mut Talk, seq: u16, action: QuestAction) -> QuestCode {
        talk.bot
            .quest_request(QuestRequest {
                seq,
                action,
                quest: 41,
                npc: None,
                pick: None,
            })
            .unwrap();
        talk.receive(|message| match message {
            ServerMessage::QuestResult(result) if result.seq == Some(seq) => Some(result.code),
            _ => None,
        })
        .await
    }
    async fn party_code(talk: &mut Talk, name: &str) -> PartyCode {
        talk.bot.party_invite(PartyInvite { name: name.into() }).unwrap();
        talk.receive(|message| match message {
            ServerMessage::PartyRefused(refused) => Some(refused.code),
            _ => None,
        })
        .await
    }
    let mut dead = Vec::new();
    for (seq, action) in [
        (1, QuestAction::Start),
        (2, QuestAction::Complete),
        (3, QuestAction::Check),
        (4, QuestAction::Abandon),
    ] {
        dead.push(quest_code(&mut talk, seq, action).await);
    }
    assert_eq!(&dead[..2], &[QuestCode::NotAllowed, QuestCode::NotAllowed]);
    let dead_party = party_code(&mut talk, "NobodyHere").await;

    talk.bot.respawn_request().unwrap();
    talk.world.tick(2).await.unwrap();
    talk.receive(|message| matches!(message, ServerMessage::Respawn(_)).then_some(()))
        .await;
    // A quest is checked at most once per second; let that window pass.
    talk.second().await;
    talk.world.tick(1).await.unwrap();
    for (seq, action) in [(13, QuestAction::Check), (14, QuestAction::Abandon)] {
        dead.push(quest_code(&mut talk, seq, action).await);
    }
    assert_eq!(
        &dead[2..4],
        &dead[4..],
        "check and abandon answer as for a living character"
    );
    assert_eq!(party_code(&mut talk, "NobodyThere").await, dead_party);

    // The tokens a dead character answered are still live; the one it closed is not.
    talk.answer(second.token, 0);
    talk.no_dialogue().await;
    talk.number(prompt.token, 5);
    assert_eq!(talk.dialogue().await.text, "test.done");
    talk.answer(first.token, 0);
    assert_eq!(talk.dialogue().await.text, "test.answer");
    talk.end().await;
}

/// NQS-007, MSG-060: death closes an open quest list (`NpcWindowClose { quests, dead }`), so a
/// dead character's `NpcQuestChoose` of a quest that list offered is ignored as stale: no offer
/// while dead, and none after the respawn.
#[tokio::test]
async fn nqs_007_dead_quest_choice_from_an_open_list_is_ignored() {
    use cs_bot::proto::{ItemCode, NpcWindow, StatReset};

    let _timed = Timed::start("nqs_007_list");
    let mut talk = Talk::start(talk_content(TALK, "return {}", "", "")).await;
    talk.talk(4);
    let list = talk
        .receive(|message| match message {
            ServerMessage::NpcQuestList(list) => Some(list.clone()),
            _ => None,
        })
        .await;
    assert_eq!(
        list.quests.iter().map(|quest| quest.quest).collect::<Vec<_>>(),
        [41]
    );
    talk.world.zone(CombatTestCommand::Kill(talk.id)).await;
    let closed = talk
        .receive(|message| match message {
            ServerMessage::NpcWindowClose(close) => Some(close.clone()),
            _ => None,
        })
        .await;
    assert_eq!(
        (closed.npc, closed.window, closed.code),
        (talk.npcs[&4], NpcWindow::Quests, Some(ItemCode::Dead))
    );

    talk.choose(4, 41);
    // A dead character's zone round trip (`TargetHpRequest`) is dropped (WLD-032); its
    // `StatReset` is answered `too_far` in arrival order, so that reply is the barrier.
    talk.bot
        .stat_reset(StatReset {
            npc: talk.npcs[&4],
            query: true,
            price: 0,
        })
        .unwrap();
    let seen = until(&mut talk.bot, |message| {
        matches!(message, ServerMessage::StatResetResult(_))
    })
    .await;
    assert!(
        !seen.iter().any(|message| dialogue_response(message)
            || matches!(
                message,
                ServerMessage::NpcQuestList(_) | ServerMessage::QuestUpdate(_)
            )),
        "a dead character's quest choice was answered: {seen:?}"
    );

    talk.bot.respawn_request().unwrap();
    talk.world.tick(2).await.unwrap();
    talk.receive(|message| matches!(message, ServerMessage::Respawn(_)).then_some(()))
        .await;
    talk.no_dialogue().await;
    talk.end().await;
}

/// NQS-011, NQS-012: a token is answered once; a replaced dialogue's token is dead; a choice at or
/// above the choice count is ignored; `NpcDialogClose` from the client kills the token; a token
/// past `dialogue.timeout` is closed with `timeout` and its answer ignored.
#[tokio::test]
async fn nqs_011_012_tokens_once_replaced_out_of_range_closed_and_timed_out() {
    let _timed = Timed::start("nqs_011_012");
    let mut talk = Talk::start(talk_content(TALK, "return {}", "[dialogue]\ntimeout=10.0", "")).await;
    talk.talk(1);
    let replaced = talk.dialogue().await.token;
    talk.talk(1);
    let active = talk.dialogue().await.token;
    assert_ne!(replaced, active);
    talk.answer(replaced, 0);
    talk.answer(active, 1);
    talk.no_dialogue().await;
    talk.answer(active, 0);
    let prompt = talk.prompt().await;
    talk.answer(active, 0);
    talk.no_dialogue().await;
    talk.number(prompt.token, -2);
    assert_eq!(talk.dialogue().await.text, "test.answer");

    // The client's close kills the token without a reply.
    talk.talk(1);
    let closed = talk.dialogue().await.token;
    talk.bot
        .npc_dialog_close(NpcDialogClose {
            token: closed,
            reason: DialogCloseReason::Closed,
        })
        .unwrap();
    let seen = talk.no_dialogue().await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::NpcDialogClose(_))),
        "{seen:?}"
    );
    talk.answer(closed, 0);
    talk.no_dialogue().await;

    // Timed out after 10 s, closed with `timeout`, and dead.
    talk.talk(1);
    let token = talk.dialogue().await.token;
    for _ in 0..10 {
        talk.second().await;
    }
    let close = talk
        .receive(|message| match message {
            ServerMessage::NpcDialogClose(close) => Some(close.clone()),
            _ => None,
        })
        .await;
    assert_eq!(
        close,
        NpcDialogClose {
            token,
            reason: DialogCloseReason::Timeout
        }
    );
    talk.answer(token, 0);
    talk.no_dialogue().await;
    talk.end().await;
}

/// NQS-010: at most `dialogue.max_popups` (2) popup tokens are live; one more closes the oldest
/// live one (`closed`), whose answer is then ignored. A popup the client closed no longer counts,
/// so the next eviction takes the oldest still open. NQS-012: the client's close kills the token.
#[tokio::test]
async fn nqs_010_012_the_popup_limit_evicts_the_oldest_live_popup() {
    let events = "
[[event]]
id=1
do=[{op='menu',style='popup',text='test.popup',choices=[{label='test.pick',event=21}]}]
[[event]]
id=21
do=[{op='say',text='test.answer'}]
";
    let _timed = Timed::start("nqs_010_popups");
    let mut talk = Talk::start(talk_content(
        events,
        "return {}",
        "[dialogue]\nmax_runs=20\nmax_popups=2",
        "",
    ))
    .await;
    let popup = async |talk: &mut Talk| {
        talk.talk(1);
        let shown = talk.dialogue().await;
        assert_eq!(shown.style, DialogStyle::Popup);
        shown.token
    };
    let first = popup(&mut talk).await;
    let second = popup(&mut talk).await;
    talk.bot
        .npc_dialog_close(NpcDialogClose {
            token: first,
            reason: DialogCloseReason::Closed,
        })
        .unwrap();
    // Two live again: the closed one is not counted, so nothing is evicted.
    let third = popup(&mut talk).await;
    let seen = talk.no_dialogue().await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::NpcDialogClose(_))),
        "{seen:?}"
    );
    // A third live one evicts the oldest open popup.
    talk.talk(1);
    let evicted = talk
        .receive(|message| match message {
            ServerMessage::NpcDialogClose(close) => Some(close.clone()),
            _ => None,
        })
        .await;
    assert_eq!(
        evicted,
        NpcDialogClose {
            token: second,
            reason: DialogCloseReason::Closed
        }
    );
    let fourth = talk.dialogue().await.token;
    talk.answer(second, 0);
    talk.no_dialogue().await;
    for token in [third, fourth] {
        talk.answer(token, 0);
        assert_eq!(talk.dialogue().await.text, "test.answer");
    }
    talk.end().await;
}

/// NQS-013: a number prompt takes a number within [min, max] once; a text prompt takes 1 –
/// `max_len` bytes after STR-030's cleaning (a decomposed `e` + accent becomes one two-byte
/// character); an answer of the wrong kind or out of bounds is ignored and leaves the token live.
#[tokio::test]
async fn nqs_013_prompt_answers_by_kind_and_bounds() {
    let _timed = Timed::start("nqs_013");
    let mut talk = Talk::start(talk_content(TALK, "return {}", "", "")).await;
    talk.talk(1);
    let menu = talk.dialogue().await.token;
    talk.answer(menu, 0);
    let number = talk.prompt().await;
    for answer in [3, -3] {
        talk.number(number.token, answer);
    }
    talk.bot
        .npc_prompt_answer(NpcPromptAnswer {
            token: number.token,
            number: None,
            text: Some("-2".to_owned()),
        })
        .unwrap();
    talk.no_dialogue().await;
    talk.number(number.token, -2);
    assert_eq!(talk.dialogue().await.text, "test.answer");
    talk.number(number.token, -2);
    talk.no_dialogue().await;

    talk.talk(10);
    let text = talk.prompt().await;
    for (number, text_answer) in [(Some(0), None), (None, Some("abc")), (None, Some(""))] {
        talk.bot
            .npc_prompt_answer(NpcPromptAnswer {
                token: text.token,
                number,
                text: text_answer.map(str::to_owned),
            })
            .unwrap();
    }
    talk.no_dialogue().await;
    talk.bot
        .npc_prompt_answer(NpcPromptAnswer {
            token: text.token,
            number: None,
            text: Some("e\u{301}".to_owned()),
        })
        .unwrap();
    // The stored answer is `é`, which the event's `answer` condition matches ignoring case.
    assert_eq!(talk.dialogue().await.text, "test.answer");
    talk.end().await;
}

/// NQS-014: at most `dialogue.max_runs` runs start per second per character; further triggers are
/// dropped, and the next second starts runs again.
#[tokio::test]
async fn nqs_014_runs_per_second_are_bounded() {
    let events = "
[[event]]
id=1
do=[{op='menu',style='popup',text='test.popup',choices=[{label='test.pick',event=21}]}]
[[event]]
id=21
do=[{op='say',text='test.answer'}]
";
    let _timed = Timed::start("nqs_014");
    let mut talk = Talk::start(talk_content(
        events,
        "return {}",
        "[dialogue]\nmax_runs=4\nmax_popups=8",
        "",
    ))
    .await;
    let mut tokens = Vec::new();
    for _ in 0..3 {
        talk.talk(1);
        tokens.push(talk.dialogue().await.token);
    }
    // The fourth run is an answer's.
    talk.answer(tokens[0], 0);
    assert_eq!(talk.dialogue().await.text, "test.answer");
    talk.talk(1);
    talk.talk(1);
    talk.no_dialogue().await;
    talk.second().await;
    talk.talk(1);
    assert_eq!(talk.dialogue().await.style, DialogStyle::Popup);
    talk.answer(tokens[1], 0);
    assert_eq!(talk.dialogue().await.text, "test.answer");
    talk.end().await;
}

const BOUNDS: &str = "
[[event]]
id=1
do=[{op='give_money',amount=1},{op='run',event=1}]
[[event]]
id=4
do=[{op='say',text='test.failed'},{op='give_money',amount=100},{op='set_var',name='rejected',value=1}]
[[event]]
id=5
do=[{op='give_money',amount=1},{op='stop'},{op='give_money',amount=500}]
";

fn money_update(money: u64) -> impl FnMut(&ServerMessage) -> Option<()> {
    move |message| {
        matches!(message, ServerMessage::InventoryUpdate(update)
            if update.reason == cs_bot::proto::InventoryReason::Script && update.money == Some(money))
        .then_some(())
    }
}

/// NQS-023: a `run` chain stops at `events.max_depth` (16) and a run at `events.max_steps`
/// (1,024 conditions and actions) without undoing what it did; `stop` ends the run. NQS-024: the
/// run's changes are committed before its messages are sent; when the commit fails nothing of the
/// run takes effect, its messages are dropped and the character gets `events.failed`.
#[tokio::test]
async fn nqs_023_024_run_bounds_and_one_transaction_per_run() {
    let _timed = Timed::start("nqs_023_024");
    let mut events = String::from(BOUNDS);
    let calls = vec!["{op='run',event=101}"; 40].join(",");
    let increments = vec!["{op='give_money',amount=1}"; 50].join(",");
    writeln!(
        events,
        "[[event]]\nid=6\ndo=[{calls}]\n[[event]]\nid=101\ndo=[{increments}]"
    )
    .unwrap();
    let mut talk = Talk::start(talk_content(&events, "return {}", "", "")).await;
    // Depth: event 1 calls itself; 16 levels each give 1.
    talk.talk(1);
    talk.receive(money_update(16)).await;
    // The update was sent after the commit.
    assert_eq!(talk.stored().await.money, 16);
    // Steps: 20 full calls of 51 steps, then one call and three increments.
    talk.talk(13);
    talk.receive(money_update(1019)).await;
    assert_eq!(talk.stored().await.money, 1019);

    // The character's row goes, so the run's commit fails.
    talk.world
        .storage()
        .delete_character(talk.character)
        .unwrap()
        .await
        .unwrap();
    talk.talk(11);
    message(&mut talk.bot, |message| match message {
        ServerMessage::NpcDialog(dialogue) => panic!("uncommitted dialogue {dialogue:?}"),
        ServerMessage::InventoryUpdate(update) => panic!("uncommitted inventory {update:?}"),
        ServerMessage::Notice(notice) => (notice.text.as_deref() == Some("events.failed")).then_some(()),
        _ => None,
    })
    .await;
    talk.no_dialogue().await;
    talk.world
        .storage()
        .restore_character(talk.character, Some(0))
        .unwrap()
        .await
        .unwrap();
    let state = talk.stored().await;
    assert_eq!(state.money, 1019);
    assert!(!state.events.vars.contains_key("rejected"));
    // Nothing of the failed run stayed in the world either: the next run starts from 1019, and
    // its `stop` keeps the last action from running.
    talk.talk(12);
    talk.receive(money_update(1020)).await;
    assert_eq!(talk.stored().await.money, 1020);
    talk.end().await;
}

/// NQS-025: a `rule` condition sees the character, the NPC, the args, the empty answer and the
/// rng; an `actions` rule's actions run; a returned action that is not valid fails the action
/// (here with `on_fail = "continue"`); rules that exceed the script budget are a false condition
/// (its `else` runs) and a failed action (its `on_fail` event runs).
#[tokio::test]
async fn nqs_025_rules_use_budget_and_validate_returned_actions() {
    let events = "
[[event]]
id=1
when=[{op='rule',name='event_test_condition',args=[17]}]
do=[{op='rule',name='event_test_actions',args=[5]}, {op='rule',name='event_test_bad',on_fail='continue'},
    {op='rule',name='event_test_loop_actions',on_fail=41}]
[[event]]
id=41
do=[{op='run',event=42},{op='say',text='test.rules'}]
[[event]]
id=42
when=[{op='rule',name='event_test_loop_condition',args=[]}]
do=[{op='give_money',amount=999}]
else=43
[[event]]
id=43
do=[{op='give_money',amount=1}]
";
    let rules = "
return {
  event_test_condition = function(c, n, a, answer, rng)
    return c.level == 1 and n.template.id == 1 and a[1] == 17 and answer == '' and rng:int(1,1) == 1
  end,
  event_test_actions = function(c,n,a,answer,rng)
    return {{op='give_money',amount=a[1]}, {op='set_var',name='rule',value=2}}
  end,
  event_test_bad = function() return {{op='give_money',amount=9},{op='stop',unknown=true}} end,
  event_test_loop_actions = function() while true do end end,
  event_test_loop_condition = function() while true do end end,
}
";
    let _timed = Timed::start("nqs_025");
    let mut talk = Talk::start(talk_content(events, rules, "", "")).await;
    talk.talk(1);
    assert_eq!(talk.dialogue().await.text, "test.rules");
    let state = talk.stored().await;
    assert_eq!(state.money, 6);
    assert_eq!(state.events.vars.get("rule"), Some(&2));
    talk.end().await;
}

const TRIGGERS: &str = "
[[event]]
id=70
when=[{op='area',code=7}]
do=[{op='set_var',name='entered',add=1},{op='say',text='test.answer'}]
[[event]]
id=71
when=[{op='area',code=7,not=true}]
do=[{op='set_var',name='left',add=1},{op='say',text='test.third'}]
[[event]]
id=72
do=[{op='set_var',name='logins',add=1}]
[[event]]
id=73
do=[{op='set_var',name='levels',add=1}]
[[event]]
id=74
do=[{op='give_experience',amount=25}]
[[event]]
id=75
[[event]]
id=76
do=[{op='teleport',zone=2,position=[4.0,0.0,4.0]}]
";

/// NQS-026: area events run on entering and on leaving an area after accepted moves (not on a
/// move inside it), the login event once per login (a zone change is not one), the level event
/// once per level gained, and the GM's `event` runs one.
#[tokio::test]
async fn nqs_026_area_login_level_and_gm_triggers() {
    use cs_bot::proto::{MoveInput, MoveMode};
    use cs_formats::zone::{Area, AreaAction, AreaShape};

    let _timed = Timed::start("nqs_026");
    let content = talk_content(
        TRIGGERS,
        "return {}",
        "[events]\non_login=72\non_level=73",
        "[[area_event]]\ncode=7\nevent=70\non='enter'\n[[area_event]]\ncode=7\nevent=71\non='leave'\n",
    )
    .file(
        "tables/levels.toml",
        "[[row]]\nlevel=1\nexperience=10\n[[row]]\nlevel=2\nexperience=10\n[[row]]\nlevel=3\nexperience=1000",
    )
    .areas(vec![Area {
        code: 7,
        shape: AreaShape::Circle {
            center: [6.0, 4.0],
            radius: 0.75,
        },
        action: AreaAction::None,
        colour: 0,
        timing: [0.0; 3],
        keep_effect: false,
        text: String::new(),
    }]);
    let mut talk = Talk::start_as(content, GmLevel::GameMaster).await;
    let vars = |state: CharacterState, name: &str| state.events.vars.get(name).copied();
    // Runs of one character are serialised, so the GM run's reply follows the login run's commit.
    talk.gm("event 75").await;
    assert_eq!(vars(talk.stored().await, "logins"), Some(1));

    let walk = |talk: &Talk, seq: u16, x: f32| {
        talk.bot
            .move_input(MoveInput {
                seq,
                tick: u32::MAX,
                position: [x, 0.0, 4.0],
                heading: 0.0,
                mode: MoveMode::Walk,
                speed: None,
            })
            .unwrap();
    };
    // Time passes before each move, so none is corrected for speed.
    for (seq, x, said) in [
        (1, 6.0, Some("test.answer")),
        (2, 6.25, None),
        (3, 4.0, Some("test.third")),
    ] {
        talk.second().await;
        talk.second().await;
        talk.world.advance(Duration::from_secs(2)).await.unwrap();
        walk(&talk, seq, x);
        session_barrier(&mut talk.bot).await;
        talk.world.tick(1).await.unwrap();
        // The run's dialogue follows its commit; the GM run queues behind it (runs of one
        // character are serialised).
        let (_, seen) = talk.gm("event 75").await;
        let dialogues: Vec<_> = seen
            .iter()
            .filter_map(|message| match message {
                ServerMessage::NpcDialog(dialogue) => Some(dialogue.text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            !seen
                .iter()
                .any(|message| matches!(message, ServerMessage::MoveCorrection(_))),
            "{seen:?}"
        );
        assert_eq!(dialogues, said.into_iter().collect::<Vec<_>>(), "move {seq}");
    }
    talk.gm("event 75").await;
    let state = talk.stored().await;
    assert_eq!(
        (vars(state.clone(), "entered"), vars(state, "left")),
        (Some(1), Some(1))
    );

    // Two levels from one gain run the level event twice.
    talk.gm("event 74").await;
    talk.gm("event 75").await;
    let state = talk.stored().await;
    assert_eq!(state.level, 3);
    assert_eq!(vars(state, "levels"), Some(2));

    // A zone change is not a login.
    talk.gm("event 76").await;
    let zone = talk
        .receive(|message| match message {
            ServerMessage::ZoneChange(change) => Some(change.zone),
            _ => None,
        })
        .await;
    assert_eq!(zone, 2);
    talk.bot.zone_ready(2).await.unwrap();
    talk.gm("event 75").await;
    assert_eq!(vars(talk.stored().await, "logins"), Some(1));

    // Selecting the character again is a new login.
    let mut left = talk.bot.return_to_character_select().await.unwrap();
    while let cs_bot::LeaveAnswer::Countdown(_) = left {
        left = talk.bot.leave_answer().await.unwrap();
    }
    assert!(matches!(left, cs_bot::LeaveAnswer::CharacterList(_)), "{left:?}");
    let enter = talk.bot.select_character(talk.character.0).await.unwrap();
    talk.bot.zone_ready(enter.zone).await.unwrap();
    talk.gm("event 75").await;
    let state = talk.stored().await;
    assert_eq!(vars(state.clone(), "logins"), Some(2));
    assert_eq!(vars(state, "levels"), Some(2));
    talk.end().await;
}

/// NQS-022: `open` opens an NPC window for the run's NPC: `shop` the shop `arg` (`ShopOpen`),
/// `repair` its repair window (`RepairOpen` naming that NPC), `storage`, `service`, `menu`,
/// `class_change`, `quest_map`, `warp_list` and `quests`.
#[tokio::test]
async fn nqs_022_open_npc_windows_for_the_run_npc() {
    use cs_bot::proto::{ItemCode, NpcWindow};
    let _timed = Timed::start("nqs_022_open");
    let events = "[[event]]\nid=1\ndo=[{op='open',window='shop',arg=1}]\n\
                  [[event]]\nid=3\ndo=[{op='open',window='repair',arg=0}]\n\
                  [[event]]\nid=4\ndo=[{op='open',window='storage',arg=0}]\n\
                  [[event]]\nid=5\ndo=[{op='open',window='service',arg=0}]\n\
                  [[event]]\nid=6\ndo=[{op='open',window='menu',arg=1}]\n\
                  [[event]]\nid=7\ndo=[{op='open',window='class_change',arg=0},{op='open',window='quest_map',arg=5},{op='open',window='warp_list',arg=9}]\n\
                  [[event]]\nid=8\ndo=[{op='open',window='quests',arg=0}]";
    // NPC 15 also gives quest 41, so its quest list is not empty; talk runs the event first
    // (`npc_first = never`), and a warp group of one warp is listed, not taken.
    let settings = "[quests]\nnpc_first='never'\n[warp]\nalways_list=true";
    let content = talk_content(events, "return {}", settings, "").file(
        "tables/quests.toml",
        "[[row]]\nid=41\ntitle='test.quest'\nsummary='test.summary'\ngiver=[{template=4},{template=15}]",
    );
    let mut talk = Talk::start(content).await;
    talk.talk(1);
    let shop = talk
        .receive(|message| match message {
            ServerMessage::ShopOpen(open) => Some(open.shop),
            _ => None,
        })
        .await;
    assert_eq!(shop, 1);
    talk.talk(10);
    let repair = talk
        .receive(|message| match message {
            ServerMessage::RepairOpen(open) => Some(open.npc),
            _ => None,
        })
        .await;
    assert_eq!(repair, talk.npcs[&10]);
    // `storage` opens the storage window of NPC 11, closed when the next talk opens another
    // window; `service` opens the service window of NPC 12 (refused `unavailable`: the release
    // has no service); `menu` sends the menu `arg` of NPC 13.
    talk.talk(11);
    talk.no_dialogue().await;
    talk.talk(12);
    let seen = talk.no_dialogue().await;
    let closed: Vec<_> = seen
        .iter()
        .filter_map(|message| match message {
            ServerMessage::NpcWindowClose(close) => Some((close.npc, close.window, close.code)),
            _ => None,
        })
        .collect();
    assert_eq!(
        closed,
        [
            (talk.npcs[&11], NpcWindow::Storage, None),
            (talk.npcs[&12], NpcWindow::Service, Some(ItemCode::Unavailable)),
        ]
    );
    talk.talk(13);
    let menu = talk
        .receive(|message| match message {
            ServerMessage::NpcMenu(menu) => Some((menu.npc, menu.menu)),
            _ => None,
        })
        .await;
    assert_eq!(menu, (talk.npcs[&13], 1));
    // NPC 14's event opens `class_change` (SKS-024's offer, NPC-less also from an NPC's run:
    // Q-2269), `quest_map` (`QuestMapOpen` with location `arg`) and `warp_list` (warp group `arg`).
    talk.talk(14);
    let seen = talk.no_dialogue().await;
    let npc = talk.npcs[&14];
    assert!(
        seen.iter()
            .any(|message| matches!(message, ServerMessage::ClassChangeOffer(offer) if offer.npc == 0)),
        "{seen:?}"
    );
    assert!(
        seen.iter()
            .any(|message| matches!(message, ServerMessage::QuestMapOpen(open) if open.location == 5)),
        "{seen:?}"
    );
    let warps: Vec<_> = seen
        .iter()
        .filter_map(|message| match message {
            ServerMessage::WarpList(list) if list.source_id == npc => {
                Some(list.entries.iter().map(|warp| warp.id).collect::<Vec<_>>())
            }
            _ => None,
        })
        .collect();
    assert_eq!(warps, [vec![91]]);
    // NPC 15's event opens its quest list.
    talk.talk(15);
    let npc = talk.npcs[&15];
    let quests = talk
        .receive(|message| match message {
            ServerMessage::NpcQuestList(list) if list.npc == npc => {
                Some(list.quests.iter().map(|quest| quest.quest).collect::<Vec<_>>())
            }
            _ => None,
        })
        .await;
    assert_eq!(quests, [41]);
    talk.end().await;
}

/// NQS-025: a rule's returned actions carry every value type of their fields: a boolean
/// (`showcase = false`) and reals (a `teleport` position and `spread`) are taken as written, so
/// both actions succeed and the run goes on.
#[tokio::test]
async fn nqs_025_rule_actions_carry_booleans_and_reals() {
    let _timed = Timed::start("nqs_025_types");
    let events = "[[event]]\nid=1\ndo=[{op='rule',name='event_test_typed'},{op='say',text='test.done'}]";
    let rules = "
return {
  event_test_typed = function()
    return {
      {op='give_item', item=501, count=2, showcase=false},
      {op='teleport', position={6.5, 0.0, 7.5}, spread=0.0},
    }
  end,
}
";
    let mut talk = Talk::start(talk_content(events, rules, "", "")).await;
    talk.talk(1);
    let mut seen = until(&mut talk.bot, |message| {
        matches!(message, ServerMessage::NpcDialog(_))
    })
    .await;
    seen.extend(zone_barrier(&mut talk.bot, talk.id).await);
    let Some(ServerMessage::NpcDialog(done)) = seen
        .iter()
        .find(|message| matches!(message, ServerMessage::NpcDialog(_)))
    else {
        unreachable!()
    };
    assert_eq!(done.text, "test.done");
    let arrived = seen
        .iter()
        .find_map(|message| match message {
            ServerMessage::Teleport(teleport) => Some(teleport.position),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no Teleport: {seen:?}"));
    assert_eq!((arrived[0], arrived[2]), (6.5, 7.5));
    let carried: u32 = talk
        .stored()
        .await
        .inventory
        .iter()
        .filter(|slot| slot.item.item == 501)
        .map(|slot| slot.item.count)
        .sum();
    assert_eq!(carried, 2);
    talk.end().await;
}

/// NQS-022: `say` and `menu` send their `style` as written (`talk`, `menu`, `popup`, `viewer`,
/// `viewer_pick`, `story`); without one, `say` is `talk` and `menu` is `menu`. `notice` reaches
/// the audience `to` names: `nation`, every player of the run's character's nation in any zone,
/// and `world`, every player in the world.
#[tokio::test]
async fn nqs_022_dialogue_styles_and_notice_audiences() {
    let _timed = Timed::start("nqs_022_styles");
    let events = "
[[event]]
id=1
do=[{op='say',text='test.answer',style='talk'},{op='say',text='test.answer',style='menu'},
    {op='say',text='test.answer',style='popup'},{op='say',text='test.answer',style='viewer'},
    {op='say',text='test.answer',style='viewer_pick'},{op='say',text='test.answer',style='story'},
    {op='say',text='test.answer'},{op='menu',text='test.menu',choices=[]},{op='say',text='test.done'}]
[[event]]
id=3
do=[{op='notice',kind='system',text='test.answer',to='nation'},
    {op='notice',kind='system',text='test.second',to='world'}]
";
    let world = Talk::world(talk_content(events, "return {}", "", "")).await;
    let sage = world.player(Seed::new("StorySage").at(4.0, 4.0)).await;
    let ally = world
        .player(Seed {
            zone: 2,
            ..Seed::new("Ally")
        })
        .await;
    let stranger = world
        .player(Seed {
            zone: 2,
            nation: 2,
            ..Seed::new("Stranger")
        })
        .await;
    let (mut ally_bot, ally_entity, _) = world.join("Ally", ally).await;
    let (mut stranger_bot, stranger_entity, _) = world.join("Stranger", stranger).await;
    let mut talk = Talk::enter(world, "StorySage", sage).await;
    talk.talk(1);
    let seen = until(
        &mut talk.bot,
        |message| matches!(message, ServerMessage::NpcDialog(dialogue) if dialogue.text == "test.done"),
    )
    .await;
    let styles: Vec<_> = seen
        .iter()
        .filter_map(|message| match message {
            ServerMessage::NpcDialog(dialogue) => Some(dialogue.style),
            _ => None,
        })
        .collect();
    use DialogStyle as Style;
    assert_eq!(
        styles,
        [
            Style::Talk,
            Style::Menu,
            Style::Popup,
            Style::Viewer,
            Style::ViewerPick,
            Style::Story,
            Style::Talk,
            Style::Menu,
            Style::Talk,
        ]
    );
    talk.talk(10);
    talk.no_dialogue().await;
    let notices = |seen: Vec<ServerMessage>| -> Vec<String> {
        seen.into_iter()
            .filter_map(|message| match message {
                ServerMessage::Notice(notice) if notice.kind == "system" => notice.text,
                _ => None,
            })
            .collect()
    };
    // The same nation in another zone gets both; another nation only the world's.
    assert_eq!(
        notices(zone_barrier(&mut ally_bot, ally_entity).await),
        ["test.answer", "test.second"]
    );
    assert_eq!(
        notices(zone_barrier(&mut stranger_bot, stranger_entity).await),
        ["test.second"]
    );
    talk.end().await;
}

/// NQS-022 and ISV-110: `take_item` takes a whole stack from a place that can be emptied, takes
/// across stacks when one is not enough, and refuses (`on_fail`) to empty a place whose item
/// enables a non-empty area (ISV-010); `give_item` tops up a stack, then starts another, and is
/// not refused by a locked place it leaves unchanged. Each action logs (`script`) only the units
/// it moved in each place, nothing for the places it left unchanged, and the inventory the
/// server shows afterwards matches the saved one.
#[tokio::test]
async fn nqs_022_isv_110_take_and_give_item_log_moved_units_and_keep_enabling_places() {
    let _timed = Timed::start("nqs_022_items");
    let work = tempfile::tempdir().unwrap();
    let db = work.path().join("cs.db");
    let events = "
[[event]]
id=1
do=[{op='give_item',item=501,count=3,on_fail=5},{op='say',text='test.done'}]
[[event]]
id=3
do=[{op='take_item',item=502,count=1,areas='bag',on_fail=5},{op='say',text='test.answer'}]
[[event]]
id=4
do=[{op='take_item',item=501,count=2,areas='bag',on_fail=5},{op='say',text='test.answer'}]
[[event]]
id=5
do=[{op='say',text='test.fallback'}]
[[event]]
id=6
do=[{op='take_item',item=501,count=100,areas='bag',on_fail=5},{op='say',text='test.answer'}]
[[event]]
id=7
do=[{op='give_item',item=501,count=95,on_fail=5},{op='say',text='test.done'}]
";
    let areas = "[[row]]\nid=0\nkey='equipment'\nkind='worn'\n\
                 [[row]]\nid=1\nkey='bag'\nkind='bag'\nsize=8\n\
                 [[row]]\nid=5\nkey='pouch'\nkind='extra'\nsize=2\nenabled_by={area=1, index=0}\n";
    let content = talk_content(events, "return {}", "", "")
        .file(
            "tables/items.toml",
            "[[row]]\nid=501\nname='test.item'\nweight=0\nstack_max=99\n\
             [[row]]\nid=502\nname='test.item'\nweight=0",
        )
        .file("tables/inventory_areas.toml", areas);
    let world = World::start_on_file(content, |_| (), &db).await;
    let sage = world
        .player(Seed::new("StorySage").at(4.0, 4.0).items(vec![
            instance(1, 0, (1 << 48) + 900, 502, 1),
            instance(1, 1, (1 << 48) + 901, 501, 2),
            instance(5, 0, (1 << 48) + 902, 501, 1),
        ]))
        .await;
    let mut talk = Talk::enter(world, "StorySage", sage).await;
    // The `script` rows after those of the seeded items.
    let rows = || -> Vec<(i64, i64)> {
        let sql = rusqlite::Connection::open(&db).unwrap();
        sql.prepare("SELECT item, count FROM item_log WHERE kind = 'script' ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    };
    let seeded = rows().len();
    let logged = || rows().split_off(seeded);
    let held = |state: &CharacterState| -> Vec<(u8, u16, u32, u32)> {
        state
            .inventory
            .iter()
            .map(|slot| (slot.place.area, slot.place.index, slot.item.item, slot.item.count))
            .collect()
    };

    // The whole stack at (1, 1) is taken.
    talk.talk(11);
    assert_eq!(talk.dialogue().await.text, "test.answer");
    assert_eq!(held(&talk.stored().await), [(1, 0, 502, 1), (5, 0, 501, 1)]);
    assert_eq!(logged(), [(501, 2)]);
    // Three are given; only they are logged.
    talk.talk(1);
    assert_eq!(talk.dialogue().await.text, "test.done");
    let given: u32 = held(&talk.stored().await)
        .iter()
        .filter(|(_, _, item, _)| *item == 501)
        .map(|(_, _, _, count)| count)
        .sum();
    assert_eq!(given, 4);
    assert_eq!(logged(), [(501, 2), (501, 3)]);
    // The pouch's enabling item may not be taken while the pouch holds an item.
    talk.talk(10);
    assert_eq!(talk.dialogue().await.text, "test.fallback");
    assert!(held(&talk.stored().await).contains(&(1, 0, 502, 1)));
    assert_eq!(logged(), [(501, 2), (501, 3)]);
    // A locked place the gift leaves unchanged does not refuse it.
    let lock = async |talk: &Talk, locked: Option<ItemPlace>| {
        talk.world
            .zone(CombatTestCommand::ItemRestrictions {
                entity: talk.id,
                locked,
            })
            .await
    };
    lock(&talk, Some(ItemPlace { area: 1, index: 0 })).await;
    talk.talk(1);
    assert_eq!(talk.dialogue().await.text, "test.done");
    lock(&talk, None).await;
    // 95 more fill the stack to `stack_max` (99) and start another of 2.
    talk.talk(14);
    assert_eq!(talk.dialogue().await.text, "test.done");
    assert_eq!(
        held(&talk.stored().await),
        [(1, 0, 502, 1), (1, 1, 501, 99), (1, 2, 501, 2), (5, 0, 501, 1)]
    );
    // A take of 100 from the bag spans both stacks: all of (1, 2), then 98 of (1, 1).
    talk.talk(13);
    assert_eq!(talk.dialogue().await.text, "test.answer");
    let after = [(1, 0, 502, 1), (1, 1, 501, 1), (5, 0, 501, 1)];
    assert_eq!(held(&talk.stored().await), after);
    assert_eq!(
        logged(),
        [
            (501, 2),
            (501, 3),
            (501, 3),
            (501, 93),
            (501, 2),
            (501, 2),
            (501, 98)
        ]
    );
    // The character's inventory as the server holds it shows the same.
    talk.bot.request_inventory().unwrap();
    let snapshot = talk
        .receive(|message| match message {
            ServerMessage::Inventory(snapshot) => Some(snapshot.clone()),
            _ => None,
        })
        .await;
    let shown: Vec<_> = snapshot
        .slots
        .iter()
        .map(|slot| (slot.pos.area, slot.pos.index, slot.inst.item, slot.inst.count))
        .collect();
    assert_eq!(shown, after);
    talk.end().await;
}

/// NQS-022 (WLD-099): an item action derives the character's stats again within the run, so a
/// gift that fills a bag place lowers a maximum hp that `derive_stats` takes from `bag_free`, and
/// the run's hp is held to the new maximum.
#[tokio::test]
async fn nqs_022_an_item_action_derives_stats_again_within_the_run() {
    let _timed = Timed::start("nqs_022_derive");
    let events = "[[event]]\nid=1\ndo=[{op='give_item',item=501},{op='say',text='test.done'}]";
    let rules = "
return {
  derive_stats = function(c)
    return { hp_max = 100 + 10 * (c.bag_free or 0), mp_max = 10,
             attack_interval = 1.5, attack_reach = 2, values = {} }
  end,
}
";
    let world = Talk::world(talk_content(events, rules, "", "")).await;
    let sage = world
        .player(Seed {
            hp: 100_000,
            ..Seed::new("StorySage").at(4.0, 4.0)
        })
        .await;
    let mut talk = Talk::enter(world, "StorySage", sage).await;
    talk.talk(1);
    assert_eq!(talk.dialogue().await.text, "test.done");
    // The default bag has 32 places; with one filled, hp_max is 100 + 10 × 31.
    assert_eq!(talk.stored().await.hp, 410);
    talk.end().await;
}

/// NQS-022, NQP-029 (Q-2070): a `say` sends its `pages` as `NpcDialog.pages`, in order after `text`; a `menu`
/// without pages sends none.
#[tokio::test]
async fn nqs_022_say_sends_its_pages_and_a_menu_without_pages_sends_none() {
    let _timed = Timed::start("nqs_022_pages");
    let events = format!(
        "{TALK}\n[[event]]\nid=9\ndo=[{{op='say',text='test.answer',pages=['test.second','test.third']}}]\n\
         [[event]]\nid=10\ndo=[{{op='menu',text='test.menu',choices=[{{label='test.pick'}}]}}]"
    );
    let mut talk = Talk::start_as(talk_content(&events, "return {}", "", ""), GmLevel::GameMaster).await;
    for (event, text, pages) in [
        (
            9,
            "test.answer",
            Some(vec!["test.second".to_owned(), "test.third".to_owned()]),
        ),
        (10, "test.menu", None),
    ] {
        let (result, seen) = talk.gm(&format!("event {event}")).await;
        assert!(result.ok, "{result:?}");
        let dialogue = match seen.into_iter().find_map(|message| match message {
            ServerMessage::NpcDialog(dialogue) => Some(dialogue),
            _ => None,
        }) {
            Some(dialogue) => dialogue,
            None => talk.dialogue().await,
        };
        assert_eq!(
            (dialogue.text.as_str(), dialogue.pages),
            (text, pages),
            "event {event}"
        );
    }
    talk.end().await;
}

/// Menu 1 of [`menu_choice_content`] (one choice per action under test) and menu 2, which menu 1's
/// choice 5 opens.
const CHOICE_MENUS: &str = "[[row]]\nid=1\nchoices=[\
    {control='a',action='close'},\
    {control='b',action='warp_list',arg=9},\
    {control='c',action='arenas'},\
    {control='d',action='class_change'},\
    {control='e',action='clan_create'},\
    {control='f',action='menu',arg=2},\
    {control='g',action='none'},\
    {control='h',action='mall'}]\n\
    [[row]]\nid=2\nchoices=[\
    {control='a',action='skill_reset'},\
    {control='b',action='stat_reset'},\
    {control='c',action='clan_symbol'},\
    {control='d',action='char_seal'},\
    {control='e',action='close',shown=false},\
    {control='f',action='close',enabled=false},\
    {control='g',action='castle_guard'},\
    {control='h',action='cloaks'}]";

/// [`talk_content`] with every warp listed and [`CHOICE_MENUS`] in place of its one-choice menu.
fn menu_choice_content() -> Content {
    talk_content(TALK, "return {}", "[warp]\nalways_list=true", "")
        .file("tables/npc_menus.toml", CHOICE_MENUS)
}

/// ISV-060, NQS-004, MCS-081: `NpcMenu.mall_shown` is sent only for a row with a `mall` choice;
/// each `NpcMenuChoice` of the open menu acts as its action names: `close` closes
/// the menu with no code, `warp_list` offers its warp group, `arenas` the arena list, `class_change`
/// the class offer, `clan_create` the clan window, `menu` the other row; `none`, `mall`,
/// `skill_reset`, `stat_reset` and `clan_symbol` (acted on by the client) and a hidden or disabled
/// choice close the menu with `not_allowed`; `char_seal` answers nothing; `castle_guard` with no castle
/// at the NPC is refused as a `war` window (`unavailable`), and `cloaks` answers the cloak list.
#[tokio::test]
async fn isv_060_nqs_004_each_menu_choice_acts_as_its_action() {
    use cs_bot::proto::{ItemCode, NpcWindow, NpcWindowClose};

    let _timed = Timed::start("isv_060_menu_choices");
    let mut talk = Talk::start(menu_choice_content()).await;
    let npc = talk.npcs[&7];
    let open = async |talk: &mut Talk, menu: u16| {
        talk.talk(7);
        // `mall_shown` is sent (false: the mall is off) only for menu 1, the row with a `mall` choice.
        talk.receive(|message| match message {
            ServerMessage::NpcMenu(open) if open.menu == 1 => {
                assert_eq!(open.mall_shown, Some(false));
                Some(())
            }
            _ => None,
        })
        .await;
        if menu == 2 {
            talk.bot.npc_menu_choice(npc, 1, 5).unwrap();
            talk.receive(|message| match message {
                ServerMessage::NpcMenu(open) if open.menu == 2 && open.npc == npc => {
                    assert_eq!(open.mall_shown, None);
                    Some(())
                }
                _ => None,
            })
            .await;
        }
    };
    let closed = async |talk: &mut Talk| {
        talk.receive(|message| match message {
            ServerMessage::NpcWindowClose(close) => Some(close.clone()),
            _ => None,
        })
        .await
    };
    let menu_close = |code| NpcWindowClose {
        npc,
        window: NpcWindow::Menu,
        code,
        detail: None,
    };

    open(&mut talk, 1).await;
    talk.bot.npc_menu_choice(npc, 1, 0).unwrap();
    assert_eq!(closed(&mut talk).await, menu_close(None));

    open(&mut talk, 1).await;
    talk.bot.npc_menu_choice(npc, 1, 1).unwrap();
    let warps = talk
        .receive(|message| match message {
            ServerMessage::WarpList(list) => {
                Some(list.entries.iter().map(|warp| warp.id).collect::<Vec<_>>())
            }
            ServerMessage::NpcWindowClose(close) if close.code.is_some() => {
                panic!("warp_list was refused: {close:?}")
            }
            _ => None,
        })
        .await;
    assert_eq!(warps, [91]);

    open(&mut talk, 1).await;
    talk.bot.npc_menu_choice(npc, 1, 2).unwrap();
    let arenas = talk
        .receive(|message| match message {
            ServerMessage::ArenaList(list) => Some(list.npc),
            ServerMessage::NpcWindowClose(close) if close.code.is_some() => {
                panic!("arenas was refused: {close:?}")
            }
            _ => None,
        })
        .await;
    assert_eq!(arenas, npc);

    open(&mut talk, 1).await;
    talk.bot.npc_menu_choice(npc, 1, 3).unwrap();
    let offer = talk
        .receive(|message| match message {
            ServerMessage::ClassChangeOffer(offer) => Some(offer.npc),
            ServerMessage::NpcWindowClose(close) if close.code.is_some() => {
                panic!("class_change was refused: {close:?}")
            }
            _ => None,
        })
        .await;
    assert_eq!(offer, npc);

    open(&mut talk, 1).await;
    talk.bot.npc_menu_choice(npc, 1, 4).unwrap();
    talk.receive(|message| match message {
        ServerMessage::ClanCreateOpen(_) => Some(()),
        ServerMessage::NpcWindowClose(close) if close.code.is_some() => {
            panic!("clan_create was refused: {close:?}")
        }
        _ => None,
    })
    .await;

    for choice in [6, 7] {
        open(&mut talk, 1).await;
        talk.bot.npc_menu_choice(npc, 1, choice).unwrap();
        assert_eq!(
            closed(&mut talk).await,
            menu_close(Some(ItemCode::NotAllowed)),
            "menu 1 choice {choice}"
        );
    }
    for choice in [0, 1, 2, 4, 5] {
        open(&mut talk, 2).await;
        talk.bot.npc_menu_choice(npc, 2, choice).unwrap();
        assert_eq!(
            closed(&mut talk).await,
            menu_close(Some(ItemCode::NotAllowed)),
            "menu 2 choice {choice}"
        );
    }
    open(&mut talk, 2).await;
    talk.bot.npc_menu_choice(npc, 2, 3).unwrap();
    let seen = talk.no_dialogue().await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::NpcWindowClose(_))),
        "char_seal answered: {seen:?}"
    );
    open(&mut talk, 2).await;
    talk.bot.npc_menu_choice(npc, 2, 6).unwrap();
    assert_eq!(
        closed(&mut talk).await,
        NpcWindowClose {
            npc,
            window: NpcWindow::War,
            code: Some(ItemCode::Unavailable),
            detail: None
        }
    );
    open(&mut talk, 2).await;
    talk.bot.npc_menu_choice(npc, 2, 7).unwrap();
    let cloaks = talk
        .receive(|message| match message {
            ServerMessage::CloakList(list) => Some(list.npc),
            ServerMessage::NpcWindowClose(close) if close.code.is_some() => {
                panic!("cloaks was refused: {close:?}")
            }
            _ => None,
        })
        .await;
    assert_eq!(cloaks, npc);
    talk.end().await;
}

/// ISV-060, NQS-005 (specs/32 "46, NpcWindowClose"): the client's `NpcWindowClose` ends an open
/// quest list only when it names the list's NPC and the `quests` window: a close of another kind
/// or of another NPC leaves the list live (a listed quest still opens its offer), the matching
/// close ends it (the choice is then ignored).
#[tokio::test]
async fn isv_060_nqs_005_a_client_close_ends_only_the_matching_quest_list() {
    use cs_bot::proto::{ClientMessage, NpcWindow, NpcWindowClose};

    let _timed = Timed::start("isv_060_quest_list_close");
    let mut talk = Talk::start(talk_content(TALK, "return {}", "", "")).await;
    let close = |talk: &Talk, npc: EntityId, window: NpcWindow| {
        talk.bot
            .send(ClientMessage::NpcWindowClose(NpcWindowClose {
                npc,
                window,
                code: None,
                detail: None,
            }))
            .unwrap();
    };
    let list = async |talk: &mut Talk| {
        talk.talk(4);
        talk.receive(|message| matches!(message, ServerMessage::NpcQuestList(_)).then_some(()))
            .await;
    };
    let npc = talk.npcs[&4];
    for (target, window) in [(npc, NpcWindow::Menu), (talk.npcs[&16], NpcWindow::Quests)] {
        list(&mut talk).await;
        close(&talk, target, window);
        talk.choose(4, 41);
        assert_eq!(talk.dialogue().await.text, "test.offer", "{window:?}");
    }
    list(&mut talk).await;
    close(&talk, npc, NpcWindow::Quests);
    talk.choose(4, 41);
    talk.no_dialogue().await;
    talk.end().await;
}

/// ISV-060, NQS-011 (specs/32 "46, NpcWindowClose"): a client `NpcWindowClose { quests }` naming
/// the NPC of an open dialogue that is not a quest list is stale: the dialogue stays live and its
/// answer still runs the chosen event.
#[tokio::test]
async fn isv_060_nqs_011_a_quests_close_leaves_an_open_dialogue_live() {
    use cs_bot::proto::{ClientMessage, NpcWindow, NpcWindowClose};

    let _timed = Timed::start("isv_060_dialogue_close");
    let mut talk = Talk::start(talk_content(TALK, "return {}", "", "")).await;
    talk.talk(1);
    let menu = talk.dialogue().await;
    talk.bot
        .send(ClientMessage::NpcWindowClose(NpcWindowClose {
            npc: talk.npcs[&1],
            window: NpcWindow::Quests,
            code: None,
            detail: None,
        }))
        .unwrap();
    talk.answer(menu.token, 0);
    assert_eq!(talk.prompt().await.text, "test.prompt");
    talk.end().await;
}

/// ISV-060 (specs/32 "46, NpcWindowClose"): the client's `NpcWindowClose` ends an open menu only
/// when it names the menu's NPC and the `menu` window: a close of another kind or of another NPC
/// is ignored (a choice still acts), the matching close ends the session (a choice is then refused
/// `wrong_state`).
#[tokio::test]
async fn isv_060_a_client_close_ends_only_the_matching_menu() {
    use cs_bot::proto::{ClientMessage, ItemCode, NpcWindow, NpcWindowClose};

    let _timed = Timed::start("isv_060_menu_close");
    let mut talk = Talk::start(menu_choice_content()).await;
    let npc = talk.npcs[&7];
    let close = |talk: &Talk, npc: EntityId, window: NpcWindow| {
        talk.bot
            .send(ClientMessage::NpcWindowClose(NpcWindowClose {
                npc,
                window,
                code: None,
                detail: None,
            }))
            .unwrap();
    };
    let open = async |talk: &mut Talk| {
        talk.talk(7);
        talk.receive(|message| {
            matches!(message, ServerMessage::NpcMenu(open) if open.menu == 1).then_some(())
        })
        .await;
    };
    for (target, window) in [(npc, NpcWindow::Shop), (talk.npcs[&8], NpcWindow::Menu)] {
        open(&mut talk).await;
        close(&talk, target, window);
        talk.bot.npc_menu_choice(npc, 1, 4).unwrap();
        talk.receive(|message| match message {
            ServerMessage::ClanCreateOpen(_) => Some(()),
            ServerMessage::NpcWindowClose(close) if close.code.is_some() => {
                panic!("{window:?} close ended the menu: {close:?}")
            }
            _ => None,
        })
        .await;
    }
    open(&mut talk).await;
    close(&talk, npc, NpcWindow::Menu);
    talk.bot.npc_menu_choice(npc, 1, 4).unwrap();
    let refused = talk
        .receive(|message| match message {
            ServerMessage::NpcWindowClose(close) => Some(close.clone()),
            ServerMessage::ClanCreateOpen(_) => panic!("the closed menu's choice acted"),
            _ => None,
        })
        .await;
    assert_eq!(
        refused,
        NpcWindowClose {
            npc,
            window: NpcWindow::Menu,
            code: Some(ItemCode::WrongState),
            detail: None
        }
    );
    talk.end().await;
}

/// ISV-060: a refused menu choice ends the open menu session only when it names that menu of
/// that NPC: after a `none` choice is refused `not_allowed` the next choice is `wrong_state`, while
/// a choice naming another NPC is refused `wrong_state` for that NPC and the open menu still acts.
#[tokio::test]
async fn isv_060_a_refused_choice_ends_only_its_own_menu() {
    use cs_bot::proto::{ItemCode, NpcWindow, NpcWindowClose};

    let _timed = Timed::start("isv_060_refused_choice");
    let mut talk = Talk::start(menu_choice_content()).await;
    let (npc, other) = (talk.npcs[&7], talk.npcs[&8]);
    let open = async |talk: &mut Talk| {
        talk.talk(7);
        talk.receive(|message| {
            matches!(message, ServerMessage::NpcMenu(open) if open.menu == 1).then_some(())
        })
        .await;
    };
    let closed = async |talk: &mut Talk| {
        talk.receive(|message| match message {
            ServerMessage::NpcWindowClose(close) => Some(close.clone()),
            ServerMessage::ClanCreateOpen(_) => panic!("a choice acted"),
            _ => None,
        })
        .await
    };
    let refusal = |npc, code| NpcWindowClose {
        npc,
        window: NpcWindow::Menu,
        code: Some(code),
        detail: None,
    };

    open(&mut talk).await;
    talk.bot.npc_menu_choice(other, 1, 4).unwrap();
    assert_eq!(closed(&mut talk).await, refusal(other, ItemCode::WrongState));
    talk.bot.npc_menu_choice(npc, 1, 4).unwrap();
    talk.receive(|message| match message {
        ServerMessage::ClanCreateOpen(_) => Some(()),
        ServerMessage::NpcWindowClose(close) => panic!("the open menu was ended: {close:?}"),
        _ => None,
    })
    .await;

    open(&mut talk).await;
    talk.bot.npc_menu_choice(npc, 1, 6).unwrap();
    assert_eq!(closed(&mut talk).await, refusal(npc, ItemCode::NotAllowed));
    talk.bot.npc_menu_choice(npc, 1, 4).unwrap();
    assert_eq!(closed(&mut talk).await, refusal(npc, ItemCode::WrongState));
    talk.end().await;
}

/// ISV-060, NQS-004: a run that opens a menu row that does not exist while the NPC's menu is open
/// (its first `open` reopened menu 1) closes that menu with `unavailable` and ends its session: a
/// further choice of that menu is `wrong_state`.
#[tokio::test]
async fn isv_060_nqs_004_a_missing_menu_row_ends_the_open_menu() {
    use cs_bot::proto::{ItemCode, NpcWindow, NpcWindowClose};

    let events = format!(
        "{TALK}\n[[event]]\nid=30\ndo=[{{op='open',window='menu',arg=1}},{{op='open',window='menu',arg=9}}]\n"
    );
    let content = talk_content(&events, "return {}", "", "").file(
        "tables/npc_menus.toml",
        "[[row]]\nid=1\nchoices=[{control='a',action='event',arg=30},{control='b',action='clan_create'}]",
    );
    let _timed = Timed::start("isv_060_missing_menu");
    let mut talk = Talk::start(content).await;
    let npc = talk.npcs[&7];
    talk.talk(7);
    talk.receive(|message| matches!(message, ServerMessage::NpcMenu(open) if open.menu == 1).then_some(()))
        .await;
    let closed = async |talk: &mut Talk| {
        talk.receive(|message| match message {
            ServerMessage::NpcWindowClose(close) if close.code.is_some() => Some(close.clone()),
            ServerMessage::ClanCreateOpen(_) => panic!("the ended menu's choice acted"),
            _ => None,
        })
        .await
    };
    let refusal = |code| NpcWindowClose {
        npc,
        window: NpcWindow::Menu,
        code: Some(code),
        detail: None,
    };
    talk.bot.npc_menu_choice(npc, 1, 0).unwrap();
    assert_eq!(closed(&mut talk).await, refusal(ItemCode::Unavailable));
    talk.bot.npc_menu_choice(npc, 1, 1).unwrap();
    assert_eq!(closed(&mut talk).await, refusal(ItemCode::WrongState));
    talk.end().await;
}

/// NQS-002 case 4, NQS-014: talking to a `quests` NPC with no quest to list and no fallback event
/// (`talk_arg` 0) starts no run, so it uses none of the `dialogue.max_runs` budget: after more such
/// talks than the budget, an `event` NPC's talk in the same second still runs.
#[tokio::test]
async fn nqs_002_014_an_empty_quest_talk_starts_no_run() {
    let mut combat = String::new();
    for (id, talk, column) in NPCS {
        let (talk, aggression) = match id {
            9 => ("quests", "peaceful"),
            18 => (talk, "aggressive"),
            _ => (talk, "peaceful"),
        };
        writeln!(
            combat,
            "[[row]]\nid={id}\naggression='{aggression}'\nsearch_range=0.0\ntalk='{talk}'\n{column}"
        )
        .unwrap();
    }
    let _timed = Timed::start("nqs_002_empty_quests");
    let content = talk_content(TALK, "return {}", "[dialogue]\nmax_runs=2", "").combat(&combat);
    let mut talk = Talk::start(content).await;
    for _ in 0..3 {
        talk.talk(9);
    }
    talk.no_dialogue().await;
    talk.talk(1);
    assert_eq!(talk.dialogue().await.text, "test.menu");
    talk.end().await;
}

/// NQS-002 (Q-2192): a zone spawn row's own `talk_arg` replaces its template's for that spawn's NPCs. Three spawns
/// of the `talk = event` template 1 (event 1, a menu): one with `talk_arg = 2` runs the zone set's event 2, one
/// without runs the template's event 1, and one with `talk_arg = 0` runs nothing; a spawn of the `warp_list`
/// template 6 with `talk_arg = 0` lists no warps either.
#[tokio::test]
async fn nqs_002_q2192_a_spawn_talk_arg_replaces_the_template_talk_arg() {
    let _timed = Timed::start("nqs_002_q2192");
    let spawns = "[[spawn]]\ntemplate=1\nposition=[5.0,0.0,4.0]\nheading=0.0\ntalk_arg=2\n\
                  [[spawn]]\ntemplate=1\nposition=[4.0,0.0,5.0]\nheading=0.0\ntalk_arg=0\n\
                  [[spawn]]\ntemplate=6\nposition=[5.0,0.0,5.0]\nheading=0.0\ntalk_arg=0\n";
    let content = talk_content(TALK, "return {}", "[warp]\nalways_list=true", spawns);
    let world = Talk::world(content).await;
    let character = world.player(Seed::new("StorySage").at(4.0, 4.0)).await;
    let (mut bot, id, entry) = world.join("StorySage", character).await;
    let at = |template: u32, x: f32, z: f32| {
        entry
            .npcs()
            .find(|npc| npc.template == template && npc.position[0] == x && npc.position[2] == z)
            .map(|npc| npc.id)
            .unwrap()
    };
    let (own, template, nothing, no_warps) =
        (at(1, 5.0, 4.0), at(1, 4.0, 4.0), at(1, 4.0, 5.0), at(6, 5.0, 5.0));
    zone_barrier(&mut bot, id).await;
    let mut talk = Talk {
        world,
        bot,
        id,
        character,
        npcs: BTreeMap::new(),
    };
    talk.bot.interact(own).unwrap();
    let local = talk.dialogue().await;
    assert_eq!((local.text.as_str(), local.npc), ("test.local", Some(own)));
    talk.bot.interact(template).unwrap();
    let menu = talk.dialogue().await;
    assert_eq!((menu.text.as_str(), menu.npc), ("test.menu", Some(template)));
    for npc in [nothing, no_warps] {
        talk.bot.interact(npc).unwrap();
        let seen = talk.no_dialogue().await;
        assert!(
            !seen.iter().any(|message| match message {
                ServerMessage::WarpList(_) => true,
                ServerMessage::EntityAction(action) => action.id == npc,
                _ => false,
            }),
            "{npc}: {seen:?}"
        );
    }
    talk.end().await;
}

/// REF-020A (Q-1819, Q-1822): a replay placement that clears its routing feature (type 167, which no
/// template carries) keeps the template's own `auto` routing without a feature: NPC 8 still opens
/// its shop, and no war board.
#[tokio::test]
async fn ref_020a_q_1819_a_cleared_replay_feature_keeps_the_shop_and_opens_no_board() {
    let _timed = Timed::start("q_1819_cleared_feature");
    let mut talk = Talk::start(talk_content(TALK, "return {}", "", "")).await;
    let server = talk.world.server();
    let (npc, _, _) = server
        .adopt_zone_npc_typed_for_test(WORLD, 1, 8, 167)
        .await
        .unwrap();
    assert_eq!(npc, talk.npcs[&8]);
    server
        .set_npc_feature_for_test(WORLD, 1, npc, None)
        .await
        .unwrap();
    talk.talk(8);
    let replies = talk.no_dialogue().await;
    assert!(
        replies
            .iter()
            .any(|message| matches!(message, ServerMessage::ShopOpen(shop) if shop.shop == 1)),
        "{replies:?}"
    );
    assert!(
        !replies
            .iter()
            .any(|message| matches!(message, ServerMessage::Board(_))),
        "{replies:?}"
    );
    talk.end().await;
}

/// The `NpcWindowClose` messages among the replies to one zone tick.
async fn closes_after_one_tick(talk: &mut Talk) -> Vec<cs_bot::proto::NpcWindowClose> {
    talk.world.tick(1).await.unwrap();
    talk.no_dialogue()
        .await
        .into_iter()
        .filter_map(|message| match message {
            ServerMessage::NpcWindowClose(close) => Some(close),
            _ => None,
        })
        .collect()
}

/// NQS-003: the range check of open NPC windows runs once per second, not every tick: after the
/// check that closed a shop too far away, a reopened shop whose NPC walks away stays open through
/// the next ticks and is closed `too_far` by the next check, one second after the last.
#[tokio::test]
async fn nqs_003_the_window_range_check_runs_once_a_second() {
    use cs_bot::proto::{ItemCode, NpcWindow, NpcWindowClose};

    let _timed = Timed::start("nqs_003_check_period");
    let mut talk = Talk::start(talk_content(TALK, "return {}", "", "")).await;
    let hz = u64::from(talk.world.server().config().worlds[0].tick_rate_hz);
    let npc = talk.npcs[&8];
    let shop = async |talk: &mut Talk| {
        talk.world
            .zone(CombatTestCommand::MoveNpc(npc, [4.0, 0.0, 4.0]))
            .await;
        talk.talk(8);
        talk.receive(|message| matches!(message, ServerMessage::ShopOpen(_)).then_some(()))
            .await;
        talk.world
            .zone(CombatTestCommand::MoveNpc(npc, [16.0, 0.0, 4.0]))
            .await;
    };
    let too_far = NpcWindowClose {
        npc,
        window: NpcWindow::Shop,
        code: Some(ItemCode::TooFar),
        detail: None,
    };
    // Find the tick of a check: the first that closes the shop.
    shop(&mut talk).await;
    let mut waited = 0;
    loop {
        let closes = closes_after_one_tick(&mut talk).await;
        waited += 1;
        if !closes.is_empty() {
            assert_eq!(closes, std::slice::from_ref(&too_far));
            break;
        }
        assert!(waited <= 2 * hz, "no range check in {waited} ticks");
    }
    shop(&mut talk).await;
    for tick in 1..hz {
        assert_eq!(
            closes_after_one_tick(&mut talk).await,
            [],
            "tick {tick} after a check"
        );
    }
    assert_eq!(closes_after_one_tick(&mut talk).await, [too_far]);
    talk.end().await;
}

/// NQS-003, NQS-104: an open warp list is checked like any NPC window: in range and within its
/// offer's time it stays open through the checks; once its NPC is out of range, the next check
/// closes it `too_far` though its offer has not timed out.
#[tokio::test]
async fn nqs_003_104_a_warp_list_out_of_range_closes_too_far() {
    use cs_bot::proto::{ItemCode, NpcWindow, NpcWindowClose};

    let _timed = Timed::start("nqs_003_warp_range");
    let mut talk = Talk::start(talk_content(TALK, "return {}", "[warp]\nalways_list=true", "")).await;
    let npc = talk.npcs[&6];
    talk.talk(6);
    talk.receive(|message| matches!(message, ServerMessage::WarpList(_)).then_some(()))
        .await;
    for _ in 0..2 {
        talk.second().await;
    }
    assert_eq!(closes_after_one_tick(&mut talk).await, []);
    talk.world
        .zone(CombatTestCommand::MoveNpc(npc, [16.0, 0.0, 4.0]))
        .await;
    talk.second().await;
    talk.world.tick(1).await.unwrap();
    let close = talk
        .receive(|message| match message {
            ServerMessage::NpcWindowClose(close) => Some(close.clone()),
            _ => None,
        })
        .await;
    assert_eq!(
        close,
        NpcWindowClose {
            npc,
            window: NpcWindow::Warp,
            code: Some(ItemCode::TooFar),
            detail: None
        }
    );
    talk.end().await;
}

/// REF-020A (Q-1940): a replay placement's `service` on an NPC whose assigned type no template
/// carries stands for the `service` routing column: NPC 9 (`auto`, nothing to open) answers its
/// talk with the talk action, and with service 1 set it opens that service instead.
#[tokio::test]
async fn ref_020a_q_1940_a_replay_service_opens_on_an_auto_talk() {
    let _timed = Timed::start("q_1940_replay_service");
    let content = talk_content(TALK, "return {}", "", "")
        .file("tables/item_services.toml", "[[row]]\nid=1\nkey='service_base'\n");
    let mut talk = Talk::start(content).await;
    let npc = talk.npcs[&9];
    talk.talk(9);
    talk.receive(|message| {
        matches!(message, ServerMessage::EntityAction(action) if action.id == npc).then_some(())
    })
    .await;
    let server = talk.world.server();
    let (adopted, _, _) = server
        .adopt_zone_npc_typed_for_test(WORLD, 1, 9, 167)
        .await
        .unwrap();
    assert_eq!(adopted, npc);
    server.set_npc_service_for_test(WORLD, 1, npc, 1).await.unwrap();
    talk.talk(9);
    let replies = talk.no_dialogue().await;
    assert!(
        replies.iter().any(
            |message| matches!(message, ServerMessage::ServiceOpen(open) if open.npc == npc && open.service == 1)
        ),
        "{replies:?}"
    );
    talk.end().await;
}

/// ISV-060, IXS-011: with `fortune.enabled` off (the default), a menu's `fortune` choice is
/// `unavailable` before any other check: chosen with no menu session open it is refused
/// `unavailable`, not `wrong_state`, while another choice in the same state is `wrong_state`.
#[tokio::test]
async fn isv_060_ixs_011_a_fortune_choice_with_fortune_off_is_unavailable_first() {
    use cs_bot::proto::{ItemCode, NpcWindow, NpcWindowClose};

    let _timed = Timed::start("ixs_011_fortune_off");
    let content = talk_content(TALK, "return {}", "", "").file(
        "tables/npc_menus.toml",
        "[[row]]\nid=1\nchoices=[{control='a',action='fortune'},{control='b',action='clan_create'}]",
    );
    let mut talk = Talk::start(content).await;
    let npc = talk.npcs[&7];
    for (choice, code) in [(0, ItemCode::Unavailable), (1, ItemCode::WrongState)] {
        talk.bot.npc_menu_choice(npc, 1, choice).unwrap();
        let close = talk
            .receive(|message| match message {
                ServerMessage::NpcWindowClose(close) => Some(close.clone()),
                _ => None,
            })
            .await;
        assert_eq!(
            close,
            NpcWindowClose {
                npc,
                window: NpcWindow::Menu,
                code: Some(code),
                detail: None
            },
            "choice {choice}"
        );
    }
    talk.end().await;
}

/// MCS-081: a choice the `menu_allowed` rule refuses answers `NpcWindowClose { menu, code }` and
/// ends the menu session, so the next choice of that menu is `wrong_state`.
#[tokio::test]
async fn mcs_081_a_rule_refused_choice_ends_the_menu() {
    use cs_bot::proto::{ItemCode, NpcWindow, NpcWindowClose};

    const RULES: &str = r#"return {
        menu_allowed = function(character, npc, menu, choice)
            if choice == 3 then return { code = "requirements" } end
            return { code = "ok" }
        end,
    }"#;
    let _timed = Timed::start("mcs_081_rule_refusal");
    let content = talk_content(TALK, RULES, "", "").file("tables/npc_menus.toml", CHOICE_MENUS);
    let mut talk = Talk::start(content).await;
    let npc = talk.npcs[&7];
    talk.talk(7);
    talk.receive(|message| matches!(message, ServerMessage::NpcMenu(open) if open.menu == 1).then_some(()))
        .await;
    let closed = async |talk: &mut Talk| {
        talk.receive(|message| match message {
            ServerMessage::NpcWindowClose(close) => Some(close.clone()),
            ServerMessage::ClassChangeOffer(_) | ServerMessage::ClanCreateOpen(_) => {
                panic!("a choice acted: {message:?}")
            }
            _ => None,
        })
        .await
    };
    let refusal = |code| NpcWindowClose {
        npc,
        window: NpcWindow::Menu,
        code: Some(code),
        detail: None,
    };
    talk.bot.npc_menu_choice(npc, 1, 3).unwrap();
    assert_eq!(closed(&mut talk).await, refusal(ItemCode::Requirements));
    talk.bot.npc_menu_choice(npc, 1, 4).unwrap();
    assert_eq!(closed(&mut talk).await, refusal(ItemCode::WrongState));
    talk.end().await;
}

/// NPC 1's menu, whose one choice opens warp group 9 (warp 91, to this zone) as a script window.
const TRADE_WARP: &str = "
[[event]]
id=1
do=[{op='menu', text='test.menu', choices=[{label='test.pick', event=60}]}]
[[event]]
id=60
do=[{op='open',window='warp_list',arg=9}]
";

/// ZON-103 (Q-2393), NQS-104: a character with a trade open is refused a warp with
/// `WarpResult { busy }` and stays as it is, a `WarpChoose` included: the trader asks for a
/// trade, opens NPC 1's menu while the ask waits, and picks the choice that offers warp group 9
/// once the trade is open. With `always_list` off its one warp fires at once and is answered
/// `busy`; with it on, the `WarpList` is offered and the choice of warp 91 is answered `busy`.
/// Neither moves the trader, and the trade is still open: a cancel ends it for both.
#[tokio::test]
async fn zon_103_q2393_a_trading_characters_warp_and_warp_choice_are_refused_busy() {
    use cs_bot::proto::{TradePhase, TradeReason, WarpChoose, WarpCode};

    let _timed = Timed::start("zon_103_q2393");
    for list in [false, true] {
        let settings = format!("[warp]\nalways_list={list}");
        let mut talk = Talk::start(talk_content(TRADE_WARP, "return {}", &settings, "")).await;
        let partner_id = talk.world.player(Seed::new("StoryPartner").at(4.5, 4.0)).await;
        let (mut partner, partner_entity, _) = talk.world.join("StoryPartner", partner_id).await;
        let phase = |wanted: TradePhase| {
            move |message: &ServerMessage| match message {
                ServerMessage::TradeState(state) if state.state == wanted => Some(state.reason),
                _ => None,
            }
        };
        talk.bot.ask_trade(partner_entity).unwrap();
        message(&mut partner, |message| {
            matches!(message, ServerMessage::TradeAsked(_)).then_some(())
        })
        .await;
        talk.talk(1);
        let menu = talk.dialogue().await;
        assert_eq!(menu.text, "test.menu", "list={list}");
        partner.answer_trade(true).unwrap();
        talk.receive(phase(TradePhase::Open)).await;
        message(&mut partner, |message| phase(TradePhase::Open)(&message)).await;

        talk.answer(menu.token, 0);
        if list {
            let offer = talk
                .receive(|message| match message {
                    ServerMessage::WarpList(offer) => Some(offer.clone()),
                    ServerMessage::WarpResult(result) => panic!("list={list}: {result:?}"),
                    _ => None,
                })
                .await;
            assert_eq!(
                offer.entries.iter().map(|entry| entry.id).collect::<Vec<_>>(),
                [91]
            );
            talk.bot
                .warp_choose(WarpChoose {
                    token: offer.token,
                    id: 91,
                })
                .unwrap();
        }
        let result = talk
            .receive(|message| match message {
                ServerMessage::Teleport(_) | ServerMessage::ZoneChange(_) => {
                    panic!("list={list}: the trader moved: {message:?}")
                }
                ServerMessage::WarpResult(result) => Some(result.clone()),
                _ => None,
            })
            .await;
        assert_eq!((result.id, result.code), (91, WarpCode::Busy), "list={list}");
        let seen = zone_barrier(&mut talk.bot, talk.id).await;
        assert!(
            !seen.iter().any(|message| matches!(
                message,
                ServerMessage::Teleport(_) | ServerMessage::ZoneChange(_) | ServerMessage::TradeState(_)
            )),
            "list={list}: {seen:?}"
        );

        talk.bot.cancel_trade().unwrap();
        assert_eq!(
            talk.receive(phase(TradePhase::None)).await,
            Some(TradeReason::Cancelled),
            "list={list}"
        );
        assert_eq!(
            message(&mut partner, |message| phase(TradePhase::None)(&message)).await,
            Some(TradeReason::Cancelled),
            "list={list}"
        );
        talk.end().await;
    }
}
