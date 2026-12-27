//! Wave events on the running server (specs/4F BLS-031 to BLS-035, BLS-040): rows spawned on the
//! war clock (the harness's storage clock), stages, clearing, despawn, the GM command and a
//! restart. The war tick and the zone tick run only when a test calls them.

use cs_bot::proto::{self as p, ServerMessage as S};
use cs_formats::walk::WalkGrid;
use cs_storage::{WarInstance, WarPhase};

use super::war_life::{next, stored};
use super::*;

const WAVE: &str = r#"
[[war]]
id = 7
name = "war.wave_test"
kind = "event"
zones = [1]
nations = [1]
min_level = 1
max_level = 10
victory = ["cleared"]
notices = { waves = "wave.start", stage = "wave.stage", cleared = "wave.clear", upcoming = "wave.upcoming" }
"#;

const CENTRE: (f32, f32) = (16.0, 16.0);

/// War 7 with `definition` appended, the server-only wave keys `keys` and the `war_waves` rows
/// `rows`; zone 1 walkable only from x = 12 on, and a reward of 71 coins for a cleared war.
fn wave_content(keys: &str, definition: &str, rows: &str) -> Content {
    let grid = WalkGrid::new(
        [0.0, 0.0],
        4.0,
        8,
        8,
        Default::default(),
        (0..64).map(|cell| u8::from(cell % 8 >= 3)).collect(),
    )
    .unwrap();
    Content::new()
        .part("war", &format!("{WAVE}\n{definition}"))
        .file("profile/world/war.toml", keys)
        .file(
            "tables/war_waves.csv",
            &format!("id,war,at,template,count,zone,x,z,range,stage\n{rows}"),
        )
        .templates("[[row]]\nid = 71\n[[row]]\nid = 72\n[[row]]\nid = 73\n")
        .file(
            "tables/npc_combat.csv",
            "id,hp_max,mp_max\n71,20,0\n72,20,0\n73,20,0\n",
        )
        .file(
            "profile/rules/wave_rewards.luau",
            "return {\n  war_reward = function(_, _, outcome)\n    \
             if outcome == \"cleared\" then return { points = 0, money = 71, items = {} } end\n  end\n}\n",
        )
        .grid(grid)
}

fn is_wave_spawn(spawn: &p::EntitySpawn) -> bool {
    matches!(spawn.kind, p::EntityKind::Monster | p::EntityKind::Npc) && (71..=73).contains(&spawn.template)
}

fn is_wave_effect(message: &S) -> bool {
    match message {
        S::EntitySpawn(spawn) => is_wave_spawn(spawn),
        S::Notice(notice) => notice
            .text
            .as_deref()
            .is_some_and(|text| text.starts_with("wave.")),
        _ => false,
    }
}

/// The profile's string ID for the WAR-110 announcement `name` of [`WAVE`].
fn wave_text(name: &str) -> &'static str {
    match name {
        "waves" => "wave.start",
        "stage" => "wave.stage",
        "cleared" => "wave.clear",
        "upcoming" => "wave.upcoming",
        other => panic!("no wave notice {other}"),
    }
}

/// The wave copies (templates `expected`, in order) and notices `notices` (the announcement and
/// its named arguments besides the war's name) `bot` gets next. Q-1721: each notice's `Args` are
/// in its announcement's declared order (WAR-110).
async fn read_batch(
    bot: &mut Bot,
    expected: &[u32],
    notices: &[(&str, &[(&str, &str)])],
) -> Vec<p::EntitySpawn> {
    let mut seen = Vec::new();
    let mut announcements = Vec::new();
    while seen.len() < expected.len() || announcements.len() < notices.len() {
        match next(bot, is_wave_effect).await {
            S::EntitySpawn(spawn) => seen.push(spawn),
            S::Notice(notice) => announcements.push((notice.text.unwrap(), notice.args)),
            _ => unreachable!(),
        }
    }
    assert_eq!(
        seen.iter().map(|spawn| spawn.template).collect::<Vec<_>>(),
        expected
    );
    assert_eq!(announcements.len(), notices.len(), "{announcements:?}");
    for ((text, args), &(name, named)) in announcements.iter().zip(notices) {
        assert_eq!(text, wave_text(name));
        let named: Vec<_> = named.iter().copied().chain([("war", "@war.wave_test")]).collect();
        assert_eq!(*args, declared_args::args(declared_args::war(name), &named));
    }
    seen
}

