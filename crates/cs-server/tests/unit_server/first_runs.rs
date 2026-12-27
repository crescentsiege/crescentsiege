//! ARCH-112 (Q-2214): a periodic server task whose row gives only its period first runs one
//! period after its world starts, not at start. Each test holds Tokio's clock from before the
//! server starts, so the server's periodic tasks begin at the held instant, and moves it only
//! with `tokio::time::advance`: nothing of the task happens while less than one period has
//! passed, and it runs once one period has.
//!
//! A first run at start would act only on what the server holds when it starts, before any
//! connection is served, so each test starts the server with something the task's run changes
//! at once: a fortune draw older than the prune keeps, a zone weather due to roll, a war clock
//! at a minute whose `open_war` rule says open.
//!
//! Not tested here, as no in-process test can see their first run: the party tick and the
//! board sweep act only on parties, invitations, party board entries and sale board posts,
//! which come only from sessions, and no session exists before the server serves its first
//! connection, so a run at start finds nothing to change.

use std::sync::Arc;

use cs_bot::proto::TimeOfDay;
use cs_storage::world::{WorldRequest, WorldResponse};
use cs_storage::{SECS_PER_DAY, Storage};

use super::*;

/// The audit and prune pass's period (`serve_all`).
const AUDIT: Duration = Duration::from_secs(60);
/// The world clock and weather tick (`clock::TICK`).
const CLOCK_TICK: Duration = Duration::from_millis(100);
/// The war tick (`war::TICK`).
const WAR_TICK: Duration = Duration::from_millis(250);
/// The clock stops this much short of a period first.
const LESS: Duration = Duration::from_millis(1);
/// Then moves on by this much, to one millisecond past the period: Tokio fires a timer at the
/// first millisecond after its deadline, not at the deadline itself.
const PAST: Duration = Duration::from_millis(2);

/// Lets everything the server can do at the held instant run: storage round trips, with the
/// server's tasks polled between them, enough for a run begun at start-up to finish its own.
async fn settle(world: &World) {
    for _ in 0..32 {
        tokio::task::yield_now().await;
        world.storage().list_accounts().unwrap().await.unwrap();
    }
}

/// Waits, on the held clock, until `seen` holds: storage round trips between the checks, and
/// only the watchdog in real time ends a wait that never sees it.
async fn eventually(world: &World, mut seen: impl AsyncFnMut() -> bool) {
    while !seen().await {
        tokio::task::yield_now().await;
        world.storage().list_accounts().unwrap().await.unwrap();
    }
}

/// ARCH-112: the audit and prune pass first runs one period (60 s) after start. A fortune draw
/// from day 1, long past the prune's 7 days, is still stored at start and at 59.999 s, and the
/// pass at 60 s prunes it.
#[tokio::test]
async fn arch_112_the_audit_and_prune_pass_first_runs_one_period_after_start() {
    let _timed = Timed::start("arch_112_audit");
    paused(async {
        let drawer = Arc::new(Mutex::new(None));
        let seeded = drawer.clone();
        let world = World::start_seeded(
            Content::new(),
            |_| (),
            move |db| {
                let hash = cs_storage::password::hash(PASSWORD, &cheap_hash()).unwrap();
                let account = db.create_account("Drawer", &hash)?;
                let id = db
                    .create_character(&NewCharacter {
                        account_id: account.id,
                        world: WORLD,
                        slot: 0,
                        name: "Drawer".to_owned(),
                        nation: 1,
                        race: 1,
                        class: 1,
                        appearance: vec![],
                        state: CharacterState {
                            level: 1,
                            zone: 1,
                            position: [4.0, 0.0, 4.0],
                            hp: 100,
                            ..CharacterState::default()
                        },
                    })?
                    .id;
                db.world_request(&WorldRequest::RecordFortune {
                    character: id,
                    time: SECS_PER_DAY,
                    fortune: 1,
                    limit: 0,
                })?;
                *seeded.lock().unwrap() = Some(id);
                Ok(())
            },
        )
        .await;
        let drawer = drawer.lock().unwrap().unwrap();
        let draws = async || match world
            .storage()
            .world_request(WorldRequest::FortuneCount(drawer, 1))
            .unwrap()
            .await
            .unwrap()
        {
            WorldResponse::FortuneCount(count) => count,
            other => panic!("{other:?}"),
        };

        settle(&world).await;
        assert_eq!(draws().await, 1, "the pass ran at start");
        tokio::time::advance(AUDIT - LESS).await;
        settle(&world).await;
        assert_eq!(draws().await, 1, "the pass ran before one period");
        tokio::time::advance(PAST).await;
        eventually(&world, async || draws().await == 0).await;
        world
    })
    .await
    .end()
    .await;
}

