//! War GM and operator commands (specs/4A WAR-111, WAR-115): each GM command at its level and
//! refused as unknown below it, and the status socket's `notice` and `war open|close|list` run
//! in-process on the same world state the GM commands see.

use cs_bot::proto::{self as p, ServerMessage as S};
use cs_storage::moderation as m;
use cs_storage::world::WorldRequest;

use super::war_command::seed_clan;
use super::war_life::{WARS, admin, gm_seen, in_zone, is_notice, next, stored, war_content};
use super::*;

const COMMAND_WARS: &str = r#"
[[war]]
id = 7
name = "war.example"
kind = "event"
zones = [2]
nations = [1]
max_minutes = 5
close_on_victory = false

[[war]]
id = 9
name = "war.siege"
kind = "siege"
zones = [2]
max_minutes = 5

[[castle.definitions]]
id = 1
name = "castle.test"
war = 9
challengers = 1
towns = [[1], [2]]
"#;

/// WAR-115: every war GM command succeeds at its level, and every level below gets `unknown
/// command`; `war counts` answers with `WarCounts` before its result, and `war objective` sets
/// the owner and the score the monument is worth.
#[tokio::test]
async fn war_115_every_war_command_at_and_below_its_level() {
    let _timed = Timed::start("war_115");
    let content = Content::new()
        .part("war", COMMAND_WARS)
        .file(
            "tables/war_objectives.csv",
            "id,war,index,kind,zone,nation,points\n1,7,3,monument,2,0,4\n",
        )
        // The names of the creation tables below (GST-110).
        .file("strings/en/nation.toml", "'nation.one' = 'One'\n")
        .file("tables/nations.toml", "[[row]]\nid = 1\nname = 'nation.one'\n");
    let world = World::start_restartable(content, |config| config.limits.rate_gm_burst = 64).await;
    let levels = [
        ("Player", GmLevel::Player),
        ("Helper", GmLevel::Helper),
        ("Master", GmLevel::GameMaster),
        ("Admin", GmLevel::Administrator),
    ];
    let mut ids = Vec::new();
    for (name, level) in levels {
        ids.push(world.player(Seed::new(name).gm(level)).await);
    }
    seed_clan(&world, &[ids[0]], "Falcons", 1).await;
    world
        .storage()
        .world_request(WorldRequest::Moderation(m::Request {
            world: WORLD,
            action: m::Action::Detain(
                m::Detention {
                    character: ids[0],
                    zone: 1,
                    position: [4.0, 0.0, 4.0],
                    heading: 0.0,
                },
                m::Stamp {
                    since: 0,
                    author: "Warden".into(),
                },
            ),
        }))
        .unwrap()
        .await
        .unwrap();
    let world = world.restart().await;
    let mut bots = Vec::new();
    for ((name, _), id) in levels.into_iter().zip(&ids) {
        bots.push(world.join(name, *id).await.0);
    }
    let commands = [
        (1, "war list"),
        (3, "war open 7 10"),
        (2, "war waves 7"),
        (2, "war counts 7"),
        (3, "war objective 7 3 1"),
        (3, "war commanders 7"),
        (2, "event marks 7"),
        (3, "war winner 7 1"),
        (3, "war close 7"),
        (3, "war end 7"),
        (3, "points Player 12"),
        (3, "title Player 5"),
        (3, "ruler set 1 Player"),
        (3, "ruler clear 1"),
        (3, "election start 1"),
        (3, "election end 1"),
        (3, "castle owner 1 Falcons"),
        (2, "release Player"),
    ];
    for (level, line) in commands {
        let (below, authorized) = bots.split_at_mut(level);
        for bot in below {
            let refused = gm_reply(bot, line).await;
            assert_eq!(
                (refused.ok, refused.text.as_str()),
                (false, "unknown command"),
                "{line}"
            );
        }
        let bot = &mut authorized[0];
        if line == "war counts 7" {
            bot.gm_command(line).unwrap();
            let S::WarCounts(counts) = next(bot, |m| matches!(m, S::WarCounts(_) | S::GmResult(_))).await
            else {
                panic!("{line}: the result came before WarCounts")
            };
            assert_eq!((counts.war, counts.zone), (7, 2));
            assert_eq!(
                counts.counts,
                [p::NationCount {
                    nation: 1,
                    players: 0
                }]
            );
            let S::GmResult(result) = next(bot, |m| matches!(m, S::GmResult(_))).await else {
                unreachable!()
            };
            assert!(result.ok, "{result:?}");
        } else {
            let result = gm_reply(bot, line).await;
            assert!(result.ok, "{line}: {result:?}");
        }
        if line == "castle owner 1 Falcons" {
            // The new owner is written for this world.
            let castles = world.storage().castles(WORLD).unwrap().await.unwrap();
            let castle = castles.iter().find(|castle| castle.id == 1);
            assert!(castle.is_some_and(|castle| castle.owner.is_some()), "{castles:?}");
        }
        if line == "war objective 7 3 1" {
            let row = stored(&world, 7).await;
            assert_eq!(row.owners.get(&3), Some(&1));
            assert_eq!(row.progress.scores.get(&1), Some(&4));
        }
    }
    drop(bots);
    world.end().await;
}