/// No wave copy or notice reached `bot` before a zone round trip.
async fn quiet(bot: &mut Bot, entity: EntityId) {
    let seen = zone_barrier(bot, entity).await;
    assert!(!seen.iter().any(is_wave_effect), "{seen:?}");
}

/// Moves the war clock by `seconds`, then runs a war tick, a zone tick and a war tick.
async fn step(world: &World, seconds: u64) {
    world.advance(Duration::from_secs(seconds)).await.unwrap();
    world.war_tick().await.unwrap();
    world.tick(1).await.unwrap();
    world.war_tick().await.unwrap();
}

/// A GM kill of `id` by `bot` (entity `entity`), with zone and war ticks until the GM has the
/// reply and the death (a wave copy's death is published once the war has recorded it). Only
/// the watchdog ends the wait, not a number of ticks.
async fn kill(world: &World, bot: &mut Bot, entity: EntityId, id: EntityId) {
    bot.target(Some(id)).unwrap();
    bot.gm_command("kill").unwrap();
    let seen = stepped(
        world,
        async || {
            world.tick(1).await.unwrap();
            world.war_tick().await.unwrap();
            zone_barrier(bot, entity).await
        },
        |seen| {
            seen.iter().any(|m| matches!(m, S::Death(dead) if dead.id == id))
                && seen.iter().any(|m| matches!(m, S::GmResult(_)))
        },
    )
    .await;
    assert!(
        seen.iter().any(|m| matches!(m, S::GmResult(result) if result.ok)),
        "{seen:?}"
    );
}

async fn phase(bot: &mut Bot, phase: p::WarPhase) {
    next(
        bot,
        |m| matches!(m, S::WarState(row) if row.war == 7 && row.state == phase),
    )
    .await;
}

fn assert_walkable(spawns: &[p::EntitySpawn], centre: [f32; 2]) {
    for spawn in spawns {
        let [x, y, z] = spawn.position;
        assert!((x - centre[0]).hypot(z - centre[1]) <= 10.0, "{spawn:?}");
        assert!((12.0..32.0).contains(&x) && (0.0..32.0).contains(&z), "{spawn:?}");
        assert_eq!(y, 0.0);
    }
}

async fn gms(world: &World) -> (CharId, CharId) {
    let admin = world
        .player(
            Seed::new("WaveAdmin")
                .gm(GmLevel::Administrator)
                .at(CENTRE.0, CENTRE.1),
        )
        .await;
    let guide = world
        .player(
            Seed::new("WaveGuide")
                .gm(GmLevel::GameMaster)
                .at(CENTRE.0, CENTRE.1),
        )
        .await;
    (admin, guide)
}

async fn row(world: &World) -> WarInstance {
    stored(world, 7).await
}

