use std::fmt::Write;

use cs_bot::proto::{
    FeatureWindow, FormChoiceCloseReason, FormChoose, FortuneAccept, FortuneClose, FortuneCloseReason,
    FortuneDraw, InventoryReason, ItemCode, NpcWindow, Pos, SealCharacter, SealInfoRequest, SealList,
    SealMode, SkillCode, TradeOffer, TradePhase, UnsealCharacter,
};
use cs_storage::{GmLevel, InventorySlot, ItemInstance, ItemPlace, NewCharacter, SECS_PER_DAY};
use tracing::instrument::WithSubscriber as _;

use super::*;
use crate::network_support::{Audit, receive_matching, session_barrier};

const MENU: u32 = 7;
const EVENT: u32 = 1;
const FIRST: &str = "ExtrasSource";
const OTHER: &str = "ExtrasTarget";
const SCROLL: u32 = 502;
const SEALED: u32 = 503;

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

const RULES: &str = "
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

fn release(fortune_enabled: bool, cast_on_end: bool, one_nation: bool) -> BuiltRelease {
    release_from(fortune_enabled, cast_on_end, one_nation, RULES, 3, None)
}

fn release_with_rules(
    fortune_enabled: bool,
    cast_on_end: bool,
    one_nation: bool,
    rules: &str,
) -> BuiltRelease {
    release_from(fortune_enabled, cast_on_end, one_nation, rules, 3, None)
}

/// A release with `areas` as its `inventory_areas` table.
fn release_with_areas(
    fortune_enabled: bool,
    cast_on_end: bool,
    one_nation: bool,
    rules: &str,
    areas: Option<&str>,
) -> BuiltRelease {
    release_full(fortune_enabled, cast_on_end, one_nation, rules, 3, None, areas)
}

/// A release whose characters have `slots` slots and, with `social`, the social profile part and
/// a duty table whose row 3 is an `external` (war) office (CSS-010).
fn release_from(
    fortune_enabled: bool,
    cast_on_end: bool,
    one_nation: bool,
    rules: &str,
    slots: u8,
    social: Option<&str>,
) -> BuiltRelease {
    release_full(
        fortune_enabled,
        cast_on_end,
        one_nation,
        rules,
        slots,
        social,
        None,
    )
}

