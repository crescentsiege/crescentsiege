//! Every condition and action at its bounds (NQS-021, NQS-022, NQS-023, NQS-025): the port of
//! `tests/zone/dialogue_matrix.rs` (T-NQS-04). Each condition case sets a world variable when it
//! holds; each action case sets one when it succeeds and another from its `on_fail` event.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use cs_bot::proto::{EventEffect, NpcPromptAnswer};
use cs_storage::{EventCommit, StatValue};

use super::npc_events::{Talk, talk_content};
use super::*;

/// Conditions, each case at its bounds. GM-started runs have no NPC and no answer.
const CONDITION_CASES: &[(&str, bool)] = &[
    ("{op='always'}", true),
    ("{op='never'}", false),
    ("{op='always',not=true}", false),
    ("{op='never',not=true}", true),
    ("{op='level'}", true),
    ("{op='level',min=1,max=1}", true),
    ("{op='level',min=2}", false),
    ("{op='level',max=0}", false),
    ("{op='level',min=1,not=true}", false),
    ("{op='class',in=[11]}", true),
    ("{op='class',in=[1]}", true),
    ("{op='class',in=[2]}", false),
    ("{op='class',in=[2],not=true}", true),
    ("{op='race',in=[1]}", true),
    ("{op='race',in=[2,3]}", false),
    ("{op='nation',in=[1]}", true),
    ("{op='nation',in=[2]}", false),
    ("{op='gm',min=2}", true),
    ("{op='gm',min=3}", false),
    ("{op='item',item=501}", true),
    ("{op='item',item=501,min=3,max=3}", true),
    ("{op='item',item=501,min=4}", false),
    ("{op='item',item=501,max=2}", false),
    ("{op='item',item=501,min=3,areas='bag'}", true),
    ("{op='item',item=501,areas='worn'}", false),
    ("{op='item',item=503}", false),
    ("{op='item',item=503,min=0,max=0}", true),
    ("{op='money'}", true),
    ("{op='money',min=100,max=100}", true),
    ("{op='money',min=101}", false),
    ("{op='money',max=99}", false),
    ("{op='fits',item=501}", true),
    ("{op='fits',item=501,count=4294967295}", false),
    ("{op='fits',item=502,count=2}", true),
    ("{op='fits',item=502,count=3}", false),
    ("{op='weight',free_min=7,free_max=7}", true),
    ("{op='weight',free_min=8}", false),
    ("{op='weight',free_max=6}", false),
    ("{op='stat',stat='wit',min=-4,max=-4}", true),
    ("{op='stat',stat='wit',min=-3}", false),
    ("{op='stat',stat='wit',max=-5}", false),
    ("{op='stat',stat='unknown'}", false),
    ("{op='skill_points',page=1,min=7,max=7}", true),
    ("{op='skill_points',page=1,min=8}", false),
    ("{op='skill_points',page=1,max=6}", false),
    ("{op='skill_points',page=2,min=0,max=0}", true),
    ("{op='quest',quest=41,status=['active']}", true),
    ("{op='quest',quest=41,status=['ready','done']}", false),
    (
        "{op='quest',quest=41,status=['active'],step_min=2,step_max=2}",
        true,
    ),
    ("{op='quest',quest=41,status=['active'],step_min=3}", false),
    ("{op='quest',quest=41,status=['active'],step_max=1}", false),
    ("{op='quest',quest=42,status=['none']}", true),
    (
        "{op='quest',quest=42,status=['available','active','ready','done']}",
        false,
    ),
    ("{op='completions',quest=41,min=0,max=0}", true),
    ("{op='completions',quest=41,min=1}", false),
    ("{op='var',name='v',min=-5,max=-5}", true),
    ("{op='var',name='v',min=-4}", false),
    ("{op='var',name='v',max=-6}", false),
    ("{op='var',name='missing.var',min=0,max=0}", true),
    ("{op='var',name='missing.var',min=1}", false),
    ("{op='world_var',name='w',min=9,max=9}", true),
    ("{op='world_var',name='w',min=10}", false),
    ("{op='world_var',name='w',max=8}", false),
    ("{op='world_var',name='missing_world',max=0}", true),
    ("{op='random',from=7,to=7,lt=8}", true),
    ("{op='random',from=7,to=7,lt=7}", false),
    ("{op='random',from=-3,to=-3,lt=-2}", true),
    ("{op='random',from=1,to=100,lt=101}", true),
    ("{op='random',from=1,to=100,lt=1}", false),
    ("{op='zone',in=[1]}", true),
    ("{op='zone',in=[2]}", false),
    ("{op='area',code=5}", false),
    ("{op='area',code=5,not=true}", true),
    ("{op='time'}", true),
    ("{op='time',hours=[23,23]}", true),
    ("{op='time',hours=[22,0]}", true),
    ("{op='time',hours=[0,22]}", false),
    ("{op='time',hours=[0,23]}", true),
    ("{op='time',weekdays=[0,1,2,3,4,5,6]}", true),
    ("{op='time',weekdays=[]}", false),
    ("{op='time',dates=[0,9223372036854775807]}", true),
    ("{op='time',dates=[0,1]}", false),
    ("{op='time',hours=[23,23],dates=[0,1]}", false),
    (
        "{op='party',member=false,leader=false,size_min=0,size_max=0}",
        true,
    ),
    ("{op='party',member=true}", false),
    ("{op='party',leader=true}", false),
    ("{op='party',size_min=1}", false),
    ("{op='npc',in=[1]}", false),
    ("{op='npc',in=[1],not=true}", true),
    ("{op='answer',in=['x']}", false),
    ("{op='answer',not_in=['x']}", true),
    ("{op='number'}", false),
    ("{op='number',min=0}", false),
    ("{op='rule',name='matrix_condition',args=[3]}", true),
    ("{op='rule',name='matrix_condition',args=[4]}", false),
    ("{op='any',any=[{op='never'},{op='always'}]}", true),
    ("{op='any',any=[{op='never'},{op='never'}]}", false),
    ("{op='any',any=[]}", false),
    ("{op='any',any=[{op='always'}],not=true}", false),
    (
        "{op='any',any=[{op='never'},{op='always',not=true}],not=true}",
        true,
    ),
    (
        "{op='any',any=[{op='any',any=[{op='any',any=[{op='any',any=[{op='always'}]}]}]}]}",
        true,
    ),
    (
        "{op='any',any=[{op='any',any=[{op='any',any=[{op='any',any=[{op='never'}]}]}]}]}",
        false,
    ),
];

