#![allow(clippy::panic, reason = "show unexpected acceptance-test packets")]

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use cs_bot::{Bot, BotTls, LeaveAnswer, ZoneEntry, proto::*};
use cs_server::{config::ServerConfig, server::Server};
use cs_storage::{
    CharId, CharacterState, Cooldown, GmLevel, NewCharacter, SkillTimers, SqliteStorage,
    StatValue as StoredStat, StatusInstance, StatusTime, Storage,
};
use tokio::time::timeout;
use tracing::instrument::WithSubscriber as _;

use super::{
    BuiltRelease, NO_REGEN, ReleaseOverrides, WAIT, build_synthetic_release,
    login_network::{PASSWORD, begin, connect, fixture_with_toml, hello, seed},
    network_support::{Audit, recv_without_social_notices_or_clock, session_barrier, zone_barrier},
};

const OLD_CLASS_SKILL: u32 = 1;

const RULES: &str = r#"
return {
    derive_stats = function(c)
        return { hp_max = 100 + c.class, mp_max = 50, attack_interval = 1, attack_reach = 2, values = {} }
    end,
    skill_point_spend = function(c, page, n)
        return if c.class == 1 and page == 1 and n == 2 then "refused" else "invalid"
    end,
    skill_reset_price = function(c) return 10 + c.level end,
    skill_check = function(caster, skill)
        return {kind = if skill.id == 3 then "not_allowed" else "ok"}
    end,
    skill_reset_allowed = function(c)
        return if c.money == 1 then "not_allowed" else "invalid"
    end,
    skill_points_total = function(c)
        return if c.class == 1 then 30 else 65536
    end,
    class_change_offer = function(c)
        return if c.class == 2 then {kind = "offer", classes = {4, 3}} else {kind = "offer", classes = {1, 2, 3, 4, 5, 6, 7, 8, 9}}
    end,
    class_change_allowed = function(c, class)
        return if c.class == 1 and class == 4 then "refused" else "invalid"
    end,
}
"#;

const PAGES: &str = "
[[row]]
id=1
key='bounded'
classes=[1]
max=10
cap_level=false
[[row]]
id=2
key='level_capped'
classes=[1]
cap_level=true
[[row]]
id=3
key='second'
classes=[2]
cap_level=false
[[row]]
id=4
key='unlimited'
classes=[1]
cap_level=false
[[row]]
id=5
key='full'
classes=[1]
cap_level=false
";

const MENUS: &str = "
[[row]]
id=1
choices=[{control='reset', action='skill_reset'}, {control='change', action='class_change'}]
[[row]]
id=2
choices=[
    {control='hidden_reset', action='skill_reset', shown=false},
    {control='disabled_reset', action='skill_reset', enabled=false},
    {control='hidden_class', action='class_change', shown=false},
    {control='disabled_class', action='class_change', enabled=false},
]
";

const SPAWNS: &str = "
format=1
start={position=[4.0, 0.0, 4.0], heading=0.0}
[[spawn]]
template=1
position=[5.0, 0.0, 4.0]
heading=0.0
[[spawn]]
template=2
position=[6.0, 0.0, 4.0]
heading=0.0
[[spawn]]
template=3
position=[7.0, 0.0, 4.0]
heading=0.0
[[spawn]]
template=1
position=[28.0, 0.0, 4.0]
heading=0.0
";

const STATUSES: &str = "
[[row]]
id=1
key='transient'
persist='none'
[[row]]
id=2
key='online'
persist='online'
shown=false
[[row]]
id=3
key='real'
persist='real'
cancellable='always'
[[row]]
id=4
key='expired'
persist='real'
";

