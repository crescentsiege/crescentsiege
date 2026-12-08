use cs_storage::WarInstance;

use super::*;

const WAVE: &str = r#"
[[war]]
id = 7
name = "war.wave_test"
kind = "event"
zones = [2]
nations = [1]
min_level = 1
max_level = 10
victory = ["cleared"]
notices = { waves = "wave.start", stage = "wave.stage", cleared = "wave.clear", upcoming = "wave.upcoming" }
"#;

const ROWS: &str = "id,war,at,template,count,zone,x,z,range,stage\n";
const CENTRE: [f32; 3] = [16.0, 0.0, 16.0];

/// `keys` are the server-only wave budget keys, which live in `profile/world/war.toml` (BLS-050, Q-1532).
fn release(keys: &str, definition: &str, rows: &str) -> BuiltRelease {
    let profile = format!("{WAVE}\n{definition}");
    let rows = format!("{ROWS}{rows}");
    let zone2 = "format = 1\nstart = { position = [16.0, 0.0, 16.0], heading = 0.0 }\nwalk_grid = 'zones/wave.cswalk'";
    let zone_rows = super::zone_rows().replace("zones/synthetic-second.cszsrv", "zones/wave.cszsrv");
    let grid = cs_formats::walk::WalkGrid::new(
        [0.0, 0.0],
        4.0,
        8,
        8,
        Default::default(),
        (0..64).map(|cell| u8::from(cell % 8 >= 3)).collect(),
    )
    .unwrap();
    build_synthetic_release(ReleaseOverrides {
        zone_rows: Some(zone_rows),
        profile_values: Some(("war", &profile)),
        extra_files: BTreeMap::from([
            ("profile/world/war.toml", keys),
            ("zones/synthetic.cszsrv", WARPS),
            ("zones/wave.cszsrv", zone2),
            ("tables/war_waves.csv", rows.as_str()),
            (
                "tables/npc_templates.toml",
                "[[row]]\nid=71\n[[row]]\nid=72\n[[row]]\nid=73\n",
            ),
            (
                "tables/npc_combat.csv",
                "id,hp_max,mp_max\n71,20,0\n72,20,0\n73,20,0\n",
            ),
            (
                "profile/rules/wave_rewards.luau",
                r#"return {
                war_reward = function(_, _, outcome)
                    if outcome == "cleared" then return { points = 0, money = 71, items = {} } end
                end
            }"#,
            ),
        ]),
        asset_roles: BTreeMap::from([("tables/war_waves.cstbl", cs_pack_core::Role::Server)]),
        extra_assets: BTreeMap::from([(
            "zones/wave.cswalk",
            (
                cs_pack_core::AssetKind::Zone,
                cs_pack_core::Role::Server,
                grid.to_bytes().unwrap(),
            ),
        )]),
        ..Default::default()
    })
}

struct Fixture {
    _dir: TempDir,
    config: ServerConfig,
    tls: BotTls,
    admin: CharId,
    gm: CharId,
    watcher: CharId,
}

impl Fixture {
    fn new(release: &BuiltRelease) -> Self {
        let (dir, _, mut config, tls) = fixture(release);
        config.login.password_hash.memory_kib = 1024;
        seed(&config, &["Admin", "Guide", "Watcher"]);
        let db = SqliteStorage::open_default(&config.storage.path).unwrap();
        for (name, level) in [
            ("Admin", GmLevel::Administrator),
            ("Guide", GmLevel::GameMaster),
            ("Watcher", GmLevel::Helper),
        ] {
            let account = db.get_account_by_name(name).unwrap().unwrap();
            db.set_gm_level(account.id, level).unwrap();
        }
        let admin = setup(&db, "Admin", "WaveAdmin", 2, CENTRE);
        let gm = setup(&db, "Guide", "WaveGuide", 2, CENTRE);
        let watcher = setup(&db, "Watcher", "WaveWatcher", 1, [20.0, 0.0, 4.0]);
        let mut character = db.load_character(watcher).unwrap().unwrap();
        character.state.level = 11;
        db.save_character_state(watcher, &character.state).unwrap();
        Self {
            _dir: dir,
            config,
            tls,
            admin,
            gm,
            watcher,
        }
    }

