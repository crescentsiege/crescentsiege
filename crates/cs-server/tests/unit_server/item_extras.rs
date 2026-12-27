//! Item and appearance extras (specs/4E-item-extras-server.md): form choices, the fortune draw,
//! the showcase, the openings without a session, and (in `seals`) the character seal, on the
//! running server. The ports of `tests/zone/item_extras.rs`'s socket tests, with stepped ticks
//! in place of the tick timer and the storage task in place of the database file.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{self, Write};
use std::sync::{Arc, Mutex as StdMutex};

use cs_bot::proto::{
    ClientMessage, FeatureWindow, FormChoiceClose, FormChoiceCloseReason, FormChoiceOpen, FormChoose,
    FortuneAccept, FortuneClose, FortuneCloseReason, FortuneDraw, FortuneOpen, InventoryReason, ItemCode,
    ItemResult, NpcWindow, PartyAnswer, PartyInvite, Pos, SkillCode,
};
use cs_storage::world::{WorldRequest, WorldResponse};
use cs_storage::{SECS_PER_DAY, SqliteStorage, Storage, password};
use tracing::instrument::WithSubscriber as _;
use tracing_subscriber::{Layer, filter::filter_fn, layer::SubscriberExt};

use super::npc_events::talk_content;
use super::*;

#[path = "item_extras/seal_checks.rs"]
mod seal_checks;
#[path = "item_extras/seal_locks.rs"]
mod seal_locks;
#[path = "item_extras/seals.rs"]
mod seals;

pub(super) const MENU: u32 = 7;
pub(super) const EVENT: u32 = 1;
pub(super) const FIRST: &str = "ExtrasSource";
pub(super) const OTHER: &str = "ExtrasTarget";
pub(super) const SCROLL: u32 = 502;
pub(super) const SEALED: u32 = 503;

const ITEMS: &str = "
[[row]]
id=501
name='test.item'
stack_max=10
durability_max=30
[[row]]
id=502
name='test.item'
stack_max=10
[[row]]
id=503
name='test.item'
stack_max=10
flags=['no_destroy']
";

const SKILLS: &str = "
[[row]]
id=601
name='test.menu'
aim='self'
affects='self'
[[row]]
id=602
name='test.pick'
aim='self'
affects='self'
item=501
item_count=3
cast_time=5
[[row]]
id=603
name='test.item'
aim='self'
affects='self'
mp_cost=200
item=501
item_count=10
cast_time=5
";

const EFFECTS: &str = "
[[row]]
skill=601
order=0
kind='choice'
choice_list=4
[[row]]
skill=602
order=0
kind='spell'
amount=1
[[row]]
skill=603
order=0
kind='spell'
amount=1
";

const EVENTS: &str = "
[[event]]
id=1
do=[{op='open',window='fortune',arg=0,on_fail=20}]
[[event]]
id=3
do=[{op='open',window='preview',arg=3},{op='open',window='char_seal',arg=0}]
[[event]]
id=4
do=[{op='showcase',item=501,durability=12,delay=0.75,text='test.item',args=['extra'],announce={kind='system',text='test.offer',to='zone'}}]
[[event]]
id=5
do=[{op='give_item',item=501,showcase=true}]
[[event]]
id=6
do=[
  {op='showcase',item=501,announce={kind='system',text='test.active',to='self'}},
  {op='showcase',item=501,announce={kind='system',text='test.second',to='nation'}},
  {op='showcase',item=501,announce={kind='system',text='test.third',to='party'}},
  {op='showcase',item=501,announce={kind='system',text='test.summary',to='world'}},
]
[[event]]
id=20
do=[{op='say',text='test.failed'}]
";

/// `menu_allowed`, `form_choice_allowed` and `item_gained` overridden (IXS-070): money 101
/// refuses menu 1's opening, money 102 its choices; form row 2 (tag 1) is never offered;
/// item 501 given by a script and every gain of 502 are announced to the character.
pub(super) const RULES: &str = "
return {
    menu_allowed=function(character,npc,menu,choice)
        if menu.id == 1 and character.money == 101 and choice == nil then
            return {code='requirements',detail={text='items.menu.open',args={'open'}}}
        end
        if menu.id == 1 and character.money == 102 and choice ~= nil then
            return {code='not_allowed',detail={text='items.menu.choice',args={'choice'}}}
        end
        return {code='ok'}
    end,
    form_choice_allowed=function(character,row)
        return row.tag ~= 1 and character.level >= 1
    end,
    item_gained=function(character,item,source)
        if item.id == 501 and source == 'script' then
            return {showcase=false,announce={kind='system',text='test.rules',to='self'}}
        end
        if item.id == 502 then
            return {showcase=false,announce={kind='system',text='test.gained.'..source..'.'..item.count,to='self'}}
        end
        return nil
    end,
}
";

const CLAN_DUTIES: &str = "
[[row]]
id=1
chief=true
permissions=['invite','remove','appoint','notice','disband','transfer','alliance','symbol','points_method','clan_war','donate']
[[row]]
id=2
permissions=['donate']
[[row]]
id=3
external=true
";

/// What a fixture's release changes.
pub(super) struct Options {
    fortune: bool,
    cast_on_end: bool,
    one_nation: bool,
    rules: String,
    slots: u8,
    social: Option<String>,
    areas: Option<String>,
    per_day: u8,
    fortunes: Option<(&'static str, &'static str)>,
    items: Option<String>,
    skills: Option<String>,
    equipment_slots: Option<String>,
}

impl Options {
    pub(super) fn new(fortune: bool, cast_on_end: bool, one_nation: bool) -> Self {
        Self {
            fortune,
            cast_on_end,
            one_nation,
            rules: RULES.to_owned(),
            slots: 3,
            social: None,
            areas: None,
            per_day: 1,
            fortunes: None,
            items: None,
            skills: None,
            equipment_slots: None,
        }
    }

    /// `fortune.per_day`.
    pub(super) fn per_day(mut self, per_day: u8) -> Self {
        self.per_day = per_day;
        self
    }

    /// The `fortunes` and `fortune_weights` tables in place of the one fortune.
    pub(super) fn fortunes(mut self, fortunes: &'static str, weights: &'static str) -> Self {
        self.fortunes = Some((fortunes, weights));
        self
    }

    /// The `items` table in place of [`ITEMS`].
    pub(super) fn items(mut self, items: &str) -> Self {
        self.items = Some(items.to_owned());
        self
    }

    /// The `skills` table in place of [`SKILLS`].
    pub(super) fn skills(mut self, skills: &str) -> Self {
        self.skills = Some(skills.to_owned());
        self
    }

    pub(super) fn rules(mut self, rules: &str) -> Self {
        self.rules = rules.to_owned();
        self
    }

    pub(super) fn slots(mut self, slots: u8) -> Self {
        self.slots = slots;
        self
    }

    pub(super) fn social(mut self, social: &str) -> Self {
        self.social = Some(social.to_owned());
        self
    }

    pub(super) fn areas(mut self, areas: &str) -> Self {
        self.areas = Some(areas.to_owned());
        self
    }

    /// The `equipment_slots` table in place of the default two hands.
    pub(super) fn equipment_slots(mut self, slots: &str) -> Self {
        self.equipment_slots = Some(slots.to_owned());
        self
    }
}

/// The release of `tests/zone/item_extras.rs`: [`talk_content`]'s NPCs (template 7 has menu
/// 1: fortune, preview, char_seal, a nested menu and the mall; template 1 opens the fortune by
/// event; templates 10 to 13 run the preview and seal openings and the showcases), form list 4
/// of 302 rows (row 2 tagged, row 3 at level 99, row 4 casting with item 502), fortune 1 (weight
/// 99, skill 603), the seal items 502 (seals) and 503 (holds), a seal cost of 9 and level 2.
fn extras_content(options: &Options) -> Content {
    let both = format!(
        "
[fortune]
enabled={}
cards=4
[char_seal]
enabled=true
seal_items=[502]
sealed_items=[503]
result=503
[showcase]
delay=0.25
",
        options.fortune
    );
    let server = format!(
        "
[form_choice]
timeout=1.0
[fortune]
per_day={}
timeout=10.0
cast_on_end={}
[char_seal]
min_level=2
cost=9
",
        options.per_day, options.cast_on_end
    );
    let characters = format!(
        "slots={}\none_nation_per_account={}",
        options.slots, options.one_nation
    );
    let parts = if options.social.is_some() { ",'social'" } else { "" };
    let manifest = format!(
        "name='synthetic'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['looks','quests_party','item_extras','item_extras_world','characters'{parts}]"
    );
    let forms = (1..=302).rev().fold(String::new(), |mut text, id| {
        let tag = u8::from(id == 2);
        let group = if id == 3 { 99 } else { 1 };
        let item = if id == 4 { "cast_item=502" } else { "" };
        writeln!(
            text,
            "[[row]]\nid={id}\nlist=4\nname='test.pick'\ngroup={group}\nskill=602\ntag={tag}\n{item}"
        )
        .unwrap();
        text
    });
    let mut content = talk_content(EVENTS, &options.rules, "", "")
        .file("profile/profile.toml", &manifest)
        .file("profile/characters.toml", &characters)
        .file("profile/item_extras.toml", &both)
        .file("profile/world/item_extras.toml", &server)
        .file("tables/form_choices.toml", &forms)
        .file("tables/items.toml", options.items.as_deref().unwrap_or(ITEMS))
        .file("tables/skills.toml", options.skills.as_deref().unwrap_or(SKILLS))
        .file("tables/skill_effects.toml", EFFECTS)
        .file(
            "tables/fortunes.toml",
            options.fortunes.map_or(
                "[[row]]\nid=1\ncard=1\nstars=8\ntitle='test.offer'\ntext='test.item'",
                |(fortunes, _)| fortunes,
            ),
        )
        .file(
            "tables/fortune_weights.toml",
            options
                .fortunes
                .map_or("[[row]]\nfortune=1\nweight=99\nskill=603", |(_, weights)| weights),
        )
        .file(
            "tables/fortune_cards.toml",
            "[[row]]\ncard=1\npicture='textures/rgba8_mips.ktx2'",
        )
        .file(
            "tables/npc_menus.toml",
            "[[row]]\nid=1\nchoices=[{control='fortune',action='fortune'},{control='preview',action='preview',arg=2},{control='seal',action='char_seal'},{control='nested',action='menu',arg=2},{control='mall',action='mall'}]\n[[row]]\nid=2\nchoices=[{control='close',action='close'}]",
        );
    if let Some(areas) = &options.areas {
        content = content.file("tables/inventory_areas.toml", areas);
    }
    if let Some(slots) = &options.equipment_slots {
        content = content.file("tables/equipment_slots.toml", slots);
    }
    if let Some(social) = &options.social {
        content = content
            .file("profile/social.toml", social)
            .file("tables/clan_duties.toml", CLAN_DUTIES);
    }
    content
}

pub(super) fn slot(item: u32, serial: u64, count: u32) -> InventorySlot {
    InventorySlot {
        place: ItemPlace { area: 1, index: 0 },
        item: ItemInstance {
            serial,
            item,
            count,
            durability: 25,
            state: 0,
            expires: None,
            props: Vec::new(),
        },
    }
}