/// Zone 1 rolls its one weather preset at every clock tick: its interval is zero.
const ROLLING: &str = "
[weather]
presets = [{ id = 3, weight = 1, intensity = [37, 37] }]
interval = [0.0, 0.0]
";

/// A stored world clock whose zone 1 weather is preset 3 at intensity 1, which no roll gives.
const RESTORED: &str =
    r#"{"time":0.0,"year":1,"month":1,"day":1,"world":null,"zones":{"1":{"preset":3,"intensity":1}}}"#;

/// ARCH-112: the world clock and weather tick first runs one tick (100 ms) after start. Zone 1's
/// weather is due to roll from the start, but a player entering at start still has the stored
/// weather, nothing is sent at 99 ms, and the roll at 100 ms sends the rolled weather.
#[tokio::test]
async fn arch_112_the_world_clock_and_weather_first_run_one_tick_after_start() {
    let _timed = Timed::start("arch_112_weather");
    paused(async {
        let world = World::start_seeded(
            Content::new().zone(ROLLING),
            |_| (),
            |db| {
                db.world_request(&WorldRequest::WriteState(
                    format!("world.{WORLD}.clock"),
                    RESTORED.to_owned(),
                ))
                .map(drop)
            },
        )
        .await;
        let watcher = world.player(Seed::new("Watcher").at(4.0, 4.0)).await;
        let (mut bot, entity, entry) = world.join("Watcher", watcher).await;
        let time_of_day = |message: ServerMessage| match message {
            ServerMessage::TimeOfDay(time) => Some(time),
            _ => None,
        };

        let entered = entry.time.unwrap();
        assert_eq!((entered.weather, entered.intensity), (3, 1), "rolled at start");
        tokio::time::advance(CLOCK_TICK - LESS).await;
        settle(&world).await;
        world.tick_zone(WORLD, 1, 1).await.unwrap();
        let quiet = zone_barrier(&mut bot, entity).await;
        assert!(
            quiet.iter().cloned().find_map(time_of_day).is_none(),
            "rolled before one tick: {quiet:?}"
        );
        tokio::time::advance(PAST).await;
        let rolled: TimeOfDay = message_ticked(&world, &mut bot, time_of_day).await;
        assert_eq!((rolled.weather, rolled.intensity), (3, 37));
        drop(bot);
        world
    })
    .await
    .end()
    .await;
}

/// War 7, opened by its `open_war` rule at realm minute 1 and at no other.
const WAR: &str = "[[war]]\nid = 7\nname = \"war.example\"\nzones = [2]\n";
const OPEN_AT_MINUTE_ONE: &str =
    "return { open_war = function(war, realm)\n  return war.id == 7 and realm.minute == 1\nend }\n";

/// ARCH-112: the war tick first runs one tick (250 ms) after start. The war clock is at realm
/// minute 0 while the server starts, so the start's own pass opens nothing, and moves to minute
/// 1 at once: war 7 is not open at start or at 249 ms, and the tick at 250 ms opens it.
#[tokio::test]
async fn arch_112_the_war_tick_first_runs_one_tick_after_start() {
    let _timed = Timed::start("arch_112_war");
    // 1970-01-08 00:00 UTC.
    const THURSDAY: i64 = 7 * 86_400;
    paused(async {
        let content = Content::new()
            .part("war", WAR)
            .file("profile/rules/open_war.luau", OPEN_AT_MINUTE_ONE);
        let mut clock = None;
        let world = World::start_with(content, |config| {
            config.background_war_ticks_for_test = true;
            clock = Some(config.war.set_clock_for_test(THURSDAY));
        })
        .await;
        // Before the first await after the start: on this single-threaded runtime the server's
        // periodic tasks have not been polled yet, so a tick at start would see minute 1.
        clock.unwrap().set(THURSDAY + 60);
        let open = async || {
            world
                .storage()
                .stored_wars(WORLD)
                .unwrap()
                .await
                .unwrap()
                .instances
                .iter()
                .any(|row| row.war == 7 && row.state == cs_storage::WarPhase::Open)
        };

        settle(&world).await;
        assert!(!open().await, "the war tick ran at start");
        tokio::time::advance(WAR_TICK - LESS).await;
        settle(&world).await;
        assert!(!open().await, "the war tick ran before one tick");
        tokio::time::advance(PAST).await;
        eventually(&world, open).await;
        world
    })
    .await
    .end()
    .await;
}

fn cheap_hash() -> cs_storage::password::PasswordHashConfig {
    cs_storage::password::PasswordHashConfig {
        memory_kib: 64,
        iterations: 1,
        parallelism: 1,
        ..Default::default()
    }
}
