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
        "talk_arg=2\ndialogue_title='test.npc_title'\nquest_text='test.quest_text'",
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
            "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks','quests_party']",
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
