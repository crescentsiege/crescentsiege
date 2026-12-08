use cs_storage::{WarCount, WarTally};

use super::*;

fn state(state: p::WarPhase, seconds: Option<u32>, winner: Option<u8>, last_winner: Option<u8>) -> S {
    S::WarState(p::WarState {
        war: WAR,
        state,
        zones: vec![ARENA],
        seconds,
        winner,
        last_winner,
    })
}

fn notice(kind: &str, text: &str, args: &[&str]) -> S {
    S::Notice(p::Notice {
        kind: kind.into(),
        text: Some(text.into()),
        args: std::iter::once(format!("@{WAR_NAME}"))
            .chain(args.iter().map(|arg| (*arg).to_owned()))
            .collect(),
        literal: None,
        from: None,
    })
}

fn score(scores: [i32; 2]) -> S {
    S::WarScore(p::WarScore {
        war: WAR,
        scores: scores
            .into_iter()
            .enumerate()
            .map(|(i, score)| p::NationScore {
                nation: i as u8 + 1,
                score,
            })
            .collect(),
    })
}

fn timer(kind: u16, seconds: Option<u32>) -> S {
    S::Timer(p::Timer {
        slot: 0,
        kind,
        seconds,
        value: None,
    })
}

fn objective(trace: &mut Vec<S>, player: &Player, index: u8, owner: u8, name: &str) {
    if player.enters_war {
        trace.push(S::WarObjectiveChange(p::WarObjectiveChange {
            war: WAR,
            index,
            owner,
        }));
        let text = if player.nation == owner {
            "war14.objective_own"
        } else {
            "war14.objective_other"
        };
        trace.push(notice("war_chat", text, &[&format!("@{name}")]));
    }
}

pub(super) fn stream(player: &Player) -> Vec<S> {
    let nation = usize::from(player.nation - 1);
    let nation_args = NATIONS.map(|name| format!("@{name}"));
    let mut trace = vec![
        state(p::WarPhase::Open, Some(600), None, None),
        notice("war", "war14.opened", &[]),
    ];
    if player.enters_war {
        trace.push(S::WarObjectives(p::WarObjectives {
            war: WAR,
            owners: (1..)
                .zip([1, 1, 2, 2, 2, 1, 2, 1, 0])
                .map(|(index, owner)| p::ObjectiveOwner { index, owner })
                .collect(),
        }));
        trace.push(score([10, 7]));
        trace.push(timer(1, Some(599)));
    }
    trace.push(notice(
        "war",
        "war14.commanders",
        &[
            &nation_args[nation],
            &format!("{} {}00", CLANS[nation], CLANS[nation]),
        ],
    ));
    if nation == 1 {
        trace.push(notice(
            "war",
            "war14.commander_killed",
            &[&nation_args[1], CLANS[1], "Birch00"],
        ));
    }
    for step in &DESTRUCTIONS[..4] {
        objective(&mut trace, player, step.index, step.owner, step.name);
        let attacker = if step.attacker == 0 { 0 } else { 1 };
        let name = if attacker == 0 { "Amber00" } else { "Birch01" };
        trace.push(notice(
            "war",
            "war14.monument",
            &[
                CLANS[attacker],
                name,
                &nation_args[attacker],
                &format!("@{}", step.name),
            ],
        ));
        if player.enters_war {
            trace.push(score(step.score.unwrap()));
        }
    }
    objective(&mut trace, player, 9, 1, "war14.flag");
    trace.push(notice(
        "war",
        "war14.capture",
        &[&nation_args[0], "@war14.flag", "1"],
    ));
    if player.enters_war {
        trace.push(score([18, 10]));
    }
    for step in &DESTRUCTIONS[4..] {
        objective(&mut trace, player, step.index, step.owner, step.name);
        let attacker = if step.attacker == 0 { 0 } else { 1 };
        let name = if attacker == 0 { "Amber00" } else { "Birch01" };
        trace.push(notice(
            "war",
            "war14.keeper",
            &[
                CLANS[attacker],
                name,
                &nation_args[attacker],
                &format!("@{}", step.name),
            ],
        ));
    }
    trace.extend([
        state(p::WarPhase::Open, Some(598), Some(1), None),
        notice("war", "war14.victory", &[&nation_args[0], "2", "1"]),
        state(p::WarPhase::Closing, Some(120), Some(1), None),
    ]);
    if player.enters_war {
        trace.push(timer(0, None));
    }
    trace.extend([
        notice("war", "war14.closing", &[]),
        if nation == 0 {
            notice("war", "war14.won", &[&nation_args[0], &nation_args[1], "2", "1"])
        } else {
            notice("war", "war14.lost", &[&nation_args[1], &nation_args[0], "1", "2"])
        },
        notice("war", "war14.banish", &[]),
        state(p::WarPhase::Closed, None, Some(1), Some(1)),
    ]);
    trace
}