fn release() -> BuiltRelease {
    use std::fmt::Write as _;

    let mut class_rows = String::new();
    for id in (1..=11).chain(20..=23) {
        writeln!(class_rows, "[[row]]\nid={id}\nname='class.test_{id}'").unwrap();
    }
    // The ninth reachable destination is deliberately the first input row.
    let mut classes = String::new();
    for (from, to, level, price, offered, reset) in [
        (1, 10, 3, 1, true, false),
        (1, 2, 3, 20, true, true),
        (1, 3, 3, 500, true, false),
        (1, 4, 3, 80, true, false),
        (1, 5, 3, 0, true, false),
        (1, 6, 3, 0, true, false),
        (1, 7, 3, 0, true, false),
        (1, 8, 3, 0, true, false),
        (1, 9, 3, 0, true, false),
        (1, 11, 4, 500, true, false),
        (2, 3, 3, 10, true, false),
        (2, 4, 3, 0, true, false),
        (20, 21, 4, 500, false, false),
        (22, 23, 4, 500, true, false),
    ] {
        writeln!(classes, "[[row]]\nfrom={from}\nto={to}\nlevel={level}\nmoney={price}\noffered={offered}\npages_reset={reset}").unwrap();
    }
    build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            ("profile/rules/skills.luau", RULES),
            ("profile/rules/regen.luau", NO_REGEN),
            ("tables/stats.toml", "[[row]]\nid=31\nkey='free_skill_points'"),
            ("tables/skill_pages.toml", PAGES),
            ("tables/classes.toml", class_rows.as_str()),
            ("tables/class_changes.toml", classes.as_str()),
            (
                "tables/skills.toml",
                "[[row]]\nid=1\nname='skill.first_class'\nclasses=[1]\naim='self'\naffects='self'\ncast_time=2\ncooldown=5\n[[row]]\nid=2\nname='skill.gm'\nrequired=99\naim='target'\naffects='friends'\nrange=6\nmp_cost=4294967295\ncooldown=7\n[[row]]\nid=3\nname='skill.gm_refused'\naim='self'\naffects='self'\n[[row]]\nid=4\nname='skill.page_one'\nclasses=[1]\npage=1\nrequired=1\naim='self'\naffects='self'\ncast_time=2\n[[row]]\nid=5\nname='skill.long_cooldown'\nclasses=[1]\naim='self'\naffects='self'\ncooldown=600",
            ),
            ("tables/statuses.toml", STATUSES),
            ("tables/npc_menus.toml", MENUS),
            (
                "tables/npc_templates.toml",
                "[[row]]\nid=1\nkind='npc'\n[[row]]\nid=2\nkind='npc'\n[[row]]\nid=3\nkind='npc'",
            ),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid=1\nmenu=1\n[[row]]\nid=2\ntalk='class_change'\n[[row]]\nid=3\nmenu=2",
            ),
            ("zones/synthetic.cszsrv", SPAWNS),
        ]),
        ..Default::default()
    })
}

pub(super) fn seed_player(
    config: &ServerConfig,
    name: &str,
    gm: GmLevel,
    mut state: CharacterState,
) -> CharId {
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let account = db.get_account_by_name(name).unwrap().unwrap();
    db.set_gm_level(account.id, gm).unwrap();
    state.zone = 1;
    state.position = [4.0, 0.0, 4.0];
    state.hp = 100;
    state.level = 3;
    db.create_character(&NewCharacter {
        account_id: account.id,
        world: 1,
        slot: 0,
        name: name.into(),
        nation: 1,
        race: 1,
        class: 1,
        appearance: Vec::new(),
        state,
    })
    .unwrap()
    .id
}

pub(super) async fn login(
    server: &Server,
    tls: &BotTls,
    name: &str,
    id: CharId,
) -> (Bot, EnterWorld, ZoneEntry) {
    timeout(WAIT, async {
        let mut login = begin(server.login_addr().unwrap(), tls.clone()).await;
        login.login(name, PASSWORD).await.unwrap().unwrap();
        let ticket = login.select_server(1).await.unwrap();
        let mut bot = connect(server.world_addr(1).unwrap(), tls.clone()).await;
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
        (bot, entered, entry)
    })
    .await
    .unwrap()
}

async fn recv(bot: &mut Bot) -> ServerMessage {
    timeout(WAIT, recv_without_social_notices_or_clock(bot))
        .await
        .unwrap()
        .unwrap()
}

pub(super) async fn receive<T>(bot: &mut Bot, mut found: impl FnMut(ServerMessage) -> Option<T>) -> T {
    timeout(WAIT, async {
        loop {
            if let Some(value) = found(bot.recv().await.unwrap()) {
                return value;
            }
        }
    })
    .await
    .unwrap()
}

pub(super) async fn gm(bot: &mut Bot, command: &str, ok: bool) -> GmResult {
    bot.gm_command(command).unwrap();
    let reply = receive(bot, |message| match message {
        ServerMessage::GmResult(reply) => Some(reply),
        _ => None,
    })
    .await;
    assert_eq!(reply.ok, ok, "{command}: {reply:?}");
    reply
}

fn expected_points(reason: SkillPointsReason, free: u16, pages: &[(u8, u16)]) -> ServerMessage {
    ServerMessage::SkillPoints(SkillPoints {
        reason,
        free,
        pages: pages
            .iter()
            .map(|&(page, points)| SkillPagePoints { page, points })
            .collect(),
    })
}

async fn reset_result(bot: &mut Bot, query: bool, code: SkillResetCode, free: u16) {
    assert_eq!(
        recv(bot).await,
        ServerMessage::SkillResetResult(SkillResetResult {
            query,
            code,
            free,
            price: 13,
        })
    );
}