/// Cases evaluated after a talk (the run's NPC), a text answer and a number answer.
const NPC_CASES: &[(&str, bool)] = &[
    ("{op='npc',in=[1]}", true),
    ("{op='npc',in=[2,3]}", false),
    ("{op='npc',in=[1],not=true}", false),
];
const TEXT_CASES: &[(&str, bool)] = &[
    ("{op='answer',in=['Abc']}", true),
    ("{op='answer',in=['abc']}", false),
    ("{op='answer',in=['abc'],case='ignore'}", true),
    ("{op='answer',in=['abc'],case='exact'}", false),
    ("{op='answer',not_in=['Abc']}", false),
    ("{op='answer',not_in=['x','y']}", true),
    ("{op='number'}", false),
];
const NUMBER_CASES: &[(&str, bool)] = &[
    ("{op='number',min=5,max=5}", true),
    ("{op='number',min=6}", false),
    ("{op='number',max=4}", false),
    ("{op='number'}", true),
    ("{op='answer',in=['5']}", false),
    ("{op='answer',not_in=['5']}", true),
];

/// Actions: `(action, succeeds)`. A failure runs the `on_fail` event and stops.
const ACTION_CASES: &[(&str, bool)] = &[
    (
        "{op='say',text='test.answer',args=['x'],portrait=0,style='popup',window='w',title='test.summary',close_after=5,sound=4294967295}",
        true,
    ),
    (
        "{op='menu',text='test.menu',choices=[{label='test.pick',event=51},{label='test.second',when=[{op='never'}]},{label='test.third'}],quest=41,step=1,sound=0}",
        true,
    ),
    (
        "{op='prompt',kind='number',text='test.prompt',min=-1,max=1,event=51}",
        true,
    ),
    (
        "{op='prompt',kind='text',text='test.prompt',max_len=64,event=51}",
        true,
    ),
    ("{op='give_item',item=501}", true),
    ("{op='give_item',item=501,count=4294967295}", false),
    ("{op='take_item',item=501,count=1,areas='bag'}", true),
    ("{op='take_item',item=503}", false),
    ("{op='take_item',item=501,areas='worn'}", false),
    ("{op='take_money',amount=101}", false),
    ("{op='take_money',amount=100}", true),
    ("{op='give_money',amount=1000}", true),
    ("{op='give_money',amount=1}", false),
    ("{op='take_money',amount=1000}", true),
    ("{op='give_experience',amount=10}", true),
    ("{op='give_points',stat_points=2,skill_points=3}", true),
    ("{op='quest_start',quest=42}", true),
    ("{op='quest_start',quest=42}", false),
    ("{op='quest_start',quest=43,force=true}", true),
    ("{op='quest_set',quest=43,status='none',step=0}", true),
    ("{op='quest_counter',quest=42,index=0,add=5}", true),
    ("{op='quest_counter',quest=43,index=0,set=1}", false),
    ("{op='quest_complete',quest=43}", false),
    ("{op='quest_complete',quest=42}", true),
    ("{op='quest_abandon',quest=41}", true),
    ("{op='set_var',name='n1',value=1}", true),
    ("{op='set_var',name='n2',value=1}", false),
    ("{op='set_var',name='v',add=2}", true),
    ("{op='set_world_var',name='w',add=-10}", true),
    (
        "{op='teleport',position=[6.0,0.0,6.0],heading=1.5,spread=0.0}",
        true,
    ),
    ("{op='teleport',zone=99,position=[4.0,0.0,4.0]}", false),
    ("{op='teleport',warp=91}", true),
    ("{op='open',window='shop',arg=1}", false),
    // Q-1527: without an NPC, `class_change` still opens, answering as SKS-024's query.
    ("{op='open',window='class_change',arg=0}", true),
    ("{op='open',window='quest_map',arg=1}", false),
    ("{op='open',window='preview',arg=1}", true),
    (
        "{op='notice',kind='system',text='test.answer',args=['a'],to='self'}",
        true,
    ),
    ("{op='effect',event='procession',on='self'}", true),
    ("{op='showcase',item=501}", true),
    ("{op='story_scene',scene=1}", true),
    ("{op='action',action=3,on='npc'}", true),
    ("{op='class_change',to=2}", true),
    ("{op='log',tag='matrix',values=[-1,0,1]}", true),
    ("{op='rule',name='matrix_actions',args=[4]}", true),
    ("{op='rule',name='matrix_too_many'}", false),
    // NQS-022 `sound` at its bounds: sent with every style, not only popups.
    ("{op='say',text='test.answer',style='talk',sound=1}", true),
    ("{op='menu',text='test.menu',choices=[],sound=4294967295}", true),
    ("{op='say',text='test.answer'}", true),
];