/// WAR-111 and WAR-115's operator lines: `notice` reaches every resident as a `gm` notice with
/// the literal text; `war list|open|close` from the status socket change and show the state the
/// GMs see (a GM's `war list` prints the same lines), and a player has no `war list`.
#[tokio::test]
async fn war_111_115_operator_notice_and_war_commands_share_the_gm_state() {
    let _timed = Timed::start("war_111_115");
    let world = World::start(war_content(WARS)).await;
    let guide = world.player(Seed::new("Guide").gm(GmLevel::Helper)).await;
    let visitor = world.player(Seed::new("Visitor")).await;
    let scout = world
        .player(Seed {
            nation: 2,
            ..Seed::new("Scout")
        })
        .await;
    let (mut gm, gm_entity, _) = world.join("Guide", guide).await;
    let (mut player, _, _) = world.join("Visitor", visitor).await;
    let (mut other, _, _) = world.join("Scout", scout).await;

    let operator = |line: &'static str| world.server().operator_for_test(line);
    assert_eq!(
        operator(r#"{"command":"notice","text":"The bridge is open."}"#).await,
        Ok("notice sent\n".into())
    );
    for bot in [&mut gm, &mut player, &mut other] {
        let notice = next(bot, |m| matches!(m, S::Notice(_))).await;
        assert_eq!(
            notice,
            S::Notice(p::Notice {
                kind: "gm".into(),
                literal: Some("The bridge is open.".into()),
                from: None,
                args: Vec::new(),
                text: None,
            })
        );
    }

    let refused = gm_reply(&mut player, "war list").await;
    assert_eq!((refused.ok, refused.text.as_str()), (false, "unknown command"));
    let list = r#"{"command":"war list","world":1}"#;
    let closed = operator(list).await.unwrap();
    assert!(closed.contains("7 war.example Event Closed"), "{closed}");
    assert!(closed.contains("8 war.overlap"), "{closed}");
    assert_eq!(
        operator(r#"{"command":"war open","war":7,"minutes":2}"#).await,
        Ok("war 7 open\n".into())
    );
    let S::WarState(state) = next(&mut gm, |m| matches!(m, S::WarState(_))).await else {
        unreachable!()
    };
    assert_eq!(
        (state.war, state.state, state.seconds),
        (7, p::WarPhase::Open, Some(120))
    );
    let open = operator(list).await.unwrap();
    assert!(open.contains("7 war.example Event Open"), "{open}");
    let (gm_list, _) = gm_seen(&mut gm, gm_entity, "/WAR LIST").await;
    assert!(gm_list.ok, "{gm_list:?}");
    assert_eq!(gm_list.text, open.trim_end());
    assert_eq!(
        operator(r#"{"command":"war close","war":7}"#).await,
        Ok("war 7 close\n".into())
    );
    let S::WarState(state) = next(&mut gm, |m| matches!(m, S::WarState(_))).await else {
        unreachable!()
    };
    assert_eq!((state.war, state.state), (7, p::WarPhase::Closing));
    assert!(
        operator(list)
            .await
            .unwrap()
            .contains("7 war.example Event Closing")
    );
    // A request that is not on the world path, or not a request, is refused.
    assert!(
        operator(r#"{"command":"war open","war":7,"extra":1}"#)
            .await
            .is_err()
    );
    drop((gm, player, other));
    world.end().await;
}

/// SRV-031, WAR-115: the status socket's own handler (`Server::admin_for_test`, the live admin
/// commands) runs `notice` and `war list` on the running worlds too: the notice reaches a
/// player and answers `notice sent`, and `war list` without a world lists the first one's wars.
#[tokio::test]
async fn srv_031_war_115_status_socket_notice_and_war_list_run_on_the_worlds() {
    let _timed = Timed::start("srv_031_war_115_socket");
    let world = World::start(war_content(WARS)).await;
    let visitor = world.player(Seed::new("Visitor")).await;
    let (mut player, _, _) = world.join("Visitor", visitor).await;

    let admin = |line: &'static str| world.server().admin_for_test(line);
    assert_eq!(
        admin(r#"{"command":"notice","text":"The gate is shut."}"#).await,
        Ok("notice sent\n".into())
    );
    let notice = next(&mut player, |m| matches!(m, S::Notice(_))).await;
    assert_eq!(
        notice,
        S::Notice(p::Notice {
            kind: "gm".into(),
            literal: Some("The gate is shut.".into()),
            from: None,
            args: Vec::new(),
            text: None,
        })
    );
    let listed = admin(r#"{"command":"war list"}"#).await.unwrap();
    assert!(listed.contains("7 war.example Event Closed"), "{listed}");
    assert!(listed.ends_with('\n'), "{listed:?}");
    drop(player);
    world.end().await;
}

/// WAR-115: `war open <war> 0` opens a war without an end (0 minutes is no `max_minutes`), and
/// `war list` counts the players of each nation in an open war's zones.
#[tokio::test]
async fn war_115_open_for_0_minutes_has_no_end_and_list_counts_the_players_in_the_zones() {
    let _timed = Timed::start("war_115_counts");
    let world = World::start(war_content(WARS)).await;
    let admin_id = world.player(admin("Admin")).await;
    let inside = world.player(in_zone("Inside", 2, 24.0, 24.0)).await;
    let (mut gm, _, _) = world.join("Admin", admin_id).await;
    assert!(gm_reply(&mut gm, "war open 7 0").await.ok);
    let (_inside, _, entry) = world.join("Inside", inside).await;
    assert_eq!(entry.entered.zone, 2);
    let opened = stored(&world, 7).await;
    assert_eq!(
        (opened.state, opened.scheduled_end),
        (cs_storage::WarPhase::Open, None)
    );
    let list = gm_reply(&mut gm, "war list").await;
    assert!(list.ok, "{list:?}");
    assert!(
        list.text
            .lines()
            .any(|line| line.starts_with("7 war.example Event Open") && line.contains("counts={1: 1}")),
        "{}",
        list.text
    );
    world.end().await;
}

/// WAR-115: `war counts` answers one `WarCounts` for each zone of the war, in zone order, and
/// then its result.
#[tokio::test]
async fn war_115_war_counts_answers_one_count_per_zone_of_a_two_zone_war() {
    let _timed = Timed::start("war_115_counts_zones");
    let wars = "[[war]]\nid = 7\nname = \"war.example\"\nkind = \"event\"\nzones = [1, 2]\nnations = [1]\nmax_minutes = 5\n";
    let world = World::start(war_content(wars)).await;
    let admin_id = world.player(admin("Admin")).await;
    let (mut gm, _, _) = world.join("Admin", admin_id).await;
    assert!(gm_reply(&mut gm, "war open 7 10").await.ok);
    gm.gm_command("war counts 7").unwrap();
    let mut zones = Vec::new();
    let result = loop {
        match next(&mut gm, |m| matches!(m, S::WarCounts(_) | S::GmResult(_))).await {
            S::WarCounts(counts) => zones.push((counts.war, counts.zone)),
            S::GmResult(result) => break result,
            _ => unreachable!(),
        }
    };
    assert_eq!(zones, [(7, 1), (7, 2)]);
    assert_eq!((result.ok, result.text.as_str()), (true, "war 7 counts"));
    world.end().await;
}

/// GM-002 / WAR-115: a report longer than one `GmResult` (`text` is `string<1024>`, specs/32)
/// arrives as numbered pages `[i/n]`, each within 1,024 bytes, that together hold every row
/// once, whole and in order.
#[tokio::test]
async fn war_115_a_long_war_list_arrives_as_numbered_pages_of_whole_rows() {
    let _timed = Timed::start("war_115_list_pages");
    let wars: String = (1..=32)
        .map(|id| format!("[[war]]\nid = {id}\nname = \"war.page.{id:02}.with.a.longer.name\"\nkind = \"event\"\nzones = [2]\nnations = [1]\n\n"))
        .collect();
    let world = World::start(war_content(&wars)).await;
    let admin_id = world.player(admin("Admin")).await;
    let (mut gm, _, _) = world.join("Admin", admin_id).await;
    let first = gm_reply(&mut gm, "war list").await;
    let (head, _) = first.text.split_once('\n').unwrap_or_else(|| panic!("{first:?}"));
    let total: usize = head
        .strip_prefix("[1/")
        .and_then(|rest| rest.strip_suffix(']'))
        .and_then(|total| total.parse().ok())
        .unwrap_or_else(|| panic!("{head}"));
    assert!(total >= 2, "{head}");
    let mut pages = vec![first];
    while pages.len() < total {
        let S::GmResult(page) = next(&mut gm, |m| matches!(m, S::GmResult(_))).await else {
            unreachable!()
        };
        pages.push(page);
    }
    let mut rows = Vec::new();
    for (index, page) in pages.iter().enumerate() {
        assert!(page.ok && page.text.len() <= 1024, "{page:?}");
        let body = page
            .text
            .strip_prefix(&format!("[{}/{total}]\n", index + 1))
            .unwrap_or_else(|| panic!("{page:?}"));
        rows.extend(body.lines().map(str::to_owned));
    }
    assert_eq!(rows.len(), 33, "{rows:?}");
    assert_eq!(rows[0], format!("Wars in world {WORLD}"));
    for (row, id) in rows[1..].iter().zip(1..) {
        assert!(
            row.starts_with(&format!(
                "{id} war.page.{id:02}.with.a.longer.name Event Closed zones=[2] "
            )),
            "{row}"
        );
        assert!(row.ends_with(" last_winner=None"), "{row}");
    }
    world.end().await;
}

/// WAR-115 `war objective <war> <index> <nation>` and WAR-051: each change of owner is kept for
/// the next one, so setting the monument to no nation and then back to its first owner sends
/// both changes to the players in the war's zones.
#[tokio::test]
async fn war_115_051_an_objective_owner_set_twice_sends_both_changes() {
    let _timed = Timed::start("war_115_objective_twice");
    let wars = "[[war]]\nid = 7\nname = \"war.example\"\nkind = \"event\"\nzones = [2]\nnations = [1]\nmax_minutes = 5\n";
    let world = World::start(war_content(wars)).await;
    let admin_id = world.player(admin("Admin")).await;
    let inside = world.player(in_zone("Inside", 2, 24.0, 24.0)).await;
    let (mut gm, _, _) = world.join("Admin", admin_id).await;
    assert!(gm_reply(&mut gm, "war open 7 10").await.ok);
    // WAR-022: a war zone is entered while its war is open.
    let (mut inside_bot, _, entry) = world.join("Inside", inside).await;
    assert_eq!(entry.entered.zone, 2);
    for owner in [0, 1] {
        let result = gm_reply(&mut gm, &format!("war objective 7 3 {owner}")).await;
        assert!(result.ok, "{owner}: {result:?}");
        let S::WarObjectiveChange(change) =
            next(&mut inside_bot, |m| matches!(m, S::WarObjectiveChange(_))).await
        else {
            unreachable!()
        };
        assert_eq!((change.war, change.index, change.owner), (7, 3, owner));
        // WAR-021: the objective's crossings follow its owner (none for no nation).
        let crossings = stored(&world, 7).await.progress.crossings;
        assert_eq!(crossings.get(&3), (owner != 0).then_some(&owner), "{crossings:?}");
    }
    world.end().await;
}

/// The war of the replay opening hook's tests: zone 2, a timer in slot 3 shown in zones 1 and 2,
/// the `opened` notice, zone 1 cleared on opening, and no `max_minutes` of its own.
const UNTIMED_WAR: &str = r#"
[[war]]
id = 7
name = "war.example"
zones = [2]
clear_on_open = [1]
timer = { kind = 1, slot = 3, zones = [1, 2] }
notices = { opened = "war.test.opened" }
"#;

/// REF-020A (Q-2575), WAR-011: `open_war_for_test` with a `max_minutes` of 120 runs the server's
/// own opening of a war with no `max_minutes`: the player in the `clear_on_open` zone is sent
/// home, and every player gets `WarState` open with 7,200 s left, the `opened` notice and the
/// timer with the same time left; the stored instance ends 120 minutes after it opened.
#[tokio::test]
async fn ref_020a_q2575_the_open_war_hook_opens_with_the_given_max_minutes() {
    let _timed = Timed::start("ref_020a_q2575_hook_minutes");
    let world = World::start(war_content(UNTIMED_WAR)).await;
    let homebound = world.player(in_zone("Homebound", 1, 19.0, 4.0)).await;
    let scout = world
        .player(Seed {
            nation: 2,
            ..Seed::new("Scout")
        })
        .await;
    let (mut home, _, _) = world.join("Homebound", homebound).await;
    let (mut other, _, _) = world.join("Scout", scout).await;
    world
        .server()
        .open_war_for_test(WORLD, 7, Some(120))
        .await
        .unwrap();
    // WAR-005: the nation-1 player in zone 1 goes to its nation's home before the state arrives.
    let teleport = next(&mut home, |m| matches!(m, S::Teleport(_))).await;
    assert!(
        matches!(&teleport, S::Teleport(t) if t.position[0] == 20.0 && t.position[2] == 4.0),
        "{teleport:?}"
    );
    for bot in [&mut home, &mut other] {
        let S::WarState(state) = next(bot, |m| matches!(m, S::WarState(_))).await else {
            unreachable!()
        };
        assert_eq!(
            (state.war, state.state, state.zones.as_slice(), state.seconds),
            (7, p::WarPhase::Open, &[2][..], Some(7200))
        );
        next(bot, |m| is_notice(m, "war.test.opened")).await;
        let S::Timer(timer) = next(bot, |m| matches!(m, S::Timer(_))).await else {
            unreachable!()
        };
        assert_eq!((timer.slot, timer.kind, timer.seconds), (3, 1, Some(7200)));
    }
    let row = stored(&world, 7).await;
    assert_eq!(row.state, cs_storage::WarPhase::Open);
    assert_eq!(row.scheduled_end, Some(row.opened + 7200));
    // WAR-010: the open war holds its zone, so a second opening is refused.
    assert_eq!(
        world.server().open_war_for_test(WORLD, 7, None).await,
        Err("busy".into())
    );
    assert_eq!(
        world.server().open_war_for_test(WORLD, 4, None).await,
        Err("not_found".into())
    );
    drop((home, other));
    world.end().await;
}

/// REF-020A (Q-2575), WAR-011: `open_war_for_test` without a `max_minutes`, on a war with none of
/// its own, opens a war without an end: `WarState` open with no time left and the `opened` notice,
/// and no timer.
#[tokio::test]
async fn ref_020a_q2575_the_open_war_hook_without_minutes_sends_no_timer() {
    let _timed = Timed::start("ref_020a_q2575_hook_no_minutes");
    let world = World::start(war_content(UNTIMED_WAR)).await;
    let visitor = world.player(in_zone("Visitor", 1, 5.0, 5.0)).await;
    let (mut bot, entity, _) = world.join("Visitor", visitor).await;
    world.server().open_war_for_test(WORLD, 7, None).await.unwrap();
    let S::WarState(state) = next(&mut bot, |m| matches!(m, S::WarState(_))).await else {
        unreachable!()
    };
    assert_eq!(
        (state.war, state.state, state.seconds),
        (7, p::WarPhase::Open, None)
    );
    next(&mut bot, |m| is_notice(m, "war.test.opened")).await;
    let after = zone_barrier(&mut bot, entity).await;
    assert!(!after.iter().any(|m| matches!(m, S::Timer(_))), "{after:?}");
    assert_eq!(stored(&world, 7).await.scheduled_end, None);
    drop(bot);
    world.end().await;
}