async fn offer(bot: &mut Bot, npc: EntityId, code: ClassChangeOfferCode, classes: &[u16]) {
    assert_eq!(
        recv(bot).await,
        ServerMessage::ClassChangeOffer(ClassChangeOffer {
            npc,
            code,
            classes: classes.into(),
        })
    );
}

async fn class_result(bot: &mut Bot, code: ClassChangeResultCode, class: u16) {
    assert_eq!(
        recv(bot).await,
        ServerMessage::ClassChangeResult(ClassChangeResult { code, class })
    );
}

async fn payment(bot: &mut Bot, expected: u64) {
    let update = bot.inventory_update().await.unwrap();
    assert_eq!(update.reason, InventoryReason::Skill);
    assert_eq!(update.money, Some(expected));
    assert!(update.changes.is_empty());
}

async fn purse(bot: &mut Bot) -> u64 {
    bot.request_inventory().unwrap();
    timeout(WAIT, bot.inventory()).await.unwrap().unwrap().money
}

#[tokio::test]
async fn t_sks_02_skill_requests_over_tls() {
    use ClassChangeOfferCode as Offer;
    use ClassChangeResultCode as Change;
    use SkillPointsReason as Points;
    use SkillResetCode as Reset;
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(module_path!(), "::t_sks_02_skill_requests_over_tls")) {
        return;
    }

    let release = release();
    let (_dir, _, config, tls) = fixture_with_toml(&release, "[limits]\nrate_gm_burst = 20\n");
    let database = config.storage.path.clone();
    seed(&config, &["Scholar", "Tutor"]);
    let player_id = seed_player(
        &config,
        "Scholar",
        GmLevel::Player,
        CharacterState {
            stats: vec![StoredStat { id: 31, value: 20 }],
            skill_points: [(1, 2), (2, 1), (5, u16::MAX)].into(),
            ..CharacterState::default()
        },
    );
    let gm_id = seed_player(
        &config,
        "Tutor",
        GmLevel::Administrator,
        CharacterState::default(),
    );
    let audit = Audit::default();
    let server = Server::start(config)
        .with_subscriber(audit.subscriber("cs_server::gm"))
        .await
        .unwrap();
    let (mut observer, admin, _) = login(&server, &tls, "Tutor", gm_id).await;
    let (mut bot, player, entry) = login(&server, &tls, "Scholar", player_id).await;
    assert!(
        matches!(recv(&mut observer).await, ServerMessage::EntitySpawn(spawn) if spawn.id == player.entity)
    );
    let npc = |template, x| {
        entry
            .npcs()
            .find(|spawn| spawn.template == template && spawn.position[0] == x)
            .unwrap()
            .id
    };
    let (menu, direct, disabled, distant) = (npc(1, 5.0), npc(2, 6.0), npc(3, 7.0), npc(1, 28.0));
    let before = [(1, 2), (2, 1), (4, 0), (5, u16::MAX)];
    let empty = [(1, 0), (2, 0), (4, 0), (5, 0)];
    assert_eq!(
        entry.skill_state.last(),
        Some(&expected_points(Points::Enter, 20, &before))
    );

    for (page, points) in [(15, 1), (3, 1), (4, 21), (1, 9), (2, 3), (5, 1), (1, 2)] {
        bot.skill_point_spend(page, points).unwrap();
        assert_eq!(
            recv(&mut bot).await,
            expected_points(Points::Refused, 20, &before)
        );
    }
    bot.skill_point_spend(1, 1).unwrap();
    let allocated = [(1, 3), (2, 1), (4, 0), (5, u16::MAX)];
    assert_eq!(
        recv(&mut bot).await,
        expected_points(Points::Spend, 19, &allocated)
    );
    gm(&mut bot, "skillpoints 0", false).await;
    zone_barrier(&mut observer, player.entity, |message| {
        matches!(message, ServerMessage::SkillPoints(_))
    })
    .await;

    bot.send(ClientMessage::Interact(Interact { target: menu }))
        .unwrap();
    assert_eq!(
        recv(&mut bot).await,
        ServerMessage::NpcMenu(NpcMenu {
            npc: menu,
            menu: 1,
            mall_shown: None
        })
    );
    for unusable in [direct, disabled, distant, player.entity] {
        bot.query_skill_reset(unusable).unwrap();
        reset_result(&mut bot, true, Reset::NotAllowed, 19).await;
        if unusable != direct {
            bot.class_change_query(unusable).unwrap();
            offer(&mut bot, unusable, Offer::NotAllowed, &[]).await;
        }
    }
    bot.query_skill_reset(menu).unwrap();
    reset_result(&mut bot, true, Reset::Money, 19).await;
    bot.skill_reset(SkillReset {
        npc: menu,
        query: false,
        price: 12,
    })
    .unwrap();
    reset_result(&mut bot, false, Reset::Money, 19).await;
    gm(&mut observer, "money 1 Scholar", true).await;
    assert!(
        matches!(recv(&mut bot).await, ServerMessage::InventoryUpdate(update) if update.money == Some(1))
    );
    bot.query_skill_reset(menu).unwrap();
    reset_result(&mut bot, true, Reset::NotAllowed, 19).await;
    gm(&mut observer, "money 100 Scholar", true).await;
    assert!(
        matches!(recv(&mut bot).await, ServerMessage::InventoryUpdate(update) if update.money == Some(100))
    );

    bot.query_skill_reset(menu).unwrap();
    reset_result(&mut bot, true, Reset::Ok, 19).await;
    assert_eq!(purse(&mut bot).await, 100);
    bot.skill_reset(SkillReset {
        npc: menu,
        query: false,
        price: 12,
    })
    .unwrap();
    reset_result(&mut bot, false, Reset::PriceChanged, 19).await;
    bot.skill_reset(SkillReset {
        npc: menu,
        query: false,
        price: 13,
    })
    .unwrap();
    payment(&mut bot, 87).await;
    assert_eq!(recv(&mut bot).await, expected_points(Points::Reset, 30, &empty));
    reset_result(&mut bot, false, Reset::Ok, 30).await;
    bot.query_skill_reset(menu).unwrap();
    reset_result(&mut bot, true, Reset::Nothing, 30).await;
    bot.skill_point_spend(2, 1).unwrap();
    assert_eq!(
        recv(&mut bot).await,
        expected_points(Points::Spend, 29, &[(1, 0), (2, 1), (4, 0), (5, 0)])
    );

    let offered = [2, 3, 4, 5, 6, 7, 8, 9];
    bot.class_change_query(menu).unwrap();
    offer(&mut bot, menu, Offer::Offer, &offered).await;
    bot.send(ClientMessage::Interact(Interact { target: direct }))
        .unwrap();
    assert_eq!(
        recv(&mut bot).await,
        ServerMessage::NpcWindowClose(NpcWindowClose {
            npc: menu,
            window: NpcWindow::Menu,
            code: None,
            detail: None,
        })
    );
    offer(&mut bot, direct, Offer::Offer, &offered).await;
    for (source, to, code) in [
        (disabled, 2, Change::NotAllowed),
        (direct, 11, Change::TooLow),
        (direct, 10, Change::NotAllowed),
        (direct, 3, Change::Money),
        (direct, 4, Change::Refused),
    ] {
        bot.class_change(source, to).unwrap();
        class_result(&mut bot, code, 1).await;
    }

    let cast = |seq| SkillCast {
        seq,
        skill: OLD_CLASS_SKILL,
        target: None,
        point: None,
        power: None,
        status: None,
        familiar: None,
    };
    bot.skill_cast(cast(1)).unwrap();
    let ServerMessage::SkillCastStart(start) = recv(&mut bot).await else {
        panic!("expected the old class skill to start before changing class");
    };
    assert_eq!((start.skill, start.seq), (OLD_CLASS_SKILL, Some(1)));
    assert!(
        matches!(recv(&mut observer).await, ServerMessage::SkillCastStart(other) if other.cast == start.cast)
    );

    bot.class_change(direct, 2).unwrap();
    payment(&mut bot, 67).await;
    assert_eq!(
        recv(&mut bot).await,
        expected_points(Points::Class, 30, &[(3, 0)])
    );
    assert!(matches!(recv(&mut bot).await, ServerMessage::SelfStats(stats) if stats.hp_max == 102));
    class_result(&mut bot, Change::Ok, 2).await;
    let changed = |class| {
        ServerMessage::ClassChanged(ClassChanged {
            id: player.entity,
            class,
        })
    };
    assert_eq!(recv(&mut bot).await, changed(2));
    assert_eq!(recv(&mut observer).await, changed(2));
    bot.skill_cast(cast(2)).unwrap();
    assert!(
        matches!(recv(&mut bot).await, ServerMessage::SkillFailed(failure) if
        (failure.seq, failure.skill, failure.code) == (Some(2), OLD_CLASS_SKILL, SkillCode::NotKnown))
    );
    for peer in [&mut bot, &mut observer] {
        assert!(matches!(recv(peer).await, ServerMessage::SkillFire(fire) if fire.cast == start.cast));
        assert!(matches!(recv(peer).await, ServerMessage::SkillEffect(effect) if effect.cast == start.cast));
    }
    bot.skill_point_spend(1, 1).unwrap();
    assert_eq!(
        recv(&mut bot).await,
        expected_points(Points::Refused, 30, &[(3, 0)])
    );
    bot.skill_point_spend(3, 1).unwrap();
    assert_eq!(
        recv(&mut bot).await,
        expected_points(Points::Spend, 29, &[(3, 1)])
    );
    bot.class_change_query(menu).unwrap();
    offer(&mut bot, menu, Offer::Offer, &[4, 3]).await;
    bot.class_change(menu, 3).unwrap();
    payment(&mut bot, 57).await;
    assert_eq!(
        recv(&mut bot).await,
        expected_points(Points::Class, 29, &[(3, 1)])
    );
    assert!(matches!(recv(&mut bot).await, ServerMessage::SelfStats(stats) if stats.hp_max == 103));
    class_result(&mut bot, Change::Ok, 3).await;
    assert_eq!(recv(&mut bot).await, changed(3));
    assert_eq!(recv(&mut observer).await, changed(3));

    gm(&mut observer, "skillpoints 25 Scholar", true).await;
    assert_eq!(recv(&mut bot).await, expected_points(Points::Gm, 25, &[(3, 1)]));
    gm(&mut observer, "skillreset Scholar", true).await;
    assert_eq!(recv(&mut bot).await, expected_points(Points::Gm, 26, &[]));
    for (class, to, offer_code, change_code) in [
        (20, 21, Offer::None, Change::NotAllowed),
        (22, 23, Offer::TooLow, Change::TooLow),
    ] {
        gm(&mut observer, &format!("class {class} Scholar"), true).await;
        assert_eq!(recv(&mut bot).await, expected_points(Points::Gm, 26, &[]));
        assert!(
            matches!(recv(&mut bot).await, ServerMessage::SelfStats(stats) if stats.hp_max == 100 + u32::from(class))
        );
        assert_eq!(recv(&mut bot).await, changed(class));
        bot.class_change_query(direct).unwrap();
        offer(&mut bot, direct, offer_code, &[]).await;
        bot.class_change(direct, to).unwrap();
        class_result(&mut bot, change_code, class).await;
    }
    gm(&mut observer, "class 1 Scholar", true).await;
    assert_eq!(recv(&mut bot).await, expected_points(Points::Gm, 26, &empty));
    assert!(matches!(recv(&mut bot).await, ServerMessage::SelfStats(_)));
    assert_eq!(recv(&mut bot).await, changed(1));

    bot.send(ClientMessage::NpcWindowClose(NpcWindowClose {
        npc: menu,
        window: NpcWindow::Menu,
        code: None,
        detail: None,
    }))
    .unwrap();
    bot.ask_trade(admin.entity).unwrap();
    receive(&mut observer, |message| {
        matches!(message, ServerMessage::TradeAsked(_)).then_some(())
    })
    .await;
    observer.answer_trade(true).unwrap();
    receive(&mut bot, |message| {
        matches!(message, ServerMessage::TradeState(state) if state.state == TradePhase::Open).then_some(())
    })
    .await;
    bot.query_skill_reset(menu).unwrap();
    reset_result(&mut bot, true, Reset::NotAllowed, 26).await;
    bot.class_change_query(menu).unwrap();
    offer(&mut bot, menu, Offer::NotAllowed, &[]).await;
    bot.class_change(menu, 2).unwrap();
    class_result(&mut bot, Change::NotAllowed, 1).await;
    bot.cancel_trade().unwrap();
    receive(&mut bot, |message| {
        matches!(message, ServerMessage::TradeState(state) if state.state == TradePhase::None).then_some(())
    })
    .await;

    gm(&mut observer, "kill Scholar", true).await;
    receive(&mut bot, |message| {
        matches!(message, ServerMessage::Death(_)).then_some(())
    })
    .await;
    bot.skill_point_spend(4, 1).unwrap();
    receive(&mut bot, |message| match message {
        ServerMessage::SkillPoints(_) => {
            assert_eq!(
                message,
                expected_points(Points::Spend, 25, &[(1, 0), (2, 0), (4, 1), (5, 0)])
            );
            Some(())
        }
        _ => None,
    })
    .await;
    bot.query_skill_reset(menu).unwrap();
    reset_result(&mut bot, true, Reset::NotAllowed, 25).await;
    bot.class_change_query(menu).unwrap();
    offer(&mut bot, menu, Offer::NotAllowed, &[]).await;
    bot.class_change(menu, 2).unwrap();
    class_result(&mut bot, Change::NotAllowed, 1).await;
    session_barrier(
        &mut bot,
        |message| matches!(message, ServerMessage::NpcWindowClose(close) if close.window != NpcWindow::Menu),
    )
    .await;

    for command in ["skillpoints 25 Scholar", "skillreset Scholar", "class 20 Scholar"] {
        audit.wait_for(command).await;
    }
    server.shutdown().await.unwrap();
    let db = SqliteStorage::open_default(&database).unwrap();
    let saved = db.load_character(player_id).unwrap().unwrap();
    assert_eq!(saved.state.money, 57);
    assert_eq!(saved.state.skill_points, [(4, 1)].into());
    assert_eq!(saved.state.stats, [StoredStat { id: 31, value: 25 }]);

    let db = rusqlite::Connection::open(database).unwrap();
    let skill: Vec<(i64, Option<String>)> = db.prepare(
        "SELECT money, to_context FROM item_log WHERE kind = 'skill' AND from_character = ? ORDER BY money",
    ).unwrap().query_map([i64::try_from(player_id.0).unwrap()], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap().collect::<Result<_, _>>().unwrap();
    assert_eq!(
        skill,
        [
            (0, None),
            (10, Some("npc:1".into())),
            (13, Some("npc:1".into())),
            (20, Some("npc:2".into()))
        ]
    );
}