/// The `ACTION_CASES` that send a dialogue, with the `sound` and `close_after` the client receives.
const DIALOGUE_CASES: &[(usize, u32, Option<u16>)] = &[
    (0, u32::MAX, Some(5)),
    (1, 0, None),
    (ACTION_CASES.len() - 3, 1, None),
    (ACTION_CASES.len() - 2, u32::MAX, None),
    (ACTION_CASES.len() - 1, 0, None),
];

const FIXED_EVENTS: &str = "
[[event]]
id=1
do=[{op='run',event=2900},{op='say',text='test.done'}]
[[event]]
id=51
do=[{op='say',text='test.answer'}]
[[event]]
id=60
do=[{op='prompt',kind='text',text='test.prompt',max_len=8,event=61}]
[[event]]
id=61
do=[{op='run',event=2901},{op='say',text='test.done'}]
[[event]]
id=62
do=[{op='prompt',kind='number',text='test.prompt',min=-10,max=10,event=63}]
[[event]]
id=63
do=[{op='run',event=2902},{op='say',text='test.done'}]
[[event]]
id=899
do=[
  {op='give_item',item=501,count=3}, {op='give_item',item=502}, {op='give_money',amount=100},
  {op='set_var',name='v',value=-5}, {op='set_world_var',name='w',value=9},
  {op='quest_set',quest=41,status='active',step=2},
]
[[event]]
id=1600
do=[{op='stop'},{op='set_world_var',name='flow.stop',value=1}]
[[event]]
id=1601
do=[{op='run',event=1602},{op='set_world_var',name='flow.after_else',value=1}]
[[event]]
id=1602
when=[{op='never'}]
do=[{op='set_world_var',name='flow.unreached',value=1}]
else=1603
[[event]]
id=1603
do=[{op='set_world_var',name='flow.else',value=1}]
[[event]]
id=1604
do=[{op='run',event=1600},{op='set_world_var',name='flow.after_stop',value=1}]
[[event]]
id=1605
do=[{op='take_item',item=503,on_fail='continue'},{op='set_world_var',name='flow.continued',value=1}]
[[event]]
id=1606
do=[{op='take_item',item=503},{op='set_world_var',name='flow.after_failure',value=1}]
[[event]]
id=1607
do=[{op='run',event=1606},{op='set_world_var',name='flow.after_nested_failure',value=1}]
[[event]]
id=1608
do=[{op='run',event=1602}]
";

