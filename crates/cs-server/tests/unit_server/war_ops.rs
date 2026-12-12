//! War GM and operator commands (specs/4A WAR-111, WAR-115): each GM command at its level and
//! refused as unknown below it, and the status socket's `notice` and `war open|close|list` run
//! in-process on the same world state the GM commands see.

use cs_bot::proto::{self as p, ServerMessage as S};
use cs_storage::moderation as m;
use cs_storage::world::WorldRequest;

use super::war_command::seed_clan;
use super::war_life::{WARS, admin, gm_seen, in_zone, next, stored, war_content};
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