/// Kestrel's two seal scrolls.
pub(super) fn scroll() -> (Pos, u64) {
    (Pos { area: 1, index: 0 }, (1 << 48) + 6000)
}

fn cheap_hash() -> password::PasswordHashConfig {
    password::PasswordHashConfig {
        memory_kib: 64,
        iterations: 1,
        ..password::PasswordHashConfig::default()
    }
}

/// The state every fixture character starts from: zone 1 at (4, 0, 4), alive.
pub(super) fn state(money: u64, inventory: Vec<InventorySlot>) -> CharacterState {
    CharacterState {
        zone: 1,
        position: [4.0, 0.0, 4.0],
        hp: 100,
        mp: 50,
        money,
        inventory: inventory.into(),
        ..CharacterState::default()
    }
}

/// Kestrel (account `ExtrasSource`, an administrator, money 100, two seal scrolls) as bot `a`;
/// Falcon (account `ExtrasTarget`) as bot `b`; Kestrel's offline Finch in slot 1 (level 3,
/// money 151, three of item 501, 5 skill points); the empty account `ExtrasRecovery`.
pub(super) struct Fixture {
    pub(super) world: World,
    pub(super) a: Bot,
    pub(super) b: Bot,
    pub(super) first: CharId,
    pub(super) other: CharId,
    pub(super) target: CharId,
    pub(super) actor: EntityId,
    pub(super) observer: EntityId,
    pub(super) npcs: BTreeMap<u32, EntityId>,
}

impl Fixture {
    pub(super) async fn new(fortune: bool, cast_on_end: bool, one_nation: bool) -> Self {
        Self::build(Options::new(fortune, cast_on_end, one_nation), |_, _| {}).await
    }

    /// Starts the server after `prepare` has seen the storage and the seeded characters
    /// (Kestrel, Falcon and Finch, in that order).
    pub(super) async fn build(
        options: Options,
        prepare: impl FnOnce(&SqliteStorage, [CharId; 3]) + Send + 'static,
    ) -> Self {
        let created = Arc::new(StdMutex::new([CharId(0); 3]));
        let out = created.clone();
        let one_nation = options.one_nation;
        let world = World::start_seeded(
            extras_content(&options),
            |config| config.worlds[0].simulation_seed = Some(891),
            move |db| {
                let hash = password::hash(PASSWORD, &cheap_hash()).unwrap();
                let source = db.create_account(FIRST, &hash)?;
                db.set_gm_level(source.id, GmLevel::Administrator)?;
                let target_account = db.create_account(OTHER, &hash)?;
                db.create_account("ExtrasRecovery", &hash)?;
                let character = |account, slot, name: &str, nation, state| NewCharacter {
                    account_id: account,
                    world: WORLD,
                    slot,
                    name: name.to_owned(),
                    nation,
                    race: 1,
                    class: 1,
                    appearance: vec![],
                    state,
                };
                let first = db
                    .create_character(&character(
                        source.id,
                        0,
                        "Kestrel",
                        1,
                        state(100, vec![slot(SCROLL, (1 << 48) + 6000, 2)]),
                    ))?
                    .id;
                let other = db
                    .create_character(&character(target_account.id, 0, "Falcon", 1, state(0, vec![])))?
                    .id;
                let target = db
                    .create_character(&character(
                        source.id,
                        1,
                        "Finch",
                        if one_nation { 2 } else { 1 },
                        CharacterState {
                            level: 3,
                            skill_points: BTreeMap::from([(1, 5)]),
                            ..state(151, vec![slot(501, (1 << 48) + 6001, 3)])
                        },
                    ))?
                    .id;
                prepare(db, [first, other, target]);
                *out.lock().unwrap() = [first, other, target];
                Ok(())
            },
        )
        .await;
        let [first, other, target] = *created.lock().unwrap();
        world
            .server()
            .set_fortune_time_for_test(50_000 * SECS_PER_DAY - 1);
        let (mut a, actor, joined) = world.join(FIRST, first).await;
        assert!(
            joined
                .seal_records
                .first()
                .is_some_and(|records| records.full && records.records.is_empty())
        );
        let npcs = joined.npcs().map(|spawn| (spawn.template, spawn.id)).collect();
        let (mut b, observer, _) = world.join(OTHER, other).await;
        // The logins' runs and item serials settle before the test starts.
        zone_barrier(&mut a, actor).await;
        zone_barrier(&mut b, observer).await;
        world.storage().list_accounts().unwrap().await.unwrap();
        Self {
            world,
            a,
            b,
            first,
            other,
            target,
            actor,
            observer,
            npcs,
        }
    }

    pub(super) async fn menu(&mut self, choice: u8) {
        self.a.interact(self.npcs[&MENU]).unwrap();
        receive(&mut self.a, |message| {
            matches!(message, ServerMessage::NpcMenu(_))
        })
        .await;
        self.a.npc_menu_choice(self.npcs[&MENU], 1, choice).unwrap();
    }

    pub(super) async fn form_open(&mut self) -> FormChoiceOpen {
        self.a.gm_command("cast 601").unwrap();
        receive(
            &mut self.a,
            |message| matches!(message, ServerMessage::SkillEffect(effect) if effect.skill == 601),
        )
        .await;
        let ServerMessage::FormChoiceOpen(open) = receive(&mut self.a, |message| {
            matches!(message, ServerMessage::FormChoiceOpen(_))
        })
        .await
        else {
            unreachable!()
        };
        open
    }

    pub(super) async fn fortune_open(&mut self) -> FortuneOpen {
        let ServerMessage::FortuneOpen(open) = receive(&mut self.a, |message| {
            matches!(message, ServerMessage::FortuneOpen(_))
        })
        .await
        else {
            unreachable!()
        };
        open
    }

    /// `seconds` of zone ticks, and one more tick.
    pub(super) async fn seconds(&self, seconds: u64) {
        let hz = u64::from(self.world.server().config().worlds[0].tick_rate_hz);
        self.world.tick_zone(WORLD, 1, seconds * hz + 1).await.unwrap();
    }

    pub(super) async fn end(self) {
        drop((self.a, self.b));
        self.world.end().await;
    }
}

/// The next message `pick` accepts, skipping the rest.
pub(super) async fn receive(bot: &mut Bot, pick: impl Fn(&ServerMessage) -> bool) -> ServerMessage {
    message(bot, |message| pick(&message).then_some(message)).await
}