const RULES: &str = "
return {
  matrix_condition = function(c, n, a, answer, rng) return a[1] == 3 end,
  matrix_actions = function(c, n, a, answer, rng)
    return {{op='set_world_var', name='ruled', value=a[1]}}
  end,
  matrix_too_many = function()
    local actions = {}
    for i = 1, 65 do actions[i] = {op='give_experience', amount=1} end
    return actions
  end,
}
";

const ITEMS: &str = "
[[row]]
id=501
name='test.item'
weight=0
stack_max=99
[[row]]
id=502
name='test.item'
weight=3
[[row]]
id=503
name='test.item'
";

const CLASSES: &str = "
[[row]]
id=1
name='test.quest'
[[row]]
id=2
name='test.quest'
[[row]]
id=11
line=1
name='test.quest'
";

const QUESTS: &str = "
[[row]]
id=41
title='test.quest'
summary='test.summary'
giver=[{template=4},{template=16}]
[[row]]
id=42
title='test.quest'
[[row]]
id=43
title='test.quest'
";

const STEPS: &str = "
[[row]]
quest=41
step=1
variant=0
text_offer='test.offer'
[[row]]
quest=41
step=2
variant=0
kills=[{templates=[18],count=1}]
[[row]]
quest=42
step=1
variant=0
kills=[{templates=[18],count=2}]
[[row]]
quest=43
step=1
variant=0
";

fn events() -> String {
    let mut events = String::from(FIXED_EVENTS);
    let case = |events: &mut String, id: usize, flag: &str, condition: &str| {
        writeln!(
            events,
            "[[event]]\nid={id}\nwhen=[{condition}]\ndo=[{{op='set_world_var',name='{flag}',value=1}}]"
        )
        .unwrap();
    };
    let ids: Vec<_> = (0..CONDITION_CASES.len()).map(|index| 1000 + index).collect();
    for (index, (condition, _)) in CONDITION_CASES.iter().enumerate() {
        case(&mut events, 1000 + index, &format!("c{index}"), condition);
    }
    for (chunk, ids) in ids.chunks(60).enumerate() {
        let runs: Vec<_> = ids.iter().map(|id| format!("{{op='run',event={id}}}")).collect();
        writeln!(events, "[[event]]\nid={}\ndo=[{}]", 900 + chunk, runs.join(",")).unwrap();
    }
    for (driver, prefix, cases) in [
        (2900, "npc", NPC_CASES),
        (2901, "text", TEXT_CASES),
        (2902, "number", NUMBER_CASES),
    ] {
        let mut runs = Vec::new();
        for (index, (condition, _)) in cases.iter().enumerate() {
            let id = driver * 10 + index;
            case(&mut events, id, &format!("{prefix}{index}"), condition);
            runs.push(format!("{{op='run',event={id}}}"));
        }
        writeln!(events, "[[event]]\nid={driver}\ndo=[{}]", runs.join(",")).unwrap();
    }
    for (index, (action, _)) in ACTION_CASES.iter().enumerate() {
        let (id, failed) = (1500 + index, 1700 + index);
        // The route belongs to the action table itself, after any nested tables.
        let action = action
            .strip_suffix('}')
            .map(|head| format!("{head},on_fail={failed}}}"))
            .unwrap();
        writeln!(
            events,
            "[[event]]\nid={id}\ndo=[{action},{{op='set_world_var',name='a{index}',value=1}}]"
        )
        .unwrap();
        writeln!(
            events,
            "[[event]]\nid={failed}\ndo=[{{op='set_world_var',name='f{index}',value=1}}]"
        )
        .unwrap();
    }
    events
}