fn status(status: u16, time: StatusTime, beneficial: bool) -> StatusInstance {
    StatusInstance {
        status,
        time,
        beneficial,
        skill: None,
        item: None,
        mods: Vec::new(),
        form: None,
        source_name: None,
        extended: false,
    }
}

#[tokio::test]
async fn t_sks_11_enter_restores_status_cooldown_and_point_snapshots_over_tls() {
    use cs_storage::CooldownKey as Key;
    let release = release();
    let (_dir, _, config, tls) = fixture_with_toml(&release, "");
    seed(&config, &["Archivist"]);
    let now = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis()).unwrap();
    let mut real = status(3, StatusTime::EndUtc(now + 60_000), false);
    real.mods = br#"{"modifiers":[],"total":120.0}"#.to_vec();
    let id = seed_player(
        &config,
        "Archivist",
        GmLevel::Player,
        CharacterState {
            stats: vec![StoredStat { id: 31, value: 7 }],
            skill_points: [(1, 4), (3, 1)].into(),
            skill_timers: SkillTimers {
                statuses: vec![
                    status(1, StatusTime::Untimed, true),
                    status(2, StatusTime::RemainingMillis(60_000), true),
                    real,
                    status(4, StatusTime::EndUtc(now - 1_000), true),
                ],
                cooldowns: vec![
                    Cooldown {
                        key: Key::Group(2),
                        end_utc: now + 60_000,
                    },
                    Cooldown {
                        key: Key::Skill(7),
                        end_utc: now - 1_000,
                    },
                ],
            },
            ..CharacterState::default()
        },
    );
    let server = Server::start(config).await.unwrap();
    let (mut bot, entered, entry) = login(&server, &tls, "Archivist", id).await;
    let check = |entry: &ZoneEntry, free, page| {
        let [
            ServerMessage::StatusUpdate(statuses),
            ServerMessage::Cooldowns(cooldowns),
            points,
        ] = entry.skill_state.as_slice()
        else {
            panic!("unexpected entry skill packets: {:?}", entry.skill_state);
        };
        assert_eq!(entry.statuses.as_ref(), Some(statuses));
        assert_eq!(entry.cooldowns.as_ref(), Some(cooldowns));
        assert!(statuses.full && statuses.removed.is_empty());
        let [online, real] = statuses.set.as_slice() else {
            panic!("unexpected statuses: {statuses:?}")
        };
        assert_eq!((online.status, real.status), (2, 3));
        assert_ne!(online.instance, real.instance);
        assert!(online.beneficial && online.cancellable && !real.beneficial && real.cancellable);
        assert_eq!(real.total, Some(120.0));
        assert!(
            online
                .remaining
                .is_some_and(|seconds| (50.0..=60.0).contains(&seconds))
        );
        assert!(
            real.remaining
                .is_some_and(|seconds| (50.0..=60.1).contains(&seconds))
        );
        assert!(cooldowns.full);
        let [cooldown] = cooldowns.entries.as_slice() else {
            panic!("unexpected cooldowns: {cooldowns:?}")
        };
        assert_eq!((cooldown.key, cooldown.id), (CooldownKey::Group, 2));
        assert!((50.0..=60.1).contains(&cooldown.remaining));
        assert_eq!(
            points,
            &expected_points(
                SkillPointsReason::Enter,
                free,
                &[(1, page), (2, 0), (3, 1), (4, 0), (5, 0)]
            )
        );
        real.instance
    };
    let first_instance = check(&entry, 7, 4);
    bot.skill_point_spend(1, 1).unwrap();
    assert_eq!(
        recv(&mut bot).await,
        expected_points(
            SkillPointsReason::Spend,
            6,
            &[(1, 5), (2, 0), (3, 1), (4, 0), (5, 0)]
        )
    );
    assert!(matches!(
        bot.return_to_character_select().await.unwrap(),
        LeaveAnswer::CharacterList(_)
    ));
    let next = bot.select_character(id.0).await.unwrap();
    assert_ne!(next.entity, entered.entity);
    let entry = bot.zone_ready(next.zone).await.unwrap();
    let restored_instance = check(&entry, 6, 5);
    assert_ne!(restored_instance, first_instance);
    bot.status_cancel(restored_instance).unwrap();
    let removed = receive(&mut bot, |message| match message {
        ServerMessage::StatusUpdate(update) => Some(update),
        _ => None,
    })
    .await;
    assert!(!removed.full && removed.set.is_empty());
    assert_eq!(removed.removed, [restored_instance]);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_gm_01_skill_commands_apply_and_audit_over_tls() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::t_gm_01_skill_commands_apply_and_audit_over_tls"
    )) {
        return;
    }
    let release = release();
    let (_dir, _, config, tls) = fixture_with_toml(&release, "[limits]\nrate_gm_burst = 30\n");
    let database = config.storage.path.clone();
    seed(&config, &["Scholar", "Tutor", "Helper"]);
    let player_id = seed_player(&config, "Scholar", GmLevel::Player, CharacterState::default());
    let gm_id = seed_player(
        &config,
        "Tutor",
        GmLevel::Administrator,
        CharacterState::default(),
    );
    let helper_id = seed_player(&config, "Helper", GmLevel::GameMaster, CharacterState::default());
    let audit = Audit::default();
    let server = Server::start(config)
        .with_subscriber(audit.subscriber("cs_server::gm"))
        .await
        .unwrap();
    let (mut admin, tutor, _) = login(&server, &tls, "Tutor", gm_id).await;
    let (mut player, scholar, _) = login(&server, &tls, "Scholar", player_id).await;
    let (mut helper, _, _) = login(&server, &tls, "Helper", helper_id).await;
    for command in ["status real", "unstatus", "cooldowns", "cast 2"] {
        assert_eq!(gm(&mut player, command, false).await.text, "unknown command");
    }
    assert_eq!(
        gm(&mut helper, "cast 2 Scholar", false).await.text,
        "unknown command"
    );
    for command in ["status real Tutor", "unstatus * Tutor", "cooldowns Tutor"] {
        assert_eq!(gm(&mut helper, command, false).await.text, "no such player");
    }
    assert_eq!(
        gm(&mut admin, "status missing Scholar", false).await.text,
        "unknown status"
    );
    gm(&mut helper, "status real -1 Scholar", true).await;
    let untimed = receive(&mut player, |message| match message {
        ServerMessage::StatusUpdate(status) => Some(status.set.into_iter().next().unwrap()),
        _ => None,
    })
    .await;
    assert_eq!(untimed.status, 3);
    assert_eq!(untimed.remaining, None);

    gm(&mut helper, "status online 30 Scholar", true).await;
    let timed = receive(&mut player, |message| match message {
        ServerMessage::StatusUpdate(status) => Some(status.set.into_iter().next().unwrap()),
        _ => None,
    })
    .await;
    assert_eq!(timed.status, 2);
    assert_eq!(timed.remaining, Some(30.0));
    gm(&mut helper, "unstatus real Scholar", true).await;
    let removed = |message| match message {
        ServerMessage::StatusUpdate(status) => Some(status.removed),
        _ => None,
    };
    assert_eq!(receive(&mut player, removed).await, [untimed.instance]);
    gm(&mut helper, "unstatus Scholar", true).await;
    assert_eq!(receive(&mut player, removed).await, [timed.instance]);

    gm(&mut admin, "cast 2 Scholar", true).await;
    let fire = receive(&mut player, |message| match message {
        ServerMessage::SkillFire(fire) if fire.skill == 2 => Some(fire),
        _ => None,
    })
    .await;
    assert_eq!((fire.caster, fire.target), (tutor.entity, Some(scholar.entity)));
    admin.gm_command("cooldowns").unwrap();
    let cooldowns = receive(&mut admin, |message| match message {
        ServerMessage::Cooldowns(cooldowns) => Some(cooldowns),
        _ => None,
    })
    .await;
    assert!(cooldowns.full && cooldowns.entries.is_empty());
    receive(&mut admin, |message| match message {
        ServerMessage::GmResult(result) => Some(result),
        _ => None,
    })
    .await;

    assert!(gm(&mut admin, "cast 3", false).await.text.contains("NotAllowed"));
    gm(&mut admin, "goto 1 25 4", true).await;
    assert!(
        gm(&mut admin, "cast 2 Scholar", false)
            .await
            .text
            .contains("TooFar")
    );

    for command in [
        "status real",
        "unstatus",
        "cooldowns",
        "cast 2",
        "cast 2 Scholar",
        "status real Tutor",
        "unstatus * Tutor",
        "cooldowns Tutor",
        "status missing Scholar",
        "status real -1 Scholar",
        "status online 30 Scholar",
        "unstatus real Scholar",
        "unstatus Scholar",
    ] {
        audit.wait_for(&format!("command={command:?}")).await;
    }
    server.shutdown().await.unwrap();
    let db = SqliteStorage::open_default(&database).unwrap();
    let saved = db.load_character(gm_id).unwrap().unwrap();
    assert!(saved.state.skill_timers.cooldowns.is_empty());
}

