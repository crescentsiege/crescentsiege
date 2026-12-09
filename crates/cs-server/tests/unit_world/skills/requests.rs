//! Points, resets and class changes (specs/47 §2). Ports of the socket tests in
//! `tests/zone/skill_requests.rs`.

use cs_bot::proto::{
    ClassChangeOffer, ClassChangeOfferCode, ClassChangeResult, ClassChangeResultCode, ClassChanged, Interact,
    NpcMenu, NpcWindow, NpcWindowClose, SkillPagePoints, SkillPoints, SkillPointsReason, SkillReset,
    SkillResetCode, SkillResetResult, TradePhase,
};
use cs_storage::StatValue as StoredStat;

use super::super::release::Release;
use super::*;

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

fn release() -> Release {
    release_with(&[])
}

/// [`release`] with `extra` source files added or replaced.
fn release_with(extra: &[(&str, &str)]) -> Release {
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
    let content = Content::new()
        .file("profile/rules/skills.luau", RULES)
        .file("profile/rules/regen.luau", NO_REGEN)
        .file("tables/stats.toml", "[[row]]\nid=31\nkey='free_skill_points'")
        .file("tables/skill_pages.toml", PAGES)
        .file("tables/classes.toml", &class_rows)
        .file("tables/class_changes.toml", &classes)
        .file(
            "tables/skills.toml",
            "[[row]]\nid=1\nname='skill.first_class'\nclasses=[1]\naim='self'\naffects='self'\ncast_time=2\ncooldown=5\n[[row]]\nid=2\nname='skill.gm'\nrequired=99\naim='target'\naffects='friends'\nrange=6\nmp_cost=4294967295\ncooldown=7\n[[row]]\nid=3\nname='skill.gm_refused'\naim='self'\naffects='self'\n[[row]]\nid=4\nname='skill.page_one'\nclasses=[1]\npage=1\nrequired=1\naim='self'\naffects='self'\ncast_time=2\n[[row]]\nid=5\nname='skill.long_cooldown'\nclasses=[1]\naim='self'\naffects='self'\ncooldown=600",
        )
        .file("tables/statuses.toml", STATUSES)
        .file("tables/npc_menus.toml", MENUS)
        .file(
            "tables/npc_templates.toml",
            "[[row]]\nid=1\nkind='npc'\n[[row]]\nid=2\nkind='npc'\n[[row]]\nid=3\nkind='npc'",
        )
        .file(
            "tables/npc_combat.toml",
            "[[row]]\nid=1\nmenu=1\n[[row]]\nid=2\ntalk='class_change'\n[[row]]\nid=3\nmenu=2",
        )
        .file("zones/synthetic.cszsrv", SPAWNS);
    extra
        .iter()
        .fold(content, |content, (path, text)| content.file(path, text))
        .build()
}

/// The server on [`release`], its zone ticks run only when a test steps them.
async fn server(release: &Release) -> Harness {
    let mut config = Harness::config(&release.root, REALM).unwrap();
    // The harness's limits clock never refills a bucket.
    config.limits.rate_gm_burst = 400;
    config.limits.rate_other_burst = 400;
    config.limits.rate_items_burst = 400;
    config.limits.rate_combat_burst = 400;
    Harness::start(config).await.unwrap()
}

/// A level 3 character of class 1 with 100 hp at (4, 0, 4) in zone 1, holding what `state` holds.
async fn seed_player(harness: &Harness, name: &str, gm: GmLevel, state: CharacterState) -> CharId {
    seed(
        harness,
        name,
        gm,
        CharacterState {
            zone: 1,
            position: [4.0, 0.0, 4.0],
            hp: 100,
            level: 3,
            ..state
        },
    )
    .await
}

/// The next message, skipping social notices and the server clock.
async fn recv(bot: &mut Bot) -> ServerMessage {
    timeout(WATCHDOG, async {
        loop {
            let message = bot.recv_without_social_notices().await.unwrap();
            if !matches!(message, ServerMessage::ServerClock(_)) {
                return message;
            }
        }
    })
    .await
    .unwrap()
}

/// A GM command and its reply, which must say `ok`.
async fn gm(bot: &mut Bot, command: &str, ok: bool) {
    bot.gm_command(command).unwrap();
    let reply = world_message(bot, |message| match message {
        ServerMessage::GmResult(reply) => Some(reply),
        _ => None,
    })
    .await;
    assert_eq!(reply.ok, ok, "{command}: {reply:?}");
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
    timeout(WATCHDOG, bot.inventory()).await.unwrap().unwrap().money
}