pub(super) async fn outcomes(server: &Server, db_path: &std::path::Path, bots: &[Peer]) {
    let stored = server.storage().stored_wars(WORLD).unwrap().await.unwrap();
    assert_eq!(stored.last_winners.get(&WAR), Some(&Some(1)));
    let row = stored.instances.iter().find(|row| row.war == WAR).unwrap();
    assert_eq!(
        (
            row.state,
            row.opened,
            row.scheduled_end,
            row.closing_started,
            row.winner
        ),
        (
            WarPhase::Closed,
            START,
            Some(START + 600),
            Some(START + 2),
            Some(1)
        )
    );
    assert_eq!(
        row.counts,
        BTreeMap::from([
            (1, WarCount { kills: 2, dead: 1 }),
            (2, WarCount { kills: 1, dead: 2 })
        ])
    );
    assert_eq!(row.progress.decided_by.as_deref(), Some("keepers"));
    assert_eq!(row.progress.keepers, BTreeMap::from([(1, 2), (2, 1)]));
    assert_eq!(row.captures.get(&1), Some(&1));
    assert_eq!(row.owners, (1..).zip([0, 1, 0, 0, 1, 2, 1, 2, 1]).collect());
    assert_eq!(row.progress.scores, BTreeMap::from([(1, 18), (2, 10)]));
    let db = rusqlite::Connection::open(db_path).unwrap();
    {
        let mut query = db
            .prepare(
                "SELECT opened, closed, winner, cleared, counts, captures, scores, top_three, tallies
             FROM war_results WHERE world = ?1 AND war = ?2",
            )
            .unwrap();
        let mut rows = query.query([WORLD, WAR]).unwrap();
        let result = rows.next().unwrap().expect("stored war result");
        assert_eq!(result.get::<_, i64>("opened").unwrap(), START);
        assert_eq!(result.get::<_, i64>("closed").unwrap(), START + 122);
        assert_eq!(result.get::<_, u8>("winner").unwrap(), 1);
        assert!(!result.get::<_, bool>("cleared").unwrap());
        let json = |column| result.get::<_, String>(column).unwrap();
        assert_eq!(
            serde_json::from_str::<BTreeMap<u8, WarCount>>(&json("counts")).unwrap(),
            row.counts
        );
        assert_eq!(
            serde_json::from_str::<BTreeMap<u8, u32>>(&json("captures")).unwrap(),
            row.captures
        );
        assert_eq!(
            serde_json::from_str::<BTreeMap<u8, i32>>(&json("scores")).unwrap(),
            row.progress.scores
        );
        assert_eq!(
            serde_json::from_str::<BTreeMap<CharId, WarTally>>(&json("tallies")).unwrap(),
            row.tallies
        );
        let top = |indices: [usize; 3]| indices.map(|index| bots[index].player.id).to_vec();
        assert_eq!(
            serde_json::from_str::<BTreeMap<u8, Vec<CharId>>>(&json("top_three")).unwrap(),
            BTreeMap::from([
                (1, top([0, 1, 2])),
                (2, top([TEAM_SIZE + 1, TEAM_SIZE, TEAM_SIZE + 2]))
            ])
        );
        assert!(rows.next().unwrap().is_none(), "duplicate war result");
    }

    for (index, bot) in bots.iter().enumerate() {
        let player = &bot.player;
        let kills = KILLS.iter().filter(|(killer, _)| *killer == index).count() as u32;
        let deaths = KILLS.iter().filter(|(_, victim)| *victim == index).count() as u32;
        let tally = row.tallies.get(&player.id);
        assert_eq!(
            tally.is_some(),
            player.enters_war,
            "{} tally eligibility",
            player.name
        );
        if let Some(tally) = tally {
            assert_eq!(
                (tally.nation, tally.kills, tally.deaths, tally.points),
                (player.nation, kills, deaths, i64::from(kills) * 10),
                "{} tally",
                player.name
            );
        }
        let saved = server
            .storage()
            .load_character(player.id)
            .unwrap()
            .await
            .unwrap()
            .unwrap()
            .state;
        let points = 20 + i64::from(kills) * 10 - i64::from(deaths) * 5;
        assert_eq!(
            (saved.standing.points, saved.standing.points_month),
            (points, points),
            "{} NP",
            player.name
        );
        assert_eq!(
            saved.money,
            if player.enters_war && player.nation == 1 {
                1000
            } else {
                0
            },
            "{} reward",
            player.name
        );
        assert_eq!(
            (saved.zone, saved.position),
            (home(player.nation), HOME),
            "{} home",
            player.name
        );
    }
}