#[cfg(feature = "test-hooks")]
async fn skill_failure(bot: &mut Bot, seq: u16) -> SkillCode {
    receive(bot, |message| match message {
        ServerMessage::SkillFailed(failure) if failure.seq == Some(seq) => Some(failure.code),
        _ => None,
    })
    .await
}

/// SKS-025 after a reset (SKS-023): a cast in progress continues, a running cooldown stays, and
/// a skill the character knew only through its page points is refused `not_known` from then on.
/// The zone runs on manual ticks, so the cast cannot fire before the test advances them.
#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_sks_02_reset_keeps_casts_and_cooldowns_and_forgets_page_skills() {
    use cs_server::server::{CombatTestCommand, CombatTestReply};
    const PAGE_SKILL: u32 = 4;
    const LONG_COOLDOWN: u32 = 5;
    let release = release();
    let (_dir, _, mut config, tls) = fixture_with_toml(&release, "");
    config.manual_zone_ticks_for_test = true;
    seed(&config, &["Scholar"]);
    let id = seed_player(
        &config,
        "Scholar",
        GmLevel::Player,
        CharacterState {
            stats: vec![StoredStat { id: 31, value: 20 }],
            skill_points: [(1, 2)].into(),
            money: 100,
            ..CharacterState::default()
        },
    );
    let server = Server::start(config).await.unwrap();
    let (mut bot, _, entry) = login(&server, &tls, "Scholar", id).await;
    let menu = entry
        .npcs()
        .find(|spawn| spawn.template == 1 && spawn.position[0] == 5.0)
        .unwrap()
        .id;
    let cast = |seq, skill| SkillCast {
        seq,
        skill,
        target: None,
        point: None,
        power: None,
        status: None,
        familiar: None,
    };

    // A cooldown of ten minutes starts, then the page skill starts its two-second cast.
    bot.skill_cast(cast(1, LONG_COOLDOWN)).unwrap();
    receive(&mut bot, |message| match message {
        ServerMessage::SkillFire(fire) if fire.skill == LONG_COOLDOWN => Some(()),
        _ => None,
    })
    .await;
    bot.skill_cast(cast(2, PAGE_SKILL)).unwrap();
    let start = receive(&mut bot, |message| match message {
        ServerMessage::SkillCastStart(start) if start.seq == Some(2) => Some(start),
        _ => None,
    })
    .await;

    // The reset empties page 1 while that cast runs.
    bot.send(ClientMessage::Interact(Interact { target: menu }))
        .unwrap();
    bot.skill_reset(SkillReset {
        npc: menu,
        query: false,
        price: 13,
    })
    .unwrap();
    receive(&mut bot, |message| match message {
        ServerMessage::SkillFire(fire) if fire.cast == start.cast => {
            panic!("the cast fired before the reset: {fire:?}")
        }
        ServerMessage::SkillResetResult(result) if !result.query => {
            assert_eq!(result.code, SkillResetCode::Ok);
            Some(())
        }
        _ => None,
    })
    .await;

    // From then on the page skill is unknown ...
    bot.skill_cast(cast(3, PAGE_SKILL)).unwrap();
    assert_eq!(skill_failure(&mut bot, 3).await, SkillCode::NotKnown);

    // ... the cast started before the reset still fires and lands once its time passes ...
    let advanced = server
        .test_combat(1, 1, CombatTestCommand::AdvanceTicks(200))
        .await;
    assert!(
        matches!(advanced, Some(CombatTestReply::TickTimes { .. })),
        "{advanced:?}"
    );
    let mut fired = false;
    receive(&mut bot, |message| match message {
        ServerMessage::SkillFire(fire) if fire.cast == start.cast => {
            fired = true;
            None
        }
        ServerMessage::SkillInterrupted(interrupted) if interrupted.cast == start.cast => {
            panic!("the reset interrupted the cast: {interrupted:?}")
        }
        ServerMessage::SkillEffect(effect) if effect.cast == start.cast => Some(()),
        _ => None,
    })
    .await;
    assert!(fired);

    // ... and the cooldown started before it still runs.
    bot.skill_cast(cast(4, LONG_COOLDOWN)).unwrap();
    assert_eq!(skill_failure(&mut bot, 4).await, SkillCode::Cooldown);
}