/// BLS-031 to BLS-034: a `waves` step starts the waves once (the second step does nothing);
/// rows spawn at their `at` after the start in (`at`, `id`) order, each copy at a walkable point
/// within `range`, with the `waves` notice and a `stage` notice on a stage's first spawn; when
/// every copy has spawned and the last is killed the war is cleared (`cleared` notice, no
/// winner, `cleared` rewards) and closes; left alive to the deadline, the closing `despawn`
/// removes the last copy and the war ends uncleared.
#[tokio::test]
async fn bls_031_to_034_timed_rows_stages_clear_and_deadline_despawn() {
    let _timed = Timed::start("bls_031_to_034");
    let definition = r#"
max_minutes = 1
steps = [{ at = 2, action = "waves" }, { at = 3, action = "waves" }]
closing = [{ at = 0, action = "decide" }, { at = 0, action = "despawn" }, { at = 0, action = "rewards" }, { at = 1, action = "end" }]
"#;
    let rows = "3,7,20,73,1,,17,16,10,2\n22,7,0,71,5,,16,16,10,1\n11,7,10,72,3,1,16,17,10,1\n";
    for leave_last in [false, true] {
        let world = World::start(wave_content("", definition, rows)).await;
        let (admin_id, guide_id) = gms(&world).await;
        let (mut admin, admin_entity, entry) = world.join("WaveAdmin", admin_id).await;
        assert!(!entry.npcs().any(is_wave_spawn));
        let (mut guide, guide_entity, _) = world.join("WaveGuide", guide_id).await;
        assert!(gm_reply(&mut admin, "war open 7").await.ok);
        let opened = row(&world).await.opened;
        step(&world, 1).await;
        quiet(&mut admin, admin_entity).await;
        assert!(row(&world).await.progress.waves_started.is_none());
        step(&world, 1).await;
        let first = read_batch(
            &mut admin,
            &[71; 5],
            &[("waves", &[]), ("stage", &[("stage", "1")])],
        )
        .await;
        assert_eq!(row(&world).await.progress.waves_started, Some(opened + 2));
        assert_walkable(&first, [16.0, 16.0]);
        for copy in first {
            kill(&world, &mut guide, guide_entity, copy.id).await;
        }
        step(&world, 9).await;
        quiet(&mut admin, admin_entity).await;
        assert!(!row(&world).await.progress.cleared);
        step(&world, 1).await;
        let second = read_batch(&mut admin, &[72; 3], &[]).await;
        assert_walkable(&second, [16.0, 17.0]);
        for copy in second {
            kill(&world, &mut guide, guide_entity, copy.id).await;
        }
        step(&world, 9).await;
        quiet(&mut admin, admin_entity).await;
        step(&world, 1).await;
        let last = read_batch(&mut admin, &[73], &[("stage", &[("stage", "2")])]).await;
        assert_walkable(&last, [17.0, 16.0]);
        if leave_last {
            step(&world, 38).await;
            phase(&mut admin, p::WarPhase::Closing).await;
            next(&mut admin, |m| {
                matches!(m, S::EntityDespawn(row) if row.id == last[0].id && row.reason == p::EntityDespawnReason::Left)
            })
            .await;
            assert_eq!(row(&world).await.progress.waves_live, 0);
        } else {
            kill(&world, &mut guide, guide_entity, last[0].id).await;
            read_batch(&mut admin, &[], &[("cleared", &[])]).await;
            phase(&mut admin, p::WarPhase::Closing).await;
            let saved = row(&world).await;
            assert!(saved.progress.cleared);
            assert_eq!((saved.progress.waves_live, saved.winner), (0, None));
        }
        step(&world, 1).await;
        phase(&mut admin, p::WarPhase::Closed).await;
        quiet(&mut admin, admin_entity).await;
        assert_eq!(row(&world).await.progress.cleared, !leave_last);
        assert_eq!(world.saved(admin_id).await.money, if leave_last { 0 } else { 71 });
        drop((admin, guide));
        world.end().await;
    }
}