fn release_full(
    fortune_enabled: bool,
    cast_on_end: bool,
    one_nation: bool,
    rules: &str,
    slots: u8,
    social: Option<&str>,
    areas: Option<&str>,
) -> BuiltRelease {
    let both = format!(
        "
[fortune]
enabled={fortune_enabled}
cards=4
[char_seal]
enabled=true
seal_items=[502]
sealed_items=[503]
result=503
[showcase]
delay=0.25
"
    );
    let server = format!(
        "
[form_choice]
timeout=1.0
[fortune]
per_day=1
timeout=10.0
cast_on_end={cast_on_end}
[char_seal]
min_level=2
cost=9
"
    );
    let characters = format!("slots={slots}\none_nation_per_account={one_nation}");
    let parts = if social.is_some() { ",'social'" } else { "" };
    let manifest = format!(
        "name='synthetic'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['looks','quests_party','item_extras','item_extras_world','characters'{parts}]"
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
    let mut files = vec![
        ("profile/profile.toml", manifest.as_str()),
        ("profile/characters.toml", characters.as_str()),
        ("profile/item_extras.toml", both.as_str()),
        ("profile/world/item_extras.toml", server.as_str()),
        ("tables/form_choices.toml", forms.as_str()),
        ("tables/items.toml", ITEMS),
        ("tables/skills.toml", SKILLS),
        ("tables/skill_effects.toml", EFFECTS),
        (
            "tables/fortunes.toml",
            "[[row]]\nid=1\ncard=1\nstars=8\ntitle='test.offer'\ntext='test.item'",
        ),
        (
            "tables/fortune_weights.toml",
            "[[row]]\nfortune=1\nweight=99\nskill=603",
        ),
        (
            "tables/fortune_cards.toml",
            "[[row]]\ncard=1\npicture='textures/rgba8_mips.ktx2'",
        ),
        (
            "tables/npc_menus.toml",
            "[[row]]\nid=1\nchoices=[{control='fortune',action='fortune'},{control='preview',action='preview',arg=2},{control='seal',action='char_seal'},{control='nested',action='menu',arg=2},{control='mall',action='mall'}]\n[[row]]\nid=2\nchoices=[{control='close',action='close'}]",
        ),
    ];
    if let Some(areas) = areas {
        files.push(("tables/inventory_areas.toml", areas));
    }
    if let Some(social) = social {
        files.extend([
            ("profile/social.toml", social),
            ("tables/clan_duties.toml", CLAN_DUTIES),
        ]);
    }
    dialogues::release_with_files(EVENTS, rules, "", files)
}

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

struct Fixture {
    server: Server,
    a: Bot,
    b: Bot,
    first: CharId,
    other: CharId,
    target: CharId,
    actor: cs_proto::EntityId,
    observer: cs_proto::EntityId,
    npcs: BTreeMap<u32, cs_proto::EntityId>,
    db: std::path::PathBuf,
    _work: TempDir,
}

impl Fixture {
    async fn new(enabled: bool, on_end: bool, nation: bool) -> Self {
        Self::start(enabled, on_end, nation, false).await
    }

    async fn start(enabled: bool, on_end: bool, nation: bool, manual: bool) -> Self {
        Self::start_with(enabled, on_end, nation, manual, |_| {}).await
    }

    async fn start_with(
        enabled: bool,
        on_end: bool,
        nation: bool,
        manual: bool,
        adjust: impl FnOnce(&mut cs_server::config::ServerConfig),
    ) -> Self {
        Self::build(
            &release(enabled, on_end, nation),
            nation,
            manual,
            adjust,
            |_, _, _| {},
        )
        .await
    }

    async fn launch(release: &BuiltRelease, nation: bool, manual: bool) -> Self {
        Self::build(release, nation, manual, |_| {}, |_, _, _| {}).await
    }

    /// Starts the server after `adjust` has seen the config and `prepare` has seen the storage
    /// and the seeded characters (Kestrel, Falcon and Finch, in that order).
    async fn build(
        release: &BuiltRelease,
        nation: bool,
        manual: bool,
        adjust: impl FnOnce(&mut cs_server::config::ServerConfig),
        prepare: impl FnOnce(&SqliteStorage, [CharId; 3], &std::path::Path),
    ) -> Self {
        let (work, _, mut config, tls) = fixture(release);
        config.worlds[0].simulation_seed = Some(891);
        config.manual_zone_ticks_for_test = manual;
        config.limits.rate_gm_burst = 32;
        config.limits.rate_items_burst = 64;
        adjust(&mut config);
        seed(&config, &[FIRST, OTHER, "ExtrasRecovery"]);
        let db = SqliteStorage::open_default(&config.storage.path).unwrap();
        let first = setup(&db, FIRST, "Kestrel", 1, [4.0, 0.0, 4.0]);
        let other = setup(&db, OTHER, "Falcon", 1, [4.0, 0.0, 4.0]);
        let mut actor = db.load_character(first).unwrap().unwrap();
        db.set_gm_level(actor.account_id.unwrap(), GmLevel::Administrator)
            .unwrap();
        actor.state.money = 100;
        actor.state.inventory = vec![slot(SCROLL, (1 << 48) + 6000, 2)].into();
        db.save_character_state(first, &actor.state).unwrap();
        let target = db
            .create_character(&NewCharacter {
                account_id: actor.account_id.unwrap(),
                name: "Finch".into(),
                world: 1,
                slot: 1,
                nation: if nation { 2 } else { actor.nation },
                race: actor.race,
                class: actor.class,
                appearance: actor.appearance,
                state: cs_storage::CharacterState {
                    level: 3,
                    money: 151,
                    skill_points: BTreeMap::from([(1, 5)]),
                    inventory: vec![slot(501, (1 << 48) + 6001, 3)].into(),
                    ..actor.state
                },
            })
            .unwrap()
            .id;
        prepare(&db, [first, other, target], &config.storage.path);
        drop(db);
        let db = config.storage.path.clone();
        let server = Server::start(config).await.unwrap();
        server.set_fortune_time_for_test(50_000 * SECS_PER_DAY - 1);
        let mut a = world(&server, tls.clone(), FIRST).await;
        let enter = a.select_character(first.0).await.unwrap();
        let joined = a.zone_ready(enter.zone).await.unwrap();
        assert!(
            joined
                .seal_records
                .first()
                .is_some_and(|records| records.full && records.records.is_empty())
        );
        let npcs = joined.npcs().map(|spawn| (spawn.template, spawn.id)).collect();
        let (b, observed) = enter_player(&server, tls, other).await;
        Self {
            server,
            a,
            b,
            first,
            other,
            target,
            actor: enter.entity,
            observer: observed.entity,
            npcs,
            db,
            _work: work,
        }
    }

    async fn menu(&mut self, choice: u8) {
        self.a.interact(self.npcs[&MENU]).unwrap();
        receive_matching(&mut self.a, "NPC menu", |message| {
            matches!(message, ServerMessage::NpcMenu(_))
        })
        .await;
        self.a.npc_menu_choice(self.npcs[&MENU], 1, choice).unwrap();
    }

    async fn form_open(&mut self) -> cs_proto::FormChoiceOpen {
        self.a.gm_command("cast 601").unwrap();
        receive_matching(
            &mut self.a,
            "choice skill effect",
            |message| matches!(message, ServerMessage::SkillEffect(effect) if effect.skill == 601),
        )
        .await;
        let ServerMessage::FormChoiceOpen(open) = receive_matching(&mut self.a, "form choice", |message| {
            matches!(message, ServerMessage::FormChoiceOpen(_))
        })
        .await
        else {
            unreachable!()
        };
        open
    }

    async fn fortune_open(&mut self) -> cs_proto::FortuneOpen {
        let ServerMessage::FortuneOpen(open) = receive_matching(&mut self.a, "fortune open", |message| {
            matches!(message, ServerMessage::FortuneOpen(_))
        })
        .await
        else {
            unreachable!()
        };
        open
    }
}

async fn enter_player(server: &Server, tls: BotTls, id: CharId) -> (Bot, cs_proto::EnterWorld) {
    enter(server, tls, OTHER, id).await
}

fn slot(item: u32, serial: u64, count: u32) -> InventorySlot {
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

fn scroll() -> (Pos, u64) {
    (Pos { area: 1, index: 0 }, (1 << 48) + 6000)
}

async fn item_result(bot: &mut Bot, seq: u16, expected: ItemCode) -> cs_proto::ItemResult {
    let ServerMessage::ItemResult(result) = receive_matching(
        bot,
        "item result",
        |message| matches!(message, ServerMessage::ItemResult(result) if result.seq == seq),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(result.code, expected);
    result
}

#[tokio::test]
async fn t_ixs_01_choice_rows_are_filtered_ordered_truncated_and_replaced() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::t_ixs_01_choice_rows_are_filtered_ordered_truncated_and_replaced"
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
    f.a.gm_command("cast 601").unwrap();
    let ServerMessage::FormChoiceClose(closed) = receive_matching(&mut f.a, "replaced choice", |message| {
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
    let ServerMessage::FormChoiceOpen(next) = receive_matching(&mut f.a, "replacement choice", |message| {
        matches!(message, ServerMessage::FormChoiceOpen(_))
    })
    .await
    else {
        unreachable!()
    };
    assert_ne!(first.token, next.token);
    audit.wait_for("form choice list exceeded 256 offered rows").await;
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_ixs_02_choice_refusals_cost_override_and_timeout() {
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
    let ServerMessage::SkillFailed(failed) = receive_matching(&mut f.a, "cast refusal", |message| {
        matches!(message, ServerMessage::SkillFailed(_))
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!((failed.seq, failed.code), (None, SkillCode::NoItem));
    item_result(&mut f.a, 4, ItemCode::Failed).await;
    f.a.form_choose(FormChoose {
        seq: 5,
        token: open.token,
        row: 4,
    })
    .unwrap();
    let message = receive_matching(&mut f.a, "instant choice cast", |message| {
        matches!(
            message,
            ServerMessage::SkillFire(_) | ServerMessage::SkillCastStart(_) | ServerMessage::ItemResult(_)
        )
    })
    .await;
    let ServerMessage::SkillFire(fire) = message else {
        panic!("unexpected {message:?}")
    };
    assert_eq!((fire.seq, fire.item, fire.skill), (None, Some(SCROLL), 602));
    receive_matching(
        &mut f.a,
        "choice landed",
        |message| matches!(message, ServerMessage::SkillEffect(effect) if effect.skill == 602),
    )
    .await;
    item_result(&mut f.a, 5, ItemCode::Ok).await;
    let open = f.form_open().await;
    let ServerMessage::FormChoiceClose(closed) = receive_matching(&mut f.a, "choice timeout", |message| {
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
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_ixs_03_04_open_draw_accept_close_and_roll_day() {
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
    let ServerMessage::FortuneCard(card) = receive_matching(&mut f.a, "fortune card", |message| {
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
    let message = receive_matching(&mut f.a, "fortune cast before result", |message| {
        matches!(
            message,
            ServerMessage::SkillFire(_) | ServerMessage::SkillFailed(_) | ServerMessage::ItemResult(_)
        )
    })
    .await;
    assert!(matches!(message, ServerMessage::SkillFire(fire) if fire.skill == 603 && fire.seq.is_none()));
    item_result(&mut f.a, 5, ItemCode::Ok).await;

    f.menu(0).await;
    let ServerMessage::NpcWindowClose(refused) = receive_matching(
        &mut f.a,
        "daily fortune limit",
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
    f.server.set_fortune_time_for_test(50_000 * SECS_PER_DAY);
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
    receive_matching(
        &mut f.a,
        "cast on client close",
        |message| matches!(message, ServerMessage::SkillFire(fire) if fire.skill == 603),
    )
    .await;
    f.server.shutdown().await.unwrap();
}

/// T-MSG-74, MSG-152: item extras and item requests share one `seq` space (wrapping), one `items`
/// bucket and one arrival order. Of 25 requests on a frozen limiter clock the first 20 pass (the
/// burst); each passed request with a `seq` gets exactly one `ItemResult`, in arrival order; the two
/// close messages get none.
#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_msg_74_item_extras_and_item_burst_shares_one_order_and_bucket() {
    use crate::network_support::{burst_replies, item_class_reply};
    use cs_bot::proto::{FormChoiceClose, ItemMove};
    use cs_server::config::LimitsClockForTest;

    let mut f = Fixture::start_with(true, false, false, false, |config| {
        config.limits.rate_items_burst = 20;
        config.limits_clock_for_test = LimitsClockForTest(Some(cs_net::limits::ManualClock::new()));
    })
    .await;
    f.menu(0).await;
    let open = f.fortune_open().await;
    let (at, scroll) = scroll();
    let bag = |index| Pos { area: 1, index };
    let move_scroll = |bot: &Bot, seq, serial, to, count| {
        bot.move_item(ItemMove {
            seq,
            from: at.clone(),
            to: bag(to),
            serial,
            count,
        })
        .unwrap();
    };
    let token = open.token;
    f.a.fortune_draw(FortuneDraw {
        seq: 65531,
        token,
        pick: 4,
    })
    .unwrap();
    move_scroll(&f.a, 65532, scroll, 1, 1);
    f.a.fortune_draw(FortuneDraw {
        seq: 65533,
        token,
        pick: 0,
    })
    .unwrap();
    f.a.form_choose(FormChoose {
        seq: 65534,
        token: 77,
        row: 1,
    })
    .unwrap();
    f.a.seal_info_request(SealInfoRequest {
        seq: 65535,
        serial: 99,
    })
    .unwrap();
    f.a.form_choice_close(FormChoiceClose {
        token: 77,
        reason: FormChoiceCloseReason::Closed,
    })
    .unwrap();
    f.a.fortune_close(FortuneClose {
        token,
        reason: FortuneCloseReason::Closed,
    })
    .unwrap();
    f.a.fortune_accept(FortuneAccept { seq: 0, token }).unwrap();
    f.a.seal_list(SealList {
        seq: 1,
        mode: SealMode::Seal,
        at: at.clone(),
        serial: 99,
    })
    .unwrap();
    for seq in 2..18 {
        move_scroll(&f.a, seq, 99, 2, 0);
    }

    let mut expected = vec![
        (65531, ItemCode::NotAllowed),
        (65532, ItemCode::Ok),
        (65533, ItemCode::Ok),
        (65534, ItemCode::Stale),
        (65535, ItemCode::Stale),
        // The client closed the fortune: its token is no longer current.
        (0, ItemCode::Stale),
        (1, ItemCode::Stale),
    ];
    // The burst admits 20 messages: the menu choice that opened the fortune, the 9 above (two
    // closes) and 10 of the stale moves.
    expected.extend((2..12).map(|seq| (seq, ItemCode::Stale)));
    let replies = burst_replies(&mut f.a, &expected).await;
    let seqs = expected
        .iter()
        .map(|(seq, _)| *seq)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        seqs.len(),
        expected.len(),
        "no two outstanding requests share a seq"
    );
    let updates = |before: &[ServerMessage]| {
        before
            .iter()
            .filter(|message| matches!(message, ServerMessage::InventoryUpdate(_)))
            .count()
    };
    assert_eq!(updates(&replies[1]), 1);
    assert!(matches!(
        replies[2].as_slice(),
        [ServerMessage::FortuneCard(card)] if card.token == token
    ));
    for (index, before) in replies.iter().enumerate() {
        assert!(
            index == 1 || updates(before) == 0,
            "reply {index} after {before:?}"
        );
        assert!(
            !before.iter().any(|message| matches!(
                message,
                ServerMessage::FormChoiceClose(_) | ServerMessage::FortuneClose(_)
            )),
            "a client close was answered before reply {index}: {before:?}"
        );
    }

    // The dropped requests and the closes get no reply. The barrier's class has its own bucket.
    session_barrier(&mut f.a, |message| item_class_reply(message).is_some()).await;
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_ixs_03_disabled_fortune_refuses_menu_and_event() {
    let mut f = Fixture::new(false, true, false).await;
    f.menu(0).await;
    let ServerMessage::NpcWindowClose(closed) = receive_matching(
        &mut f.a,
        "disabled fortune",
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
    let message = receive_matching(&mut f.a, "fortune event's failure branch", |message| {
        matches!(
            message,
            ServerMessage::NpcDialog(_) | ServerMessage::FortuneOpen(_)
        )
    })
    .await;
    assert!(matches!(message, ServerMessage::NpcDialog(dialogue) if dialogue.text == "test.failed"));
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_ixs_menu_rules_cover_item_extras_and_market_actions() {
    let mut f = Fixture::new(false, true, false).await;
    let npc = f.npcs[&MENU];
    gm(&mut f.a, "money 101").await;
    f.a.interact(npc).unwrap();
    let reply = receive_matching(&mut f.a, "menu opening refusal", |message| {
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

    gm(&mut f.a, "money 102").await;
    for choice in 0..5 {
        f.menu(choice).await;
        let reply = receive_matching(&mut f.a, "menu choice refusal", |message| {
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
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_ixs_05_showcase_event_award_rule_and_sessionless_openings() {
    let mut f = Fixture::new(true, true, false).await;
    f.menu(1).await;
    let ServerMessage::FeatureOpen(open) = receive_matching(&mut f.a, "preview menu", |message| {
        matches!(message, ServerMessage::FeatureOpen(_))
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!((open.window, open.arg), (FeatureWindow::Preview, 2));
    f.a.interact(f.npcs[&10]).unwrap();
    for (window, arg) in [(FeatureWindow::Preview, 3), (FeatureWindow::CharSeal, 0)] {
        let ServerMessage::FeatureOpen(open) = receive_matching(&mut f.a, "event feature", |message| {
            matches!(message, ServerMessage::FeatureOpen(_))
        })
        .await
        else {
            unreachable!()
        };
        assert_eq!((open.window, open.arg), (window, arg));
    }
    f.a.interact(f.npcs[&11]).unwrap();
    let ServerMessage::ItemShowcase(show) = receive_matching(&mut f.a, "event showcase", |message| {
        matches!(message, ServerMessage::ItemShowcase(_))
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!((show.item, show.durability, show.delay), (501, Some(12), 0.75));
    assert_eq!(show.text.unwrap().args, ["extra"]);
    receive_matching(&mut f.b, "zone showcase announcement", |message| matches!(message, ServerMessage::Notice(notice) if notice.text.as_deref() == Some("test.offer"))).await;
    f.a.interact(f.npcs[&12]).unwrap();
    receive_matching(&mut f.a, "item is given before showcase", |message| matches!(message, ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Script)).await;
    let ServerMessage::ItemShowcase(show) = receive_matching(&mut f.a, "give_item showcase", |message| {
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
    receive_matching(&mut f.a, "item_gained announcement", |message| matches!(message, ServerMessage::Notice(notice) if notice.text.as_deref() == Some("test.rules"))).await;
    f.a.party_invite(cs_proto::PartyInvite {
        name: "Falcon".into(),
    })
    .unwrap();
    let ServerMessage::PartyInvited(invited) =
        receive_matching(&mut f.b, "showcase party invitation", |message| {
            matches!(message, ServerMessage::PartyInvited(_))
        })
        .await
    else {
        unreachable!()
    };
    f.b.party_answer(cs_proto::PartyAnswer {
        from: invited.from,
        accept: true,
        blocked: false,
    })
    .unwrap();
    receive_matching(&mut f.b, "showcase party joined", |message| {
        matches!(message, ServerMessage::PartyInfo(_))
    })
    .await;

    f.a.interact(f.npcs[&13]).unwrap();
    for label in ["test.active", "test.second", "test.third", "test.summary"] {
        let ServerMessage::ItemShowcase(show) = receive_matching(&mut f.a, "bare showcase", |message| {
            matches!(message, ServerMessage::ItemShowcase(_))
        })
        .await
        else {
            unreachable!()
        };
        assert_eq!((show.item, show.text, show.delay), (501, None, 0.25));
        let ServerMessage::Notice(notice) = receive_matching(&mut f.a, label, |message| matches!(message, ServerMessage::Notice(notice) if notice.text.as_deref() == Some(label))).await else { unreachable!() };
        assert_eq!(notice.args, ["Kestrel", "@test.item"]);
    }
    for label in ["test.second", "test.third", "test.summary"] {
        receive_matching(&mut f.b, label, |message| {
            assert!(!matches!(message, ServerMessage::Notice(notice) if notice.text.as_deref() == Some("test.active")));
            matches!(message, ServerMessage::Notice(notice) if notice.text.as_deref() == Some(label))
        }).await;
    }
    f.server.shutdown().await.unwrap();
}

async fn make_seal(f: &mut Fixture) -> (Pos, u64) {
    let (at, serial) = scroll();
    f.a.seal_list(SealList {
        seq: 10,
        mode: SealMode::Seal,
        at: at.clone(),
        serial,
    })
    .unwrap();
    let ServerMessage::SealCandidates(candidates) =
        receive_matching(&mut f.a, "seal candidates", |message| {
            matches!(message, ServerMessage::SealCandidates(_))
        })
        .await
    else {
        unreachable!()
    };
    assert_eq!(
        candidates
            .slots
            .iter()
            .map(|slot| slot.selectable)
            .collect::<Vec<_>>(),
        [false, true, false]
    );
    item_result(&mut f.a, 10, ItemCode::Ok).await;

    gm(&mut f.a, "money 8").await;
    for (seq, character, name, result) in [
        (11, f.target, "Stale", ItemCode::Stale),
        (12, f.first, "Kestrel", ItemCode::NotAllowed),
        (23, f.target, "Finch", ItemCode::NotEnoughMoney),
        (13, f.target, "Finch", ItemCode::Ok),
    ] {
        if result == ItemCode::Ok {
            gm(&mut f.a, "money 100").await;
        }
        f.a.seal_character(SealCharacter {
            seq,
            at: at.clone(),
            serial,
            character: character.0,
            name: name.into(),
            code: "secret123".into(),
        })
        .unwrap();
        if result != ItemCode::Ok {
            item_result(&mut f.a, seq, result).await;
        }
    }
    let ServerMessage::InventoryUpdate(update) = receive_matching(&mut f.a, "sealed item delivered first", |message| matches!(message, ServerMessage::InventoryUpdate(change) if change.reason == InventoryReason::Seal)).await else { unreachable!() };
    let sealed = update
        .changes
        .iter()
        .find(|change| change.inst.as_ref().is_some_and(|item| item.item == SEALED))
        .unwrap();
    let instance = sealed.inst.as_ref().unwrap();
    assert_eq!(update.money, Some(91));
    assert_ne!(sealed.pos, at);
    assert_eq!(instance.count, 1);
    let ServerMessage::SealRecords(records) = receive_matching(&mut f.a, "seal record after create", |message| matches!(message, ServerMessage::SealRecords(records) if records.records.iter().any(|row| row.serial == instance.serial))).await else { unreachable!() };
    assert_eq!(records.records[0].name, "Finch");
    item_result(&mut f.a, 13, ItemCode::Ok).await;
    (sealed.pos.clone(), instance.serial)
}

#[tokio::test]
async fn t_ixs_06_07_08_trade_sealed_character_info_and_release() {
    let mut f = Fixture::new(true, true, false).await;
    let (at, serial) = make_seal(&mut f).await;
    f.a.seal_info_request(SealInfoRequest { seq: 14, serial })
        .unwrap();
    let ServerMessage::SealInfo(info) = receive_matching(&mut f.a, "carried seal information", |message| {
        matches!(message, ServerMessage::SealInfo(_))
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(
        (info.money, info.character.name.as_str(), info.places[0].count),
        (151, "Finch", 3)
    );
    item_result(&mut f.a, 14, ItemCode::Ok).await;
    let npc = f.npcs[&MENU];
    assert!(f.server.open_storage_for_test(1, 1, f.first, npc));
    let ServerMessage::StorageOpen(storage) = receive_matching(&mut f.a, "open seal storage", |message| {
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
    f.a.move_item(cs_proto::ItemMove {
        seq: 30,
        from: at.clone(),
        to: stored.clone(),
        serial,
        count: 1,
    })
    .unwrap();
    item_result(&mut f.a, 30, ItemCode::Ok).await;
    f.a.seal_info_request(SealInfoRequest { seq: 31, serial })
        .unwrap();
    receive_matching(
        &mut f.a,
        "stored seal information",
        |message| matches!(message, ServerMessage::SealInfo(info) if info.serial == serial),
    )
    .await;
    item_result(&mut f.a, 31, ItemCode::Ok).await;
    f.a.send(ClientMessage::NpcWindowClose(cs_proto::NpcWindowClose {
        npc,
        window: NpcWindow::Storage,
        code: None,
        detail: None,
    }))
    .unwrap();
    f.a.seal_info_request(SealInfoRequest { seq: 32, serial })
        .unwrap();
    item_result(&mut f.a, 32, ItemCode::Stale).await;

    assert!(f.server.open_storage_for_test(1, 1, f.first, npc));
    receive_matching(&mut f.a, "reopen seal storage", |message| {
        matches!(message, ServerMessage::StorageOpen(_))
    })
    .await;
    f.a.move_item(cs_proto::ItemMove {
        seq: 33,
        from: stored,
        to: at.clone(),
        serial,
        count: 1,
    })
    .unwrap();
    item_result(&mut f.a, 33, ItemCode::Ok).await;
    f.a.send(ClientMessage::NpcWindowClose(cs_proto::NpcWindowClose {
        npc,
        window: NpcWindow::Storage,
        code: None,
        detail: None,
    }))
    .unwrap();
    f.b.seal_info_request(SealInfoRequest { seq: 15, serial })
        .unwrap();
    item_result(&mut f.b, 15, ItemCode::Stale).await;
    f.a.ask_trade(f.observer).unwrap();
    receive_matching(&mut f.b, "trade invitation", |message| {
        matches!(message, ServerMessage::TradeAsked(_))
    })
    .await;
    f.b.answer_trade(true).unwrap();
    for bot in [&mut f.a, &mut f.b] {
        receive_matching(
            bot,
            "trade open",
            |message| matches!(message, ServerMessage::TradeState(state) if state.state == TradePhase::Open),
        )
        .await;
    }
    f.a.offer_trade(TradeOffer {
        seq: 16,
        at,
        serial,
        count: 1,
    })
    .unwrap();
    receive_matching(&mut f.b, "seal record before trade offer", |message| matches!(message, ServerMessage::SealRecords(records) if records.records.iter().any(|row| row.serial == serial))).await;
    receive_matching(&mut f.b, "sealed item offer", |message| matches!(message, ServerMessage::TradeOffers(offer) if offer.items.iter().any(|entry| entry.inst.serial == serial))).await;
    f.b.seal_info_request(SealInfoRequest { seq: 17, serial })
        .unwrap();
    receive_matching(
        &mut f.b,
        "offered seal information",
        |message| matches!(message, ServerMessage::SealInfo(info) if info.serial == serial),
    )
    .await;
    item_result(&mut f.b, 17, ItemCode::Ok).await;
    f.a.decide_trade().unwrap();
    f.b.decide_trade().unwrap();

    let ServerMessage::InventoryUpdate(received) = receive_matching(&mut f.b, "trade delivered sealed item", |message| matches!(message, ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Trade)).await else { unreachable!() };
    let at = received
        .changes
        .iter()
        .find(|change| change.inst.as_ref().is_some_and(|item| item.serial == serial))
        .unwrap()
        .pos
        .clone();
    f.a.seal_info_request(SealInfoRequest { seq: 21, serial })
        .unwrap();
    item_result(&mut f.a, 21, ItemCode::Stale).await;
    f.a.send(ClientMessage::ReturnToCharacterSelect(
        cs_proto::ReturnToCharacterSelect {},
    ))
    .unwrap();
    let ServerMessage::CharacterList(list) =
        receive_matching(&mut f.a, "sealing account's character list", |message| {
            matches!(message, ServerMessage::CharacterList(_))
        })
        .await
    else {
        unreachable!()
    };
    assert!(list.slots[1].is_none());
    f.a.send(ClientMessage::SelectCharacter(cs_proto::SelectCharacter {
        id: f.target.0,
    }))
    .unwrap();
    let rejected = timeout(WAIT, async {
        loop {
            match f.a.recv_without_social_notices().await {
                Ok(ServerMessage::EnterWorld(_)) => panic!("sealed character entered the world"),
                Ok(_) => continue,
                Err(error) => break error,
            }
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        rejected,
        cs_bot::BotError::Disconnected(cs_proto::DisconnectReason::Other)
    ));
    f.b.seal_list(SealList {
        seq: 18,
        mode: SealMode::Unseal,
        at: at.clone(),
        serial,
    })
    .unwrap();
    let ServerMessage::SealCandidates(candidates) =
        receive_matching(&mut f.b, "release candidates", |message| {
            matches!(message, ServerMessage::SealCandidates(_))
        })
        .await
    else {
        unreachable!()
    };
    assert_eq!(
        candidates
            .slots
            .iter()
            .map(|slot| slot.selectable)
            .collect::<Vec<_>>(),
        [false, true, true]
    );
    item_result(&mut f.b, 18, ItemCode::Ok).await;
    f.b.unseal_character(UnsealCharacter {
        seq: 19,
        at: at.clone(),
        serial,
        slot: 0,
    })
    .unwrap();
    item_result(&mut f.b, 19, ItemCode::Stale).await;
    f.b.unseal_character(UnsealCharacter {
        seq: 20,
        at,
        serial,
        slot: 2,
    })
    .unwrap();
    receive_matching(&mut f.b, "release consumes sealed item", |message| matches!(message, ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Seal)).await;
    receive_matching(
        &mut f.b,
        "release removes record",
        |message| matches!(message, ServerMessage::SealRecords(records) if records.removed.contains(&serial)),
    )
    .await;
    item_result(&mut f.b, 20, ItemCode::Ok).await;
    let restored = f
        .server
        .storage()
        .load_character(f.target)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    let other = f
        .server
        .storage()
        .load_character(f.other)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!((restored.account_id, restored.slot), (other.account_id, Some(2)));
    assert_eq!(restored.state.money, 151);
    assert_eq!(restored.state.inventory[0].item.count, 3);
    assert_eq!(restored.state.skill_points, BTreeMap::from([(1, 5)]));
    f.b.send(ClientMessage::ReturnToCharacterSelect(
        cs_proto::ReturnToCharacterSelect {},
    ))
    .unwrap();
    let ServerMessage::CharacterList(list) =
        receive_matching(&mut f.b, "releasing account's character list", |message| {
            matches!(message, ServerMessage::CharacterList(_))
        })
        .await
    else {
        unreachable!()
    };
    assert_eq!(list.slots[2].as_ref().unwrap().id, f.target.0);
    let released = f.b.select_character(f.target.0).await.unwrap();
    let arrived = f.b.zone_ready(released.zone).await.unwrap();
    assert_eq!(arrived.inventory.unwrap().money, 151);
    let path = f.server.config().storage.path.clone();
    f.server.shutdown().await.unwrap();

    // ISV-110: the seal and the release are each logged once, naming the sealed item and the character.
    let sql = rusqlite::Connection::open(path).unwrap();
    let rows: Vec<(String, i64, Option<i64>, Option<i64>)> = sql
        .prepare(
            "SELECT kind, serial, from_character, to_character FROM item_log
             WHERE kind IN ('seal', 'unseal') ORDER BY id",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let serial = i64::try_from(serial).unwrap();
    let target = i64::try_from(f.target.0).unwrap();
    assert_eq!(
        rows,
        [
            (
                "seal".to_owned(),
                serial,
                Some(target),
                Some(i64::try_from(f.first.0).unwrap())
            ),
            (
                "unseal".to_owned(),
                serial,
                Some(i64::try_from(f.other.0).unwrap()),
                Some(target)
            ),
        ]
    );
}

/// IXS-047: a sealed item shown in a browsed stall answers `SealInfo` and `ok`; before the browse, after the
/// browser leaves and after the owner closes the stall it is `stale`. (Storage is the only NPC session list that
/// carries item instances; that place is covered by `t_ixs_06_07_08_trade_sealed_character_info_and_release`.)
#[tokio::test]
async fn ixs_047_seal_info_from_a_browsed_stall_and_stale_once_it_is_left() {
    use cs_bot::proto::{StallAdd, StallBrowse, StallOpen, StallStart};

    let mut f = Fixture::new(true, true, false).await;
    let (at, serial) = make_seal(&mut f).await;
    let owner = f.actor;
    f.a.stall_open(StallOpen { seq: 40 }).unwrap();
    item_result(&mut f.a, 40, ItemCode::Ok).await;
    f.a.stall_add(StallAdd {
        seq: 41,
        place: 0,
        at,
        serial,
        count: 1,
        price: 10,
    })
    .unwrap();
    item_result(&mut f.a, 41, ItemCode::Ok).await;
    f.a.stall_start(StallStart {
        seq: 42,
        title: "Seals".into(),
    })
    .unwrap();
    item_result(&mut f.a, 42, ItemCode::Ok).await;

    f.b.seal_info_request(SealInfoRequest { seq: 50, serial })
        .unwrap();
    item_result(&mut f.b, 50, ItemCode::Stale).await;
    f.b.stall_browse(StallBrowse { seq: 51, owner }).unwrap();
    receive_matching(&mut f.b, "seal record before the stall contents", |message| matches!(message, ServerMessage::SealRecords(records) if records.records.iter().any(|row| row.serial == serial))).await;
    receive_matching(&mut f.b, "browsed stall shows the sealed item", |message| matches!(message, ServerMessage::StallContents(contents) if contents.open && contents.places.iter().any(|place| place.inst.serial == serial))).await;
    item_result(&mut f.b, 51, ItemCode::Ok).await;
    f.b.seal_info_request(SealInfoRequest { seq: 52, serial })
        .unwrap();
    let ServerMessage::SealInfo(info) = receive_matching(
        &mut f.b,
        "stall seal information",
        |message| matches!(message, ServerMessage::SealInfo(info) if info.serial == serial),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!((info.money, info.character.name.as_str()), (151, "Finch"));
    item_result(&mut f.b, 52, ItemCode::Ok).await;

    f.b.stall_leave().unwrap();
    f.b.seal_info_request(SealInfoRequest { seq: 53, serial })
        .unwrap();
    item_result(&mut f.b, 53, ItemCode::Stale).await;

    f.b.stall_browse(StallBrowse { seq: 54, owner }).unwrap();
    item_result(&mut f.b, 54, ItemCode::Ok).await;
    f.b.seal_info_request(SealInfoRequest { seq: 55, serial })
        .unwrap();
    item_result(&mut f.b, 55, ItemCode::Ok).await;
    f.a.stall_close().unwrap();
    receive_matching(
        &mut f.b,
        "closed stall ends the browse",
        |message| matches!(message, ServerMessage::StallContents(contents) if !contents.open),
    )
    .await;
    f.b.seal_info_request(SealInfoRequest { seq: 56, serial })
        .unwrap();
    item_result(&mut f.b, 56, ItemCode::Stale).await;
    f.server.shutdown().await.unwrap();
}

async fn gm(bot: &mut Bot, line: &str) -> cs_proto::GmResult {
    bot.gm_command(line).unwrap();
    let ServerMessage::GmResult(result) = receive_matching(bot, "GM item extras", |message| {
        matches!(message, ServerMessage::GmResult(_))
    })
    .await
    else {
        unreachable!()
    };
    assert!(result.ok, "{line}: {result:?}");
    result
}

async fn check_fortune_close(bot: &mut Bot, token: u32, reason: FortuneCloseReason) {
    let ServerMessage::FortuneClose(closed) = receive_matching(bot, "fortune close", |message| {
        matches!(message, ServerMessage::FortuneClose(_))
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!((closed.token, closed.reason), (token, reason));
}

#[tokio::test]
async fn t_ixs_04_npc_range_timeout_replacement_and_death() {
    let mut f = Fixture::start(true, false, false, true).await;
    f.menu(0).await;
    let first = f.fortune_open().await;
    gm(&mut f.a, "goto 1 16 4").await;
    advance_ticks(&f.server, 41).await;
    check_fortune_close(&mut f.a, first.token, FortuneCloseReason::TooFar).await;
    gm(&mut f.a, "goto 1 4 4").await;

    f.menu(0).await;
    let second = f.fortune_open().await;
    f.a.interact(f.npcs[&MENU]).unwrap();
    check_fortune_close(&mut f.a, second.token, FortuneCloseReason::Closed).await;
    receive_matching(&mut f.a, "next menu", |message| {
        matches!(message, ServerMessage::NpcMenu(_))
    })
    .await;
    f.a.npc_menu_choice(f.npcs[&MENU], 1, 0).unwrap();
    let third = f.fortune_open().await;
    advance_ticks(&f.server, 401).await;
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
    session_barrier(
        &mut f.a,
        |message| matches!(message, ServerMessage::SkillFire(fire) if fire.skill == 603),
    )
    .await;
    f.server.set_fortune_time_for_test(50_000 * SECS_PER_DAY);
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
    let ServerMessage::FormChoiceClose(closed) =
        receive_matching(&mut f.a, "choice closed on death", |message| {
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
    f.server.shutdown().await.unwrap();
}

/// A `FormChoose` on an ended session's token is `stale`, and no `FormChoiceClose` came before it.
async fn choice_ended_silently(bot: &mut Bot, token: u32, seq: u16) {
    bot.form_choose(FormChoose { seq, token, row: 1 }).unwrap();
    let message = receive_matching(bot, "choice on an ended session", |message| {
        matches!(message, ServerMessage::FormChoiceClose(_))
            || matches!(message, ServerMessage::ItemResult(result) if result.seq == seq)
    })
    .await;
    assert!(
        matches!(&message, ServerMessage::ItemResult(result) if result.code == ItemCode::Stale),
        "the session ended with a reply or the choice was not stale: {message:?}"
    );
}

/// IXS-004 (T-IXS-02 "zone change and logout end the session as stated"): `FormChoiceClose` from the client
/// ends the session without a reply, and a zone change and a logout end it silently. Death and the timeout are
/// `t_ixs_04_npc_range_timeout_replacement_and_death` and `t_ixs_02_choice_refusals_cost_override_and_timeout`.
/// Zone ticks are manual, so the one-second timeout never ends a session here.
#[tokio::test]
async fn ixs_004_client_close_zone_change_and_logout_end_the_choice_silently() {
    let mut f = Fixture::start(true, false, false, true).await;
    let open = f.form_open().await;
    f.a.form_choice_close(cs_proto::FormChoiceClose {
        token: open.token,
        reason: FormChoiceCloseReason::Closed,
    })
    .unwrap();
    choice_ended_silently(&mut f.a, open.token, 1).await;

    let open = f.form_open().await;
    f.a.gm_command("zone 2").unwrap();
    let message = receive_matching(&mut f.a, "zone change", |message| {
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
        cs_proto::ReturnToCharacterSelect {},
    ))
    .unwrap();
    let message = receive_matching(&mut f.a, "character list", |message| {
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
    f.server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_ixs_07_nation_check_and_gm_restore_a_missing_item() {
    let mut f = Fixture::new(true, true, true).await;
    let (at, serial) = make_seal(&mut f).await;
    f.a.unseal_character(UnsealCharacter {
        seq: 22,
        at,
        serial,
        slot: 1,
    })
    .unwrap();
    let refusal = item_result(&mut f.a, 22, ItemCode::NotAllowed).await;
    assert_eq!(refusal.detail.unwrap().text, "items.seal.nation");
    assert!(
        gm(&mut f.a, "sealed list")
            .await
            .text
            .contains(&serial.to_string())
    );
    gm(&mut f.a, "take 503 1").await;
    f.a.send(ClientMessage::ReturnToCharacterSelect(
        cs_proto::ReturnToCharacterSelect {},
    ))
    .unwrap();
    let ServerMessage::CharacterList(list) = receive_matching(&mut f.a, "source character list", |message| {
        matches!(message, ServerMessage::CharacterList(_))
    })
    .await
    else {
        unreachable!()
    };
    assert!(list.slots[1].is_none());
    let entered = f.a.select_character(f.first.0).await.unwrap();
    f.a.zone_ready(entered.zone).await.unwrap();
    assert!(gm(&mut f.a, "sealed list").await.text.contains("missing"));
    gm(&mut f.a, &format!("sealed restore {} ExtrasRecovery 2", f.target)).await;
    let restored = f
        .server
        .storage()
        .load_character(f.target)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    let account = f
        .server
        .storage()
        .get_account_by_name("ExtrasRecovery")
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!((restored.account_id, restored.slot), (Some(account.id), Some(2)));
    f.server.shutdown().await.unwrap();
}

fn gained_notice(message: &ServerMessage) -> bool {
    matches!(message, ServerMessage::Notice(notice)
        if notice.text.as_deref().is_some_and(|text| text.starts_with("test.gained.")))
}

async fn gained(bot: &mut Bot) -> String {
    let ServerMessage::Notice(notice) =
        receive_matching(bot, "item_gained announcement", gained_notice).await
    else {
        unreachable!()
    };
    notice.text.unwrap()
}

/// IXS-022: `item_gained` runs for a GM's gift and a received trade with `source` the update's
/// reason and `count` the number gained this time, also when it joined an existing stack; a move
/// within the character's own places and a storage withdrawal are no gain. (The `script` source
/// is in t_ixs_05.)
#[tokio::test]
async fn ixs_022_item_gained_counts_gm_and_trade_gains_but_not_own_moves() {
    let mut f = Fixture::new(true, true, false).await;
    let (at, serial) = scroll();
    // The gift's update and announcement may come before or after the GM reply.
    f.a.gm_command("give 502 3").unwrap();
    let (mut replied, mut joined, mut announced) = (false, None, None);
    timeout(WAIT, async {
        while !replied || joined.is_none() || announced.is_none() {
            match f.a.recv_without_social_notices().await.unwrap() {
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
    f.a.move_item(cs_proto::ItemMove {
        seq: 40,
        from: at,
        to: moved.clone(),
        serial,
        count: 0,
    })
    .unwrap();
    item_result(&mut f.a, 40, ItemCode::Ok).await;
    // A deposit and a withdrawal are no gain either.
    let npc = f.npcs[&MENU];
    assert!(f.server.open_storage_for_test(1, 1, f.first, npc));
    let ServerMessage::StorageOpen(storage) = receive_matching(&mut f.a, "open storage", |message| {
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
        f.a.move_item(cs_proto::ItemMove {
            seq,
            from,
            to,
            serial,
            count: 0,
        })
        .unwrap();
        item_result(&mut f.a, seq, ItemCode::Ok).await;
    }
    f.a.send(ClientMessage::NpcWindowClose(cs_proto::NpcWindowClose {
        npc,
        window: NpcWindow::Storage,
        code: None,
        detail: None,
    }))
    .unwrap();
    zone_barrier(&mut f.a, f.observer, gained_notice).await;

    gm(&mut f.a, "give 502 2 Falcon").await;
    assert_eq!(gained(&mut f.b).await, "test.gained.gm.2");
    f.a.ask_trade(f.observer).unwrap();
    receive_matching(&mut f.b, "trade invitation", |message| {
        matches!(message, ServerMessage::TradeAsked(_))
    })
    .await;
    f.b.answer_trade(true).unwrap();
    for bot in [&mut f.a, &mut f.b] {
        receive_matching(
            bot,
            "trade open",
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
    receive_matching(
        &mut f.b,
        "scroll offer",
        |message| matches!(message, ServerMessage::TradeOffers(offer) if !offer.items.is_empty()),
    )
    .await;
    f.a.decide_trade().unwrap();
    f.b.decide_trade().unwrap();
    receive_matching(&mut f.b, "trade delivery", |message| {
        matches!(message, ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Trade)
    })
    .await;
    assert_eq!(gained(&mut f.b).await, "test.gained.trade.1");
    zone_barrier(&mut f.a, f.observer, gained_notice).await;
    f.server.shutdown().await.unwrap();
}

/// IXS-060: `showcase <item> [name]` shows that character the item's showcase without giving it,
/// and `fortune reset [name]` clears today's draws, so the same day another fortune opens. The
/// commands' levels, parse failures and masking of higher GMs are T-GM-01's table (GM-002).
#[tokio::test]
async fn ixs_060_gm_showcase_and_fortune_reset_effects() {
    let mut f = Fixture::new(true, true, false).await;
    gm(&mut f.a, "showcase 501 Falcon").await;
    let message = receive_matching(&mut f.b, "GM showcase", |message| {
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
    session_barrier(&mut f.b, |message| {
        matches!(message, ServerMessage::InventoryUpdate(_))
    })
    .await;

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
    let ServerMessage::NpcWindowClose(refused) = receive_matching(
        &mut f.a,
        "daily fortune limit",
        |message| matches!(message, ServerMessage::NpcWindowClose(closed) if closed.code.is_some()),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(refused.detail.unwrap().text, "items.fortune.used");

    gm(&mut f.a, "fortune reset Kestrel").await;
    f.menu(0).await;
    let reopened = f.fortune_open().await;
    assert_ne!(reopened.token, open.token);
    f.server.shutdown().await.unwrap();
}

/// The seal rules of IXS-070, each switched on by the acting character's money so one fixture
/// can drive them all. `target` is the stored character's view and `sealed` the item's.
const SEAL_RULES: &str = "
return {
    seal_allowed=function(character,target)
        if character.money == 7 then
            return {code='requirements',detail={text='test.seal',args={target.name,tostring(target.level)}}}
        end
        return {code='ok'}
    end,
    seal_code_check=function(character,code)
        return code == 'open-sesame'
    end,
    seal_cost=function(character,target)
        return target.level * 10
    end,
    seal_info_allowed=function(character,sealed)
        return character.money ~= 13
    end,
    unseal_allowed=function(character,sealed)
        if character.money == 14 then
            return {code='not_allowed',detail={text='test.unseal',args={tostring(sealed.id),tostring(sealed.count)}}}
        end
        return {code='ok'}
    end,
}
";

/// IXS-070: every seal rule overrides its default. `seal_allowed` sees the stored target's view
/// (the offline Finch, level 3) and its refusal and detail reach the client; `seal_code_check`
/// replaces the code service; `seal_cost` sets the price; `seal_info_allowed` false refuses the
/// information; `unseal_allowed` sees the sealed item's view and can refuse a release.
#[tokio::test]
async fn ixs_070_seal_rules_override_with_target_and_sealed_views() {
    let release = release_with_rules(true, true, false, SEAL_RULES);
    let mut f = Fixture::launch(&release, false, false).await;
    let (at, serial) = scroll();
    let seal = |seq, code: &str| SealCharacter {
        seq,
        at: at.clone(),
        serial,
        character: f.target.0,
        name: "Finch".into(),
        code: code.into(),
    };
    let (refused, wrong, sealed) = (
        seal(50, "open-sesame"),
        seal(51, "secret123"),
        seal(52, "open-sesame"),
    );

    gm(&mut f.a, "money 7").await;
    f.a.seal_character(refused).unwrap();
    let detail = item_result(&mut f.a, 50, ItemCode::Requirements)
        .await
        .detail
        .unwrap();
    assert_eq!(
        (detail.text.as_str(), detail.args.as_slice()),
        ("test.seal", &["Finch".to_owned(), "3".to_owned()][..])
    );

    gm(&mut f.a, "money 100").await;
    f.a.seal_character(wrong).unwrap();
    let detail = item_result(&mut f.a, 51, ItemCode::Requirements)
        .await
        .detail
        .unwrap();
    assert_eq!(detail.text, "items.service.secret_wrong");
    f.a.seal_character(sealed).unwrap();
    let ServerMessage::InventoryUpdate(update) = receive_matching(&mut f.a, "sealed item", |message| {
        matches!(message, ServerMessage::InventoryUpdate(change) if change.reason == InventoryReason::Seal)
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(update.money, Some(70), "seal_cost: the target's level 3 x 10");
    let made = update
        .changes
        .iter()
        .find(|change| change.inst.as_ref().is_some_and(|item| item.item == SEALED))
        .unwrap();
    let (made_at, made) = (made.pos.clone(), made.inst.as_ref().unwrap().serial);
    item_result(&mut f.a, 52, ItemCode::Ok).await;

    gm(&mut f.a, "money 13").await;
    f.a.seal_info_request(SealInfoRequest {
        seq: 53,
        serial: made,
    })
    .unwrap();
    item_result(&mut f.a, 53, ItemCode::NotAllowed).await;
    gm(&mut f.a, "money 12").await;
    f.a.seal_info_request(SealInfoRequest {
        seq: 54,
        serial: made,
    })
    .unwrap();
    receive_matching(
        &mut f.a,
        "allowed seal information",
        |message| matches!(message, ServerMessage::SealInfo(info) if info.serial == made),
    )
    .await;
    item_result(&mut f.a, 54, ItemCode::Ok).await;

    gm(&mut f.a, "money 14").await;
    let release = |seq| UnsealCharacter {
        seq,
        at: made_at.clone(),
        serial: made,
        slot: 1,
    };
    f.a.unseal_character(release(55)).unwrap();
    let detail = item_result(&mut f.a, 55, ItemCode::NotAllowed)
        .await
        .detail
        .unwrap();
    assert_eq!(
        (detail.text.as_str(), detail.args.as_slice()),
        ("test.unseal", &[SEALED.to_string(), "1".to_owned()][..])
    );
    gm(&mut f.a, "money 15").await;
    f.a.unseal_character(release(56)).unwrap();
    item_result(&mut f.a, 56, ItemCode::Ok).await;
    f.server.shutdown().await.unwrap();
}

/// IXS-081: a sealed character's information carries at most 128 items, and while a seal's
/// storage write is pending (its reply held back by a test hook) the actor's places
/// stay locked: another GM's gift is refused until the write completes.
#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn ixs_081_seal_information_cap_and_places_locked_while_pending() {
    const AREAS: &str = "
[[row]]
id=0
key='equipment'
kind='worn'
[[row]]
id=1
key='bag'
kind='bag'
size=200
";
    let release = release_with_areas(true, true, false, RULES, Some(AREAS));
    let mut f = Fixture::launch(&release, false, false).await;
    let (made_at, made) = make_seal(&mut f).await;

    // The offline, sealed Finch now carries 130 items.
    let path = f.db.clone();
    let db = SqliteStorage::open_default(&path).unwrap();
    let mut finch = db.load_character(f.target).unwrap().unwrap();
    finch.state.inventory = (0..130)
        .map(|index| InventorySlot {
            place: ItemPlace { area: 1, index },
            ..slot(501, (1 << 48) + 7000 + u64::from(index), 1)
        })
        .collect::<Vec<_>>()
        .into();
    db.save_character_state(f.target, &finch.state).unwrap();
    f.a.seal_info_request(SealInfoRequest {
        seq: 60,
        serial: made,
    })
    .unwrap();
    let ServerMessage::SealInfo(info) = receive_matching(&mut f.a, "capped seal information", |message| {
        matches!(message, ServerMessage::SealInfo(_))
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(info.places.len(), 128);
    item_result(&mut f.a, 60, ItemCode::Ok).await;

    // A release whose storage reply the zone holds back stays pending and keeps the places locked.
    let (scroll_at, scroll_serial) = scroll();
    assert_eq!(
        f.server.test_item_transfers(1, 1, f.first, Some(true)).await,
        Some((false, false))
    );
    f.a.unseal_character(UnsealCharacter {
        seq: 61,
        at: made_at,
        serial: made,
        slot: 1,
    })
    .unwrap();
    timeout(WAIT, async {
        while f.server.test_item_transfers(1, 1, f.first, None).await != Some((true, false)) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the release did not become pending");
    // The actor's own requests queue behind the pending one; another GM's gift to the actor is
    // refused while it is pending, and accepted once it completes.
    assert!(
        f.server
            .set_character_gm_level_for_test(1, 1, f.other, GmLevel::Administrator)
            .await
    );
    f.b.gm_command("give 501 1 Kestrel").unwrap();
    let ServerMessage::GmResult(refused) = receive_matching(&mut f.b, "GM gift while pending", |message| {
        matches!(message, ServerMessage::GmResult(_))
    })
    .await
    else {
        unreachable!()
    };
    assert!(!refused.ok, "{refused:?}");
    assert_eq!(
        f.server.test_item_transfers(1, 1, f.first, Some(false)).await,
        Some((true, false))
    );
    item_result(&mut f.a, 61, ItemCode::Ok).await;
    gm(&mut f.b, "give 501 1 Kestrel").await;
    f.a.move_item(cs_proto::ItemMove {
        seq: 62,
        from: scroll_at,
        to: Pos { area: 1, index: 150 },
        serial: scroll_serial,
        count: 0,
    })
    .unwrap();
    item_result(&mut f.a, 62, ItemCode::Ok).await;
    f.server.shutdown().await.unwrap();
}

/// Seeds another character on Kestrel's account, of its nation.
fn sibling(db: &SqliteStorage, first: CharId, slot: u8, name: &str, level: u16) -> CharId {
    let actor = db.load_character(first).unwrap().unwrap();
    db.create_character(&NewCharacter {
        account_id: actor.account_id.unwrap(),
        name: name.into(),
        world: 1,
        slot,
        nation: actor.nation,
        race: actor.race,
        class: actor.class,
        appearance: actor.appearance,
        state: cs_storage::CharacterState {
            level,
            inventory: Default::default(),
            ..actor.state
        },
    })
    .unwrap()
    .id
}

fn seal_request(bot: &Bot, seq: u16, character: CharId, name: &str) {
    let (at, serial) = scroll();
    bot.seal_character(SealCharacter {
        seq,
        at,
        serial,
        character: character.0,
        name: name.into(),
        code: "secret123".into(),
    })
    .unwrap();
}

/// Waits for a seal's `InventoryUpdate` and then its `ItemResult { ok }`, returning the clan
/// events that arrived meanwhile (the departure is published before the seal's result).
async fn sealed(bot: &mut Bot, seq: u16) -> Vec<cs_proto::ClanEvent> {
    let mut events = Vec::new();
    let mut updated = false;
    timeout(WAIT, async {
        loop {
            match bot.recv_without_social_notices().await.unwrap() {
                ServerMessage::InventoryUpdate(update) if update.reason == InventoryReason::Seal => {
                    updated = true;
                }
                ServerMessage::ClanEvent(event) => events.push(event),
                ServerMessage::ItemResult(result) if result.seq == seq => {
                    assert!(updated, "seal result before the sealed item");
                    assert_eq!(result.code, ItemCode::Ok, "{result:?}");
                    break;
                }
                _ => {}
            }
        }
    })
    .await
    .unwrap();
    events
}

/// The first clan event of `kind`, among those already `seen` or else the next to arrive.
async fn clan_event(
    bot: &mut Bot,
    seen: &[cs_proto::ClanEvent],
    kind: cs_proto::ClanEventKind,
) -> cs_proto::ClanEvent {
    if let Some(event) = seen.iter().find(|event| event.kind == kind) {
        return event.clone();
    }
    let ServerMessage::ClanEvent(event) = receive_matching(
        bot,
        "clan event",
        |message| matches!(message, ServerMessage::ClanEvent(event) if event.kind == kind),
    )
    .await
    else {
        unreachable!()
    };
    event
}

fn sql(path: &std::path::Path) -> rusqlite::Connection {
    rusqlite::Connection::open(path).unwrap()
}

fn raw(id: CharId) -> i64 {
    i64::try_from(id.0).unwrap()
}

/// (chief, members, disbanded) of the clan named `name`.
fn clan_row(conn: &rusqlite::Connection, name: &str) -> (i64, i64, bool) {
    conn.query_row(
        "SELECT chief, (SELECT count(*) FROM clan_members m WHERE m.clan = c.id), disbanded IS NOT NULL
         FROM clans c WHERE name = ?",
        [name],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )
    .unwrap()
}

fn pending_kinds(conn: &rusqlite::Connection, id: CharId) -> Vec<String> {
    conn.prepare("SELECT kind FROM social_pending WHERE character = ? ORDER BY id")
        .unwrap()
        .query_map([raw(id)], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// IXS-044's default `seal_allowed`, each refusal in turn: a clan leader and a war office (an
/// `external` duty) or the nation's ruler are `not_allowed`, a level below `char_seal.min_level`
/// is `requirements`, and none of them is offered in the list. An ordinary member is then sealed
/// and leaves its clan as a member leaving (IXS-045, CSS-157).
#[tokio::test]
async fn ixs_044_default_rule_refuses_leader_office_and_level() {
    let release = release_from(true, true, false, RULES, 6, Some(""));
    let mut extra = [CharId(0); 4];
    let mut path = PathBuf::new();
    let mut f = Fixture::build(
        &release,
        false,
        false,
        |_| {},
        |db, [first, _, finch], at| {
            let wren = sibling(db, first, 2, "Wren", 3);
            let robin = sibling(db, first, 3, "Robin", 1);
            let heron = sibling(db, first, 4, "Heron", 3);
            let plover = sibling(db, first, 5, "Plover", 3);
            super::clans::seed_clan(db, &[finch, first, heron, plover], "Wings");
            sql(at)
                .execute(
                    "UPDATE clan_members SET duty = 3 WHERE character = ?",
                    [raw(heron)],
                )
                .unwrap();
            db.world_request(&cs_storage::world::WorldRequest::Rulers(
                cs_storage::rulers::Request::Commit(
                    1,
                    Box::new(cs_storage::rulers::Change {
                        nation: Some((
                            1,
                            cs_storage::rulers::NationRows {
                                nation: cs_storage::rulers::Nation {
                                    ruler: Some(wren),
                                    ..Default::default()
                                },
                                ..Default::default()
                            },
                        )),
                        ..Default::default()
                    }),
                ),
            ))
            .unwrap();
            extra = [wren, robin, heron, plover];
            path = at.to_owned();
        },
    )
    .await;
    let [wren, robin, heron, plover] = extra;
    for (seq, id, name, code, detail) in [
        (40, f.target, "Finch", ItemCode::NotAllowed, "items.seal.leader"),
        (41, wren, "Wren", ItemCode::NotAllowed, "items.seal.office"),
        (42, heron, "Heron", ItemCode::NotAllowed, "items.seal.office"),
        (43, robin, "Robin", ItemCode::Requirements, "items.seal.level"),
    ] {
        seal_request(&f.a, seq, id, name);
        let refusal = item_result(&mut f.a, seq, code).await;
        assert_eq!(refusal.detail.unwrap().text, detail, "{name}");
    }
    let (at, serial) = scroll();
    f.a.seal_list(SealList {
        seq: 44,
        mode: SealMode::Seal,
        at,
        serial,
    })
    .unwrap();
    let ServerMessage::SealCandidates(candidates) =
        receive_matching(&mut f.a, "seal candidates", |message| {
            matches!(message, ServerMessage::SealCandidates(_))
        })
        .await
    else {
        unreachable!()
    };
    let selectable: Vec<_> = candidates.slots.iter().map(|slot| slot.selectable).collect();
    assert_eq!(selectable, [false, false, false, false, false, true]);
    item_result(&mut f.a, 44, ItemCode::Ok).await;

    seal_request(&f.a, 45, plover, "Plover");
    let seen = sealed(&mut f.a, 45).await;
    assert_eq!(
        clan_event(&mut f.a, &seen, cs_proto::ClanEventKind::Left)
            .await
            .name
            .as_deref(),
        Some("Plover")
    );
    let conn = sql(&path);
    assert_eq!(clan_row(&conn, "Wings"), (raw(f.target), 3, false));
    assert_eq!(pending_kinds(&conn, plover), ["clan_removed"]);
    f.server.shutdown().await.unwrap();
}

/// CSS-157 with IXS-044 and IXS-045: a `seal_allowed` override that permits a chief seals them,
/// and the sealed chief leaves the clan by `clans.chief_leave` with `refuse` treated as
/// `transfer`, in the seal's transaction. The new chief is told at once; the sealed character
/// keeps its friends.
#[tokio::test]
async fn css_157_sealed_chief_leaves_by_chief_leave() {
    let rules = RULES.replace(
        "return {",
        "return {\n    seal_allowed=function(character,target) return {code='ok'} end,",
    );
    for mode in ["transfer", "disband", "refuse"] {
        let social = format!("[clans]\nchief_leave='{mode}'\n");
        let release = release_from(true, true, false, &rules, 3, Some(&social));
        let mut path = PathBuf::new();
        let mut f = Fixture::build(
            &release,
            false,
            false,
            |_| {},
            |db, [first, other, finch], at| {
                super::clans::seed_clan(db, &[finch, first], "Wings");
                sql(at)
                    .execute(
                        "INSERT INTO friends VALUES (?1, ?2, 0), (?2, ?1, 0)",
                        [raw(finch), raw(other)],
                    )
                    .unwrap();
                path = at.to_owned();
            },
        )
        .await;
        seal_request(&f.a, 50, f.target, "Finch");
        let seen = sealed(&mut f.a, 50).await;
        let conn = sql(&path);
        let clans = f.server.clans(1).unwrap();
        assert!(clans.membership(f.target).is_none(), "{mode}");
        if mode == "disband" {
            clan_event(&mut f.a, &seen, cs_proto::ClanEventKind::Disbanded).await;
            assert!(clans.membership(f.first).is_none());
            assert_eq!(clan_row(&conn, "Wings"), (raw(f.target), 0, true));
            assert_eq!(pending_kinds(&conn, f.target), ["clan_disbanded"]);
        } else {
            let chief = clan_event(&mut f.a, &seen, cs_proto::ClanEventKind::Chief).await;
            assert_eq!(chief.other.as_deref(), Some("Kestrel"), "{mode}");
            assert_eq!(clans.membership(f.first).unwrap().duty, 1, "{mode}");
            assert_eq!(clan_row(&conn, "Wings"), (raw(f.first), 1, false), "{mode}");
            assert_eq!(pending_kinds(&conn, f.target), ["clan_removed"], "{mode}");
            // The delivered chief entry is acknowledged and deleted by a later storage write.
            timeout(WAIT, async {
                while !pending_kinds(&conn, f.first).is_empty() {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
        }
        let friends: i64 = conn
            .query_row(
                "SELECT count(*) FROM friends WHERE character = ?1 OR other = ?1",
                [raw(f.target)],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(friends, 2, "{mode}");
        f.server.shutdown().await.unwrap();
    }
}