/// SKS-021: the free pool is the stat `free_skill_points` and each page with a `skill_pages`
/// row holds its points (`SkillPoints { enter }`). SKS-022 and SKS-023: spends and resets (the
/// refusals, then `SkillPoints` and `SkillResetResult`). SKS-024: `ClassChangeQuery` and an NPC
/// whose `talk` is `class_change` answer `ClassChangeOffer` (at most eight classes); `ClassChange`
/// is refused in the order the row gives; a change takes the money, sends `SkillPoints { class }`,
/// `SelfStats` and `ClassChangeResult`, then `ClassChanged` to every player around; a trading or
/// dead character is `not_allowed`. SKS-025: a cast begun before the change still fires, and a
/// skill of the old class is `not_known` from then on.
#[tokio::test]
async fn sks_021_024_025_points_resets_and_class_changes() {
    use ClassChangeOfferCode as Offer;
    use ClassChangeResultCode as Change;
    use SkillPointsReason as Points;
    use SkillResetCode as Reset;

    let _timed = Timed::start("sks_021_024");
    let release = release();
    let harness = server(&release).await;
    let player_id = seed_player(
        &harness,
        "Scholar",
        GmLevel::Player,
        CharacterState {
            stats: vec![StoredStat { id: 31, value: 20 }],
            skill_points: [(1, 2), (2, 1), (5, u16::MAX)].into(),
            ..CharacterState::default()
        },
    )
    .await;
    let gm_id = seed_player(
        &harness,
        "Tutor",
        GmLevel::Administrator,
        CharacterState::default(),
    )
    .await;
    let (mut observer, admin, _) = join(&harness, "Tutor", gm_id).await;
    let (mut bot, player, entry) = join(&harness, "Scholar", player_id).await;
    assert!(matches!(recv(&mut observer).await, ServerMessage::EntitySpawn(spawn) if spawn.id == player));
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
    zone_barrier(&mut observer, player, |message| {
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
    for unusable in [direct, disabled, distant, player] {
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
    let changed = |class| ServerMessage::ClassChanged(ClassChanged { id: player, class });
    assert_eq!(recv(&mut bot).await, changed(2));
    assert_eq!(recv(&mut observer).await, changed(2));
    bot.skill_cast(cast(2)).unwrap();
    assert!(
        matches!(recv(&mut bot).await, ServerMessage::SkillFailed(failure) if
        (failure.seq, failure.skill, failure.code) == (Some(2), OLD_CLASS_SKILL, SkillCode::NotKnown))
    );
    // The two-second cast begun before the change fires when its time has passed.
    harness.tick_zone(WORLD, 1, 40).await.unwrap();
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
    bot.ask_trade(admin).unwrap();
    world_message(&mut observer, |message| {
        matches!(message, ServerMessage::TradeAsked(_)).then_some(())
    })
    .await;
    observer.answer_trade(true).unwrap();
    world_message(&mut bot, |message| {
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
    world_message(&mut bot, |message| {
        matches!(message, ServerMessage::TradeState(state) if state.state == TradePhase::None).then_some(())
    })
    .await;

    gm(&mut observer, "kill Scholar", true).await;
    world_message(&mut bot, |message| {
        matches!(message, ServerMessage::Death(_)).then_some(())
    })
    .await;
    bot.skill_point_spend(4, 1).unwrap();
    world_message(&mut bot, |message| match message {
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

    // The pool, the pages and the money are saved with the character at logout.
    bot.send(ClientMessage::Logout(cs_bot::proto::Logout {})).unwrap();
    assert!(matches!(
        timeout(WATCHDOG, bot.leave_answer()).await.unwrap().unwrap(),
        cs_bot::LeaveAnswer::Disconnected(_),
    ));
    let saved = harness
        .storage()
        .load_character(player_id)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.state.money, 57);
    assert_eq!(saved.state.skill_points, [(4, 1)].into());
    assert_eq!(saved.state.stats, [StoredStat { id: 31, value: 25 }]);
    harness.shutdown().await.unwrap();
}

/// SKS-021: a character holds the free pool (the stat `free_skill_points`) and points on each page
/// of a `skill_pages` row for its class; a page with no row holds nothing: stored points there go
/// back to the free pool when the character enters (Q-1691), and the next save leaves the page
/// out. Levels add to the pool through `level_rewards` (`SkillPoints { level }`), and the pool is
/// saved with the character.
#[tokio::test]
async fn sks_021_levels_add_to_the_pool_and_a_page_without_a_row_holds_nothing() {
    let _timed = Timed::start("sks_021");
    let release = release_with(&[
        (
            "tables/levels.toml",
            "[[row]]\nlevel = 1\nexperience = 10\n[[row]]\nlevel = 2\nexperience = 20\n[[row]]\nlevel = 3\nexperience = 50",
        ),
        (
            "profile/rules/levels.luau",
            "return { level_rewards = function() return {stat_points = 0, skill_points = 3} end }",
        ),
    ]);
    let harness = server(&release).await;
    let id = seed_player(
        &harness,
        "Scholar",
        GmLevel::Player,
        CharacterState {
            stats: vec![StoredStat { id: 31, value: 20 }],
            skill_points: [(1, 2), (6, 4)].into(),
            ..CharacterState::default()
        },
    )
    .await;
    let (mut bot, _, entry) = join(&harness, "Scholar", id).await;
    let pages = [(1, 2), (2, 0), (4, 0), (5, 0)];
    assert_eq!(
        entry.skill_state.last(),
        // Page 6's 4 points are back in the pool: 20 + 4.
        Some(&expected_points(SkillPointsReason::Enter, 24, &pages))
    );
    harness.server().add_experience_for_test(id, 60).await.unwrap();
    let points = world_message(&mut bot, |message| {
        matches!(message, ServerMessage::SkillPoints(_)).then_some(message)
    })
    .await;
    assert_eq!(points, expected_points(SkillPointsReason::Level, 27, &pages));
    // Page 6 has no row: a spend there is refused and the true values come back.
    bot.skill_point_spend(6, 1).unwrap();
    let points = world_message(&mut bot, |message| {
        matches!(message, ServerMessage::SkillPoints(_)).then_some(message)
    })
    .await;
    assert_eq!(points, expected_points(SkillPointsReason::Refused, 27, &pages));
    bot.send(ClientMessage::Logout(cs_bot::proto::Logout {})).unwrap();
    assert!(matches!(
        timeout(WATCHDOG, bot.leave_answer()).await.unwrap().unwrap(),
        cs_bot::LeaveAnswer::Disconnected(_),
    ));
    let saved = harness
        .storage()
        .load_character(id)
        .unwrap()
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.state.level, 4);
    assert_eq!(saved.state.stats, [StoredStat { id: 31, value: 27 }]);
    // The save keeps page 1's points; page 6's, returned to the pool at entry, are gone from the
    // page map, so the next entry has nothing to return twice.
    assert_eq!(saved.state.skill_points, [(1, 2)].into());
    harness.shutdown().await.unwrap();
}

async fn skill_failure(bot: &mut Bot, seq: u16) -> SkillCode {
    world_message(bot, |message| match message {
        ServerMessage::SkillFailed(failure) if failure.seq == Some(seq) => Some(failure.code),
        _ => None,
    })
    .await
}

/// SKS-025 after a reset (SKS-023): a cast in progress continues, a running cooldown stays, and
/// a skill the character knew only through its page points is refused `not_known` from then on.
/// The zone runs on manual ticks, so the cast cannot fire before the test advances them.
#[tokio::test]
async fn sks_025_reset_keeps_casts_and_cooldowns_and_forgets_page_skills() {
    const PAGE_SKILL: u32 = 4;
    const LONG_COOLDOWN: u32 = 5;
    let _timed = Timed::start("sks_025");
    let release = release();
    let harness = server(&release).await;
    let id = seed_player(
        &harness,
        "Scholar",
        GmLevel::Player,
        CharacterState {
            stats: vec![StoredStat { id: 31, value: 20 }],
            skill_points: [(1, 2)].into(),
            money: 100,
            ..CharacterState::default()
        },
    )
    .await;
    let (mut bot, _, entry) = join(&harness, "Scholar", id).await;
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
    world_message(&mut bot, |message| match message {
        ServerMessage::SkillFire(fire) if fire.skill == LONG_COOLDOWN => Some(()),
        _ => None,
    })
    .await;
    bot.skill_cast(cast(2, PAGE_SKILL)).unwrap();
    let start = world_message(&mut bot, |message| match message {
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
    world_message(&mut bot, |message| match message {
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
    harness.tick_zone(WORLD, 1, 200).await.unwrap();
    let mut fired = false;
    world_message(&mut bot, |message| match message {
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
    harness.shutdown().await.unwrap();
}