pub(super) async fn item_result(bot: &mut Bot, seq: u16, expected: ItemCode) -> ItemResult {
    let ServerMessage::ItemResult(result) = receive(
        bot,
        |message| matches!(message, ServerMessage::ItemResult(result) if result.seq == seq),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(result.code, expected, "{result:?}");
    result
}

/// A GM command that must succeed.
pub(super) async fn gm_ok(bot: &mut Bot, line: &str) -> cs_bot::proto::GmResult {
    let result = gm_reply(bot, line).await;
    assert!(result.ok, "{line}: {result:?}");
    result
}

pub(super) async fn check_fortune_close(bot: &mut Bot, token: u32, reason: FortuneCloseReason) {
    let ServerMessage::FortuneClose(closed) =
        receive(bot, |message| matches!(message, ServerMessage::FortuneClose(_))).await
    else {
        unreachable!()
    };
    assert_eq!((closed.token, closed.reason), (token, reason));
}

/// The log lines of one tracing target, as the server's log file would hold them.
#[derive(Clone, Default)]
struct Audit(Arc<StdMutex<Vec<u8>>>);

impl Write for Audit {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Audit {
    fn subscriber(&self, target: &'static str) -> impl tracing::Subscriber + use<> {
        let writer = self.clone();
        tracing_subscriber::registry().with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .with_filter(filter_fn(move |metadata| metadata.target() == target)),
        )
    }

    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

/// IXS-001, IXS-002: a `choice` effect opens a session of its list's rows that
/// `form_choice_allowed` (IXS-070) allows, in id order, at most 256 (the rest left out and
/// logged); a second cast ends the open session with `replaced` and opens one with a new token.
#[tokio::test]
async fn ixs_001_002_choice_rows_are_filtered_ordered_truncated_and_replaced() {
    let _timed = Timed::start("ixs_001_002");
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::ixs_001_002_choice_rows_are_filtered_ordered_truncated_and_replaced"
    )) {
        return;
    }
    let audit = Audit::default();
    let mut f = Fixture::new(true, true, false)
        .with_subscriber(audit.subscriber("cs_server::zone::item_extras"))
        .await;
    let first = f.form_open().await;
    assert_eq!((first.list, first.skill, first.rows.len()), (4, 601, 256));
    assert_eq!(first.rows, (1..=257).filter(|&id| id != 2).collect::<Vec<_>>());
    assert!(
        audit
            .text()
            .contains("form choice list exceeded 256 offered rows"),
        "{}",
        audit.text()
    );
    f.a.gm_command("cast 601").unwrap();
    let ServerMessage::FormChoiceClose(closed) = receive(&mut f.a, |message| {
        matches!(message, ServerMessage::FormChoiceClose(_))
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(
        (closed.reason, closed.token),
        (FormChoiceCloseReason::Replaced, first.token)
    );
    let ServerMessage::FormChoiceOpen(next) = receive(&mut f.a, |message| {
        matches!(message, ServerMessage::FormChoiceOpen(_))
    })
    .await
    else {
        unreachable!()
    };
    assert_ne!(first.token, next.token);
    f.end().await;
}

/// IXS-003, SKS-036: a chosen row's skill aimed at the ground is cast at the chooser's own
/// position: its `SkillFire` carries that point.
#[tokio::test]
async fn ixs_003_a_ground_aimed_choice_skill_fires_at_the_choosers_position() {
    let _timed = Timed::start("ixs_003_ground_choice");
    let skills = SKILLS.replace(
        "id=602\nname='test.pick'\naim='self'\naffects='self'\n",
        "id=602\nname='test.pick'\naim='ground'\naffects='enemies'\nrange_mode='unlimited'\n",
    );
    assert_ne!(skills, SKILLS);
    let mut f = Fixture::build(Options::new(true, true, false).skills(&skills), |_, _| {}).await;
    let open = f.form_open().await;
    f.a.form_choose(FormChoose {
        seq: 5,
        token: open.token,
        row: 4,
    })
    .unwrap();
    let ServerMessage::SkillFire(fire) = receive(
        &mut f.a,
        |message| matches!(message, ServerMessage::SkillFire(fire) if fire.skill == 602),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(fire.point, Some([4.0, 0.0, 4.0]));
    item_result(&mut f.a, 5, ItemCode::Ok).await;
    f.end().await;
}

/// IXS-003: `FormChoose`'s refusals in order (a stale token, a row not offered, a row above the
/// level); a cast whose cost cannot be paid answers `SkillFailed` without a seq and `ItemResult
/// { failed }` and keeps the session; a row with `cast_item` casts with that item, without cast
/// time and seq, its skill messages before `ItemResult { ok }`. IXS-001: `cast_item` replaces the
/// skill's item cost. IXS-004: `form_choice.timeout` ends a session with `timeout`.
#[tokio::test]
async fn ixs_001_003_004_choice_refusals_cost_override_and_timeout() {
    let _timed = Timed::start("ixs_003_004");
    let mut f = Fixture::new(true, true, false).await;
    let open = f.form_open().await;
    for (seq, token, row, code) in [
        (1, open.token + 1, 1, ItemCode::Stale),
        (2, open.token, 2, ItemCode::NotAllowed),
        (3, open.token, 3, ItemCode::Requirements),
    ] {
        f.a.form_choose(FormChoose { seq, token, row }).unwrap();
        item_result(&mut f.a, seq, code).await;
    }
    f.a.form_choose(FormChoose {
        seq: 4,
        token: open.token,
        row: 1,
    })
    .unwrap();
    let ServerMessage::SkillFailed(failed) = receive(&mut f.a, |message| {
        matches!(message, ServerMessage::SkillFailed(_))
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!((failed.seq, failed.code), (None, SkillCode::NoItem));
    item_result(&mut f.a, 4, ItemCode::Failed).await;
    // The session is still open: the next choice on its token casts.
    f.a.form_choose(FormChoose {
        seq: 5,
        token: open.token,
        row: 4,
    })
    .unwrap();
    // Everything up to the choice's result: the cast without cast time and seq, its effect,
    // and the scroll debit of one unit, before `ItemResult { ok }`.
    let mut seen = Vec::new();
    timeout(WATCHDOG, async {
        loop {
            let message = f.a.recv().await.unwrap();
            let done = matches!(&message, ServerMessage::ItemResult(result) if result.seq == 5);
            seen.push(message);
            if done {
                break;
            }
        }
    })
    .await
    .unwrap();
    let ServerMessage::ItemResult(done) = seen.last().unwrap() else {
        unreachable!()
    };
    assert_eq!(done.code, ItemCode::Ok);
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::SkillCastStart(_))),
        "{seen:?}"
    );
    let fire = seen
        .iter()
        .find_map(|message| match message {
            ServerMessage::SkillFire(fire) => Some(fire),
            _ => None,
        })
        .expect("the form skill fires");
    assert_eq!((fire.seq, fire.item, fire.skill), (None, Some(SCROLL), 602));
    assert!(
        seen.iter()
            .any(|message| matches!(message, ServerMessage::SkillEffect(effect) if effect.skill == 602)),
        "{seen:?}"
    );
    // The scroll paid for the cast: one of two is left (`cast_item` replaces 602's three of 501).
    let left = seen.iter().find_map(|message| match message {
        ServerMessage::InventoryUpdate(update) => update
            .changes
            .iter()
            .find_map(|change| change.inst.as_ref().filter(|item| item.item == SCROLL))
            .map(|item| item.count),
        _ => None,
    });
    assert_eq!(left, Some(1), "{seen:?}");
    // A success ends the session.
    f.a.form_choose(FormChoose {
        seq: 6,
        token: open.token,
        row: 4,
    })
    .unwrap();
    item_result(&mut f.a, 6, ItemCode::Stale).await;

    let open = f.form_open().await;
    // Half the timeout on, the session is still open: a row it does not offer is `not_allowed`.
    let hz = u64::from(f.world.server().config().worlds[0].tick_rate_hz);
    f.world.tick_zone(WORLD, 1, hz / 2).await.unwrap();
    f.a.form_choose(FormChoose {
        seq: 7,
        token: open.token,
        row: 60_000,
    })
    .unwrap();
    item_result(&mut f.a, 7, ItemCode::NotAllowed).await;
    f.seconds(1).await;
    let ServerMessage::FormChoiceClose(closed) = receive(&mut f.a, |message| {
        matches!(message, ServerMessage::FormChoiceClose(_))
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(
        (closed.reason, closed.token),
        (FormChoiceCloseReason::Timeout, open.token)
    );
    f.end().await;
}

/// A `FormChoose` on an ended session's token is `stale`, and no `FormChoiceClose` came before it.
async fn choice_ended_silently(bot: &mut Bot, token: u32, seq: u16) {
    bot.form_choose(FormChoose { seq, token, row: 1 }).unwrap();
    let message = receive(bot, |message| {
        matches!(message, ServerMessage::FormChoiceClose(_))
            || matches!(message, ServerMessage::ItemResult(result) if result.seq == seq)
    })
    .await;
    assert!(
        matches!(&message, ServerMessage::ItemResult(result) if result.code == ItemCode::Stale),
        "the session ended with a reply or the choice was not stale: {message:?}"
    );
}

/// IXS-004: `FormChoiceClose` from the client ends the session without a reply, and a zone
/// change and a logout end it silently.
#[tokio::test]
async fn ixs_004_client_close_zone_change_and_logout_end_the_choice_silently() {
    let _timed = Timed::start("ixs_004");
    let mut f = Fixture::new(true, false, false).await;
    let open = f.form_open().await;
    f.a.form_choice_close(FormChoiceClose {
        token: open.token,
        reason: FormChoiceCloseReason::Closed,
    })
    .unwrap();
    choice_ended_silently(&mut f.a, open.token, 1).await;

    let open = f.form_open().await;
    f.a.gm_command("zone 2").unwrap();
    let message = receive(&mut f.a, |message| {
        matches!(
            message,
            ServerMessage::ZoneChange(_) | ServerMessage::FormChoiceClose(_)
        )
    })
    .await;
    let ServerMessage::ZoneChange(change) = message else {
        panic!("the zone change ended the session with a reply: {message:?}")
    };
    f.a.zone_ready(change.zone).await.unwrap();
    choice_ended_silently(&mut f.a, open.token, 2).await;

    let open = f.form_open().await;
    f.a.send(ClientMessage::ReturnToCharacterSelect(
        cs_bot::proto::ReturnToCharacterSelect {},
    ))
    .unwrap();
    let message = receive(&mut f.a, |message| {
        matches!(
            message,
            ServerMessage::CharacterList(_) | ServerMessage::FormChoiceClose(_)
        )
    })
    .await;
    assert!(
        matches!(message, ServerMessage::CharacterList(_)),
        "logout ended the session with a reply: {message:?}"
    );
    let enter = f.a.select_character(f.first.0).await.unwrap();
    f.a.zone_ready(enter.zone).await.unwrap();
    choice_ended_silently(&mut f.a, open.token, 3).await;
    f.end().await;
}

/// IXS-004 with NQS-104: a warp within the zone is no zone change, so it leaves an open choice
/// open. The warp NPC's one warp (91, to this zone) fires at once with `WarpResult { ok }`, and
/// the choice made after it still casts and is answered `ok`, not `stale`.
#[tokio::test]
async fn ixs_004_a_warp_within_the_zone_keeps_the_choice_open() {
    let _timed = Timed::start("ixs_004_same_zone_warp");
    let mut f = Fixture::new(true, true, false).await;
    let open = f.form_open().await;
    f.a.interact(f.npcs[&6]).unwrap();
    let ServerMessage::WarpResult(warped) = receive(&mut f.a, |message| {
        matches!(
            message,
            ServerMessage::WarpResult(_) | ServerMessage::FormChoiceClose(_)
        )
    })
    .await
    else {
        panic!("the warp ended the choice with a reply")
    };
    assert_eq!(
        (warped.id, warped.code),
        (91, cs_bot::proto::WarpCode::Ok),
        "{warped:?}"
    );
    f.a.form_choose(FormChoose {
        seq: 1,
        token: open.token,
        row: 4,
    })
    .unwrap();
    item_result(&mut f.a, 1, ItemCode::Ok).await;
    f.end().await;
}

/// IXS-011: the menu action `fortune` opens a session for the NPC with `fortune.cards`;
/// IXS-012's order (an accept before the draw is `wrong_state`, a pick out of range
/// `not_allowed`, a second draw `wrong_state`); IXS-013: the accept casts the fortune's skill
/// without its costs (603 needs 200 mp and ten of 501) and without a seq before `ok`;
/// `fortune.per_day` 1 refuses a second opening the same day with `{ not_allowed,
/// items.fortune.used }` (IXS-011, IXS-015) and allows one after UTC midnight, here by the
/// event action; IXS-014: a client close of a drawn, unaccepted fortune casts it with
/// `cast_on_end`.
#[tokio::test]
async fn ixs_011_013_014_015_open_draw_accept_close_and_roll_day() {
    let _timed = Timed::start("ixs_011_015");
    let mut f = Fixture::new(true, true, false).await;
    f.menu(0).await;
    let open = f.fortune_open().await;
    assert_eq!((open.npc, open.cards), (Some(f.npcs[&MENU]), 4));
    f.a.fortune_accept(FortuneAccept {
        seq: 1,
        token: open.token,
    })
    .unwrap();
    item_result(&mut f.a, 1, ItemCode::WrongState).await;
    f.a.fortune_draw(FortuneDraw {
        seq: 2,
        token: open.token,
        pick: 4,
    })
    .unwrap();
    item_result(&mut f.a, 2, ItemCode::NotAllowed).await;
    f.a.fortune_draw(FortuneDraw {
        seq: 3,
        token: open.token,
        pick: 0,
    })
    .unwrap();
    let ServerMessage::FortuneCard(card) = receive(&mut f.a, |message| {
        matches!(message, ServerMessage::FortuneCard(_))
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!((card.token, card.fortune), (open.token, 1));
    item_result(&mut f.a, 3, ItemCode::Ok).await;
    f.a.fortune_draw(FortuneDraw {
        seq: 4,
        token: open.token,
        pick: 0,
    })
    .unwrap();
    item_result(&mut f.a, 4, ItemCode::WrongState).await;
    f.a.fortune_accept(FortuneAccept {
        seq: 5,
        token: open.token,
    })
    .unwrap();
    let message = receive(&mut f.a, |message| {
        matches!(
            message,
            ServerMessage::SkillFire(_) | ServerMessage::SkillFailed(_) | ServerMessage::ItemResult(_)
        )
    })
    .await;
    assert!(
        matches!(&message, ServerMessage::SkillFire(fire) if fire.skill == 603 && fire.seq.is_none()),
        "{message:?}"
    );
    item_result(&mut f.a, 5, ItemCode::Ok).await;
    // The accept ended the session.
    f.a.fortune_accept(FortuneAccept {
        seq: 7,
        token: open.token,
    })
    .unwrap();
    item_result(&mut f.a, 7, ItemCode::Stale).await;

    f.menu(0).await;
    let ServerMessage::NpcWindowClose(refused) = receive(
        &mut f.a,
        |message| matches!(message, ServerMessage::NpcWindowClose(closed) if closed.code.is_some()),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(
        (refused.window, refused.code),
        (NpcWindow::Menu, Some(ItemCode::NotAllowed))
    );
    assert_eq!(refused.detail.unwrap().text, "items.fortune.used");
    f.world.server().set_fortune_time_for_test(50_000 * SECS_PER_DAY);
    f.a.interact(f.npcs[&EVENT]).unwrap();
    let open = f.fortune_open().await;
    f.a.fortune_draw(FortuneDraw {
        seq: 6,
        token: open.token,
        pick: 0,
    })
    .unwrap();
    item_result(&mut f.a, 6, ItemCode::Ok).await;
    f.a.fortune_close(FortuneClose {
        token: open.token,
        reason: FortuneCloseReason::Closed,
    })
    .unwrap();
    receive(
        &mut f.a,
        |message| matches!(message, ServerMessage::SkillFire(fire) if fire.skill == 603),
    )
    .await;
    f.end().await;
}

/// IXS-014: a logout ends a drawn, unaccepted fortune silently, and with `cast_on_end` its skill
/// is cast while the character is still in the world: an observer sees the cast before the leave.
#[tokio::test]
async fn ixs_014_a_logout_casts_a_drawn_fortune_before_the_character_leaves() {
    let _timed = Timed::start("ixs_014_logout");
    let mut f = Fixture::new(true, true, false).await;
    f.menu(0).await;
    let open = f.fortune_open().await;
    f.a.fortune_draw(FortuneDraw {
        seq: 1,
        token: open.token,
        pick: 0,
    })
    .unwrap();
    item_result(&mut f.a, 1, ItemCode::Ok).await;
    f.a.send(ClientMessage::ReturnToCharacterSelect(
        cs_bot::proto::ReturnToCharacterSelect {},
    ))
    .unwrap();
    let actor = f.actor;
    let message = receive(&mut f.b, |message| match message {
        ServerMessage::SkillFire(fire) => fire.caster == actor,
        ServerMessage::EntityDespawn(despawn) => despawn.id == actor,
        _ => false,
    })
    .await;
    assert!(
        matches!(&message, ServerMessage::SkillFire(fire) if fire.skill == 603 && fire.seq.is_none()),
        "{message:?}"
    );
    let message = receive(&mut f.a, |message| {
        matches!(
            message,
            ServerMessage::CharacterList(_) | ServerMessage::FortuneClose(_)
        )
    })
    .await;
    assert!(
        matches!(message, ServerMessage::CharacterList(_)),
        "logout ended the fortune with a reply: {message:?}"
    );
    f.end().await;
}

/// IXS-014: a zone change ends a drawn, unaccepted fortune silently (no `FortuneClose`), and with
/// `cast_on_end` its skill is cast in the zone the character arrives in; the old token is stale.
#[tokio::test]
async fn ixs_014_a_zone_change_ends_a_drawn_fortune_silently_and_casts_it_on_arrival() {
    let _timed = Timed::start("ixs_014_zone_change");
    let mut f = Fixture::new(true, true, false).await;
    f.menu(0).await;
    let open = f.fortune_open().await;
    f.a.fortune_draw(FortuneDraw {
        seq: 1,
        token: open.token,
        pick: 0,
    })
    .unwrap();
    item_result(&mut f.a, 1, ItemCode::Ok).await;
    f.a.gm_command("zone 2").unwrap();
    let message = receive(&mut f.a, |message| {
        matches!(
            message,
            ServerMessage::ZoneChange(_) | ServerMessage::FortuneClose(_) | ServerMessage::SkillFire(_)
        )
    })
    .await;
    let ServerMessage::ZoneChange(change) = message else {
        panic!("the zone change ended the fortune with a reply: {message:?}")
    };
    f.a.zone_ready(change.zone).await.unwrap();
    let hz = u64::from(f.world.server().config().worlds[0].tick_rate_hz);
    f.world.tick_zone(WORLD, 2, hz + 1).await.unwrap();
    receive(
        &mut f.a,
        |message| matches!(message, ServerMessage::SkillFire(fire) if fire.skill == 603),
    )
    .await;
    f.a.fortune_accept(FortuneAccept {
        seq: 2,
        token: open.token,
    })
    .unwrap();
    item_result(&mut f.a, 2, ItemCode::Stale).await;
    f.end().await;
}

/// IXS-011 and IXS-012: with `fortune.per_day` 0 draws are not limited, and a draw follows the
/// weights: fortune 1 weighs 0, so every card is fortune 2.
#[tokio::test]
async fn ixs_011_012_per_day_zero_is_unlimited_and_a_weightless_fortune_is_never_drawn() {
    let _timed = Timed::start("ixs_011_012_unlimited");
    let options = Options::new(true, true, false).per_day(0).fortunes(
        "[[row]]\nid=1\ncard=1\nstars=8\ntitle='test.offer'\ntext='test.item'\n[[row]]\nid=2\ncard=1\nstars=3\ntitle='test.offer'\ntext='test.item'",
        "[[row]]\nfortune=1\nweight=0\nskill=603\n[[row]]\nfortune=2\nweight=5\nskill=603",
    );
    let mut f = Fixture::build(options, |_, _| {}).await;
    for seq in [1, 2, 3] {
        f.menu(0).await;
        let open = f.fortune_open().await;
        f.a.fortune_draw(FortuneDraw {
            seq,
            token: open.token,
            pick: 0,
        })
        .unwrap();
        let ServerMessage::FortuneCard(card) = receive(&mut f.a, |message| {
            matches!(message, ServerMessage::FortuneCard(_))
        })
        .await
        else {
            unreachable!()
        };
        assert_eq!(card.fortune, 2);
        item_result(&mut f.a, seq, ItemCode::Ok).await;
        f.a.fortune_accept(FortuneAccept {
            seq: seq + 10,
            token: open.token,
        })
        .unwrap();
        item_result(&mut f.a, seq + 10, ItemCode::Ok).await;
    }
    f.end().await;
}

/// IXS-012, IXS-015: the durable count decides. A draw recorded for the character after its
/// session loaded the day's count (here written straight to storage) leaves the zone's own check
/// passing, but the write refuses the draw `{ not_allowed, items.fortune.used }` and no card is
/// sent.
#[tokio::test]
async fn ixs_012_015_a_draw_over_the_stored_daily_count_is_refused_used() {
    let _timed = Timed::start("ixs_012_015_stored_limit");
    let mut f = Fixture::new(true, true, false).await;
    let time = 50_000 * SECS_PER_DAY + 100;
    f.world.server().set_fortune_time_for_test(time);
    let recorded = f
        .world
        .storage()
        .world_request(WorldRequest::RecordFortune {
            character: f.first,
            time,
            fortune: 1,
            limit: 1,
        })
        .unwrap()
        .await
        .unwrap();
    assert!(matches!(recorded, WorldResponse::FortuneCount(1)), "{recorded:?}");
    f.menu(0).await;
    let open = f.fortune_open().await;
    f.a.fortune_draw(FortuneDraw {
        seq: 1,
        token: open.token,
        pick: 0,
    })
    .unwrap();
    let refused = item_result(&mut f.a, 1, ItemCode::NotAllowed).await;
    assert_eq!(refused.detail.unwrap().text, "items.fortune.used");
    // Nothing was drawn: a second draw in the same session is refused the same way, not
    // `wrong_state`.
    f.a.fortune_draw(FortuneDraw {
        seq: 2,
        token: open.token,
        pick: 0,
    })
    .unwrap();
    item_result(&mut f.a, 2, ItemCode::NotAllowed).await;
    f.end().await;
}

/// IXS-011: with `fortune.enabled` false the menu choice answers `NpcWindowClose { menu,
/// unavailable }` and the event action fails into its `on_fail` branch.
#[tokio::test]
async fn ixs_011_disabled_fortune_refuses_menu_and_event() {
    let _timed = Timed::start("ixs_011_disabled");
    let mut f = Fixture::new(false, true, false).await;
    f.menu(0).await;
    let ServerMessage::NpcWindowClose(closed) = receive(
        &mut f.a,
        |message| matches!(message, ServerMessage::NpcWindowClose(closed) if closed.code.is_some()),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(
        (closed.window, closed.code),
        (NpcWindow::Menu, Some(ItemCode::Unavailable))
    );
    f.a.interact(f.npcs[&EVENT]).unwrap();
    let message = receive(&mut f.a, |message| {
        matches!(
            message,
            ServerMessage::NpcDialog(_) | ServerMessage::FortuneOpen(_)
        )
    })
    .await;
    assert!(
        matches!(&message, ServerMessage::NpcDialog(dialogue) if dialogue.text == "test.failed"),
        "{message:?}"
    );
    f.end().await;
}

/// IXS-014: walking out of the NPC's range ends the session with `too_far`, another NPC window
/// with `closed`, `fortune.timeout` with `timeout`; without `cast_on_end` a drawn fortune closed
/// by the client is lost; death ends the form choice (IXS-004, `dead`) and the fortune (`dead`),
/// and an accept afterwards is refused.
#[tokio::test]
async fn ixs_004_014_npc_range_timeout_replacement_and_death() {
    let _timed = Timed::start("ixs_014");
    let mut f = Fixture::new(true, false, false).await;
    f.menu(0).await;
    let first = f.fortune_open().await;
    gm_ok(&mut f.a, "goto 1 16 4").await;
    f.seconds(1).await;
    check_fortune_close(&mut f.a, first.token, FortuneCloseReason::TooFar).await;
    gm_ok(&mut f.a, "goto 1 4 4").await;

    f.menu(0).await;
    let second = f.fortune_open().await;
    f.a.interact(f.npcs[&MENU]).unwrap();
    check_fortune_close(&mut f.a, second.token, FortuneCloseReason::Closed).await;
    receive(&mut f.a, |message| matches!(message, ServerMessage::NpcMenu(_))).await;
    f.a.npc_menu_choice(f.npcs[&MENU], 1, 0).unwrap();
    let third = f.fortune_open().await;
    f.seconds(10).await;
    check_fortune_close(&mut f.a, third.token, FortuneCloseReason::Timeout).await;

    f.menu(0).await;
    let fourth = f.fortune_open().await;
    f.a.fortune_draw(FortuneDraw {
        seq: 1,
        token: fourth.token,
        pick: 0,
    })
    .unwrap();
    item_result(&mut f.a, 1, ItemCode::Ok).await;
    f.a.fortune_close(FortuneClose {
        token: fourth.token,
        reason: FortuneCloseReason::Closed,
    })
    .unwrap();
    let seen = session_barrier(&mut f.a).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::SkillFire(fire) if fire.skill == 603)),
        "{seen:?}"
    );
    f.world.server().set_fortune_time_for_test(50_000 * SECS_PER_DAY);
    f.menu(0).await;
    let on_death = f.fortune_open().await;
    f.a.fortune_draw(FortuneDraw {
        seq: 3,
        token: on_death.token,
        pick: 0,
    })
    .unwrap();
    item_result(&mut f.a, 3, ItemCode::Ok).await;
    let choice = f.form_open().await;
    f.a.gm_command("kill Kestrel").unwrap();
    let ServerMessage::FormChoiceClose(closed) = receive(&mut f.a, |message| {
        matches!(message, ServerMessage::FormChoiceClose(_))
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(
        (closed.token, closed.reason),
        (choice.token, FormChoiceCloseReason::Dead)
    );
    check_fortune_close(&mut f.a, on_death.token, FortuneCloseReason::Dead).await;
    f.a.fortune_accept(FortuneAccept {
        seq: 2,
        token: on_death.token,
    })
    .unwrap();
    item_result(&mut f.a, 2, ItemCode::Dead).await;
    f.end().await;
}

/// MCS-081 with IXS-011, IXS-030 and IXS-031: `menu_allowed` refuses menu 1's opening and each
/// of its choices (fortune, preview, char_seal, a nested menu, the mall) with its code and
/// detail; nothing opens.
#[tokio::test]
async fn ixs_030_031_menu_rules_cover_item_extras_and_market_actions() {
    let _timed = Timed::start("ixs_030_031_menu");
    let mut f = Fixture::new(false, true, false).await;
    let npc = f.npcs[&MENU];
    gm_ok(&mut f.a, "money 101").await;
    f.a.interact(npc).unwrap();
    let reply = receive(&mut f.a, |message| {
        matches!(
            message,
            ServerMessage::NpcWindowClose(_) | ServerMessage::NpcMenu(_)
        )
    })
    .await;
    assert!(
        matches!(&reply, ServerMessage::NpcWindowClose(closed)
        if closed.npc == npc && closed.window == NpcWindow::Menu && closed.code == Some(ItemCode::Requirements)
        && closed.detail.as_ref().is_some_and(|detail| detail.text == "items.menu.open")),
        "{reply:?}"
    );

    gm_ok(&mut f.a, "money 102").await;
    for choice in 0..5 {
        f.menu(choice).await;
        let reply = receive(&mut f.a, |message| {
            matches!(
                message,
                ServerMessage::NpcWindowClose(_)
                    | ServerMessage::NpcMenu(_)
                    | ServerMessage::FortuneOpen(_)
                    | ServerMessage::FeatureOpen(_)
                    | ServerMessage::MallOpen(_)
            )
        })
        .await;
        assert!(
            matches!(&reply, ServerMessage::NpcWindowClose(closed)
            if closed.npc == npc && closed.window == NpcWindow::Menu && closed.code == Some(ItemCode::NotAllowed)
            && closed.detail.as_ref().is_some_and(|detail| detail.text == "items.menu.choice")),
            "choice {choice}, {reply:?}"
        );
    }
    f.end().await;
}

/// Q-1721: a showcase announcement's `Args`, `{name}` then `{item}` as IXS-020 declares them.
fn showcase_args(name: &str, item: &str) -> Vec<String> {
    declared_args::args(declared_args::SHOWCASE, &[("item", item), ("name", name)])
}

/// IXS-020, IXS-022: an announcement's `{item}` is the item's display name as a string id (`@`
/// and the name); a name that fills an arg's 64 bytes exactly is still announced.
#[tokio::test]
async fn ixs_020_022_an_item_name_filling_the_arg_is_announced() {
    let _timed = Timed::start("ixs_020_022_long_name");
    let long = format!("test.{}", "n".repeat(58));
    let items = ITEMS.replacen("id=502\nname='test.item'", &format!("id=502\nname='{long}'"), 1);
    let mut f = Fixture::build(Options::new(true, true, false).items(&items), |_, _| {}).await;
    gm_ok(&mut f.a, "give 502 1 Falcon").await;
    let ServerMessage::Notice(notice) = receive(&mut f.b, gained_notice).await else {
        unreachable!()
    };
    let item = format!("@{long}");
    assert_eq!(item.len(), 64);
    assert_eq!(notice.args, showcase_args("Falcon", &item));
    f.end().await;
}

/// IXS-030: the menu action `preview` and the event `open` answer `FeatureOpen { preview, arg }`;
/// IXS-031: the event `open` with `char_seal` answers `FeatureOpen { char_seal }`, and the menu
/// action sends nothing; IXS-020: the `showcase` action with item, durability, delay, text and
/// args, announced to the zone; IXS-021: `give_item` with `showcase` sends the given instance's
/// showcase after its `InventoryUpdate`; IXS-022: `item_gained` (IXS-070) announces the script's
/// gain; IXS-020: bare showcases announced to self, nation, party and world with the
/// character's name and the item's display name (in that declared order, Q-1721), reaching only
/// those scopes.
#[tokio::test]
async fn ixs_020_021_022_030_031_showcase_event_award_rule_and_sessionless_openings() {
    let _timed = Timed::start("ixs_020_031");
    let mut f = Fixture::new(true, true, false).await;
    f.menu(1).await;
    let ServerMessage::FeatureOpen(open) = receive(&mut f.a, |message| {
        matches!(message, ServerMessage::FeatureOpen(_))
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(
        (open.window, open.arg, open.npc),
        (FeatureWindow::Preview, 2, Some(f.npcs[&MENU]))
    );
    // The menu's `char_seal` choice is the client's alone.
    f.menu(2).await;
    let seen = zone_barrier(&mut f.a, f.actor).await;
    assert!(
        !seen.iter().any(|message| matches!(
            message,
            ServerMessage::FeatureOpen(_) | ServerMessage::NpcWindowClose(_)
        )),
        "{seen:?}"
    );
    f.a.interact(f.npcs[&10]).unwrap();
    for (window, arg) in [(FeatureWindow::Preview, 3), (FeatureWindow::CharSeal, 0)] {
        let ServerMessage::FeatureOpen(open) = receive(&mut f.a, |message| {
            matches!(message, ServerMessage::FeatureOpen(_))
        })
        .await
        else {
            unreachable!()
        };
        assert_eq!((open.window, open.arg), (window, arg));
    }
    f.a.interact(f.npcs[&11]).unwrap();
    let ServerMessage::ItemShowcase(show) = receive(&mut f.a, |message| {
        matches!(message, ServerMessage::ItemShowcase(_))
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!((show.item, show.durability, show.delay), (501, Some(12), 0.75));
    assert_eq!(show.text.unwrap().args, ["extra"]);
    let ServerMessage::Notice(notice) = receive(&mut f.b, |message| matches!(message, ServerMessage::Notice(notice) if notice.text.as_deref() == Some("test.offer"))).await else { unreachable!() };
    assert_eq!(notice.args, showcase_args("Kestrel", "@test.item"));
    f.a.interact(f.npcs[&12]).unwrap();
    receive(&mut f.a, |message| matches!(message, ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Script)).await;
    let ServerMessage::ItemShowcase(show) = receive(&mut f.a, |message| {
        matches!(message, ServerMessage::ItemShowcase(_))
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(
        (show.item, show.durability, show.delay, show.text),
        (501, Some(30), 0.25, None)
    );
    let ServerMessage::Notice(notice) = receive(&mut f.a, |message| matches!(message, ServerMessage::Notice(notice) if notice.text.as_deref() == Some("test.rules"))).await else { unreachable!() };
    assert_eq!(notice.args, showcase_args("Kestrel", "@test.item"));
    f.a.party_invite(PartyInvite {
        name: "Falcon".into(),
    })
    .unwrap();
    let ServerMessage::PartyInvited(invited) = receive(&mut f.b, |message| {
        matches!(message, ServerMessage::PartyInvited(_))
    })
    .await
    else {
        unreachable!()
    };
    f.b.party_answer(PartyAnswer {
        from: invited.from,
        accept: true,
        blocked: false,
    })
    .unwrap();
    receive(&mut f.b, |message| matches!(message, ServerMessage::PartyInfo(_))).await;

    f.a.interact(f.npcs[&13]).unwrap();
    for label in ["test.active", "test.second", "test.third", "test.summary"] {
        let ServerMessage::ItemShowcase(show) = receive(&mut f.a, |message| {
            matches!(message, ServerMessage::ItemShowcase(_))
        })
        .await
        else {
            unreachable!()
        };
        assert_eq!((show.item, show.text, show.delay), (501, None, 0.25));
        let ServerMessage::Notice(notice) = receive(&mut f.a, |message| matches!(message, ServerMessage::Notice(notice) if notice.text.as_deref() == Some(label))).await else { unreachable!() };
        assert_eq!(notice.args, showcase_args("Kestrel", "@test.item"));
    }
    for label in ["test.second", "test.third", "test.summary"] {
        receive(&mut f.b, |message| {
            assert!(!matches!(message, ServerMessage::Notice(notice) if notice.text.as_deref() == Some("test.active")));
            matches!(message, ServerMessage::Notice(notice) if notice.text.as_deref() == Some(label))
        }).await;
    }
    f.end().await;
}

fn gained_notice(message: &ServerMessage) -> bool {
    matches!(message, ServerMessage::Notice(notice)
        if notice.text.as_deref().is_some_and(|text| text.starts_with("test.gained.")))
}

async fn gained(bot: &mut Bot) -> String {
    let ServerMessage::Notice(notice) = receive(bot, gained_notice).await else {
        unreachable!()
    };
    notice.text.unwrap()
}

/// IXS-022: `item_gained` runs for a GM's gift and a received trade with `source` the update's
/// reason and `count` the number gained this time, also when it joined an existing stack; a move
/// within the character's own places, a deposit and a storage withdrawal are no gain.
#[tokio::test]
async fn ixs_022_item_gained_counts_gm_and_trade_gains_but_not_own_moves() {
    use cs_bot::proto::{ItemMove, TradeOffer, TradePhase};
    let _timed = Timed::start("ixs_022");
    let mut f = Fixture::new(true, true, false).await;
    let (at, serial) = scroll();
    // The gift's update and announcement may come before or after the GM reply.
    f.a.gm_command("give 502 3").unwrap();
    let (mut replied, mut joined, mut announced) = (false, None, None);
    timeout(WATCHDOG, async {
        while !replied || joined.is_none() || announced.is_none() {
            match f.a.recv().await.unwrap() {
                ServerMessage::GmResult(result) => {
                    assert!(result.ok, "{result:?}");
                    replied = true;
                }
                ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Gm => {
                    joined = update
                        .changes
                        .into_iter()
                        .find_map(|change| change.inst.filter(|item| item.serial == serial));
                }
                ServerMessage::Notice(notice)
                    if notice
                        .text
                        .as_deref()
                        .is_some_and(|text| text.starts_with("test.gained.")) =>
                {
                    announced = notice.text;
                }
                _ => {}
            }
        }
    })
    .await
    .expect("the GM gift's reply, update and announcement");
    assert_eq!(
        joined.map(|item| item.count),
        Some(5),
        "the gift joins the stack of two"
    );
    assert_eq!(announced.as_deref(), Some("test.gained.gm.3"));

    let moved = Pos { area: 1, index: 5 };
    f.a.move_item(ItemMove {
        seq: 40,
        from: at,
        to: moved.clone(),
        serial,
        count: 0,
    })
    .unwrap();
    item_result(&mut f.a, 40, ItemCode::Ok).await;
    let npc = f.npcs[&MENU];
    assert!(f.world.server().open_storage_for_test(1, 1, f.first, npc));
    let ServerMessage::StorageOpen(storage) = receive(&mut f.a, |message| {
        matches!(message, ServerMessage::StorageOpen(_))
    })
    .await
    else {
        unreachable!()
    };
    let stored = Pos {
        area: storage.area,
        index: 0,
    };
    for (seq, from, to) in [(42, moved.clone(), stored.clone()), (43, stored, moved.clone())] {
        f.a.move_item(ItemMove {
            seq,
            from,
            to,
            serial,
            count: 0,
        })
        .unwrap();
        item_result(&mut f.a, seq, ItemCode::Ok).await;
    }
    f.a.send(ClientMessage::NpcWindowClose(cs_bot::proto::NpcWindowClose {
        npc,
        window: NpcWindow::Storage,
        code: None,
        detail: None,
    }))
    .unwrap();
    let seen = zone_barrier(&mut f.a, f.observer).await;
    assert!(!seen.iter().any(gained_notice), "{seen:?}");

    gm_ok(&mut f.a, "give 502 2 Falcon").await;
    assert_eq!(gained(&mut f.b).await, "test.gained.gm.2");
    f.a.ask_trade(f.observer).unwrap();
    receive(&mut f.b, |message| {
        matches!(message, ServerMessage::TradeAsked(_))
    })
    .await;
    f.b.answer_trade(true).unwrap();
    for bot in [&mut f.a, &mut f.b] {
        receive(
            bot,
            |message| matches!(message, ServerMessage::TradeState(state) if state.state == TradePhase::Open),
        )
        .await;
    }
    f.a.offer_trade(TradeOffer {
        seq: 41,
        at: moved,
        serial,
        count: 1,
    })
    .unwrap();
    item_result(&mut f.a, 41, ItemCode::Ok).await;
    receive(
        &mut f.b,
        |message| matches!(message, ServerMessage::TradeOffers(offer) if !offer.items.is_empty()),
    )
    .await;
    f.a.decide_trade().unwrap();
    f.b.decide_trade().unwrap();
    receive(&mut f.b, |message| {
        matches!(message, ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Trade)
    })
    .await;
    assert_eq!(gained(&mut f.b).await, "test.gained.trade.1");
    let seen = zone_barrier(&mut f.a, f.observer).await;
    assert!(!seen.iter().any(gained_notice), "{seen:?}");
    f.end().await;
}

/// IXS-060: `showcase <item> [name]` shows that character the item's showcase without giving
/// it, and `fortune reset [name]` clears today's draws, so the same day another fortune opens.
#[tokio::test]
async fn ixs_060_gm_showcase_and_fortune_reset_effects() {
    let _timed = Timed::start("ixs_060");
    let mut f = Fixture::new(true, true, false).await;
    gm_ok(&mut f.a, "showcase 501 Falcon").await;
    let message = receive(&mut f.b, |message| {
        matches!(
            message,
            ServerMessage::ItemShowcase(_) | ServerMessage::InventoryUpdate(_)
        )
    })
    .await;
    assert!(
        matches!(&message, ServerMessage::ItemShowcase(show) if show.item == 501),
        "{message:?}"
    );
    let seen = session_barrier(&mut f.b).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::InventoryUpdate(_))),
        "{seen:?}"
    );

    f.menu(0).await;
    let open = f.fortune_open().await;
    f.a.fortune_draw(FortuneDraw {
        seq: 1,
        token: open.token,
        pick: 0,
    })
    .unwrap();
    item_result(&mut f.a, 1, ItemCode::Ok).await;
    f.a.fortune_accept(FortuneAccept {
        seq: 2,
        token: open.token,
    })
    .unwrap();
    item_result(&mut f.a, 2, ItemCode::Ok).await;
    f.menu(0).await;
    let ServerMessage::NpcWindowClose(refused) = receive(
        &mut f.a,
        |message| matches!(message, ServerMessage::NpcWindowClose(closed) if closed.code.is_some()),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(refused.detail.unwrap().text, "items.fortune.used");

    gm_ok(&mut f.a, "fortune reset Kestrel").await;
    f.menu(0).await;
    let reopened = f.fortune_open().await;
    assert_ne!(reopened.token, open.token);
    f.end().await;
}

/// MSG-154: a dead character's `FormChoose`, `FortuneDraw`, `FortuneAccept`, `SealList`,
/// `SealCharacter` and `UnsealCharacter` are each answered `dead` with their seq, in arrival
/// order; `SealInfoRequest` is handled as usual (the answer it had alive), and `FormChoiceClose`
/// and `FortuneClose` as usual (no reply). Death ended both sessions (IXS-004, IXS-014), so once
/// the character is alive again their tokens are `stale`.
#[tokio::test]
async fn msg_154_a_dead_characters_extras_requests_are_answered_dead_and_death_ends_the_sessions() {
    use cs_bot::proto::{SealCharacter, SealInfoRequest, SealList, SealMode, UnsealCharacter};
    let _timed = Timed::start("msg_154");
    let mut f = Fixture::new(true, false, false).await;
    let (at, serial) = scroll();
    let info = ClientMessage::SealInfoRequest(SealInfoRequest { seq: 1, serial });
    f.a.send(info).unwrap();
    let alive = receive(
        &mut f.a,
        |message| matches!(message, ServerMessage::ItemResult(result) if result.seq == 1),
    )
    .await;
    let ServerMessage::ItemResult(ItemResult { code: usual, .. }) = alive else {
        unreachable!()
    };
    assert_ne!(usual, ItemCode::Dead);

    f.menu(0).await;
    let fortune = f.fortune_open().await;
    let choice = f.form_open().await;
    f.a.gm_command("kill Kestrel").unwrap();
    receive(
        &mut f.a,
        |message| matches!(message, ServerMessage::FormChoiceClose(close) if close.reason == FormChoiceCloseReason::Dead),
    )
    .await;
    check_fortune_close(&mut f.a, fortune.token, FortuneCloseReason::Dead).await;

    let requests = [
        ClientMessage::FormChoose(FormChoose {
            seq: 10,
            token: choice.token,
            row: 4,
        }),
        ClientMessage::FortuneDraw(FortuneDraw {
            seq: 11,
            token: fortune.token,
            pick: 0,
        }),
        ClientMessage::FortuneAccept(FortuneAccept {
            seq: 12,
            token: fortune.token,
        }),
        ClientMessage::SealList(SealList {
            seq: 13,
            mode: SealMode::Seal,
            at: at.clone(),
            serial,
        }),
        ClientMessage::SealCharacter(SealCharacter {
            seq: 14,
            at: at.clone(),
            serial,
            character: f.target.0,
            name: "Finch".into(),
            code: String::new(),
        }),
        ClientMessage::UnsealCharacter(UnsealCharacter {
            seq: 15,
            at,
            serial,
            slot: 2,
        }),
        ClientMessage::FormChoiceClose(FormChoiceClose {
            token: choice.token,
            reason: FormChoiceCloseReason::Closed,
        }),
        ClientMessage::FortuneClose(FortuneClose {
            token: fortune.token,
            reason: FortuneCloseReason::Closed,
        }),
        ClientMessage::SealInfoRequest(SealInfoRequest { seq: 16, serial }),
    ];
    for request in requests {
        f.a.send(request).unwrap();
    }
    let mut seen = until(
        &mut f.a,
        |message| matches!(message, ServerMessage::ItemResult(result) if result.seq == 16),
    )
    .await;
    seen.extend(session_barrier(&mut f.a).await);
    let results: Vec<_> = seen
        .iter()
        .filter_map(|message| match message {
            ServerMessage::ItemResult(result) => Some((result.seq, result.code)),
            _ => None,
        })
        .collect();
    let mut expected: Vec<_> = (10..=15).map(|seq| (seq, ItemCode::Dead)).collect();
    expected.push((16, usual));
    assert_eq!(results, expected);
    assert!(
        !seen.iter().any(|message| matches!(
            message,
            ServerMessage::FormChoiceClose(_)
                | ServerMessage::FortuneClose(_)
                | ServerMessage::FortuneCard(_)
                | ServerMessage::SkillFire(_)
                | ServerMessage::InventoryUpdate(_)
                | ServerMessage::SealRecords(_)
        )),
        "{seen:#?}"
    );

    // Alive again, the sessions' tokens are stale.
    f.a.respawn_request().unwrap();
    receive(&mut f.a, |message| matches!(message, ServerMessage::Respawn(_))).await;
    f.a.form_choose(FormChoose {
        seq: 17,
        token: choice.token,
        row: 4,
    })
    .unwrap();
    item_result(&mut f.a, 17, ItemCode::Stale).await;
    f.a.fortune_draw(FortuneDraw {
        seq: 18,
        token: fortune.token,
        pick: 0,
    })
    .unwrap();
    item_result(&mut f.a, 18, ItemCode::Stale).await;
    f.end().await;
}

/// MSG-152 (T-MSG-74's order): the item extras requests and the item requests share one `seq`
/// space, which wraps, and one arrival order: `FormChoose`, `FortuneDraw`, `FortuneAccept`,
/// `SealList`, `SealCharacter`, `UnsealCharacter` and `SealInfoRequest` each get exactly one
/// `ItemResult` with their seq, in the order sent, accepted or refused; `FormChoiceClose` and
/// `FortuneClose` from the client are never answered.
#[tokio::test]
async fn msg_152_extras_and_item_requests_share_one_seq_space_and_arrival_order() {
    use cs_bot::proto::{ItemMove, SealCharacter, SealInfoRequest, SealList, SealMode, UnsealCharacter};
    let _timed = Timed::start("msg_152");
    let mut f = Fixture::new(true, false, false).await;
    f.menu(0).await;
    let token = f.fortune_open().await.token;
    let (at, scroll) = scroll();
    let shift = |seq, serial, to| {
        ClientMessage::ItemMove(ItemMove {
            seq,
            from: at.clone(),
            to: Pos { area: 1, index: to },
            serial,
            count: 1,
        })
    };
    let requests = [
        // A pick at or above the session's cards.
        ClientMessage::FortuneDraw(FortuneDraw {
            seq: 65531,
            token,
            pick: 4,
        }),
        shift(65532, scroll, 1),
        ClientMessage::FortuneDraw(FortuneDraw {
            seq: 65533,
            token,
            pick: 0,
        }),
        ClientMessage::FormChoose(FormChoose {
            seq: 65534,
            token: 77,
            row: 1,
        }),
        ClientMessage::SealInfoRequest(SealInfoRequest {
            seq: 65535,
            serial: 99,
        }),
        ClientMessage::FormChoiceClose(FormChoiceClose {
            token: 77,
            reason: FormChoiceCloseReason::Closed,
        }),
        ClientMessage::FortuneClose(FortuneClose {
            token,
            reason: FortuneCloseReason::Closed,
        }),
        // The client closed the fortune: its token is no longer the open session.
        ClientMessage::FortuneAccept(FortuneAccept { seq: 0, token }),
        ClientMessage::SealList(SealList {
            seq: 1,
            mode: SealMode::Seal,
            at: at.clone(),
            serial: 99,
        }),
        ClientMessage::SealCharacter(SealCharacter {
            seq: 2,
            at: at.clone(),
            serial: 99,
            character: f.target.0,
            name: "Finch".into(),
            code: String::new(),
        }),
        ClientMessage::UnsealCharacter(UnsealCharacter {
            seq: 3,
            at: at.clone(),
            serial: 99,
            slot: 2,
        }),
        shift(4, 99, 2),
    ];
    for request in requests {
        f.a.send(request).unwrap();
    }
    let mut seen = until(
        &mut f.a,
        |message| matches!(message, ServerMessage::ItemResult(result) if result.seq == 4),
    )
    .await;
    seen.extend(session_barrier(&mut f.a).await);
    let results: Vec<_> = seen
        .iter()
        .filter_map(|message| match message {
            ServerMessage::ItemResult(result) => Some((result.seq, result.code)),
            _ => None,
        })
        .collect();
    assert_eq!(
        results,
        [
            (65531, ItemCode::NotAllowed),
            (65532, ItemCode::Ok),
            (65533, ItemCode::Ok),
            (65534, ItemCode::Stale),
            (65535, ItemCode::Stale),
            (0, ItemCode::Stale),
            (1, ItemCode::Stale),
            (2, ItemCode::Stale),
            (3, ItemCode::Stale),
            (4, ItemCode::Stale),
        ]
    );
    // The draw's card came before its result; the closes sent nothing back.
    let position = |pick: &dyn Fn(&ServerMessage) -> bool| seen.iter().position(pick).unwrap();
    let card =
        position(&|message| matches!(message, ServerMessage::FortuneCard(card) if card.token == token));
    let drawn =
        position(&|message| matches!(message, ServerMessage::ItemResult(result) if result.seq == 65533));
    assert!(card < drawn, "{seen:#?}");
    assert!(
        !seen.iter().any(|message| matches!(
            message,
            ServerMessage::FormChoiceClose(_) | ServerMessage::FortuneClose(_)
        )),
        "{seen:#?}"
    );
    f.end().await;
}

/// Every message in `seen`, in order: the item extras messages, what a cast sends and the results
/// with what MSG-157 orders them by, anything else by its name.
fn extras_orders(seen: &[ServerMessage]) -> Vec<String> {
    seen.iter()
        .map(|message| match message {
            ServerMessage::SkillFire(fire) => format!("fire {} {:?}", fire.skill, fire.seq),
            ServerMessage::SkillEffect(effect) => format!("effect {}", effect.skill),
            ServerMessage::SkillFailed(failed) => format!("failed {:?} {:?}", failed.seq, failed.code),
            ServerMessage::FormChoiceOpen(open) => format!("form open {}", open.list),
            ServerMessage::FormChoiceClose(close) => format!("form close {:?}", close.reason),
            ServerMessage::FortuneOpen(open) => format!("fortune open {}", open.cards),
            ServerMessage::FortuneCard(card) => format!("card {}", card.fortune),
            ServerMessage::FortuneClose(close) => format!("fortune close {:?}", close.reason),
            ServerMessage::InventoryUpdate(update) => format!("inventory {:?}", update.reason),
            ServerMessage::SealCandidates(candidates) => format!("candidates {:?}", candidates.mode),
            ServerMessage::SealRecords(records) => format!(
                "records {} {:?} {:?}",
                records.full,
                records.records.iter().map(|row| row.serial).collect::<Vec<_>>(),
                records.removed
            ),
            ServerMessage::SealInfo(info) => format!("info {}", info.serial),
            ServerMessage::ItemResult(result) => format!("result {} {:?}", result.seq, result.code),
            other => {
                let text = format!("{other:?}");
                text.split('(').next().unwrap_or_default().to_owned()
            }
        })
        .collect()
}

/// The messages `bot` was sent up to the `ItemResult` of `seq` and through a zone round trip
/// after it, by [`extras_orders`].
async fn orders(bot: &mut Bot, entity: EntityId, seq: u16) -> Vec<String> {
    let mut seen = until(
        bot,
        |message| matches!(message, ServerMessage::ItemResult(result) if result.seq == seq),
    )
    .await;
    seen.extend(zone_barrier(bot, entity).await);
    extras_orders(&seen)
}

/// T-MSG-75 (MSG-154, MSG-158): a dead character's six answered requests (`FormChoose`,
/// `FortuneDraw`, `FortuneAccept`, `SealList`, `SealCharacter`, `UnsealCharacter`) each get
/// exactly one `ItemResult { dead }` with their seq, in arrival order; `SealInfoRequest` is
/// handled as usual (`SealInfo`, then `ok`), and both closes are handled without a reply. The
/// death ended the form choice and the fortune (`dead`), so once alive again their tokens are
/// `stale`; a zone change ends a second pair of sessions without a message on either side, and
/// their tokens are `stale` after it too.
#[tokio::test]
async fn t_msg_75_dead_extras_requests_answer_dead_and_tokens_go_stale_after_death_and_zone_change() {
    use cs_bot::proto::{SealCharacter, SealInfoRequest, SealList, SealMode, UnsealCharacter};
    let _timed = Timed::start("t_msg_75");
    let mut f = Fixture::new(true, false, false).await;
    let (sealed_at, sealed) = seals::make_seal(&mut f).await;
    let actor = f.actor;
    f.menu(0).await;
    let fortune = f.fortune_open().await;
    let choice = f.form_open().await;
    // The cast's own `GmResult` is still unread: the kill's is the one that names Kestrel.
    f.a.gm_command("kill Kestrel").unwrap();
    let mut seen = until(
        &mut f.a,
        |message| matches!(message, ServerMessage::GmResult(result) if result.text == "killed Kestrel"),
    )
    .await;
    seen.extend(session_barrier(&mut f.a).await);
    let seen = extras_orders(&seen);
    let ends = extras_orders(&zone_barrier(&mut f.b, f.observer).await);
    assert!(
        !ends
            .iter()
            .any(|kind| kind.starts_with("form") || kind.starts_with("fortune"))
    );
    let closes: Vec<_> = seen
        .iter()
        .filter(|kind| kind.starts_with("form close") || kind.starts_with("fortune close"))
        .collect();
    assert_eq!(closes, ["form close Dead", "fortune close Dead"], "{seen:?}");

    let (scroll_at, scroll) = scroll();
    let requests = [
        ClientMessage::FormChoose(FormChoose {
            seq: 30,
            token: choice.token,
            row: 4,
        }),
        ClientMessage::FortuneDraw(FortuneDraw {
            seq: 31,
            token: fortune.token,
            pick: 0,
        }),
        ClientMessage::FormChoiceClose(FormChoiceClose {
            token: choice.token,
            reason: FormChoiceCloseReason::Closed,
        }),
        ClientMessage::FortuneAccept(FortuneAccept {
            seq: 32,
            token: fortune.token,
        }),
        ClientMessage::SealList(SealList {
            seq: 33,
            mode: SealMode::Unseal,
            at: sealed_at.clone(),
            serial: sealed,
        }),
        ClientMessage::FortuneClose(FortuneClose {
            token: fortune.token,
            reason: FortuneCloseReason::Closed,
        }),
        ClientMessage::SealCharacter(SealCharacter {
            seq: 34,
            at: scroll_at,
            serial: scroll,
            character: f.other.0,
            name: "Falcon".into(),
            code: "secret123".into(),
        }),
        ClientMessage::UnsealCharacter(UnsealCharacter {
            seq: 35,
            at: sealed_at.clone(),
            serial: sealed,
            slot: 2,
        }),
        ClientMessage::SealInfoRequest(SealInfoRequest {
            seq: 36,
            serial: sealed,
        }),
    ];
    for request in requests {
        f.a.send(request).unwrap();
    }
    let mut seen = until(
        &mut f.a,
        |message| matches!(message, ServerMessage::ItemResult(result) if result.seq == 36),
    )
    .await;
    seen.extend(session_barrier(&mut f.a).await);
    assert_eq!(
        extras_orders(&seen),
        [
            "result 30 Dead",
            "result 31 Dead",
            "result 32 Dead",
            "result 33 Dead",
            "result 34 Dead",
            "result 35 Dead",
            &format!("info {sealed}"),
            "result 36 Ok",
        ]
    );

    // Alive again, the ended sessions' tokens are stale.
    f.a.respawn_request().unwrap();
    receive(&mut f.a, |message| matches!(message, ServerMessage::Respawn(_))).await;
    // The respawn's own updates, before the requests.
    zone_barrier(&mut f.a, actor).await;
    let stale = async |f: &mut Fixture, entity: EntityId, choice: u32, fortune: u32, seq: u16| {
        f.a.form_choose(FormChoose {
            seq,
            token: choice,
            row: 4,
        })
        .unwrap();
        f.a.fortune_draw(FortuneDraw {
            seq: seq + 1,
            token: fortune,
            pick: 0,
        })
        .unwrap();
        f.a.fortune_accept(FortuneAccept {
            seq: seq + 2,
            token: fortune,
        })
        .unwrap();
        assert_eq!(
            orders(&mut f.a, entity, seq + 2).await,
            [
                format!("result {seq} Stale"),
                format!("result {} Stale", seq + 1),
                format!("result {} Stale", seq + 2),
            ]
        );
    };
    stale(&mut f, actor, choice.token, fortune.token, 40).await;

    // A zone change ends a new form choice and fortune without a message on either side.
    f.world.server().set_fortune_time_for_test(50_000 * SECS_PER_DAY);
    gm_ok(&mut f.a, "goto 1 4 4").await;
    f.menu(0).await;
    let fortune = f.fortune_open().await;
    let choice = f.form_open().await;
    f.a.gm_command("zone 2").unwrap();
    let ServerMessage::ZoneChange(change) = receive(&mut f.a, |message| {
        matches!(
            message,
            ServerMessage::ZoneChange(_) | ServerMessage::FormChoiceClose(_) | ServerMessage::FortuneClose(_)
        )
    })
    .await
    else {
        panic!("the zone change ended a session with a message")
    };
    f.a.send(ClientMessage::ZoneReady(cs_bot::proto::ZoneReady {
        zone: change.zone,
    }))
    .unwrap();
    let mut seen = until(&mut f.a, |message| {
        matches!(message, ServerMessage::ZoneEntered(_))
    })
    .await;
    seen.extend(session_barrier(&mut f.a).await);
    assert!(
        !extras_orders(&seen)
            .iter()
            .any(|kind| kind.starts_with("form") || kind.starts_with("fortune")),
        "{seen:#?}"
    );
    // The client's closes naming the ended sessions are ignored; the requests are stale.
    f.a.form_choice_close(FormChoiceClose {
        token: choice.token,
        reason: FormChoiceCloseReason::Closed,
    })
    .unwrap();
    f.a.fortune_close(FortuneClose {
        token: fortune.token,
        reason: FortuneCloseReason::Closed,
    })
    .unwrap();
    stale(&mut f, actor, choice.token, fortune.token, 50).await;
    f.end().await;
}

/// T-MSG-76 (MSG-155 to MSG-157): the whole message order of each item extras request, as
/// MSG-157 words it. A form choice: the cast's effect then `FormChoiceOpen`; a choice refused at
/// the cast `SkillFailed` (no seq) then `failed`; a choice the skill messages (no seq), the cost's
/// `InventoryUpdate { skill }`, then `ok`. A fortune opened from a menu: `FortuneOpen` in place of
/// the menu's answer; the draw `FortuneCard` then `ok`; the accept the skill messages then `ok`.
/// A seal: `SealCandidates` then `ok`; `InventoryUpdate { seal }`, the new record, then `ok`.
/// Information: `SealInfo` then `ok`, refused only the result. A release: `InventoryUpdate {
/// seal }`, `SealRecords { removed }`, then `ok`. MSG-156: a login's full records come before its
/// first `Inventory`; a trade partner and a stall browser get the record before the offer and the
/// contents that show the sealed item, and its removal when they no longer see it. MSG-155: the
/// other player sees none of the actor's extras messages.
#[tokio::test]
async fn t_msg_76_item_extras_replies_and_seal_records_match_the_message_orders() {
    use cs_bot::proto::{
        SealCharacter, SealInfoRequest, SealList, SealMode, StallAdd, StallBrowse, StallOpen, StallStart,
        TradeOffer, TradePhase, UnsealCharacter,
    };
    let _timed = Timed::start("t_msg_76");
    let mut f = Fixture::new(true, false, false).await;
    let actor = f.actor;

    // Form choice: the cast's effect, then the choice opens (the GM command's reply aside).
    f.a.gm_command("cast 601").unwrap();
    let mut seen = until(&mut f.a, |message| matches!(message, ServerMessage::GmResult(_))).await;
    seen.extend(zone_barrier(&mut f.a, actor).await);
    let opened = seen.iter().find_map(|message| match message {
        ServerMessage::FormChoiceOpen(open) => Some(open.token),
        _ => None,
    });
    let kinds: Vec<_> = extras_orders(&seen)
        .into_iter()
        .filter(|kind| kind != "GmResult")
        .collect();
    assert_eq!(kinds, ["fire 601 None", "effect 601", "form open 4"], "{seen:#?}");
    let token = opened.unwrap();
    // Refused at the cast (three of item 501 needed): `SkillFailed` without a seq, then failed.
    f.a.form_choose(FormChoose {
        seq: 1,
        token,
        row: 1,
    })
    .unwrap();
    assert_eq!(
        orders(&mut f.a, actor, 1).await,
        [
            format!("failed None {:?}", SkillCode::NoItem),
            "result 1 Failed".to_owned()
        ]
    );
    // Chosen with the scroll: the skill messages, then the result. Within them the cost is
    // taken before `SkillFire` (specs/47 SKS-036), so the scroll's debit comes first.
    f.a.form_choose(FormChoose {
        seq: 2,
        token,
        row: 4,
    })
    .unwrap();
    assert_eq!(
        orders(&mut f.a, actor, 2).await,
        ["inventory Skill", "fire 602 None", "effect 602", "result 2 Ok"]
    );

    // Fortune: the menu choice is answered by `FortuneOpen` alone.
    f.a.interact(f.npcs[&MENU]).unwrap();
    receive(&mut f.a, |message| matches!(message, ServerMessage::NpcMenu(_))).await;
    f.a.npc_menu_choice(f.npcs[&MENU], 1, 0).unwrap();
    let mut seen = until(&mut f.a, |message| {
        matches!(message, ServerMessage::FortuneOpen(_))
    })
    .await;
    seen.extend(zone_barrier(&mut f.a, actor).await);
    assert_eq!(extras_orders(&seen), ["fortune open 4"], "{seen:#?}");
    let Some(ServerMessage::FortuneOpen(fortune)) = seen.first() else {
        unreachable!()
    };
    let token = fortune.token;
    f.a.fortune_draw(FortuneDraw {
        seq: 3,
        token,
        pick: 0,
    })
    .unwrap();
    assert_eq!(orders(&mut f.a, actor, 3).await, ["card 1", "result 3 Ok"]);
    f.a.fortune_accept(FortuneAccept { seq: 4, token }).unwrap();
    assert_eq!(
        orders(&mut f.a, actor, 4).await,
        ["fire 603 None", "effect 603", "result 4 Ok"]
    );

    // The seal: the candidates, then the result; the sealed item, its record, then the result.
    let (at, scroll) = scroll();
    f.a.seal_list(SealList {
        seq: 5,
        mode: SealMode::Seal,
        at: at.clone(),
        serial: scroll,
    })
    .unwrap();
    assert_eq!(
        orders(&mut f.a, actor, 5).await,
        ["candidates Seal", "result 5 Ok"]
    );
    f.a.seal_character(SealCharacter {
        seq: 6,
        at,
        serial: scroll,
        character: f.target.0,
        name: "Finch".into(),
        code: "secret123".into(),
    })
    .unwrap();
    let mut seen = until(
        &mut f.a,
        |message| matches!(message, ServerMessage::ItemResult(result) if result.seq == 6),
    )
    .await;
    seen.extend(zone_barrier(&mut f.a, actor).await);
    let (sealed_at, sealed) = seen
        .iter()
        .find_map(|message| match message {
            ServerMessage::InventoryUpdate(update) => update.changes.iter().find_map(|change| {
                change
                    .inst
                    .as_ref()
                    .filter(|item| item.item == SEALED)
                    .map(|item| (change.pos.clone(), item.serial))
            }),
            _ => None,
        })
        .expect("the sealed item arrives");
    assert_eq!(
        extras_orders(&seen),
        [
            "inventory Seal".to_owned(),
            format!("records false [{sealed}] []"),
            "result 6 Ok".to_owned()
        ]
    );
    // Information: `SealInfo`, then the result; refused, only the result.
    f.a.seal_info_request(SealInfoRequest {
        seq: 7,
        serial: sealed,
    })
    .unwrap();
    assert_eq!(
        orders(&mut f.a, actor, 7).await,
        [format!("info {sealed}"), "result 7 Ok".to_owned()]
    );
    f.a.seal_info_request(SealInfoRequest { seq: 8, serial: 99 })
        .unwrap();
    assert_eq!(orders(&mut f.a, actor, 8).await, ["result 8 Stale"]);

    // A login: the full records, holding the sealed item's, before the first `Inventory`.
    f.a.send(ClientMessage::ReturnToCharacterSelect(
        cs_bot::proto::ReturnToCharacterSelect {},
    ))
    .unwrap();
    receive(&mut f.a, |message| {
        matches!(message, ServerMessage::CharacterList(_))
    })
    .await;
    let enter = f.a.select_character(f.first.0).await.unwrap();
    let actor = enter.entity;
    f.a.send(ClientMessage::ZoneReady(cs_bot::proto::ZoneReady {
        zone: enter.zone,
    }))
    .unwrap();
    let mut seen = until(&mut f.a, |message| {
        matches!(message, ServerMessage::ZoneEntered(_))
    })
    .await;
    seen.extend(zone_barrier(&mut f.a, actor).await);
    let kinds = extras_orders(&seen);
    let records: Vec<_> = kinds.iter().filter(|kind| kind.starts_with("records")).collect();
    assert_eq!(records, [&format!("records true [{sealed}] []")], "{kinds:?}");
    let full = kinds.iter().position(|kind| kind.starts_with("records true"));
    let inventory = kinds.iter().position(|kind| kind == "Inventory");
    assert!(
        matches!((full, inventory), (Some(full), Some(inventory)) if full < inventory),
        "{kinds:?}"
    );

    // A trade: the partner gets the record before the offer that shows the sealed item, and
    // its removal once the trade ends.
    let observer = f.observer;
    zone_barrier(&mut f.b, observer).await;
    f.a.ask_trade(observer).unwrap();
    receive(&mut f.b, |message| {
        matches!(message, ServerMessage::TradeAsked(_))
    })
    .await;
    f.b.answer_trade(true).unwrap();
    for bot in [&mut f.a, &mut f.b] {
        receive(
            bot,
            |message| matches!(message, ServerMessage::TradeState(state) if state.state == TradePhase::Open),
        )
        .await;
    }
    f.a.offer_trade(TradeOffer {
        seq: 9,
        at: sealed_at.clone(),
        serial: sealed,
        count: 1,
    })
    .unwrap();
    item_result(&mut f.a, 9, ItemCode::Ok).await;
    let offered = |message: &ServerMessage| {
        matches!(message, ServerMessage::TradeOffers(offer)
            if offer.items.iter().any(|entry| entry.inst.serial == sealed))
    };
    let seen = until(&mut f.b, offered).await;
    let kinds = extras_orders(&seen);
    assert_eq!(
        kinds[kinds.len() - 2..],
        [format!("records false [{sealed}] []"), "TradeOffers".to_owned()],
        "{kinds:?}"
    );
    f.a.cancel_trade().unwrap();
    let mut seen = until(
        &mut f.b,
        |message| matches!(message, ServerMessage::TradeState(state) if state.state == TradePhase::None),
    )
    .await;
    seen.extend(zone_barrier(&mut f.b, observer).await);
    let records: Vec<_> = extras_orders(&seen)
        .into_iter()
        .filter(|kind| kind.starts_with("records"))
        .collect();
    assert_eq!(records, [format!("records false [] [{sealed}]")]);

    // A stall: the browser gets the record before the contents that show the sealed item, and
    // its removal when it leaves.
    f.a.stall_open(StallOpen { seq: 10 }).unwrap();
    item_result(&mut f.a, 10, ItemCode::Ok).await;
    f.a.stall_add(StallAdd {
        seq: 11,
        place: 0,
        at: sealed_at.clone(),
        serial: sealed,
        count: 1,
        price: 10,
    })
    .unwrap();
    item_result(&mut f.a, 11, ItemCode::Ok).await;
    f.a.stall_start(StallStart {
        seq: 12,
        title: "Seals".into(),
    })
    .unwrap();
    item_result(&mut f.a, 12, ItemCode::Ok).await;
    zone_barrier(&mut f.b, observer).await;
    f.b.stall_browse(StallBrowse { seq: 1, owner: actor }).unwrap();
    let kinds: Vec<_> = orders(&mut f.b, observer, 1)
        .await
        .into_iter()
        .filter(|kind| kind != "StallSign")
        .collect();
    assert_eq!(
        kinds,
        [
            format!("records false [{sealed}] []"),
            "StallContents".to_owned(),
            "result 1 Ok".to_owned()
        ]
    );
    f.b.stall_leave().unwrap();
    assert_eq!(
        extras_orders(&zone_barrier(&mut f.b, observer).await),
        [format!("records false [] [{sealed}]")]
    );
    f.a.stall_close().unwrap();
    zone_barrier(&mut f.a, actor).await;

    // The release: the sealed item leaves, its record is removed, then the result.
    f.a.unseal_character(UnsealCharacter {
        seq: 13,
        at: sealed_at,
        serial: sealed,
        slot: 2,
    })
    .unwrap();
    assert_eq!(
        orders(&mut f.a, actor, 13).await,
        [
            "inventory Seal".to_owned(),
            format!("records false [] [{sealed}]"),
            "result 13 Ok".to_owned()
        ]
    );

    // The other player saw none of the actor's extras messages.
    let seen = extras_orders(&zone_barrier(&mut f.b, observer).await);
    assert!(
        !seen.iter().any(|kind| kind.starts_with("form")
            || kind.starts_with("fortune")
            || kind.starts_with("card")
            || kind.starts_with("candidates")
            || kind.starts_with("info")
            || kind.starts_with("result")),
        "{seen:?}"
    );
    f.end().await;
}
