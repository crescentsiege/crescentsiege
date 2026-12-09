//! Seeded NPC event acceptance tests over the standard TLS bot session.

use std::fmt::Write as _;

#[cfg(feature = "test-hooks")]
use cs_bot::proto::{ClassChangeOffer, ClassChangeOfferCode, ClassChangeResult, ClassChangeResultCode};
use cs_bot::proto::{
    DialogStyle, EntityId, InventoryReason, NpcAnswer, NpcDialog, NpcPrompt, NpcPromptAnswer, NpcQuestChoose,
};
use cs_formats::strings;
use cs_pack_core::{AssetKind, Role as AssetRole};

use super::super::network_support::receive_matching;
use super::*;
use crate::network_support::item_storage_barrier;

#[path = "dialogue_matrix.rs"]
mod matrix;

const ACCOUNT: &str = "StoryTester";
const GLOBAL: &str = "events/global.csevt";

pub(super) fn release(events: &str, rules: &str, settings: &str) -> BuiltRelease {
    release_with_files(events, rules, settings, [])
}

pub(super) fn release_with_files<'a>(
    events: &'a str,
    rules: &'a str,
    settings: &'a str,
    files: impl IntoIterator<Item = (&'static str, &'a str)>,
) -> BuiltRelease {
    release_with_zone(events, rules, settings, files, None, "")
}

/// `zone` replaces the first zone's geometry; `server` is appended to its server file.
fn release_with_zone<'a>(
    events: &'a str,
    rules: &'a str,
    settings: &'a str,
    files: impl IntoIterator<Item = (&'static str, &'a str)>,
    zone: Option<Vec<u8>>,
    server: &str,
) -> BuiltRelease {
    let mut templates = String::new();
    let mut combat = String::new();
    let mut spawns = String::from(
        "format = 1\nstart = {position=[4.0,0.0,4.0],heading=0.0}\nevents='events/zone.csevt'\n",
    );
    spawns.push_str(server);
    spawns.push_str("\n[[warp]]\nid=91\ngroup=9\nname='test.warp'\nto_zone=1\nto_position=[4.0,0.0,4.0]\n");
    for (id, talk, column) in [
        (1, "event", "talk_arg=1\ndialogue_title='test.npc_title'"),
        (2, "none", ""),
        (3, "action", ""),
        (4, "quests", "talk_arg=2\ndialogue_title='test.npc_title'"),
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
    ] {
        let kind = if id == 18 { "monster" } else { "npc" };
        let aggression = if id == 18 { "aggressive" } else { "peaceful" };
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
            spawns,
            "[[spawn]]\ntemplate={id}\nposition=[{x}.0,0.0,4.0]\nheading=0.0"
        )
        .unwrap();
    }
    let text = [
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
    ]
    .map(|key| format!("test.{key}='{key}'"))
    .join("\n");
    let strings = strings::parse_source("en", "test", text.as_bytes()).unwrap();
    let empty_roots = (1..=8)
        .filter(|id| !events.lines().any(|line| line.trim() == format!("id={id}")))
        .fold(String::new(), |mut rows, id| {
            writeln!(rows, "[[event]]\nid={id}").unwrap();
            rows
        });
    let events = format!("format=1\n{events}\n{empty_roots}");
    let mut extra_files = BTreeMap::from([
        (
            "profile/profile.toml",
            "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks','quests_party']",
        ),
        ("profile/world/quests_party.toml", settings),
        ("profile/rules/dialogues.luau", rules),
        ("tables/npc_templates.toml", templates.as_str()),
        ("tables/npc_combat.toml", combat.as_str()),
        (
            "tables/npc_menus.toml",
            "[[row]]\nid=1\nchoices=[{control='event',action='event',arg=1}]",
        ),
        ("tables/shops.toml", "[[row]]\nid=1"),
        (
            "tables/items.toml",
            "[[row]]\nid=501\nname='test.item'\nweight=0\nstack_max=99",
        ),
        (
            "tables/shop_items.toml",
            "[[row]]\nshop=1\nitem=501\npage=0\nplace=0\nprice=1",
        ),
        (
            "tables/quests.toml",
            "[[row]]\nid=41\ntitle='test.quest'\nsummary='test.summary'\ngiver=[{template=4},{template=16}]",
        ),
        (
            "tables/quest_steps.toml",
            "[[row]]\nquest=41\nstep=1\nvariant=0\ntext_offer='test.offer'",
        ),
        ("zones/synthetic.cszsrv", spawns.as_str()),
    ]);
    for (id, content) in files {
        extra_files.insert(id, content);
    }
    build_synthetic_release(ReleaseOverrides {
        replace_assets: zone
            .map(|zone| BTreeMap::from([("zones/synthetic.cszone", zone)]))
            .unwrap_or_default(),
        extra_files,
        extra_assets: BTreeMap::from([
            (
                GLOBAL,
                (AssetKind::Events, AssetRole::Server, events.into_bytes()),
            ),
            (
                "events/zone.csevt",
                (
                    AssetKind::Events,
                    AssetRole::Server,
                    b"format=1\n[[event]]\nid=2\ndo=[{op='say', text='test.local'}]".to_vec(),
                ),
            ),
            (
                "strings/en/test.csstr",
                (
                    AssetKind::Strings,
                    AssetRole::Client,
                    strings::write(&strings).unwrap(),
                ),
            ),
        ]),
        asset_roles: BTreeMap::from([
            ("tables/shops.cstbl", AssetRole::Server),
            ("tables/shop_items.cstbl", AssetRole::Server),
            ("tables/fortune_weights.cstbl", AssetRole::Server),
            ("tables/fortune_cards.cstbl", AssetRole::Client),
            ("profile/world/item_extras.toml", AssetRole::Server),
        ]),
        ..Default::default()
    })
}

struct Session {
    bot: Bot,
    server: Server,
    id: EntityId,
    character: CharId,
    npcs: BTreeMap<u32, EntityId>,
    _work: TempDir,
}

impl Session {
    async fn start(release: &BuiltRelease, manual: bool) -> Self {
        let mut session = Self::enter(release, manual, false).await;
        zone_barrier(&mut session.bot, session.id, dialogue_response).await;
        session
    }

    /// Enters without a barrier, so login events may still be on the wire.
    async fn enter(release: &BuiltRelease, manual: bool, gm: bool) -> Self {
        Self::enter_with(release, manual, gm, |_, _, _| {}).await
    }