/// BLS-031, BLS-035: without `waves_after` or a `waves` step only `war waves <war>` (level 2)
/// starts the waves: unknown below level 2 (and absent from its `help`), `not_open` before the
/// war opens, `already` once started; the one-row war clears on its copy's death.
#[tokio::test]
async fn bls_031_035_gm_war_waves_starts_the_waves_once() {
    let _timed = Timed::start("bls_031_035");
    let world = World::start(wave_content("", "", "1,7,0,71,1,,16,16,0,1\n")).await;
    let (admin_id, guide_id) = gms(&world).await;
    let watcher_id = world
        .player(Seed::new("WaveWatcher").gm(GmLevel::Helper).at(20.0, 4.0))
        .await;
    let (mut admin, admin_entity, _) = world.join("WaveAdmin", admin_id).await;
    let (mut guide, guide_entity, _) = world.join("WaveGuide", guide_id).await;
    let (mut watcher, _, _) = world.join("WaveWatcher", watcher_id).await;
    let help = gm_reply(&mut watcher, "help").await.text;
    assert!(!help.split(", ").any(|command| command == "war waves"), "{help}");
    let help = gm_reply(&mut guide, "help").await.text;
    assert!(help.split(", ").any(|command| command == "war waves"), "{help}");
    let refused = gm_reply(&mut watcher, "war waves 7").await;
    assert_eq!((refused.ok, refused.text.as_str()), (false, "unknown command"));
    let refused = gm_reply(&mut guide, "war waves 7").await;
    assert_eq!((refused.ok, refused.text.as_str()), (false, "not_open"));
    assert!(gm_reply(&mut admin, "war open 7").await.ok);
    step(&world, 5).await;
    quiet(&mut admin, admin_entity).await;
    assert!(row(&world).await.progress.waves_started.is_none());
    let started = gm_reply(&mut guide, "/WaR WaVeS 7").await;
    assert_eq!((started.ok, started.text.as_str()), (true, "war 7 waves"));
    step(&world, 0).await;
    let copies = read_batch(&mut admin, &[71], &[("waves", &[]), ("stage", &[("stage", "1")])]).await;
    assert_eq!(row(&world).await.progress.waves_live, 1);
    let again = gm_reply(&mut guide, "war waves 7").await;
    assert_eq!((again.ok, again.text.as_str()), (false, "already"));
    step(&world, 1).await;
    quiet(&mut admin, admin_entity).await;
    kill(&world, &mut guide, guide_entity, copies[0].id).await;
    read_batch(&mut admin, &[], &[("cleared", &[])]).await;
    assert!(row(&world).await.progress.cleared);
    drop((admin, guide, watcher));
    world.end().await;
}

/// BLS-040: a restart resumes the waves from the stored start, row and remaining count on the
/// original clock (an overdue row at once); a live copy lost to the restart makes the instance
/// ineligible to clear for good, while a restart with no live copy keeps it eligible.
#[tokio::test]
async fn bls_040_restart_resumes_the_remainder_and_lost_copies_end_eligibility() {
    let _timed = Timed::start("bls_040");
    // A copy alive at the restart: lost, and the rest resumes.
    let world = World::start_restartable(
        wave_content(
            "waves_alive_max = 1\nwaves_per_tick = 1\n",
            "waves_after = 0",
            "1,7,0,71,3,,16,16,0,1\n2,7,10,72,1,,16,16,0,2\n",
        ),
        |_| (),
    )
    .await;
    let (admin_id, guide_id) = gms(&world).await;
    let (mut admin, _, _) = world.join("WaveAdmin", admin_id).await;
    assert!(gm_reply(&mut admin, "war open 7").await.ok);
    step(&world, 0).await;
    read_batch(&mut admin, &[71], &[("waves", &[]), ("stage", &[("stage", "1")])]).await;
    let before = row(&world).await.progress;
    assert_eq!(
        (before.wave_next_row, before.wave_remaining, before.waves_live),
        (0, 2, 1)
    );
    assert!(before.waves_started.is_some());
    drop(admin);
    let world = world.restart().await;
    world.advance(Duration::from_secs(11)).await.unwrap();
    let (mut admin, admin_entity, entry) = world.join("WaveAdmin", admin_id).await;
    assert!(!entry.npcs().any(is_wave_spawn));
    let (mut guide, guide_entity, _) = world.join("WaveGuide", guide_id).await;
    let restored = row(&world).await.progress;
    assert_eq!((restored.waves_live, restored.waves_eligibility_lost), (0, true));
    step(&world, 0).await;
    let resumed = read_batch(&mut admin, &[71], &[]).await;
    kill(&world, &mut guide, guide_entity, resumed[0].id).await;
    step(&world, 0).await;
    let second = read_batch(&mut admin, &[71], &[]).await;
    kill(&world, &mut guide, guide_entity, second[0].id).await;
    step(&world, 0).await;
    let next_row = read_batch(&mut admin, &[72], &[("stage", &[("stage", "2")])]).await;
    kill(&world, &mut guide, guide_entity, next_row[0].id).await;
    step(&world, 0).await;
    quiet(&mut admin, admin_entity).await;
    let after = row(&world).await.progress;
    assert_eq!(
        (
            after.waves_started,
            after.wave_next_row,
            after.wave_remaining,
            after.waves_live
        ),
        (before.waves_started, 2, 0, 0)
    );
    assert!(after.waves_eligibility_lost && !after.cleared);
    drop((admin, guide));
    world.end().await;

    // No copy alive at the restart: still eligible, and the next row clears.
    let world = World::start_restartable(
        wave_content(
            "",
            "waves_after = 0\nclosing = [{ at = 0, action = 'end' }]",
            "1,7,0,71,1,,16,16,0,1\n2,7,10,72,2,,16,16,0,2\n",
        ),
        |_| (),
    )
    .await;
    let (admin_id, guide_id) = gms(&world).await;
    let (mut admin, _, _) = world.join("WaveAdmin", admin_id).await;
    let (mut guide, guide_entity, _) = world.join("WaveGuide", guide_id).await;
    assert!(gm_reply(&mut admin, "war open 7").await.ok);
    step(&world, 0).await;
    let first = read_batch(&mut admin, &[71], &[("waves", &[]), ("stage", &[("stage", "1")])]).await;
    kill(&world, &mut guide, guide_entity, first[0].id).await;
    let saved = row(&world).await.progress;
    assert_eq!(saved.waves_live, 0);
    assert!(saved.waves_clear_eligible && !saved.waves_eligibility_lost);
    drop((admin, guide));
    let world = world.restart().await;
    let restored = row(&world).await.progress;
    assert_eq!(
        (
            restored.waves_live,
            restored.waves_clear_eligible,
            restored.waves_eligibility_lost
        ),
        (0, true, false)
    );
    let (mut admin, _, _) = world.join("WaveAdmin", admin_id).await;
    let (mut guide, guide_entity, _) = world.join("WaveGuide", guide_id).await;
    step(&world, 11).await;
    let copies = read_batch(&mut admin, &[72; 2], &[("stage", &[("stage", "2")])]).await;
    kill(&world, &mut guide, guide_entity, copies[0].id).await;
    assert!(!row(&world).await.progress.cleared);
    kill(&world, &mut guide, guide_entity, copies[1].id).await;
    read_batch(&mut admin, &[], &[("cleared", &[])]).await;
    phase(&mut admin, p::WarPhase::Closed).await;
    let saved = row(&world).await;
    assert_eq!((saved.state, saved.progress.cleared), (WarPhase::Closed, true));
    drop((admin, guide));
    world.end().await;
}