fn matrix_content() -> Content {
    talk_content(&events(), RULES, "[dialogue]\nmax_runs=100", "")
        .file(
            "profile/profile.toml",
            "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['effects','looks','quests_party','items']",
        )
        .file("profile/items.toml", "[inventory]\nmoney_max=1000\ncapacity=10")
        .file("profile/effects.toml", "[events.procession]\nids=[7001]")
        .file("tables/items.toml", ITEMS)
        .file("tables/classes.toml", CLASSES)
        .file("tables/stats.toml", "[[row]]\nid=9\nkey='wit'")
        .file("tables/skill_pages.toml", "[[row]]\nid=1\nkey='practice'")
        .file("tables/quests.toml", QUESTS)
        .file("tables/quest_steps.toml", STEPS)
}

/// The run's GM reply text and the messages before it.
async fn run(talk: &mut Talk, line: &str) -> (String, Vec<ServerMessage>) {
    let (result, before) = talk.gm(line).await;
    assert!(result.ok, "{line}: {result:?}");
    (result.text, before)
}

async fn world_vars(world: &World) -> BTreeMap<String, i64> {
    world
        .storage()
        .world_variables(1)
        .unwrap()
        .await
        .unwrap()
        .into_iter()
        .collect()
}

fn prompt_token(messages: Vec<ServerMessage>) -> u32 {
    messages
        .into_iter()
        .find_map(|message| match message {
            ServerMessage::NpcPrompt(prompt) => Some(prompt.token),
            _ => None,
        })
        .expect("the run's prompt precedes the GM reply")
}

fn mismatches(cases: &[(&str, bool)], prefix: &str, vars: &BTreeMap<String, i64>) -> Vec<String> {
    cases
        .iter()
        .enumerate()
        .filter(|(index, (_, expected))| vars.contains_key(&format!("{prefix}{index}")) != *expected)
        .map(|(_, (case, expected))| format!("{case} should be {expected}"))
        .collect()
}

/// A GM character of class 11 (whose line is class 1) with stat `wit` −4, 7 skill points on
/// page 1 and 254 character variables, one below the limit once the setup event adds `v`.
async fn seeded(world: &World) -> CharId {
    let account = world.account("StorySage", GmLevel::GameMaster).await;
    let store = world.storage();
    let created = store
        .create_character(NewCharacter {
            account_id: account,
            world: WORLD,
            slot: 0,
            name: "StorySage".to_owned(),
            nation: 1,
            race: 1,
            class: 11,
            appearance: vec![],
            state: CharacterState {
                zone: 1,
                position: [4.0, 0.0, 4.0],
                hp: 100,
                mp: 50,
                stats: vec![StatValue { id: 9, value: -4 }],
                skill_points: BTreeMap::from([(1, 7)]),
                ..CharacterState::default()
            },
        })
        .unwrap()
        .await
        .unwrap();
    let mut state = world.saved(created.id).await;
    state.events.vars = (0..254).map(|index| (format!("pad{index}"), 0)).collect();
    store
        .commit_event(EventCommit {
            character: created.id,
            world: WORLD,
            class: 11,
            state,
            item_log: Vec::new(),
            script_log: Vec::new(),
            world_vars: BTreeMap::new(),
            log_days: 90,
            clan_change: None,
        })
        .unwrap()
        .await
        .unwrap();
    created.id
}