    async fn start(&self) -> Server {
        Server::start(self.config.clone()).await.unwrap()
    }

    async fn guide(&self, server: &Server) -> Bot {
        enter(server, self.tls.clone(), "Guide", self.gm).await.0
    }

    async fn admin(&self, server: &Server) -> (Bot, Vec<p::EntitySpawn>) {
        let mut bot = world(server, self.tls.clone(), "Admin").await;
        let entry = timeout(WAIT, bot.select_character(self.admin.0))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(entry.zone, 2);
        let ready = timeout(WAIT, bot.zone_ready(entry.zone)).await.unwrap().unwrap();
        (
            bot,
            ready
                .npcs()
                .filter(|spawn| is_wave_spawn(spawn))
                .cloned()
                .collect(),
        )
    }
}

fn is_wave_spawn(spawn: &p::EntitySpawn) -> bool {
    matches!(spawn.kind, p::EntityKind::Monster | p::EntityKind::Npc) && (71..=73).contains(&spawn.template)
}

fn is_wave_notice(notice: &p::Notice) -> bool {
    notice
        .text
        .as_deref()
        .is_some_and(|text| text.starts_with("wave."))
}

async fn read_batch(bot: &mut Bot, expected: &[u32], notices: &[&[&str]]) -> Vec<p::EntitySpawn> {
    let mut seen = Vec::new();
    let mut announcements = Vec::new();
    while seen.len() < expected.len() || announcements.len() < notices.len() {
        match next(bot, |message| match message {
            S::EntitySpawn(spawn) => is_wave_spawn(spawn),
            S::Notice(notice) => is_wave_notice(notice),
            _ => false,
        })
        .await
        {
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
    for ((text, args), expected) in announcements.iter().zip(notices) {
        assert_eq!(text, expected[0]);
        assert_eq!(args[0], "@war.wave_test");
        assert_eq!(args[1..], expected[1..]);
    }
    seen
}

async fn quiet(bot: &mut Bot) {
    let message = timeout(Duration::from_millis(375), async {
        loop {
            let message = bot.recv().await.unwrap();
            if matches!(&message, S::EntitySpawn(spawn) if is_wave_spawn(spawn))
                || matches!(&message, S::Notice(notice) if is_wave_notice(notice))
            {
                return message;
            }
        }
    })
    .await;
    assert!(message.is_err(), "unexpected wave effect: {message:?}");
}

async fn stored(server: &Server) -> WarInstance {
    server
        .storage()
        .stored_wars(WORLD)
        .unwrap()
        .await
        .unwrap()
        .instances
        .into_iter()
        .find(|row| row.war == 7)
        .unwrap()
}

async fn kill(bot: &mut Bot, id: p::EntityId) {
    bot.target(Some(id)).unwrap();
    bot.gm_command("kill").unwrap();
    let (mut reply, mut death) = (false, false);
    while !reply || !death {
        match next(bot, |message| {
            matches!(message, S::GmResult(_)) || matches!(message, S::Death(dead) if dead.id == id)
        })
        .await
        {
            S::GmResult(result) => {
                assert!(result.ok, "{result:?}");
                reply = true;
            }
            S::Death(_) => death = true,
            _ => unreachable!(),
        }
    }
}

#[tokio::test]
async fn t_bls_08_level_two_starts_waves_once_and_level_cap_refuses_entry() {
    let release = release("", "", "1,7,0,71,1,,16,16,0,1\n");
    let fixture = Fixture::new(&release);
    let server = fixture.start().await;
    let (mut admin, initial) = fixture.admin(&server).await;
    assert!(initial.is_empty());
    let mut gm = fixture.guide(&server).await;
    let (mut watcher, _) = enter(&server, fixture.tls.clone(), "Watcher", fixture.watcher).await;
    let (_, help) = command(&mut watcher, "help").await;
    assert!(!help.split(", ").any(|command| command == "war waves"));
    let (_, help) = command(&mut gm, "help").await;
    assert!(help.split(", ").any(|command| command == "war waves"));
    assert_eq!(
        command(&mut watcher, "war waves 7").await,
        (false, "unknown command".into())
    );
    assert_eq!(command(&mut gm, "war waves 7").await, (false, "not_open".into()));
    assert!(command(&mut admin, "war open 7").await.0);
    trigger(&mut watcher, 1).await;
    next(
        &mut watcher,
        |message| matches!(message, S::SystemMessage(msg) if msg.text == "war.entry.level"),
    )
    .await;
    assert!(stored(&server).await.progress.waves_started.is_none());
    assert_eq!(
        command(&mut gm, "/WaR WaVeS 7").await,
        (true, "war 7 waves".into())
    );
    let copies = read_batch(&mut admin, &[71], &[&["wave.start"], &["wave.stage", "1"]]).await;
    assert_eq!(stored(&server).await.progress.waves_live, 1);
    assert_eq!(command(&mut gm, "war waves 7").await, (false, "already".into()));
    quiet(&mut watcher).await;
    quiet(&mut admin).await;
    kill(&mut gm, copies[0].id).await;
    read_batch(&mut admin, &[], &[&["wave.clear"]]).await;
    assert!(stored(&server).await.progress.cleared);
    server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
mod timed {
    use super::*;
    use cs_server::config::WarSchedule;
    use cs_storage::ManualClock;

    fn clock(fixture: &mut Fixture) -> Arc<ManualClock> {
        fixture.config.war.set_clock_for_test(1)
    }

    fn scheduled(fixture: &mut Fixture) {
        fixture.config.war.utc_offset_minutes = 540;
        fixture.config.war.schedule =
            vec![WarSchedule::new(7, vec![4], "09:20", "09:21", vec![10, 5]).unwrap()];
    }

    fn assert_result(fixture: &Fixture, cleared: bool) {
        let connection = rusqlite::Connection::open(&fixture.config.storage.path).unwrap();
        let result = connection.query_row(
            "SELECT cleared, winner FROM war_results WHERE world = 1 AND war = 7 ORDER BY id DESC LIMIT 1",
            [],
            |row| Ok((row.get::<_, bool>(0)?, row.get::<_, Option<u8>>(1)?)),
        ).unwrap();
        assert_eq!(result, (cleared, None));
    }

    async fn phase(bot: &mut Bot, phase: p::WarPhase) {
        next(
            bot,
            |message| matches!(message, S::WarState(row) if row.war == 7 && row.state == phase),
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

    #[tokio::test]
    async fn t_bls_07_timed_rows_clear_and_deadline_despawns_last_copy() {
        let release = release(
            "",
            r#"
steps = [{ at = 2, action = "waves" }, { at = 3, action = "waves" }]
closing = [{ at = 0, action = "decide" }, { at = 0, action = "despawn" }, { at = 0, action = "rewards" }, { at = 1, action = "end" }]
"#,
            "3,7,20,73,1,,17,16,10,2\n22,7,0,71,5,,16,16,10,1\n11,7,10,72,3,2,16,17,10,1\n",
        );
        for leave_last in [false, true] {
            let mut fixture = Fixture::new(&release);
            let clock = clock(&mut fixture);
            scheduled(&mut fixture);
            let server = fixture.start().await;
            let (mut admin, initial) = fixture.admin(&server).await;
            assert!(initial.is_empty());
            let mut guide = fixture.guide(&server).await;
            clock.set(1_200);
            phase(&mut admin, p::WarPhase::Open).await;
            clock.set(1_201);
            quiet(&mut admin).await;
            assert!(stored(&server).await.progress.waves_started.is_none());
            clock.set(1_202);
            let first = read_batch(&mut admin, &[71; 5], &[&["wave.start"], &["wave.stage", "1"]]).await;
            assert_eq!(stored(&server).await.progress.waves_started, Some(1_202));
            assert_walkable(&first, [16.0, 16.0]);
            for copy in first {
                kill(&mut guide, copy.id).await;
            }
            clock.set(1_211);
            quiet(&mut admin).await;
            assert!(!stored(&server).await.progress.cleared);
            clock.set(1_212);
            let second = read_batch(&mut admin, &[72; 3], &[]).await;
            assert_walkable(&second, [16.0, 17.0]);
            for copy in second {
                kill(&mut guide, copy.id).await;
            }
            clock.set(1_221);
            quiet(&mut admin).await;
            clock.set(1_222);
            let last = read_batch(&mut admin, &[73], &[&["wave.stage", "2"]]).await;
            assert_walkable(&last, [17.0, 16.0]);
            if leave_last {
                clock.set(1_260);
                phase(&mut admin, p::WarPhase::Closing).await;
                next(&mut admin, |message| {
                    matches!(message, S::EntityDespawn(row)
                    if row.id == last[0].id && row.reason == p::EntityDespawnReason::Left)
                })
                .await;
                assert_eq!(stored(&server).await.progress.waves_live, 0);
                clock.set(1_261);
            } else {
                kill(&mut guide, last[0].id).await;
                read_batch(&mut admin, &[], &[&["wave.clear"]]).await;
                phase(&mut admin, p::WarPhase::Closing).await;
                let saved = stored(&server).await;
                assert!(saved.progress.cleared);
                assert_eq!((saved.progress.waves_live, saved.winner), (0, None));
                clock.set(1_223);
            }
            phase(&mut admin, p::WarPhase::Closed).await;
            quiet(&mut admin).await;
            assert_result(&fixture, !leave_last);
            let character = server
                .storage()
                .load_character(fixture.admin)
                .unwrap()
                .await
                .unwrap()
                .unwrap();
            assert_eq!(character.state.money, if leave_last { 0 } else { 71 });
            server.shutdown().await.unwrap();
        }
    }

    #[tokio::test]
    async fn t_bls_07_budgets_equal_time_id_order_and_end_cleanup() {
        let release = release(
            "waves_alive_max = 3\nwaves_per_tick = 2",
            "waves_after = 0\nclosing = [{ at = 0, action = 'end' }]",
            "30,7,0,73,1,,16,16,0,2\n20,7,0,72,1,,16,16,0,1\n10,7,0,71,5,,16,16,0,1\n40,7,10,73,1,,16,16,0,3\n",
        );
        let mut fixture = Fixture::new(&release);
        let clock = clock(&mut fixture);
        let server = fixture.start().await;
        let (mut admin, _) = fixture.admin(&server).await;
        let mut guide = fixture.guide(&server).await;
        admin.gm_command("war open 7").unwrap();
        let first = read_batch(&mut admin, &[71; 3], &[&["wave.start"], &["wave.stage", "1"]]).await;
        quiet(&mut admin).await;
        let saved = stored(&server).await;
        assert_eq!(
            (
                saved.progress.wave_next_row,
                saved.progress.wave_remaining,
                saved.progress.waves_live
            ),
            (0, 2, 3)
        );
        for copy in first {
            kill(&mut guide, copy.id).await;
        }
        let middle = read_batch(&mut admin, &[71, 71, 72], &[]).await;
        quiet(&mut admin).await;
        kill(&mut guide, middle[0].id).await;
        let last = read_batch(&mut admin, &[73], &[&["wave.stage", "2"]]).await;
        for copy in &middle[1..] {
            kill(&mut guide, copy.id).await;
        }
        assert_eq!(stored(&server).await.progress.waves_live, 1);
        // End without an explicit despawn step, with one live copy and one pending row.
        admin.gm_command("war close 7").unwrap();
        phase(&mut admin, p::WarPhase::Closing).await;
        next(&mut admin, |message| {
            matches!(message, S::EntityDespawn(row)
            if row.id == last[0].id && row.reason == p::EntityDespawnReason::Left)
        })
        .await;
        phase(&mut admin, p::WarPhase::Closed).await;
        clock.set(50);
        quiet(&mut admin).await;
        assert_result(&fixture, false);
        let saved = stored(&server).await;
        assert_eq!((saved.progress.wave_next_row, saved.progress.waves_live), (3, 0));
        server.shutdown().await.unwrap();
    }

    /// Review on #48: the clearing kill's death effects must reach its killer even though the clear closes the
    /// war and its time-zero `despawn` step removes the war's wave NPCs.
    #[tokio::test]
    async fn t_bls_07_clearing_kill_keeps_its_death_through_the_closing_despawn() {
        let release = release(
            "",
            "waves_after = 0\nclosing = [{ at = 0, action = 'despawn' }, { at = 0, action = 'end' }]",
            "1,7,0,71,2,,16,16,0,1\n",
        );
        let mut fixture = Fixture::new(&release);
        let _clock = clock(&mut fixture);
        let server = fixture.start().await;
        let (mut admin, _) = fixture.admin(&server).await;
        let mut guide = fixture.guide(&server).await;
        admin.gm_command("war open 7").unwrap();
        let copies = read_batch(&mut admin, &[71, 71], &[&["wave.start"], &["wave.stage", "1"]]).await;
        kill(&mut guide, copies[0].id).await;
        // `kill` returns only after the killer has the victim's `Death`, published by the finished wave death.
        kill(&mut guide, copies[1].id).await;
        read_batch(&mut admin, &[], &[&["wave.clear"]]).await;
        phase(&mut admin, p::WarPhase::Closed).await;
        let saved = stored(&server).await;
        assert_eq!((saved.progress.waves_live, saved.progress.cleared), (0, true));
        assert_result(&fixture, true);
        server.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn t_bls_07_open_removal_can_clear_without_a_death() {
        use cs_server::server::{CombatTestCommand, CombatTestReply};

        let release = release(
            "",
            "waves_after = 0\nclosing = [{ at = 0, action = 'end' }]",
            "1,7,0,71,1,,16,16,0,1\n",
        );
        let mut fixture = Fixture::new(&release);
        let _clock = clock(&mut fixture);
        let server = fixture.start().await;
        let (mut admin, _) = fixture.admin(&server).await;
        admin.gm_command("war open 7").unwrap();
        let copies = read_batch(&mut admin, &[71], &[&["wave.start"], &["wave.stage", "1"]]).await;
        let id = copies[0].id;
        assert!(matches!(
            server
                .test_combat(WORLD, 2, CombatTestCommand::DespawnNpc(id))
                .await,
            Some(CombatTestReply::Applied)
        ));
        next(&mut admin, |message| {
            matches!(message, S::EntityDespawn(row)
            if row.id == id && row.reason == p::EntityDespawnReason::Left)
        })
        .await;
        let saved = stored(&server).await;
        assert_eq!((saved.progress.waves_live, saved.progress.cleared), (0, true));
        read_batch(&mut admin, &[], &[&["wave.clear"]]).await;
        phase(&mut admin, p::WarPhase::Closed).await;
        assert_result(&fixture, true);
        server.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn t_bls_08_upcoming_warns_everyone_and_delay_starts_waves() {
        let release = release("", "waves_after = 4", "1,7,0,71,1,,16,16,0,0\n");
        let mut fixture = Fixture::new(&release);
        scheduled(&mut fixture);
        let clock = clock(&mut fixture);
        let server = fixture.start().await;
        let (mut admin, _) = fixture.admin(&server).await;
        let (mut watcher, _) = enter(&server, fixture.tls.clone(), "Watcher", fixture.watcher).await;
        for (at, minutes) in [(600, "10"), (900, "5")] {
            clock.set(at);
            let notice = &["wave.upcoming", minutes, "09:20", "1", "10"][..];
            read_batch(&mut admin, &[], &[notice]).await;
            read_batch(&mut watcher, &[], &[notice]).await;
            quiet(&mut watcher).await;
        }
        clock.set(1_200);
        phase(&mut admin, p::WarPhase::Open).await;
        clock.set(1_203);
        quiet(&mut admin).await;
        assert!(stored(&server).await.progress.waves_started.is_none());
        clock.set(1_204);
        read_batch(&mut admin, &[71], &[&["wave.start"], &["wave.stage", "0"]]).await;
        assert_eq!(stored(&server).await.progress.waves_started, Some(1_204));
        quiet(&mut watcher).await;
        server.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn t_bls_08_restart_mid_row_spawns_only_the_remainder() {
        let release = release(
            "waves_alive_max = 1\nwaves_per_tick = 1",
            "waves_after = 0",
            "1,7,0,71,3,,16,16,0,1\n2,7,10,72,1,,16,16,0,2\n",
        );
        let mut fixture = Fixture::new(&release);
        let clock = clock(&mut fixture);
        let server = fixture.start().await;
        let (mut admin, _) = fixture.admin(&server).await;
        admin.gm_command("war open 7").unwrap();
        read_batch(&mut admin, &[71], &[&["wave.start"], &["wave.stage", "1"]]).await;
        let before = stored(&server).await.progress;
        assert_eq!(
            (
                before.waves_started,
                before.wave_next_row,
                before.wave_remaining,
                before.waves_live
            ),
            (Some(1), 0, 2, 1)
        );
        server.shutdown().await.unwrap();

        // The remaining copies are overdue and the next row is due on the original clock.
        clock.set(11);
        let server = fixture.start().await;
        let (mut admin, mut copies) = fixture.admin(&server).await;
        let mut guide = fixture.guide(&server).await;
        if copies.is_empty() {
            copies = read_batch(&mut admin, &[71], &[]).await;
        }
        assert_eq!(copies.len(), 1);
        for copy in copies {
            kill(&mut guide, copy.id).await;
        }
        let second = read_batch(&mut admin, &[71], &[]).await;
        kill(&mut guide, second[0].id).await;
        let next_row = read_batch(&mut admin, &[72], &[&["wave.stage", "2"]]).await;
        kill(&mut guide, next_row[0].id).await;
        quiet(&mut admin).await;
        let after = stored(&server).await.progress;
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
        server.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn t_bls_08_zero_live_preserves_clear_and_lost_copy_stays_ineligible() {
        let release = release(
            "",
            "waves_after = 0\nclosing = [{ at = 0, action = 'end' }]",
            "1,7,0,71,1,,16,16,0,1\n2,7,10,72,2,,16,16,0,2\n",
        );
        for lose_live in [false, true] {
            let mut fixture = Fixture::new(&release);
            let clock = clock(&mut fixture);
            let server = fixture.start().await;
            let (mut admin, _) = fixture.admin(&server).await;
            let mut guide = fixture.guide(&server).await;
            admin.gm_command("war open 7").unwrap();
            let first = read_batch(&mut admin, &[71], &[&["wave.start"], &["wave.stage", "1"]]).await;
            if !lose_live {
                kill(&mut guide, first[0].id).await;
            }
            let saved = stored(&server).await.progress;
            assert_eq!(saved.waves_live, u16::from(lose_live));
            assert!(saved.waves_clear_eligible && !saved.waves_eligibility_lost);
            server.shutdown().await.unwrap();

            let mut server = fixture.start().await;
            let restored = stored(&server).await.progress;
            assert_eq!(
                (
                    restored.waves_live,
                    restored.waves_clear_eligible,
                    restored.waves_eligibility_lost
                ),
                (0, !lose_live, lose_live)
            );
            if lose_live {
                server.shutdown().await.unwrap();
                server = fixture.start().await;
                let restored = stored(&server).await.progress;
                assert_eq!(
                    (
                        restored.waves_live,
                        restored.waves_clear_eligible,
                        restored.waves_eligibility_lost
                    ),
                    (0, false, true)
                );
            }
            let (mut admin, initial) = fixture.admin(&server).await;
            assert!(initial.is_empty());
            let mut guide = fixture.guide(&server).await;
            clock.set(11);
            let copies = read_batch(&mut admin, &[72; 2], &[&["wave.stage", "2"]]).await;
            kill(&mut guide, copies[0].id).await;
            assert!(!stored(&server).await.progress.cleared);
            kill(&mut guide, copies[1].id).await;
            if lose_live {
                quiet(&mut admin).await;
                let row = stored(&server).await;
                assert_eq!(
                    (row.state, row.progress.waves_live, row.progress.cleared),
                    (WarPhase::Open, 0, false)
                );
                assert!(command(&mut admin, "war close 7").await.0);
            } else {
                read_batch(&mut admin, &[], &[&["wave.clear"]]).await;
            }
            phase(&mut admin, p::WarPhase::Closed).await;
            assert_result(&fixture, !lose_live);
            server.shutdown().await.unwrap();
        }
    }
}