    /// `prepare` edits the stored character before the server starts.
    async fn enter_with(
        release: &BuiltRelease,
        manual: bool,
        gm: bool,
        prepare: impl FnOnce(&SqliteStorage, CharId, &std::path::Path),
    ) -> Self {
        let (work, _, mut config, tls) = fixture(release);
        config.worlds[0].simulation_seed = Some(10_002);
        config.limits.rate_social_burst = 48;
        config.limits.rate_gm_burst = 255;
        #[cfg(feature = "test-hooks")]
        {
            config.manual_zone_ticks_for_test = manual;
        }
        #[cfg(not(feature = "test-hooks"))]
        let _ = manual;
        seed(&config, &[ACCOUNT]);
        let db = SqliteStorage::open_default(&config.storage.path).unwrap();
        if gm {
            let account = db.get_account_by_name(ACCOUNT).unwrap().unwrap();
            db.set_gm_level(account.id, cs_storage::GmLevel::GameMaster)
                .unwrap();
        }
        let character = setup(&db, ACCOUNT, "StorySage", 1, [4.0, 0.0, 4.0]);
        prepare(&db, character, &config.storage.path);
        drop(db);
        let server = Server::start(config).await.unwrap();
        let mut bot = world(&server, tls, ACCOUNT).await;
        let enter = timeout(WAIT, bot.select_character(character.0))
            .await
            .unwrap()
            .unwrap();
        let joined = timeout(WAIT, bot.zone_ready(enter.zone)).await.unwrap().unwrap();
        let npcs = joined.npcs().map(|spawn| (spawn.template, spawn.id)).collect();
        Self {
            bot,
            server,
            id: enter.entity,
            character,
            npcs,
            _work: work,
        }
    }

    fn talk(&self, template: u32) {
        self.bot.interact(self.npcs[&template]).unwrap();
    }

    async fn receive(&mut self, matches: impl Fn(&ServerMessage) -> bool) -> ServerMessage {
        receive_matching(&mut self.bot, "dialogue response", |message| {
            if matches(message) {
                return true;
            }
            assert!(
                !matches!(message, ServerMessage::Notice(notice) if notice.text.as_deref() == Some("events.failed")),
                "dialogue transaction failed: {message:?}"
            );
            false
        })
        .await
    }

    async fn dialogue(&mut self) -> NpcDialog {
        let ServerMessage::NpcDialog(message) = self
            .receive(|msg| matches!(msg, ServerMessage::NpcDialog(_)))
            .await
        else {
            unreachable!()
        };
        message
    }

    async fn prompt(&mut self) -> NpcPrompt {
        let ServerMessage::NpcPrompt(message) = self
            .receive(|msg| matches!(msg, ServerMessage::NpcPrompt(_)))
            .await
        else {
            unreachable!()
        };
        message
    }

    fn answer(&self, token: u32, choice: u8) {
        self.bot
            .npc_answer(NpcAnswer {
                token,
                choice,
                pick: None,
            })
            .unwrap();
    }

    async fn no_dialogue(&mut self) {
        zone_barrier(&mut self.bot, self.id, dialogue_response).await;
    }

    async fn stored(&self) -> cs_storage::Character {
        self.server
            .storage()
            .load_character(self.character)
            .unwrap()
            .await
            .unwrap()
            .unwrap()
    }
}

fn dialogue_response(message: &ServerMessage) -> bool {
    matches!(message, ServerMessage::NpcDialog(_) | ServerMessage::NpcPrompt(_))
}

const TALK: &str = "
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

#[tokio::test]
async fn q_1148_dialogue_sends_only_authored_titles() {
    let release = release(
        "
[[event]]
id=1
do=[{op='menu',text='test.menu',choices=[{label='test.pick',event=21}]}]
[[event]]
id=21
do=[{op='say',text='test.answer',title='test.summary'}]
",
        "return {}",
        "",
    );
    let mut session = Session::start(&release, true).await;
    let npc = session.npcs[&1];
    session.talk(1);
    let menu = session.dialogue().await;
    assert_eq!((menu.npc, menu.style), (Some(npc), DialogStyle::Menu));
    // The client needs a null title to choose between the plate and the template title.
    assert_eq!(menu.title, None);

    session.answer(menu.token, 0);
    let talk = session.dialogue().await;
    assert_eq!((talk.npc, talk.style), (Some(npc), DialogStyle::Talk));
    assert_eq!(talk.title.as_deref(), Some("test.summary"));
}