/// NQS-022 `effect`, FXR-098 (Q-1714, Q-1718): the action sends `EventEffect { id, event }` with the
/// profile event's name on the run's character to its view (the character and a player beside it), and no
/// `EntityAction`.
#[tokio::test]
async fn nqs_022_the_effect_action_sends_event_effect_to_the_view() {
    let _timed = Timed::start("nqs_022_effect");
    let events = "[[event]]\nid=40\ndo=[{op='effect',event='procession',on='self'}]";
    let content = talk_content(events, "return {}", "", "")
        .file(
            "profile/profile.toml",
            "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['effects','looks','quests_party']",
        )
        .file("profile/effects.toml", "[events.procession]\nids=[7001, 3]\nchoice='nation'");
    let world = Talk::world(content).await;
    let sage = world
        .player(Seed::new("StorySage").at(4.0, 4.0).gm(GmLevel::GameMaster))
        .await;
    let watcher = world.player(Seed::new("Watcher").at(5.0, 4.0)).await;
    let mut talk = Talk::enter(world, "StorySage", sage).await;
    let (mut watcher_bot, watcher_id, _) = talk.world.join("Watcher", watcher).await;
    zone_barrier(&mut watcher_bot, watcher_id).await;

    let (result, before) = talk.gm("event 40").await;
    assert_eq!(result.text, "event completed", "{result:?}");
    let expected = EventEffect {
        id: talk.id,
        event: "procession".to_owned(),
    };
    let sent: Vec<_> = before
        .iter()
        .filter(|message| {
            matches!(
                message,
                ServerMessage::EventEffect(_) | ServerMessage::EntityAction(_)
            )
        })
        .collect();
    assert_eq!(sent, [&ServerMessage::EventEffect(expected.clone())]);
    let seen = message(&mut watcher_bot, |message| match message {
        ServerMessage::EventEffect(effect) => Some(effect),
        ServerMessage::EntityAction(action) => panic!("{action:?}"),
        _ => None,
    })
    .await;
    assert_eq!(seen, expected);
    drop(watcher_bot);
    talk.end().await;
}

/// NQS-021: each condition holds or fails at its bounds (also after a talk, a text answer and a
/// number answer); NQS-025: a `rule` condition.
#[tokio::test]
async fn nqs_021_025_every_condition_at_its_bounds() {
    let _timed = Timed::start("nqs_021_matrix");
    let world = Talk::world(matrix_content()).await;
    let character = seeded(&world).await;
    let mut talk = Talk::enter(world, "StorySage", character).await;
    run(&mut talk, "clock 1 1 1 23 0").await;
    assert_eq!(run(&mut talk, "event 899").await.0, "event completed");
    for driver in 0..CONDITION_CASES.len().div_ceil(60) {
        assert_eq!(
            run(&mut talk, &format!("event {}", 900 + driver)).await.0,
            "event completed"
        );
    }

    talk.talk(1);
    assert_eq!(talk.dialogue().await.text, "test.done");
    let prompt = prompt_token(run(&mut talk, "event 60").await.1);
    talk.bot
        .npc_prompt_answer(NpcPromptAnswer {
            token: prompt,
            number: None,
            text: Some("Abc".into()),
        })
        .unwrap();
    assert_eq!(talk.dialogue().await.text, "test.done");
    let prompt = prompt_token(run(&mut talk, "event 62").await.1);
    talk.number(prompt, 5);
    assert_eq!(talk.dialogue().await.text, "test.done");

    let vars = world_vars(&talk.world).await;
    let mut wrong = mismatches(CONDITION_CASES, "c", &vars);
    wrong.extend(mismatches(NPC_CASES, "npc", &vars));
    wrong.extend(mismatches(TEXT_CASES, "text", &vars));
    wrong.extend(mismatches(NUMBER_CASES, "number", &vars));
    assert!(wrong.is_empty(), "condition cases: {wrong:#?}");
    talk.end().await;
}