/// WAR-110, BLS-034, Q-1721: a schedule's warning announces `upcoming` to everyone that many
/// minutes before the scheduled start, with `{minutes}`, `{start}` ("HH:MM" realm time),
/// `{min_level}` and `{max_level}` after `{war}`, in the announcement's declared order.
#[tokio::test]
async fn war_110_upcoming_sends_its_arguments_in_the_declared_order() {
    let _timed = Timed::start("war_110_upcoming");
    // 1970-01-08 00:00 UTC is a Thursday (weekday 4), five minutes before a 00:05 start. The war
    // clock stands a minute earlier until the player is in.
    const THURSDAY: i64 = 7 * 86_400;
    let mut clock = None;
    let world = World::start_with(
        wave_content("", "closing = [{ at = 0, action = \"end\" }]\n", ""),
        |config| {
            clock = Some(config.war.set_clock_for_test(THURSDAY - 60));
            config.war.schedule =
                vec![cs_server::config::WarSchedule::new(7, vec![4], "00:05", "01:00", vec![5]).unwrap()];
        },
    )
    .await;
    let (admin_id, _) = gms(&world).await;
    let (mut admin, _, _) = world.join("WaveAdmin", admin_id).await;
    world.war_tick().await.unwrap();
    clock.unwrap().set(THURSDAY);
    world.war_tick().await.unwrap();
    let S::Notice(notice) = next(
        &mut admin,
        |m| matches!(m, S::Notice(notice) if notice.text.as_deref() == Some(wave_text("upcoming"))),
    )
    .await
    else {
        unreachable!()
    };
    assert_eq!(
        notice.args,
        declared_args::args(
            declared_args::war("upcoming"),
            &[
                ("max_level", "10"),
                ("min_level", "1"),
                ("start", "00:05"),
                ("minutes", "5"),
                ("war", "@war.wave_test"),
            ]
        )
    );
    drop(admin);
    world.end().await;
}