#[tokio::test]
async fn q_1503_npc_dialogue_title_is_sent_as_fallback_title() {
    let release = release(
        "
[[event]]
id=1
do=[{op='menu',text='test.menu',choices=[{label='test.pick',event=21}]}]
[[event]]
id=21
do=[{op='say',text='test.answer',title='test.summary'}]
[[event]]
id=4
do=[{op='say',text='test.fallback'}]
",
        "return {}",
        "",
    );
    let mut session = Session::start(&release, true).await;
    session.talk(1);
    let menu = session.dialogue().await;
    assert_eq!(menu.npc, Some(session.npcs[&1]));
    assert_eq!(
        (menu.title, menu.fallback_title.as_deref()),
        (None, Some("test.npc_title"))
    );
    // The NPC's title goes beside an authored one too; the client prefers the authored title.
    session.answer(menu.token, 0);
    let talk = session.dialogue().await;
    assert_eq!(
        (talk.title.as_deref(), talk.fallback_title.as_deref()),
        (Some("test.summary"), Some("test.npc_title"))
    );
    // A generated quest viewer from an NPC with a title.
    let giver = session.npcs[&4];
    session.talk(4);
    session
        .receive(|msg| matches!(msg, ServerMessage::NpcQuestList(_)))
        .await;
    session
        .bot
        .npc_quest_choose(NpcQuestChoose {
            npc: giver,
            quest: 41,
        })
        .unwrap();
    let offer = session.dialogue().await;
    assert_eq!(offer.quest.unwrap().quest, 41);
    assert_eq!(
        (offer.title, offer.fallback_title.as_deref()),
        (None, Some("test.npc_title"))
    );
    // An NPC without a dialogue title sends none.
    session.talk(11);
    let plain = session.dialogue().await;
    assert_eq!(
        (plain.npc, plain.text.as_str(), plain.fallback_title),
        (Some(session.npcs[&11]), "test.fallback", None)
    );
    session.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_nqs_01_talk_dispatch_and_single_use_quest_list() {
    let release = release(TALK, "return {}", "[warp]\nalways_list=true");
    let mut session = Session::start(&release, true).await;
    session.talk(1);
    assert_eq!(session.dialogue().await.style, DialogStyle::Menu);
    for npc in [2, 17, 18] {
        session.talk(npc);
        session.no_dialogue().await;
    }
    for npc in [3, 9] {
        session.talk(npc);
        let expected = session.npcs[&npc];
        session
            .receive(|msg| matches!(msg, ServerMessage::EntityAction(action) if action.id == expected))
            .await;
    }
    session.talk(5);
    session
        .receive(|msg| matches!(msg, ServerMessage::ClassChangeOffer(_)))
        .await;
    session.talk(6);
    session
        .receive(|msg| matches!(msg, ServerMessage::WarpList(list) if list.entries[0].id == 91))
        .await;
    session.talk(7);
    session
        .receive(|msg| matches!(msg, ServerMessage::NpcMenu(menu) if menu.menu == 1))
        .await;
    session.bot.npc_menu_choice(session.npcs[&7], 1, 0).unwrap();
    assert_eq!(session.dialogue().await.text, "test.menu");
    session.talk(8);
    session
        .receive(|msg| matches!(msg, ServerMessage::ShopOpen(shop) if shop.shop == 1))
        .await;
    let npc = session.npcs[&4];
    session.talk(4);
    let list = session
        .receive(
            |msg| matches!(msg, ServerMessage::NpcQuestList(list) if list.more && list.quests[0].quest == 41),
        )
        .await;
    let ServerMessage::NpcQuestList(list) = list else {
        unreachable!()
    };
    assert_eq!(list.title.as_deref(), Some("test.npc_title"));
    session
        .bot
        .npc_quest_choose(NpcQuestChoose { npc, quest: 99 })
        .unwrap();
    session.no_dialogue().await;
    session
        .bot
        .npc_quest_choose(NpcQuestChoose { npc, quest: 0 })
        .unwrap();
    assert_eq!(session.dialogue().await.text, "test.local");
    session
        .bot
        .npc_quest_choose(NpcQuestChoose { npc, quest: 0 })
        .unwrap();
    session.no_dialogue().await;
    session.talk(4);
    session
        .receive(|msg| matches!(msg, ServerMessage::NpcQuestList(_)))
        .await;
    session
        .bot
        .npc_quest_choose(NpcQuestChoose { npc, quest: 41 })
        .unwrap();
    let offer = session.dialogue().await;
    assert_eq!(offer.quest.unwrap().quest, 41);
    // The generated viewer has no authored title. Its NPC's title is a client fallback.
    assert_eq!(offer.title, None);
    #[cfg(feature = "test-hooks")]
    {
        use cs_server::server::CombatTestCommand;
        let _ = session
            .server
            .test_combat(WORLD, 1, CombatTestCommand::MoveNpc(npc, [16.0, 0.0, 4.0]))
            .await;
        advance_ticks(
            &session.server,
            u64::from(session.server.config().worlds[0].tick_rate_hz) + 1,
        )
        .await;
        session
            .receive(|msg| {
                matches!(msg, ServerMessage::NpcDialogClose(close) if
            close.token == offer.token && close.reason == cs_bot::proto::DialogCloseReason::TooFar)
            })
            .await;
        session.talk(1);
        let token = session.dialogue().await.token;
        let _ = session
            .server
            .test_combat(WORLD, 1, CombatTestCommand::Kill(session.id))
            .await;
        session
            .receive(|msg| {
                matches!(msg, ServerMessage::NpcDialogClose(close) if
            close.token == token && close.reason == cs_bot::proto::DialogCloseReason::Dead)
            })
            .await;
        session.talk(1);
        session_barrier(&mut session.bot, |msg| matches!(msg, ServerMessage::NpcDialog(_))).await;
    }
    session.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_nqs_02_replaced_invalid_late_and_replayed_tokens() {
    let release = release(TALK, "return {}", "[dialogue]\ntimeout=10.0");
    let mut session = Session::start(&release, true).await;
    session.talk(1);
    let replaced = session.dialogue().await.token;
    session.talk(1);
    let active = session.dialogue().await.token;
    assert_ne!(replaced, active);
    session.answer(replaced, 0);
    session.answer(active, 1);
    session.no_dialogue().await;
    session.answer(active, 0);
    let token = session.prompt().await.token;
    session.answer(active, 0);
    for number in [3, -2, -2] {
        session
            .bot
            .npc_prompt_answer(NpcPromptAnswer {
                token,
                number: Some(number),
                text: None,
            })
            .unwrap();
    }
    assert_eq!(session.dialogue().await.text, "test.answer");
    session.no_dialogue().await;
    session.talk(10);
    let prompt = session.prompt().await;
    for (number, text) in [(Some(0), None), (None, Some("abc")), (None, Some("e\u{301}"))] {
        session
            .bot
            .npc_prompt_answer(NpcPromptAnswer {
                token: prompt.token,
                number,
                text: text.map(str::to_owned),
            })
            .unwrap();
    }
    assert_eq!(session.dialogue().await.text, "test.answer");
    #[cfg(feature = "test-hooks")]
    {
        session.talk(1);
        let token = session.dialogue().await.token;
        advance_ticks(
            &session.server,
            u64::from(session.server.config().worlds[0].tick_rate_hz) * 10,
        )
        .await;
        session.receive(|msg| matches!(msg, ServerMessage::NpcDialogClose(close) if close.token == token && close.reason == cs_bot::proto::DialogCloseReason::Timeout)).await;
        session.answer(token, 0);
        session.no_dialogue().await;
    }
    session.server.shutdown().await.unwrap();
}

#[test]
fn t_nqs_03_event_diagnostics_name_asset_and_row() {
    for (source, error) in [
        ("id=77\n[[event]]\nid=77", "duplicate event 77"),
        ("id=77\ndo=[{op='broken'}]", "event 77 do[0]"),
        ("id=77\ndo=[{op='stop', extra=1}]", "unknown field"),
        ("id=77\ndo=[{op='run',event=987}]", "event 77: missing Event(987)"),
        ("id=77\nwhen=[{op='level',min=3,max=2}]", "range bounds"),
    ] {
        let release = release(&format!("[[event]]\n{source}"), "return {}", "");
        let (_, _, config, _) = fixture(&release);
        let report = cs_server::content::check_content(&config.content).unwrap();
        assert!(
            report
                .problems
                .iter()
                .any(|problem| problem.asset.as_deref() == Some(GLOBAL) && problem.message.contains(error)),
            "{:?}",
            report.problems
        );
    }
    let release = release("[[event]]\nid=77\ndo=[{op='run',event=77}]", "return {}", "");
    let (_, _, config, _) = fixture(&release);
    let report = cs_server::content::check_content(&config.content).unwrap();
    for warning in ["unreachable", "cycle"] {
        assert!(
            report
                .warnings
                .iter()
                .any(|problem| problem.message.contains("event 77") && problem.message.contains(warning)),
            "{:?}",
            report.warnings
        );
    }
}

/// NQS-027 (Q-1532): the server's load refuses a schedule naming an event no event set holds, as the build does.
#[test]
fn nqs_027_server_load_refuses_missing_schedule_events() {
    let schedule = |event| format!("[[row]]\nid=1\nwhen='every'\nevery=60\naction='event'\nevent={event}\n");
    let problems = |event| {
        let schedules = schedule(event);
        let release = release_with_files(
            "[[event]]\nid=77\ndo=[{op='set_world_var',name='ran',value=1}]",
            "return {}",
            "",
            [("tables/schedules.toml", schedules.as_str())],
        );
        let (_, _, config, _) = fixture(&release);
        cs_server::content::check_content(&config.content)
            .unwrap()
            .problems
    };
    let missing = problems(99);
    assert!(
        missing.iter().any(|problem| {
            problem.asset.as_deref() == Some("tables/schedules.cstbl")
                && problem.message == "row key 1, column event: missing global event 99"
        }),
        "{missing:?}"
    );
    let present = problems(77);
    assert!(
        !present
            .iter()
            .any(|problem| problem.asset.as_deref() == Some("tables/schedules.cstbl")),
        "{present:?}"
    );
}

#[tokio::test]
async fn t_nqs_04_conditions_actions_and_failure_routes() {
    let events = "
[[event]]
id=1
when=[
 {op='level',min=1,max=1}, {op='gm',min=0}, {op='nation',in=[1]}, {op='zone',in=[1]},
 {op='npc',in=[1]}, {op='party',member=false,leader=false,size_min=0,size_max=0},
 {op='random',from=7,to=7,lt=8}, {op='money',min=0,max=0}, {op='answer',not_in=['missing']},
 {op='var', name='sample',min=0,max=0}, {op='world_var',name='sample',min=0,max=0},
 {op='skill_points',page=1,min=0,max=0}, {op='fits',item=501,count=2},
 {op='never',not=true}, {op='any',any=[{op='never'},{op='any',any=[{op='always'}]}]}
]
do=[
 {op='give_item',item=501,count=2}, {op='take_item',item=501,count=1,areas='bag'},
 {op='set_var',name='sample',value=-3}, {op='set_var',name='sample',add=4},
 {op='set_world_var',name='sample',value=8}, {op='set_world_var',name='sample',add=-1},
 {op='take_money',amount=1,on_fail='continue'}, {op='give_money',amount=4},
 {op='run',event=30}, {op='take_money',amount=5,on_fail=31}, {op='give_money',amount=999}
]
[[event]]
id=30
when=[{op='item',item=501,min=1,max=1},{op='var',name='sample',min=1,max=1},{op='world_var',name='sample',min=7,max=7}]
do=[{op='take_money',amount=2},{op='give_money',amount=2}]
[[event]]
id=31
do=[{op='log',tag='verified',values=[-1,0,1]}, {op='say',text='test.answer'}]
";
    let release = release(events, "return {}", "");
    let mut session = Session::start(&release, true).await;
    // Zone entry queues item serials asynchronously. The actor barrier and
    // ordered storage read put the grant after that reservation.
    zone_barrier(&mut session.bot, session.id, |_| false).await;
    item_storage_barrier(&session.server).await;
    session.talk(1);
    assert_eq!(session.dialogue().await.text, "test.answer");
    session.no_dialogue().await;
    let state = session.stored().await.state;
    assert_eq!(state.money, 4);
    assert_eq!(state.events.vars.get("sample"), Some(&1));
    assert_eq!(state.inventory.iter().map(|slot| slot.item.count).sum::<u32>(), 1);
    let world = session
        .server
        .storage()
        .world_variables(1)
        .unwrap()
        .await
        .unwrap();
    assert_eq!(world.get("sample"), Some(&7));
    session.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_nqs_05_depth_steps_partial_success_and_commit_failure() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::t_nqs_05_depth_steps_partial_success_and_commit_failure"
    )) {
        return;
    }
    let audit = super::super::network_support::Audit::default();
    let _audit_guard = tracing::subscriber::set_default(audit.subscriber("cs_server::zone::events"));
    let mut events = String::from(
        "
[[event]]
id=1
do=[{op='give_money',amount=1},{op='run',event=1}]
[[event]]
id=3
do=[{op='give_item',item=501},{op='take_item',item=501,count=2}]
[[event]]
id=4
do=[{op='say',text='test.failed'},{op='give_money',amount=100},{op='set_var',name='rejected',value=1}]
[[event]]
id=5
do=[{op='give_money',amount=1},{op='stop'},{op='give_money',amount=500}]
[[event]]
id=6
",
    );
    let calls = vec!["{op='run',event=101}"; 40].join(",");
    let increments = vec!["{op='give_money',amount=1}"; 50].join(",");
    writeln!(events, "do=[{calls}]\n[[event]]\nid=101\ndo=[{increments}]").unwrap();
    let release = release(&events, "return {}", "");
    let mut session = Session::start(&release, true).await;
    session.talk(1);
    session.receive(|msg| matches!(msg, ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Script && update.money == Some(16))).await;
    assert_eq!(session.stored().await.state.money, 16);
    session.talk(13);
    // 20 full subcalls at 51 steps each, then one call and three increments.
    session
        .receive(|msg| matches!(msg, ServerMessage::InventoryUpdate(update) if update.money == Some(1019)))
        .await;
    assert!(audit.contains("bound=Depth"));
    assert!(audit.contains("bound=Steps"));
    session.talk(10);
    session
        .receive(|msg| matches!(msg, ServerMessage::InventoryUpdate(update) if !update.changes.is_empty()))
        .await;
    assert_eq!(session.stored().await.state.inventory[0].item.count, 1);

    let db = rusqlite::Connection::open(&session.server.config().storage.path).unwrap();
    db.execute_batch("CREATE TRIGGER reject_script_test BEFORE INSERT ON character_vars BEGIN SELECT RAISE(ABORT, 'test refusal'); END;").unwrap();
    session.talk(11);
    session
        .receive(|message| match message {
            ServerMessage::NpcDialog(dialogue) => unreachable!("uncommitted dialogue {dialogue:?}"),
            ServerMessage::Notice(notice) => notice.text.as_deref() == Some("events.failed"),
            ServerMessage::InventoryUpdate(update) => unreachable!("uncommitted inventory {update:?}"),
            _ => false,
        })
        .await;
    session.no_dialogue().await;
    let state = session.stored().await.state;
    assert_eq!(state.money, 1019);
    assert!(!state.events.vars.contains_key("rejected"));
    session.talk(12);
    session
        .receive(|msg| matches!(msg, ServerMessage::InventoryUpdate(update) if update.money == Some(1020)))
        .await;
    session.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_nqs_06_rules_use_budget_and_validate_returned_actions() {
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
    let release = release(events, rules, "");
    let mut session = Session::start(&release, true).await;
    session.talk(1);
    assert_eq!(session.dialogue().await.text, "test.rules");
    let state = session.stored().await.state;
    assert_eq!(state.money, 6);
    assert_eq!(state.events.vars.get("rule"), Some(&2));
    session.server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_nqs_02_popup_eviction_and_run_budget() {
    let events = "
[[event]]
id=1
do=[{op='menu',style='popup',text='test.popup',choices=[{label='test.pick',event=21}]}]
[[event]]
id=21
do=[{op='say',text='test.answer'}]
";
    let release = release(events, "return {}", "[dialogue]\nmax_popups=2");
    let mut session = Session::start(&release, true).await;
    session.talk(1);
    let first = session.dialogue().await.token;
    session.talk(1);
    let second = session.dialogue().await.token;
    session.talk(1);
    session
        .receive(|message| matches!(message, ServerMessage::NpcDialogClose(close) if close.token == first))
        .await;
    let third = session.dialogue().await.token;
    session.answer(first, 0);
    session.no_dialogue().await;
    session.answer(second, 0);
    assert_eq!(session.dialogue().await.text, "test.answer");
    session.answer(third, 0);
    assert_eq!(session.dialogue().await.text, "test.answer");
    for _ in 0..5 {
        session.talk(1);
        assert_eq!(session.dialogue().await.style, DialogStyle::Popup);
    }
    session.talk(1);
    session.no_dialogue().await;
    advance_ticks(&session.server, 30).await;
    session.talk(1);
    assert_eq!(session.dialogue().await.style, DialogStyle::Popup);
    session.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_nqs_01_quest_priority_and_single_offer_shortcut() {
    for first in ["always", "pending", "never"] {
        let settings = format!("[quests]\nnpc_first='{first}'\nnpc_more=false");
        let release = release(TALK, "return {}", &settings);
        let mut session = Session::start(&release, true).await;
        let npc = session.npcs[&16];
        session.talk(16);
        if first == "always" {
            assert_eq!(session.dialogue().await.text, "test.offer");
            session
                .bot
                .npc_quest_choose(NpcQuestChoose { npc, quest: 0 })
                .unwrap();
            session.no_dialogue().await;
        } else {
            session
                .receive(|msg| matches!(msg, ServerMessage::EntityAction(action) if action.id == npc))
                .await;
        }
        session.talk(4);
        assert_eq!(session.dialogue().await.text, "test.offer");
        session.server.shutdown().await.unwrap();
    }
}

#[tokio::test]
async fn t_nqs_01_refuses_talk_during_trade() {
    use cs_bot::proto::TradePhase;

    let release = release(TALK, "return {}", "");
    let (_work, _, mut config, tls) = fixture(&release);
    config.worlds[0].simulation_seed = Some(10_001);
    seed(&config, &[ACCOUNT, "StoryOther"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let left = setup(&db, ACCOUNT, "StorySage", 1, [4.0, 0.0, 4.0]);
    let right = setup(&db, "StoryOther", "StoryPartner", 1, [4.0, 0.0, 4.0]);
    drop(db);
    let server = Server::start(config).await.unwrap();
    let mut bot = world(&server, tls.clone(), ACCOUNT).await;
    let enter = timeout(WAIT, bot.select_character(left.0))
        .await
        .unwrap()
        .unwrap();
    let entered = timeout(WAIT, bot.zone_ready(1)).await.unwrap().unwrap();
    let npc = entered.npcs().find(|npc| npc.template == 1).unwrap().id;
    let (mut partner, other) = super::enter(&server, tls, "StoryOther", right).await;
    bot.ask_trade(other.entity).unwrap();
    receive_matching(&mut partner, "trade invitation", |message| {
        matches!(message, ServerMessage::TradeAsked(_))
    })
    .await;
    partner.answer_trade(true).unwrap();
    receive_matching(
        &mut bot,
        "open trade",
        |message| matches!(message, ServerMessage::TradeState(state) if state.state == TradePhase::Open),
    )
    .await;
    bot.interact(npc).unwrap();
    zone_barrier(&mut bot, enter.entity, dialogue_response).await;
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_nqs_02_default_eight_popup_tokens() {
    let events = "
[[event]]
id=1
do=[{op='menu',style='popup',text='test.popup',choices=[{label='test.pick',event=21}]}]
[[event]]
id=21
do=[{op='say',text='test.answer'}]
";
    let release = release(events, "return {}", "");
    let mut session = Session::start(&release, true).await;
    session.talk(1);
    let first = session.dialogue().await.token;
    session.talk(1);
    let second = session.dialogue().await.token;
    for _ in 2..8 {
        session.talk(1);
        assert_eq!(session.dialogue().await.style, DialogStyle::Popup);
    }
    session.talk(1);
    session
        .receive(|msg| matches!(msg, ServerMessage::NpcDialogClose(close) if close.token == first))
        .await;
    assert_eq!(session.dialogue().await.style, DialogStyle::Popup);
    session.answer(first, 0);
    session.no_dialogue().await;
    session.answer(second, 0);
    assert_eq!(session.dialogue().await.text, "test.answer");
    session.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_bls_06_story_scene_audiences_and_committed_order() {
    let release = release(
        "
[[event]]
id=1
do=[
  {op='give_money', amount=19},
  {op='story_scene', scene=7, to='zone'},
  {op='story_scene', scene=8},
]
[[event]]
id=3
do=[{op='story_scene', scene=9, to='party'}]
",
        "return {}",
        "[party]\nsame_zone=false\ninvite_interval=0.0",
    );
    let (_work, _, config, tls) = fixture(&release);
    seed(&config, &["Caller", "Ally", "Passerby", "Distant", "Fallen"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let caller_id = setup(&db, "Caller", "Caller", 1, [4.0, 0.0, 4.0]);
    let ally_id = setup(&db, "Ally", "Ally", 1, [5.0, 0.0, 4.0]);
    let passerby_id = setup(&db, "Passerby", "Passerby", 1, [70.0, 0.0, 4.0]);
    let distant_id = setup(&db, "Distant", "Distant", 2, [4.0, 0.0, 4.0]);
    let fallen_id = setup(&db, "Fallen", "Fallen", 1, [5.0, 0.0, 4.0]);
    let mut fallen = db.load_character(fallen_id).unwrap().unwrap();
    fallen.state.hp = 0;
    db.save_character_state(fallen_id, &fallen.state).unwrap();

    let server = Server::start(config).await.unwrap();
    let mut caller = world(&server, tls.clone(), "Caller").await;
    let start = caller.select_character(caller_id.0).await.unwrap();
    let entry = caller.zone_ready(start.zone).await.unwrap();
    let npc = |template| entry.npcs().find(|spawn| spawn.template == template).unwrap().id;
    let (mut ally, ally_entry) = enter(&server, tls.clone(), "Ally", ally_id).await;
    let (mut passerby, passerby_entry) = enter(&server, tls.clone(), "Passerby", passerby_id).await;
    let (mut distant, distant_entry) = enter(&server, tls.clone(), "Distant", distant_id).await;
    let mut fallen = world(&server, tls, "Fallen").await;
    let fallen_start = fallen.select_character(fallen_id.0).await.unwrap();
    let fallen_entry = fallen.zone_ready(fallen_start.zone).await.unwrap();
    assert_eq!(fallen_entry.stats.unwrap().hp, 0);
    assert_eq!(
        (
            start.zone,
            ally_entry.zone,
            passerby_entry.zone,
            distant_entry.zone,
            fallen_start.zone
        ),
        (1, 1, 1, 2, 1)
    );

    for (bot, id, name) in [
        (&mut ally, ally_id, "Ally"),
        (&mut distant, distant_id, "Distant"),
    ] {
        caller
            .party_invite(cs_bot::proto::PartyInvite { name: name.into() })
            .unwrap();
        receive_matching(
            bot,
            "party invitation",
            |message| matches!(message, ServerMessage::PartyInvited(invite) if invite.from == caller_id.0),
        )
        .await;
        bot.party_answer(cs_bot::proto::PartyAnswer {
            from: caller_id.0,
            accept: true,
            blocked: false,
        })
        .unwrap();
        receive_matching(
            &mut caller,
            "party member joined",
            |message| matches!(message, ServerMessage::PartyMember(joined) if joined.member.id == id.0),
        )
        .await;
    }
    let is_scene = |message: &ServerMessage| matches!(message, ServerMessage::StoryScene(_));

    caller.interact(npc(1)).unwrap();
    story_scene(&mut caller, 7).await;
    story_scene(&mut caller, 8).await;
    story_scene(&mut ally, 7).await;
    story_scene(&mut passerby, 7).await;
    assert_eq!(db.load_character(caller_id).unwrap().unwrap().state.money, 19);
    zone_barrier(&mut caller, start.entity, is_scene).await;
    for bot in [&mut ally, &mut passerby, &mut distant, &mut fallen] {
        session_barrier(bot, is_scene).await;
    }

    caller.interact(npc(10)).unwrap();
    story_scene(&mut caller, 9).await;
    story_scene(&mut ally, 9).await;
    zone_barrier(&mut caller, start.entity, is_scene).await;
    for bot in [&mut ally, &mut passerby, &mut distant, &mut fallen] {
        session_barrier(bot, is_scene).await;
    }
    server.shutdown().await.unwrap();
}

async fn story_scene(bot: &mut Bot, scene: u32) {
    let message = receive_matching(bot, "story scene", |message| {
        matches!(message, ServerMessage::StoryScene(_))
    })
    .await;
    assert_eq!(
        message,
        ServerMessage::StoryScene(cs_bot::proto::StoryScene { scene })
    );
}

/// NQS-007: what a dead character may send, what is dropped, and what is refused.
#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn nqs_007_dead_character_allow_drop_and_refuse_matrix() {
    use cs_bot::proto::{
        DialogCloseReason, NpcDialogClose, ObjectCode, ObjectUse, PartyInvite, QuestAction, QuestCode,
        QuestRequest, StatReset, StatResetCode, WarpChoose,
    };
    use cs_server::server::CombatTestCommand;

    let events = "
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
    let release = release(events, "return {}", "[party]\ninvite_interval=0.0");
    let mut session = Session::enter(&release, true, true).await;
    zone_barrier(&mut session.bot, session.id, dialogue_response).await;
    // A GM-started run has no NPC, so these tokens belong to no NPC session.
    session.bot.gm_command("event 50").unwrap();
    let first = session.dialogue().await;
    let second = session.dialogue().await;
    let prompt = session.prompt().await;
    assert_eq!(
        (first.npc, second.npc, prompt.npc, first.style),
        (None, None, None, DialogStyle::Popup)
    );
    // An NPC session's popup dies with the character (NQS-003); the NPC-less popups and prompt do not.
    session.talk(1);
    let npc_menu = session.dialogue().await.token;

    let _ = session
        .server
        .test_combat(WORLD, 1, CombatTestCommand::Kill(session.id))
        .await;
    let closed = session
        .receive(|message| matches!(message, ServerMessage::NpcDialogClose(_)))
        .await;
    assert_eq!(
        closed,
        ServerMessage::NpcDialogClose(NpcDialogClose {
            token: npc_menu,
            reason: DialogCloseReason::Dead
        })
    );

    // Dropped without a reply; their tokens stay live.
    session.answer(first.token, 0);
    session
        .bot
        .npc_prompt_answer(NpcPromptAnswer {
            token: prompt.token,
            number: Some(5),
            text: None,
        })
        .unwrap();
    // Handled as for a living character: the close kills the token, stale choices are ignored.
    session
        .bot
        .npc_dialog_close(NpcDialogClose {
            token: second.token,
            reason: DialogCloseReason::Closed,
        })
        .unwrap();
    let quest_npc = session.npcs[&4];
    session
        .bot
        .npc_quest_choose(NpcQuestChoose {
            npc: quest_npc,
            quest: 41,
        })
        .unwrap();
    session
        .bot
        .warp_choose(WarpChoose {
            token: npc_menu,
            id: 91,
        })
        .unwrap();

    // TargetHp is not answered for the dead, so the zone's StatReset reply is the barrier.
    session
        .bot
        .stat_reset(StatReset {
            npc: quest_npc,
            query: true,
            price: 0,
        })
        .unwrap();
    let ServerMessage::StatResetResult(reset) = session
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
            matches!(message, ServerMessage::StatResetResult(_))
        })
        .await
    else {
        unreachable!()
    };
    assert_eq!(reset.code, StatResetCode::TooFar);
    session.bot.object_use(ObjectUse { event_id: 1 }).unwrap();
    let ServerMessage::ObjectResult(object) = session
        .receive(|message| matches!(message, ServerMessage::ObjectResult(_)))
        .await
    else {
        unreachable!()
    };
    assert_eq!((object.event_id, object.code), (1, ObjectCode::Failed));

    let quest_reply = |session: &mut Session, seq: u16, action: QuestAction| {
        session
            .bot
            .quest_request(QuestRequest {
                seq,
                action,
                quest: 41,
                npc: None,
                pick: None,
            })
            .unwrap();
    };
    async fn quest_code(session: &mut Session, seq: u16) -> QuestCode {
        let ServerMessage::QuestResult(result) = session
            .receive(
                |message| matches!(message, ServerMessage::QuestResult(result) if result.seq == Some(seq)),
            )
            .await
        else {
            unreachable!()
        };
        result.code
    }
    // One name is invited at most once per 3 s, so each call names another absent character.
    async fn party_code(session: &mut Session, name: &str) -> cs_bot::proto::PartyCode {
        session
            .bot
            .party_invite(PartyInvite { name: name.into() })
            .unwrap();
        let ServerMessage::PartyRefused(result) = session
            .receive(|message| matches!(message, ServerMessage::PartyRefused(_)))
            .await
        else {
            unreachable!()
        };
        result.code
    }
    let mut dead = Vec::new();
    for (seq, action) in [
        (1, QuestAction::Start),
        (2, QuestAction::Complete),
        (3, QuestAction::Check),
        (4, QuestAction::Abandon),
    ] {
        quest_reply(&mut session, seq, action);
        dead.push(quest_code(&mut session, seq).await);
    }
    assert_eq!(&dead[..2], &[QuestCode::NotAllowed, QuestCode::NotAllowed]);
    let dead_party = party_code(&mut session, "NobodyHere").await;

    session.bot.respawn_request().unwrap();
    advance_ticks(&session.server, 2).await;
    session
        .receive(|message| matches!(message, ServerMessage::Respawn(_)))
        .await;
    // A quest is checked at most once per second; let that window pass on the test clock.
    advance_ticks(
        &session.server,
        u64::from(session.server.config().worlds[0].tick_rate_hz) + 1,
    )
    .await;
    for (seq, action) in [(13, QuestAction::Check), (14, QuestAction::Abandon)] {
        quest_reply(&mut session, seq, action);
        dead.push(quest_code(&mut session, seq).await);
    }
    assert_eq!(
        &dead[2..4],
        &dead[4..],
        "check and abandon answer as for a living character"
    );
    assert_eq!(party_code(&mut session, "NobodyThere").await, dead_party);

    // The tokens a dead character answered are still live; the one it closed is not.
    session.answer(second.token, 0);
    session.no_dialogue().await;
    // The prompt first: the popup's `say` would replace it as the open dialogue (NQS-010).
    session
        .bot
        .npc_prompt_answer(NpcPromptAnswer {
            token: prompt.token,
            number: Some(5),
            text: None,
        })
        .unwrap();
    assert_eq!(session.dialogue().await.text, "test.done");
    session.answer(first.token, 0);
    assert_eq!(session.dialogue().await.text, "test.answer");
    session.server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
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

/// NQS-026: area events on enter and leave after accepted moves, the login event once per
/// login (a zone change is not one), and the level event once per level gained.
#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn nqs_026_area_login_and_level_triggers() {
    use cs_bot::proto::MoveMode;
    use cs_formats::zone::{Area, AreaAction, AreaShape, Zone};

    let mut zone = Zone::from_slice(&minimal_valid_zone_bytes()).unwrap();
    zone.header.sub_cell_size = 32.0;
    zone.areas = vec![Area {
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
    }];
    let release = release_with_zone(
        TRIGGERS,
        "return {}",
        "[events]\non_login=72\non_level=73",
        [(
            "tables/levels.toml",
            "[[row]]\nlevel=1\nexperience=10\n[[row]]\nlevel=2\nexperience=10\n[[row]]\nlevel=3\nexperience=1000",
        )],
        Some(zone.to_bytes().unwrap()),
        "[[area_event]]\ncode=7\nevent=70\non='enter'\n[[area_event]]\ncode=7\nevent=71\non='leave'\n",
    );
    let mut session = Session::enter(&release, true, true).await;
    let second = u64::from(session.server.config().worlds[0].tick_rate_hz);
    // Runs of one character are serialised, so the reply follows the login run's commit.
    session.gm("event 75").await;
    let vars = session.stored().await.state.events.vars;
    assert_eq!(vars.get("logins"), Some(&1));

    let said = |text: &'static str| move |message: &ServerMessage| matches!(message, ServerMessage::NpcDialog(dialogue) if dialogue.text == text);
    // Time passes before each move, so none is corrected for speed.
    advance_ticks(&session.server, second * 2).await;
    session
        .bot
        .move_input(input([6.0, 0.0, 4.0], 1, MoveMode::Walk, None))
        .unwrap();
    session_barrier(&mut session.bot, |_| false).await;
    advance_ticks(&session.server, 1).await;
    receive_matching(&mut session.bot, "area enter event", said("test.answer")).await;
    // A move that stays inside the area neither enters nor leaves it.
    advance_ticks(&session.server, second * 2).await;
    session
        .bot
        .move_input(input([6.25, 0.0, 4.0], 2, MoveMode::Walk, None))
        .unwrap();
    session_barrier(&mut session.bot, |_| false).await;
    advance_ticks(&session.server, second * 2).await;
    session
        .bot
        .move_input(input([4.0, 0.0, 4.0], 3, MoveMode::Walk, None))
        .unwrap();
    session_barrier(&mut session.bot, |_| false).await;
    advance_ticks(&session.server, 1).await;
    receive_matching(&mut session.bot, "area leave event", |message| {
        assert!(
            !matches!(message, ServerMessage::MoveCorrection(_)),
            "{message:?}"
        );
        said("test.third")(message)
    })
    .await;
    session.gm("event 75").await;
    let vars = session.stored().await.state.events.vars;
    assert_eq!((vars.get("entered"), vars.get("left")), (Some(&1), Some(&1)));

    // Two levels from one gain run the level event twice.
    session.gm("event 74").await;
    session.gm("event 75").await;
    let stored = session.stored().await;
    assert_eq!(stored.state.level, 3);
    assert_eq!(stored.state.events.vars.get("levels"), Some(&2));

    // A zone change is not a login.
    session.gm("event 76").await;
    receive_matching(
        &mut session.bot,
        "zone change",
        |message| matches!(message, ServerMessage::ZoneChange(change) if change.zone == 2),
    )
    .await;
    timeout(WAIT, session.bot.zone_ready(2)).await.unwrap().unwrap();
    session.gm("event 75").await;
    let vars = session.stored().await.state.events.vars;
    assert_eq!(vars.get("logins"), Some(&1));

    // Selecting the character again is a new login.
    let mut left = session.bot.return_to_character_select().await.unwrap();
    while let cs_bot::LeaveAnswer::Countdown(_) = left {
        left = session.bot.leave_answer().await.unwrap();
    }
    assert!(matches!(left, cs_bot::LeaveAnswer::CharacterList(_)), "{left:?}");
    let enter = timeout(WAIT, session.bot.select_character(session.character.0))
        .await
        .unwrap()
        .unwrap();
    timeout(WAIT, session.bot.zone_ready(enter.zone))
        .await
        .unwrap()
        .unwrap();
    session.gm("event 75").await;
    let vars = session.stored().await.state.events.vars;
    assert_eq!(vars.get("logins"), Some(&2));
    assert_eq!(vars.get("levels"), Some(&2));
    session.server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
const NPCLESS_CLASS: &str = "
[[event]]
id=80
do=[{op='open',window='class_change',arg=0}]
[[event]]
id=81
do=[{op='teleport',zone=2,position=[4.0,0.0,4.0]}]
[[event]]
id=82
do=[{op='teleport',zone=1,position=[4.0,0.0,4.0]}]
";

#[cfg(feature = "test-hooks")]
impl Session {
    /// Runs event 80, an NPC-less `open { window = "class_change" }`, and checks its offer.
    async fn npcless_offer(&mut self) {
        let (_, messages) = self.gm("event 80").await;
        let offers: Vec<_> = messages
            .into_iter()
            .filter(|message| matches!(message, ServerMessage::ClassChangeOffer(_)))
            .collect();
        assert_eq!(
            offers,
            [ServerMessage::ClassChangeOffer(ClassChangeOffer {
                npc: 0,
                code: ClassChangeOfferCode::Offer,
                classes: vec![2],
            })]
        );
    }

    async fn class_change(&mut self, npc: EntityId, class: u16) -> ClassChangeResult {
        self.bot.class_change(npc, class).unwrap();
        let ServerMessage::ClassChangeResult(result) = self
            .receive(|message| matches!(message, ServerMessage::ClassChangeResult(_)))
            .await
        else {
            unreachable!()
        };
        result
    }

    async fn teleport(&mut self, event: u32, zone: u16) {
        self.gm(&format!("event {event}")).await;
        receive_matching(
            &mut self.bot,
            "zone change",
            |message| matches!(message, ServerMessage::ZoneChange(change) if change.zone == zone),
        )
        .await;
        timeout(WAIT, self.bot.zone_ready(zone)).await.unwrap().unwrap();
    }

    async fn advance_seconds(&self, seconds: u64, less_ticks: u64) {
        let hz = u64::from(self.server.config().worlds[0].tick_rate_hz);
        let mut ticks = seconds * hz - less_ticks;
        while ticks > 0 {
            let step = ticks.min(10_000);
            advance_ticks(&self.server, step).await;
            ticks -= step;
        }
    }
}

/// SKS-024 (Q-1529): an event's NPC-less class-change offer stands in for the NPC check of a
/// `ClassChange` naming NPC 0, until the next offer, a zone change, logout or 300 s, whichever
/// comes first. The other checks still apply, inclusion being in that offer. The zone runs on
/// manual ticks, so the 300 s are exact.
#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn q_1529_npcless_class_offer_stands_in_for_the_npc_check() {
    use ClassChangeResultCode::{NotAllowed, Ok as Changed};

    let release = release_with_files(
        NPCLESS_CLASS,
        // Class 3 has an offered row the player qualifies for, but this offer leaves it out.
        "return { class_change_offer = function(c) return {kind = 'offer', classes = {2}} end }",
        "",
        [
            (
                "tables/classes.toml",
                "[[row]]\nid=1\nname='test.class_1'\n[[row]]\nid=2\nname='test.class_2'\n[[row]]\nid=3\nname='test.class_3'",
            ),
            (
                "tables/class_changes.toml",
                "[[row]]\nfrom=1\nto=2\nlevel=1\nmoney=0\noffered=true\npages_reset=false\n\
                 [[row]]\nfrom=1\nto=3\nlevel=1\nmoney=0\noffered=true\npages_reset=false",
            ),
        ],
    );
    let mut session = Session::enter(&release, true, true).await;
    let refused = |class| ClassChangeResult {
        code: NotAllowed,
        class,
    };

    // Without any offer, a request naming no NPC fails the NPC check.
    assert_eq!(session.class_change(0, 2).await, refused(1));

    // A class the player could take, but not in that offer, is still refused.
    session.npcless_offer().await;
    assert_eq!(session.class_change(0, 3).await, refused(1));

    // A zone change ends the offer.
    session.npcless_offer().await;
    session.teleport(81, 2).await;
    assert_eq!(session.class_change(0, 2).await, refused(1));
    session.teleport(82, 1).await;

    // A later NPC offer replaces it; from then on the NPC rules apply.
    session.npcless_offer().await;
    let npc = session.npcs[&5];
    session.talk(5);
    let offer = session
        .receive(|message| matches!(message, ServerMessage::ClassChangeOffer(_)))
        .await;
    assert_eq!(
        offer,
        ServerMessage::ClassChangeOffer(ClassChangeOffer {
            npc,
            code: ClassChangeOfferCode::Offer,
            classes: vec![2],
        })
    );
    assert_eq!(session.class_change(0, 2).await, refused(1));

    // Logout and back ends it.
    session.npcless_offer().await;
    let mut left = session.bot.return_to_character_select().await.unwrap();
    while let cs_bot::LeaveAnswer::Countdown(_) = left {
        left = session.bot.leave_answer().await.unwrap();
    }
    assert!(matches!(left, cs_bot::LeaveAnswer::CharacterList(_)), "{left:?}");
    let enter = timeout(WAIT, session.bot.select_character(session.character.0))
        .await
        .unwrap()
        .unwrap();
    timeout(WAIT, session.bot.zone_ready(enter.zone))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(session.class_change(0, 2).await, refused(1));

    // 300 s end it.
    session.npcless_offer().await;
    session.advance_seconds(300, 0).await;
    assert_eq!(session.class_change(0, 2).await, refused(1));

    // One tick short of 300 s, with no NPC session open, a valid request is accepted.
    session.npcless_offer().await;
    session.advance_seconds(300, 1).await;
    assert_eq!(
        session.class_change(0, 2).await,
        ClassChangeResult {
            code: Changed,
            class: 2,
        }
    );
    session.server.shutdown().await.unwrap();
}

/// NQS-121: a run's `log` keeps `script_log` rows for `events.log_days` (its minimum, 1) days and
/// drops older ones.
#[tokio::test]
async fn nqs_121_script_log_rows_expire_after_log_days() {
    let release = release(
        "[[event]]\nid=80\ndo=[{op='log',tag='fresh',values=[7]}]",
        "return {}",
        "[events]\nlog_days=1",
    );
    let now = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap();
    let mut session = Session::enter_with(&release, false, true, |_, character, path| {
        let raw = rusqlite::Connection::open(path).unwrap();
        // The server's clock is at or after `now`, so the first row is past the day and the
        // second, ten minutes inside it, is not.
        for (time, tag) in [(now - 86_400 - 1, "expired"), (now - 86_400 + 600, "kept")] {
            raw.execute(
                "INSERT INTO script_log (time, character, event, tag, \"values\") VALUES (?1, ?2, 80, ?3, '[]')",
                rusqlite::params![time, i64::try_from(character.0).unwrap(), tag],
            )
            .unwrap();
        }
    })
    .await;
    zone_barrier(&mut session.bot, session.id, dialogue_response).await;
    assert_eq!(session.gm("event 80").await.0, "event completed");
    let raw = rusqlite::Connection::open(&session.server.config().storage.path).unwrap();
    let mut rows = raw
        .prepare("SELECT tag, \"values\" FROM script_log ORDER BY id")
        .unwrap();
    let rows: Vec<(String, String)> = rows
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(
        rows,
        [("kept".into(), "[]".into()), ("fresh".into(), "[7]".into())]
    );
    session.server.shutdown().await.unwrap();
}