/// NQS-022: each action succeeds or fails as its row says, a failure running its `on_fail` event
/// and stopping; NQS-023: `stop` ends every caller, `run` falls to `else` and its caller
/// continues; NQS-025: a `rule` action, and a rule returning more than 64 actions fails.
#[tokio::test]
async fn nqs_022_023_025_every_action_at_its_bounds_and_control_flow() {
    let _timed = Timed::start("nqs_022_matrix");
    let world = Talk::world(matrix_content()).await;
    let character = seeded(&world).await;
    let mut talk = Talk::enter(world, "StorySage", character).await;
    run(&mut talk, "clock 1 1 1 23 0").await;
    // The items, money, variables and quest record the actions work on.
    assert_eq!(run(&mut talk, "event 899").await.0, "event completed");
    let mut dialogues = BTreeMap::new();
    let mut offers = Vec::new();
    let mut outcomes = Vec::new();
    // The runs of one character are serialised, so the commands go at once and each reply
    // follows its run's messages.
    for index in 0..ACTION_CASES.len() {
        talk.bot.gm_command(&format!("event {}", 1500 + index)).unwrap();
    }
    for index in 0..ACTION_CASES.len() {
        let mut messages = until(&mut talk.bot, |message| {
            matches!(message, ServerMessage::GmResult(_))
        })
        .await;
        let Some(ServerMessage::GmResult(result)) = messages.pop() else {
            unreachable!()
        };
        assert!(result.ok, "event {}: {result:?}", 1500 + index);
        let outcome = result.text;
        for message in messages {
            match message {
                ServerMessage::NpcDialog(dialogue) => {
                    dialogues.entry(index).or_insert(dialogue);
                }
                ServerMessage::ClassChangeOffer(offer) => offers.push((index, offer)),
                _ => {}
            }
        }
        outcomes.push(outcome);
    }
    let vars = world_vars(&talk.world).await;
    let wrong: Vec<_> = ACTION_CASES
        .iter()
        .zip(&outcomes)
        .enumerate()
        .filter(|(index, ((_, succeeds), outcome))| {
            let expected = if *succeeds {
                "event completed"
            } else {
                "event stopped"
            };
            vars.contains_key(&format!("a{index}")) != *succeeds
                || vars.contains_key(&format!("f{index}")) == *succeeds
                || outcome.as_str() != expected
        })
        .map(|(_, ((action, succeeds), outcome))| format!("{action} should succeed: {succeeds}, {outcome}"))
        .collect();
    assert!(wrong.is_empty(), "action cases: {wrong:#?}");

    // Without an NPC only `class_change` opens (Q-1527), naming no NPC and answering as
    // SKS-024's query: no class change rows here, so `none`.
    let class_case = ACTION_CASES
        .iter()
        .position(|(action, _)| action.contains("window='class_change'"))
        .unwrap();
    assert_eq!(
        offers,
        [(
            class_case,
            cs_bot::proto::ClassChangeOffer {
                npc: 0,
                code: cs_bot::proto::ClassChangeOfferCode::None,
                classes: Vec::new(),
            }
        )]
    );
    // A choice whose conditions fail is left out; the quest and step ride along. `sound` reaches
    // the client as written with every style; `close_after` only with popups.
    assert_eq!(
        dialogues
            .iter()
            .map(|(&index, dialogue)| (index, dialogue.sound, dialogue.close_after))
            .collect::<Vec<_>>(),
        DIALOGUE_CASES
    );
    let menu = dialogues.remove(&1).expect("menu dialogue");
    assert_eq!(
        menu.choices
            .iter()
            .map(|choice| choice.label.as_str())
            .collect::<Vec<_>>(),
        ["test.pick", "test.third"]
    );
    assert_eq!(menu.quest.map(|quest| (quest.quest, quest.step)), Some((41, 1)));
    let state = talk.stored().await;
    assert_eq!(state.money, 0);
    assert_eq!(state.events.vars.len(), 256);
    assert_eq!(state.events.vars.get("v"), Some(&-3));
    assert!(!state.events.vars.contains_key("n2"));
    let quests = &state.events.quests;
    assert_eq!(quests[&42].completions, 1);
    assert!(!quests.contains_key(&43) && !quests.contains_key(&41));
    assert_eq!((vars.get("w"), vars.get("ruled")), (Some(&-1), Some(&4)));

    // Control flow: stop, `run` with `else`, a stop inside a callee, and each `on_fail` form.
    for (event, expected) in [
        (1600, "event stopped"),
        (1601, "event completed"),
        (1604, "event stopped"),
        (1605, "event completed"),
        (1606, "event stopped"),
        (1607, "event stopped"),
        (1608, "event completed"),
    ] {
        assert_eq!(
            run(&mut talk, &format!("event {event}")).await.0,
            expected,
            "event {event}"
        );
    }
    let vars = world_vars(&talk.world).await;
    let flags: Vec<_> = vars.keys().filter(|name| name.starts_with("flow.")).collect();
    assert_eq!(flags, ["flow.after_else", "flow.continued", "flow.else"]);
    talk.end().await;
}
