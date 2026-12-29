use super::*;
use cs_bot::proto::{
    AttackKind, AttackOutcome, AttackResult, EntityId, SelfStats, TargetHp, entity_state_bits,
};
#[cfg(not(feature = "test-hooks"))]
use tokio::time::Instant;

#[cfg(feature = "test-hooks")]
use cs_server::server::{CombatTestCommand as Command, CombatTestReply as Reply};

const SEED: u64 = 9684;

fn combat_release(regeneration: bool, rules: Option<&'static str>) -> BuiltRelease {
    combat_release_with(regeneration, rules, "")
}

fn combat_release_with(regeneration: bool, rules: Option<&'static str>, settings: &str) -> BuiltRelease {
    let combat = format!("radius_share = 0.5\nplayer_radius = 0.5\nreach_slack = 0.25\n{settings}");
    let mut files = BTreeMap::from([
        (
            "profile/profile.toml",
            "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['looks', 'interest', 'combat', 'npc', 'regen']\n",
        ),
        ("profile/interest.toml", "region_size = 8.0\nradius = 1\n"),
        ("profile/combat.toml", combat.as_str()),
        ("profile/npc.toml", "damage_list_size = 4\n"),
        (
            "profile/regen.toml",
            if regeneration {
                "interval = 0.7\nnpc_interval = 0.25\ncombat_window = 0.35\n"
            } else {
                "interval = 60.0\n"
            },
        ),
        ("tables/npc_templates.toml", include_str!("combat_npcs.toml")),
        ("tables/npc_combat.toml", include_str!("combat_rows.toml")),
        ("zones/synthetic.cszsrv", include_str!("combat_spawns.toml")),
    ]);
    if !regeneration && rules != Some(SCRIPT) {
        files.insert("profile/rules/regen.luau", NO_REGEN);
    }
    if let Some(rules) = rules {
        files.insert("profile/rules/combat.luau", rules);
    }
    build_synthetic_release(ReleaseOverrides {
        extra_files: files,
        ..Default::default()
    })
}

const SCRIPT: &str = include_str!("combat.luau");

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_wld_12_target_hp_push_follows_strikes_and_zero_polls() {
    for (mode, poll_delta) in [("zero", 0), ("since_last", -15)] {
        let release = combat_release_with(
            false,
            Some(
                r#"
return {
    hit_chance = function() return "normal" end,
    damage = function(attacker, target)
        return {hp = if target.template.id == 5 then 100 else 15, mp = 0,
                attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
}
"#,
            ),
            &format!("target_hp_push = true\ntarget_hp_reply_change = {mode:?}"),
        );
        let mut arena =
            Arena::start_with_ticks(&release, &[fighter("Striker"), fighter("Witness")], true).await;
        let (bot, attacker) = &mut arena.players[0];
        for (template, lost) in [(6, 15), (4, 0), (5, 60)] {
            let target = arena.npcs[&template];
            let initial = hp(bot, target).await;
            test_command(
                &arena.server,
                Command::Strike {
                    attacker: *attacker,
                    target,
                },
            )
            .await;
            let message = receive(bot, |message| match message {
                ServerMessage::AttackResult(_) | ServerMessage::TargetHp(_) => Some(message),
                _ => None,
            })
            .await;
            assert!(
                matches!(message, ServerMessage::AttackResult(result) if result.target == target && result.damage == lost)
            );
            let message = receive(bot, |message| match message {
                ServerMessage::TargetHp(_) | ServerMessage::Death(_) => Some(message),
                _ => None,
            })
            .await;
            assert!(matches!(message, ServerMessage::TargetHp(sample)
                if sample.id == target && sample.hp == initial.hp - lost
                    && sample.hp_max == initial.hp_max && sample.change == -(lost as i32)));
            if template == 6 {
                assert_eq!(hp(bot, target).await.change, poll_delta);
            }
            if template == 5 {
                assert!(matches!(receive(bot, |message| match message {
                    ServerMessage::Death(death) => Some(death),
                    _ => None,
                }).await.id, id if id == target));
            }
        }
        session_barrier(bot, |message| matches!(message, ServerMessage::TargetHp(_))).await;
        session_barrier(&mut arena.players[1].0, |message| {
            matches!(message, ServerMessage::TargetHp(_))
        })
        .await;
        arena.server.shutdown().await.unwrap();
    }
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_wld_12_attack_result_rule_uses_grade_action_and_hp_lost() {
    let release = combat_release(
        false,
        Some(
            r#"
return {
    hit_chance = function(attacker, target)
        return if target.template.id == 6 then "miss" else "critical"
    end,
    damage = function(attacker, target, action)
        return {hp = if action.grade == "miss" then 0 else 500, mp = 0,
                attacker_hp = 0, attacker_mp = 0, stun = 0}
    end,
    attack_result = function(attacker, target, action, grade, hp_lost)
        assert(action.kind == "strike" and action.action == 0 and attacker.kind == "player")
        if target.template.id == 6 then
            assert(grade == "miss" and hp_lost == 0)
            return "hit"
        elseif target.template.id == 4 then
            assert(grade == "critical" and hp_lost == 0)
            return "block"
        end
        assert(grade == "critical" and hp_lost == 60)
        return "hit"
    end,
}
"#,
        ),
    );
    let mut arena = Arena::start_with_ticks(&release, &[fighter("Striker")], true).await;
    let (bot, attacker) = &mut arena.players[0];
    for (template, result, damage) in [
        (6, AttackOutcome::Hit, 0),
        (4, AttackOutcome::Block, 0),
        (5, AttackOutcome::Hit, 60),
    ] {
        let target = arena.npcs[&template];
        test_command(
            &arena.server,
            Command::Strike {
                attacker: *attacker,
                target,
            },
        )
        .await;
        let attack = strike(bot).await;
        assert_eq!(
            (attack.target, attack.result, attack.damage),
            (target, result, damage)
        );
    }
    arena.server.shutdown().await.unwrap();
}

struct Fighter<'a> {
    name: &'a str,
    x: f32,
    hp: u32,
    level: u16,
    gm: bool,
}

fn fighter(name: &str) -> Fighter<'_> {
    Fighter {
        name,
        x: 6.0,
        hp: 100,
        level: 1,
        gm: false,
    }
}

struct Arena {
    server: Server,
    _work: TempDir,
    npcs: BTreeMap<u32, EntityId>,
    players: Vec<(Bot, EntityId)>,
    #[cfg(feature = "test-hooks")]
    characters: Vec<CharId>,
}

impl Arena {
    async fn start(release: &BuiltRelease, fighters: &[Fighter<'_>]) -> Self {
        Self::start_with_ticks(release, fighters, false).await
    }

    async fn start_with_ticks(release: &BuiltRelease, fighters: &[Fighter<'_>], manual: bool) -> Self {
        let (work, _, mut config, tls) = fixture(release);
        #[cfg(feature = "test-hooks")]
        {
            config.manual_zone_ticks_for_test = manual;
        }
        #[cfg(not(feature = "test-hooks"))]
        let _ = manual;
        config.worlds[0].simulation_seed = Some(SEED);
        config.limits.rate_combat_burst = 64;
        config.limits.rate_gm_burst = 32;
        seed(&config, &fighters.iter().map(|p| p.name).collect::<Vec<_>>());
        let db = SqliteStorage::open_default(&config.storage.path).unwrap();
        let characters: Vec<_> = fighters
            .iter()
            .map(|p| {
                let id = setup(&db, p.name, p.name, 1, [p.x, 0.0, 4.0]);
                let mut character = db.load_character(id).unwrap().unwrap();
                character.state.hp = p.hp;
                character.state.level = p.level;
                db.save_character_state(id, &character.state).unwrap();
                if p.gm {
                    db.set_gm_level(character.account_id.unwrap(), cs_storage::GmLevel::GameMaster)
                        .unwrap();
                }
                id
            })
            .collect();
        drop(db);

        let server = Server::start(config).await.unwrap();
        let mut players = Vec::new();
        let mut npcs = BTreeMap::new();
        for (p, char_id) in fighters.iter().zip(&characters) {
            let mut bot = world(&server, tls.clone(), p.name).await;
            let enter = bot.select_character(char_id.0).await.unwrap();
            let entry = bot.zone_ready(1).await.unwrap();
            npcs.extend(entry.npcs().map(|npc| (npc.template, npc.id)));
            players.push((bot, enter.entity));
        }
        Self {
            server,
            _work: work,
            npcs,
            players,
            #[cfg(feature = "test-hooks")]
            characters,
        }
    }
}

async fn receive<T>(bot: &mut Bot, mut filter: impl FnMut(ServerMessage) -> Option<T>) -> T {
    timeout(WAIT, async {
        loop {
            if let Some(value) = filter(bot.recv().await.unwrap()) {
                break value;
            }
        }
    })
    .await
    .expect("expected combat message")
}

async fn strike(bot: &mut Bot) -> AttackResult {
    receive(bot, |msg| match msg {
        ServerMessage::AttackResult(result) => Some(result),
        _ => None,
    })
    .await
}

async fn hp(bot: &mut Bot, id: EntityId) -> TargetHp {
    bot.target_hp(id).unwrap();
    receive(bot, |msg| match msg {
        ServerMessage::TargetHp(reply) => {
            assert_eq!(reply.id, id);
            Some(reply)
        }
        _ => None,
    })
    .await
}

#[cfg(feature = "test-hooks")]
async fn silence(bot: &mut Bot, duration: Duration, unwanted: impl Fn(ServerMessage) -> bool) {
    assert!(
        timeout(duration, async {
            loop {
                let msg = bot.recv().await.unwrap();
                let id = msg.id();
                assert!(!unwanted(msg), "unexpected message 0x{id:04x}");
            }
        })
        .await
        .is_err()
    );
}

#[cfg(feature = "test-hooks")]
async fn no_strike(server: &Server, zone: u16, bot: &mut Bot) {
    let is_strike = |msg: &ServerMessage| matches!(msg, ServerMessage::AttackResult(_));
    session_barrier(bot, is_strike).await;
    wait_for_ticks(server, zone, 10).await;
    session_barrier(bot, is_strike).await;
}

#[tokio::test]
async fn t_wld_12_seeded_swings_reach_interval_immunity_and_refusals() {
    let Arena {
        server,
        _work,
        npcs,
        mut players,
        ..
    } = Arena::start_with_ticks(
        &combat_release(false, Some(SCRIPT)),
        &[
            fighter("Duellist"),
            Fighter {
                x: 8.1,
                ..fighter("Watcher")
            },
        ],
        true,
    )
    .await;
    let [(bot, attacker), (observer, peer)] = players.as_mut_slice() else {
        unreachable!()
    };
    let attacker = *attacker;
    let clock = npcs[&1];
    let invulnerable = npcs[&4];

    // A normal HP request needs no Target message. A target outside interest gets no reply.
    bot.target_hp(npcs[&9]).unwrap();
    assert_eq!(hp(bot, clock).await.change, 0);
    for target in [npcs[&2], npcs[&3], *peer] {
        bot.attack_start(target).unwrap();
    }
    no_swing(&server, bot, 10).await;

    // The first strike falls while the `AttackStart` is handled (WLD-080, Q-2553).
    bot.attack_start(invulnerable).unwrap();
    // The observer sees the same strike and grade even when immunity zeroes both losses.
    let shown = strike(observer).await;
    assert_eq!(
        (shown.attacker, shown.target, shown.damage, shown.target_hp_pct),
        (attacker, invulnerable, 0, 100)
    );
    assert_eq!(shown.result, AttackOutcome::Hit);
    bot.attack_stop().unwrap();
    let own = strike(bot).await;
    assert_eq!(shown, own);
    assert_eq!(hp(bot, invulnerable).await.hp, 100);
    #[cfg(feature = "test-hooks")]
    assert!(matches!(
        server.test_combat(WORLD, 1, Command::Inspect(invulnerable)).await,
        Some(Reply::Npc {
            hp: 100,
            mp: 20,
            total_damage: 0,
            ..
        })
    ));

    bot.attack_start(clock).unwrap();
    no_swing(&server, bot, 10).await;
    assert_eq!(hp(bot, clock).await.hp, 100);
    bot.move_input(input([6.375, 0.0, 4.0], 1, MoveMode::Walk, None))
        .unwrap();
    #[cfg(feature = "test-hooks")]
    {
        session_barrier(bot, |_| false).await;
        advance_ticks(&server, 1).await;
    }

    // Fixed spawns do not draw from the zone RNG. Each of the earlier strikes consumed
    // one hit roll and one damage draw, as do the four strikes below.
    let rng = cs_script::Rng::seeded(SEED ^ (u64::from(WORLD) << 16) ^ 1);
    for _ in 0..2 {
        let _ = rng.real();
        let _ = rng.real();
    }
    let _ = rng.real();
    let damage = 10 + (rng.real() * 3.0) as u32;
    let expected = [
        (AttackOutcome::Miss, 0, 100),
        (AttackOutcome::Hit, damage, 100 - damage as u8),
        (AttackOutcome::Critical, 20, 80 - damage as u8),
        (AttackOutcome::Hit, 5, 75 - damage as u8),
    ];
    #[cfg(not(feature = "test-hooks"))]
    let mut previous_at: Option<Instant> = None;
    #[cfg(feature = "test-hooks")]
    let mut previous_tick: Option<u64> = None;
    for (index, (grade, loss, pct)) in expected.into_iter().enumerate() {
        let got = strike(bot).await;
        #[cfg(not(feature = "test-hooks"))]
        let at = Instant::now();
        assert_eq!(
            (got.attacker, got.target, got.kind),
            (attacker, clock, Some(AttackKind::Strike))
        );
        assert_eq!((got.result, got.damage, got.target_hp_pct), (grade, loss, pct));
        #[cfg(not(feature = "test-hooks"))]
        if let Some(previous) = previous_at.replace(at) {
            assert!(at.duration_since(previous) >= Duration::from_millis(285));
        }
        #[cfg(feature = "test-hooks")]
        {
            let (_, _, tick) = selection(&server, 1, attacker).await;
            let tick = tick.unwrap();
            if let Some(previous) = previous_tick.replace(tick) {
                assert_eq!(tick - previous, 8, "{previous} -> {tick}");
            }
        }
        // A resend during the existing attack must not restart or accelerate the timer.
        bot.attack_start(clock).unwrap();
        #[cfg(feature = "test-hooks")]
        if index + 1 < expected.len() {
            no_swing(&server, bot, 7).await;
            advance_ticks(&server, 1).await;
        }
        #[cfg(not(feature = "test-hooks"))]
        let _ = index;
    }
    bot.attack_stop().unwrap();
    no_swing(&server, bot, 10).await;
    let reply = hp(bot, clock).await;
    assert_eq!(
        (reply.hp, reply.hp_max, reply.change),
        (u32::from(75 - damage as u8), 100, -(25 + damage as i32))
    );
    hp(bot, invulnerable).await;
    assert_eq!(hp(bot, clock).await.change, 0);
    server.shutdown().await.unwrap();
}

async fn no_swing(server: &Server, bot: &mut Bot, ticks: u64) {
    let attack_result = |msg: &ServerMessage| matches!(msg, ServerMessage::AttackResult(_));
    // TargetHp would replace the last HP sample used in the delta assertion.
    session_barrier(bot, attack_result).await;
    #[cfg(feature = "test-hooks")]
    advance_ticks(server, ticks).await;
    #[cfg(not(feature = "test-hooks"))]
    wait_for_ticks(server, 1, ticks).await;
    session_barrier(bot, attack_result).await;
}

#[tokio::test]
async fn q_1231_monster_spawn_radius_matches_strike_reach() {
    let release = combat_release(false, Some(SCRIPT));
    let (_work, _, mut config, tls) = fixture(&release);
    config.worlds[0].simulation_seed = Some(SEED);
    #[cfg(feature = "test-hooks")]
    {
        config.manual_zone_ticks_for_test = true;
    }
    seed(&config, &["Duellist"]);
    let db = SqliteStorage::open_default(&config.storage.path).unwrap();
    let id = setup(&db, "Duellist", "Duellist", 1, [6.0, 0.0, 4.0]);
    drop(db);

    let server = Server::start(config).await.unwrap();
    let mut bot = world(&server, tls, "Duellist").await;
    bot.select_character(id.0).await.unwrap();
    let entry = bot.zone_ready(1).await.unwrap();
    let monster = entry.npcs().find(|npc| npc.template == 1).unwrap();
    assert_eq!(monster.kind, cs_bot::proto::EntityKind::Monster);
    assert_eq!(monster.reach_radius, Some(2.5));
    // derive_stats reach plus slack plus the configured share of both body radii.
    let reach = 2.0 + 0.25 + 0.5 * (0.5 + monster.reach_radius.unwrap());
    let [x, y, z] = monster.position;
    assert!(x - 6.0 > reach);
    bot.attack_start(monster.id).unwrap();
    no_swing(&server, &mut bot, 10).await;
    bot.move_input(input([x - reach, y, z], 1, MoveMode::Walk, None))
        .unwrap();
    #[cfg(feature = "test-hooks")]
    {
        session_barrier(&mut bot, |_| false).await;
        advance_ticks(&server, 1).await;
    }
    assert_eq!(strike(&mut bot).await.target, monster.id);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_wld_12_npc_regeneration_uses_its_interval_and_combat_window() {
    let Arena {
        server,
        _work,
        npcs,
        mut players,
        ..
    } = Arena::start_with_ticks(
        &combat_release(true, Some(SCRIPT)),
        &[Fighter {
            level: 4,
            hp: 90,
            ..fighter("Mender")
        }],
        true,
    )
    .await;
    let (bot, id) = &mut players[0];
    bot.send(ClientMessage::Posture(Posture { sitting: true }))
        .unwrap();
    #[cfg(feature = "test-hooks")]
    {
        zone_barrier(bot, *id, |_| false).await;
        advance_ticks(&server, 14).await;
    }
    let mended = receive(bot, |msg| match msg {
        ServerMessage::SelfStats(stats) => Some(stats),
        _ => None,
    })
    .await;
    assert_eq!((mended.hp, mended.hp_source), (94, None));
    bot.send(ClientMessage::Posture(Posture { sitting: false }))
        .unwrap();
    receive(bot, |msg| match msg {
        ServerMessage::EntityState(state)
            if state.id == *id && state.state & entity_state_bits::SITTING == 0 =>
        {
            Some(())
        }
        _ => None,
    })
    .await;

    let npc = npcs[&6];
    // The first strike falls while the `AttackStart` is handled (WLD-080, Q-2553): after tick 16.
    #[cfg(feature = "test-hooks")]
    advance_ticks(&server, 2).await;
    bot.attack_start(npc).unwrap();
    let result = strike(bot).await;
    assert_eq!((result.damage, result.target_hp_pct), (30, 70));
    bot.attack_stop().unwrap();
    let npc_regen = |msg| match msg {
        ServerMessage::EntityState(state) if state.id == npc && state.hp_pct > 70 => Some(state.hp_pct),
        _ => None,
    };
    #[cfg(feature = "test-hooks")]
    {
        let regen = |msg: &ServerMessage| npc_regen(msg.clone()).is_some();
        zone_barrier(bot, *id, regen).await;
        // The strike lands with tick 16. NPC regen is due on multiples of five ticks.
        for (before, expected) in [(3, 78), (4, 81), (4, 84)] {
            advance_ticks(&server, before).await;
            zone_barrier(bot, *id, regen).await;
            advance_ticks(&server, 1).await;
            assert_eq!(receive(bot, npc_regen).await, expected);
        }
    }
    #[cfg(not(feature = "test-hooks"))]
    {
        let mut samples = Vec::new();
        while samples.len() < 3 {
            let pct = receive(bot, npc_regen).await;
            samples.push((Instant::now(), pct));
        }
        assert_eq!(samples[0].1, 78, "first NPC regen uses the in-combat context");
        assert!(samples[1].1 == 81 || samples[1].1 == 86);
        assert_eq!(samples[2].1 - samples[1].1, 3, "combat window expired");
        for pair in samples.windows(2) {
            let span = pair[1].0 - pair[0].0;
            assert!(
                (Duration::from_millis(140)..Duration::from_millis(495)).contains(&span),
                "{span:?}"
            );
        }
    }
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_wld_16_attacker_gains_cap_before_loss_and_self_kill() {
    let Arena {
        server,
        _work,
        npcs,
        mut players,
        ..
    } = Arena::start(
        &combat_release(false, Some(SCRIPT)),
        &[
            Fighter {
                hp: 98,
                ..fighter("Drain")
            },
            Fighter {
                hp: 98,
                level: 2,
                ..fighter("Gain")
            },
            Fighter {
                hp: 98,
                level: 3,
                ..fighter("Recoil")
            },
        ],
    )
    .await;
    let target = npcs[&8];
    for ((bot, id), expected) in players.iter_mut().zip([92, 100, 0]) {
        bot.attack_start(target).unwrap();
        let stats: SelfStats = receive(bot, |msg| match msg {
            ServerMessage::SelfStats(v) => Some(v),
            _ => None,
        })
        .await;
        bot.attack_stop().unwrap();
        assert_eq!(
            (stats.hp, stats.hp_max, stats.hp_source),
            (expected, 100, Some(*id))
        );
        if expected == 0 {
            assert_eq!(strike(bot).await.target, target);
            let death = receive(bot, |msg| match msg {
                ServerMessage::Death(value) => Some(value),
                _ => None,
            })
            .await;
            assert_eq!((death.id, death.killer), (*id, None));
        }
    }
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_wld_16_missing_and_invalid_strike_rules_use_the_same_defaults() {
    const INVALID: &str = r#"
return {
    hit_chance = function() return "invalid" end,
    damage = function() return { hp = 2000000000, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0 } end
}
"#;
    let mut results = Vec::new();
    for rules in [None, Some(INVALID)] {
        let Arena {
            server,
            _work,
            npcs,
            mut players,
            ..
        } = Arena::start(&combat_release(false, rules), &[fighter("Default")]).await;
        let (bot, _) = &mut players[0];
        let target = npcs[&8];
        bot.attack_start(target).unwrap();
        let result = strike(bot).await;
        bot.attack_stop().unwrap();
        let rng = cs_script::Rng::seeded(SEED ^ (u64::from(WORLD) << 16) ^ 1);
        let roll = rng.real();
        let expected = if roll < 0.1 {
            0
        } else if roll < 0.15 {
            18
        } else {
            12
        };
        assert_eq!(result.damage, expected);
        results.push(result);
        server.shutdown().await.unwrap();
    }
    assert_eq!(results[0], results[1]);
}

#[cfg(feature = "test-hooks")]
async fn test_command(server: &Server, command: Command) {
    assert!(matches!(
        server.test_combat(WORLD, 1, command).await,
        Some(Reply::Applied)
    ));
}

#[cfg(feature = "test-hooks")]
async fn selection(server: &Server, zone: u16, id: EntityId) -> (Option<EntityId>, bool, Option<u64>) {
    let reply = server.test_combat(WORLD, zone, Command::Inspect(id)).await;
    match reply {
        Some(Reply::Player {
            selected,
            attacking,
            last_swing,
        }) => Some((selected, attacking, last_swing)),
        _ => None,
    }
    .expect("test actor should be a resident player")
}

#[cfg(feature = "test-hooks")]
async fn selected(server: &Server, id: EntityId) -> (Option<EntityId>, bool) {
    let (selected, attacking, _) = selection(server, 1, id).await;
    (selected, attacking)
}

#[cfg(feature = "test-hooks")]
async fn npc_strike(server: &Server, attacker: EntityId, target: EntityId) {
    test_command(
        server,
        Command::NpcStrike {
            attacker,
            target,
            skill: None,
        },
    )
    .await;
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_wld_12_gm_and_protected_immunity_and_protected_swing_pause() {
    let Arena {
        server,
        _work,
        npcs,
        mut players,
        ..
    } = Arena::start(
        &combat_release(false, Some(SCRIPT)),
        &[
            Fighter {
                gm: true,
                ..fighter("Steward")
            },
            fighter("Ward"),
        ],
    )
    .await;
    let [(gm, master), (ward, protected)] = players.as_mut_slice() else {
        unreachable!()
    };
    let npc = npcs[&7];
    test_command(&server, Command::Protect(*protected, true)).await;
    for (bot, target) in [(gm, *master), (&mut *ward, *protected)] {
        npc_strike(&server, npc, target).await;
        let found = receive(bot, |msg| match msg {
            ServerMessage::AttackResult(result) if result.target == target => Some(result),
            _ => None,
        })
        .await;
        assert_eq!(
            (found.result, found.damage, found.target_hp_pct),
            (AttackOutcome::Hit, 0, 100)
        );
        assert_eq!(hp(bot, target).await.hp, 100);
        zone_barrier(bot, target, |msg| {
            matches!(msg, ServerMessage::SelfStats(_) | ServerMessage::Death(_))
        })
        .await;
    }
    let target = npcs[&4];
    ward.attack_start(target).unwrap();
    hp(ward, target).await;
    assert_eq!(selected(&server, *protected).await, (Some(target), true));
    no_strike(&server, 1, ward).await;
    test_command(&server, Command::Protect(*protected, false)).await;
    assert_eq!(strike(ward).await.target, target);
    ward.attack_stop().unwrap();
    server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_wld_12_damage_list_six_strikers_zero_capped_and_retained() {
    let Arena {
        server,
        _work,
        npcs,
        mut players,
        characters,
    } = Arena::start(
        &combat_release(false, Some(SCRIPT)),
        &[
            fighter("First"),
            fighter("Second"),
            fighter("Third"),
            fighter("Fourth"),
            fighter("Fifth"),
        ],
    )
    .await;
    let target = npcs[&5];
    let mut ids = Vec::new();
    for (index, (bot, id)) in players.iter_mut().enumerate() {
        ids.push(*id);
        bot.attack_start(target).unwrap();
        let hit = receive(bot, |msg| match msg {
            ServerMessage::AttackResult(result) if result.attacker == *id => Some(result),
            _ => None,
        })
        .await;
        assert_eq!(hit.damage, if index == 0 { 0 } else { 7 });
        bot.attack_stop().unwrap();
        hp(bot, target).await;
    }
    let [first, observer, ..] = players.as_mut_slice() else {
        unreachable!()
    };
    hp(&mut first.0, target).await;
    assert!(matches!(
        first.0.logout().await.unwrap(),
        cs_bot::LeaveAnswer::Disconnected(_)
    ));
    receive(&mut observer.0, |msg| match msg {
        ServerMessage::EntityDespawn(left) if left.id == ids[0] => Some(()),
        _ => None,
    })
    .await;

    let attacker = npcs[&7];
    npc_strike(&server, attacker, target).await;
    let last = strike(&mut observer.0).await;
    assert_eq!(
        (last.attacker, last.target, last.damage, last.target_hp_pct),
        (attacker, target, 32, 0)
    );
    let death = timeout(WAIT, observer.0.death()).await.unwrap().unwrap();
    assert_eq!((death.id, death.killer), (target, Some(attacker)));
    assert_eq!(hp(&mut observer.0, target).await.hp, 0);
    let Some(Reply::Npc {
        total_damage, damage, ..
    }) = server.test_combat(WORLD, 1, Command::Inspect(target)).await
    else {
        panic!("dead NPC should retain its damage accounting");
    };
    assert_eq!(total_damage, 60);
    assert_eq!(
        damage,
        BTreeMap::from([
            (characters[0], 0),
            (characters[1], 7),
            (characters[2], 7),
            (characters[3], 7)
        ])
    );

    observer.0.attack_start(target).unwrap();
    npc_strike(&server, attacker, target).await;
    no_strike(&server, 1, &mut observer.0).await;
    server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn t_wld_16_strike_rule_views_and_skill_action_number() {
    let Arena {
        server,
        _work,
        npcs,
        mut players,
        ..
    } = Arena::start(&combat_release(false, Some(SCRIPT)), &[fighter("Witness")]).await;
    let (bot, _) = &mut players[0];
    let attacker = npcs[&7];
    let target = npcs[&8];
    assert_eq!(hp(bot, target).await.hp, 100);
    test_command(
        &server,
        Command::NpcStrike {
            attacker,
            target,
            skill: Some(70_000),
        },
    )
    .await;
    let reply = hp(bot, target).await;
    assert_eq!((reply.hp, reply.change), (82, -18));
    zone_barrier(bot, target, |msg| matches!(msg, ServerMessage::AttackResult(_))).await;
    server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn wld_035_selection_and_auto_attack_clear_on_the_specified_events() {
    let Arena {
        server,
        _work,
        npcs,
        mut players,
        ..
    } = Arena::start(
        &combat_release(false, Some(SCRIPT)),
        &[Fighter {
            x: 8.1,
            ..fighter("Selector")
        }],
    )
    .await;
    let (bot, id) = &mut players[0];
    let id = *id;
    let distant = npcs[&9];
    let near = npcs[&4];

    bot.attack_start(distant).unwrap();
    bot.target(Some(distant)).unwrap();
    hp(bot, near).await;
    assert_eq!(selected(&server, id).await, (Some(distant), true));
    bot.attack_start(npcs[&2]).unwrap();
    hp(bot, near).await;
    assert_eq!(selected(&server, id).await, (Some(distant), true));

    bot.attack_stop().unwrap();
    hp(bot, near).await;
    assert_eq!(selected(&server, id).await, (Some(distant), false));

    for (request, expected) in [(Some(near), Some(near)), (None, None), (Some(0xffff), None)] {
        bot.attack_start(distant).unwrap();
        bot.target(request).unwrap();
        hp(bot, near).await;
        assert_eq!(selected(&server, id).await, (expected, false));
    }

    bot.attack_start(distant).unwrap();
    hp(bot, near).await;
    bot.move_input(input([7.9, 0.0, 4.0], 1, MoveMode::Walk, None))
        .unwrap();
    receive(bot, |msg| match msg {
        ServerMessage::EntityDespawn(event) if event.id == distant => Some(()),
        _ => None,
    })
    .await;
    assert_eq!(selected(&server, id).await, (None, false));
    bot.target(Some(distant)).unwrap();
    hp(bot, near).await;
    assert_eq!(selected(&server, id).await, (None, false));

    bot.move_input(input([8.1, 0.0, 4.0], 2, MoveMode::Walk, None))
        .unwrap();
    receive(bot, |msg| match msg {
        ServerMessage::EntitySpawn(event) if event.id == distant => Some(()),
        _ => None,
    })
    .await;
    assert_eq!(selected(&server, id).await, (None, false));

    bot.attack_start(distant).unwrap();
    hp(bot, near).await;
    test_command(&server, Command::SetNpcNation(distant, 1)).await;
    timeout(WAIT, async {
        while selected(&server, id).await.1 {
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(selected(&server, id).await, (Some(distant), false));
    test_command(&server, Command::SetNpcNation(distant, 0)).await;
    assert_eq!(selected(&server, id).await, (Some(distant), false));

    let victim = npcs[&5];
    bot.attack_start(victim).unwrap();
    hp(bot, near).await;
    npc_strike(&server, npcs[&7], victim).await;
    receive(bot, |msg| match msg {
        ServerMessage::Death(event) if event.id == victim => Some(()),
        _ => None,
    })
    .await;
    assert_eq!(selected(&server, id).await, (Some(victim), false));
    test_command(&server, Command::DespawnNpc(victim)).await;
    assert_eq!(selected(&server, id).await, (None, false));

    bot.attack_start(distant).unwrap();
    hp(bot, near).await;
    test_command(&server, Command::DespawnNpc(distant)).await;
    assert_eq!(selected(&server, id).await, (None, false));

    bot.attack_start(near).unwrap();
    hp(bot, near).await;
    bot.move_input(input([8.5, 0.0, 4.0], 3, MoveMode::Walk, None))
        .unwrap();
    let change = receive(bot, |msg| match msg {
        ServerMessage::ZoneChange(change) => Some(change),
        _ => None,
    })
    .await;
    assert_eq!(change.zone, 2);
    bot.zone_ready(2).await.unwrap();
    assert_eq!(selection(&server, 2, id).await, (None, false, None));
    no_strike(&server, 2, bot).await;
    server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn wld_032_dead_player_requests_are_dropped_and_logout_works() {
    let Arena {
        server,
        _work,
        npcs,
        mut players,
        ..
    } = Arena::start(
        &combat_release(false, Some(SCRIPT)),
        &[
            Fighter {
                x: 8.1,
                ..fighter("Fallen")
            },
            fighter("Companion"),
        ],
    )
    .await;
    let [(bot, victim), (observer, _)] = players.as_mut_slice() else {
        unreachable!()
    };
    let victim = *victim;
    let target = npcs[&9];
    bot.attack_start(target).unwrap();
    hp(bot, target).await;
    assert_eq!(selected(&server, victim).await, (Some(target), true));

    let attacker = npcs[&7];
    npc_strike(&server, attacker, victim).await;
    let result = strike(bot).await;
    assert_eq!(
        (result.target, result.damage, result.target_hp_pct),
        (victim, 100, 0)
    );
    let death = timeout(WAIT, bot.death()).await.unwrap().unwrap();
    assert_eq!((death.id, death.killer), (victim, Some(attacker)));
    let dead = receive(bot, |msg| match msg {
        ServerMessage::EntityState(state) if state.id == victim => Some(state),
        _ => None,
    })
    .await;
    assert_ne!(dead.state & entity_state_bits::DEAD, 0);
    assert_eq!(selected(&server, victim).await, (Some(target), false));
    hp(observer, victim).await;

    let alternate = npcs[&4];
    bot.target(Some(alternate)).unwrap();
    bot.attack_start(alternate).unwrap();
    bot.attack_stop().unwrap();
    bot.target_hp(alternate).unwrap();
    bot.move_input(input([8.5, 0.0, 4.0], 1, MoveMode::Walk, None))
        .unwrap();
    bot.send(ClientMessage::Emote(Emote { action: 1 })).unwrap();
    bot.send(ClientMessage::Posture(Posture { sitting: true }))
        .unwrap();
    bot.send(ClientMessage::Interact(cs_bot::proto::Interact {
        target: alternate,
    }))
    .unwrap();
    npc_strike(&server, attacker, victim).await;

    silence(bot, QUIET, |msg| {
        matches!(
            msg,
            ServerMessage::TargetHp(_)
                | ServerMessage::AttackResult(_)
                | ServerMessage::Death(_)
                | ServerMessage::EntityAction(_)
                | ServerMessage::EntityState(_)
                | ServerMessage::EntityMove(_)
                | ServerMessage::MoveCorrection(_)
                | ServerMessage::ZoneChange(_)
        )
    })
    .await;
    silence(observer, QUIET, |msg| {
        matches!(
            msg,
            ServerMessage::EntityMove(_) | ServerMessage::EntityAction(_) | ServerMessage::EntityState(_)
        )
    })
    .await;
    assert_eq!(selected(&server, victim).await, (Some(target), false));
    assert!(matches!(
        bot.logout().await.unwrap(),
        cs_bot::LeaveAnswer::Disconnected(_)
    ));
    let departed = receive(observer, |msg| match msg {
        ServerMessage::EntityDespawn(event) if event.id == victim => Some(event.reason),
        _ => None,
    })
    .await;
    assert_eq!(departed, EntityDespawnReason::Left);
    server.shutdown().await.unwrap();
}

#[tokio::test]
async fn t_wld_19_high_level_monster_finds_chases_and_kills_bot() {
    let release = build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "profile/profile.toml",
                "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['looks', 'regen']\n",
            ),
            ("profile/regen.toml", "interval = 60.0\n"),
            (
                "profile/rules/npc_fight.luau",
                r#"
return {
    hit_chance = function(attacker, target, action, rng)
        assert(attacker.level > target.level and rng:real() < 1)
        return "normal"
    end,
}
"#,
            ),
            (
                "tables/npc_templates.toml",
                "[[row]]\nid = 1\nnation = 2\nlevel = 80\nrun_speed = 4.0\n",
            ),
            (
                "tables/npc_combat.toml",
                "[[row]]\nid = 1\naggression = 'aggressive'\nattack = 500\nattack_range = 3.5\nsearch_range = 10.0\n",
            ),
            (
                "zones/synthetic.cszsrv",
                "format = 1\nstart = { position = [4.0, 0.0, 4.0], heading = 0.0 }\n[[spawn]]\ntemplate = 1\nposition = [12.0, 0.0, 4.0]\nheading = 0.0\n",
            ),
        ]),
        ..Default::default()
    });
    let Arena {
        server,
        _work,
        npcs,
        mut players,
        ..
    } = Arena::start(
        &release,
        &[
            Fighter {
                x: 11.0,
                gm: true,
                ..fighter("Operator")
            },
            fighter("Adventurer"),
        ],
    )
    .await;
    let (victim, id) = &mut players[1];
    let monster = npcs[&1];
    let mut moved = false;
    let hit = receive(victim, |msg| match msg {
        ServerMessage::EntityMove(movement) if movement.id == monster => {
            moved = true;
            None
        }
        ServerMessage::AttackResult(hit) => Some(hit),
        _ => None,
    })
    .await;
    assert!(moved, "the monster started beyond its attack range");
    assert_eq!(
        (
            hit.attacker,
            hit.target,
            hit.kind,
            hit.result,
            hit.damage,
            hit.target_hp_pct
        ),
        (monster, *id, Some(AttackKind::Strike), AttackOutcome::Hit, 100, 0)
    );
    let death = receive(victim, |msg| match msg {
        ServerMessage::Death(death) => Some(death),
        _ => None,
    })
    .await;
    assert_eq!((death.id, death.killer), (*id, Some(monster)));

    let witness = &mut players[0].0;
    assert_eq!(strike(witness).await, hit);
    assert_eq!(
        receive(witness, |msg| match msg {
            ServerMessage::Death(death) => Some(death),
            _ => None,
        })
        .await,
        death
    );
    server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn npc_strike_gate_runs_before_hit_chance() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::npc_strike_gate_runs_before_hit_chance"
    )) {
        return;
    }
    let log = crate::network_support::Audit::default();
    let _subscriber = tracing::subscriber::set_default(log.subscriber("cs_server::zone::npc::combat"));
    let release = combat_release(
        false,
        Some(
            r#"
return {
    npc_strike_allowed = function(player, npc)
        assert(player.kind == "player" and player.name == "Striker")
        -- The first strike, while the `AttackStart` is handled (WLD-080, Q-2553), and one more.
        return npc.template.id == 6 and npc.hp + 7 >= npc.hp_max
    end,
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 7, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
}
"#,
        ),
    );
    let mut arena = Arena::start_with_ticks(&release, &[fighter("Striker")], true).await;
    let (bot, attacker) = &mut arena.players[0];
    let denied = arena.npcs[&5];
    let allowed = arena.npcs[&6];

    bot.target(Some(denied)).unwrap();
    bot.attack_start(denied).unwrap();
    session_barrier(bot, |message| matches!(message, ServerMessage::AttackResult(_))).await;
    hp(bot, denied).await;
    assert_eq!(selected(&arena.server, *attacker).await, (Some(denied), false));
    assert!(log.contains("AttackStart refused"));
    assert!(log.contains("reason=\"npc_strike_allowed\""));

    bot.attack_start(allowed).unwrap();
    hp(bot, allowed).await;
    assert_eq!(selected(&arena.server, *attacker).await, (Some(allowed), true));

    let names = vec!["npc_strike_allowed".into(), "hit_chance".into()];
    test_command(&arena.server, Command::WatchRuleInputs(names)).await;
    for target in [denied, allowed] {
        test_command(
            &arena.server,
            Command::Strike {
                attacker: *attacker,
                target,
            },
        )
        .await;
    }
    assert_eq!(strike(bot).await.target, allowed);
    assert!(log.contains("strike resolved"));
    assert!(log.contains("reason=\"damage_applied\""));
    assert_eq!(hp(bot, denied).await.hp, 60);
    let Some(Reply::RuleInputs(inputs)) = arena.server.test_combat(WORLD, 1, Command::TakeRuleInputs).await
    else {
        unreachable!()
    };
    assert_eq!(inputs["npc_strike_allowed"].len(), 2);
    assert_eq!(inputs["hit_chance"].len(), 1);

    assert!(matches!(
        arena.server.test_combat(WORLD, 1, Command::AdvanceTicks(1)).await,
        Some(Reply::TickTimes { .. })
    ));
    assert_eq!(selected(&arena.server, *attacker).await, (Some(allowed), false));

    arena.server.shutdown().await.unwrap();
}

#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn basic_strikes_require_centre_distance_strictly_inside_the_limit() {
    // Reads lines from a scoped subscriber, so it runs alone (crate::test_process).
    if !crate::test_process::alone(concat!(
        module_path!(),
        "::basic_strikes_require_centre_distance_strictly_inside_the_limit"
    )) {
        return;
    }
    let log = crate::network_support::Audit::default();
    let _subscriber = tracing::subscriber::set_default(log.subscriber("cs_server::zone::npc::combat"));
    let release = combat_release(
        false,
        Some(
            r#"
return {
    derive_stats = function()
        return {
            hp_max = 100, mp_max = 50, attack_interval = 120, attack_reach = 2,
            attack_centre_limit = 1, values = {},
        }
    end,
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 7, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
}
"#,
        ),
    );
    let mut arena = Arena::start_with_ticks(&release, &[fighter("Striker")], true).await;
    let (bot, _) = &mut arena.players[0];
    let target = arena.npcs[&6];

    // This spawn is 1 m away and satisfies the edge-distance check.
    bot.attack_start(target).unwrap();
    no_swing(&arena.server, bot, 1).await;
    assert!(log.contains("reason=\"attack_centre_limit\""));

    test_command(&arena.server, Command::MoveNpc(target, [6.0, 0.0, 4.5])).await;
    advance_ticks(&arena.server, 1).await;
    assert_eq!(strike(bot).await.target, target);

    // The centre check preserves auto-attack and uses the script's longer swing interval.
    let ticks_per_second = u64::from(arena.server.config().worlds[0].tick_rate_hz);
    no_swing(&arena.server, bot, 2 * ticks_per_second).await;
    arena.server.shutdown().await.unwrap();
}

/// The combat arena with the social part: rooms do not seat their members, so only CSS-134's room lock can
/// refuse an attack.
#[cfg(feature = "test-hooks")]
fn room_combat_release() -> BuiltRelease {
    build_synthetic_release(ReleaseOverrides {
        extra_files: BTreeMap::from([
            (
                "profile/profile.toml",
                "name = 'synthetic'\nversion = '1.0.0'\nprofile_api = '3.0'\n[parts]\nvalues = ['looks', 'interest', 'combat', 'npc', 'regen', 'social']\n",
            ),
            ("profile/interest.toml", "region_size = 8.0\nradius = 1\n"),
            (
                "profile/combat.toml",
                "radius_share = 0.5\nplayer_radius = 0.5\nreach_slack = 0.25\n",
            ),
            ("profile/npc.toml", "damage_list_size = 4\n"),
            ("profile/regen.toml", "interval = 60.0\n"),
            ("profile/social.toml", "[rooms]\nsit = false\n"),
            ("profile/rules/combat.luau", SCRIPT),
            ("tables/npc_templates.toml", include_str!("combat_npcs.toml")),
            ("tables/npc_combat.toml", include_str!("combat_rows.toml")),
            ("zones/synthetic.cszsrv", include_str!("combat_spawns.toml")),
        ]),
        ..Default::default()
    })
}

/// CSS-134 (T-CSS-15 "combat ... refusals while seated"): a chat-room member's `AttackStart` and `SkillCast`
/// are dropped without a reply; after `RoomLeave` the same requests are handled again.
#[cfg(feature = "test-hooks")]
#[tokio::test]
async fn css_134_room_member_attacks_and_skills_are_dropped() {
    use cs_bot::proto::{RoomCreate, SkillCast, SocialAction, SocialCode};
    let Arena {
        server,
        _work,
        npcs,
        mut players,
        ..
    } = Arena::start(
        &room_combat_release(),
        &[Fighter {
            x: 8.1,
            ..fighter("Sitter")
        }],
    )
    .await;
    let (bot, id) = &mut players[0];
    let id = *id;
    let near = npcs[&4];
    let cast = |seq| SkillCast {
        seq,
        skill: 999,
        target: Some(near),
        point: None,
        power: None,
        status: None,
        familiar: None,
    };
    async fn social(bot: &mut Bot, action: SocialAction) -> SocialCode {
        receive(bot, |message| match message {
            ServerMessage::SocialResult(reply) if reply.action == action => Some(reply.code),
            _ => None,
        })
        .await
    }
    bot.room_create(RoomCreate {
        name: "Den".into(),
        limit: 2,
        password: String::new(),
    })
    .unwrap();
    assert_eq!(social(bot, SocialAction::RoomCreate).await, SocialCode::Ok);

    bot.attack_start(near).unwrap();
    bot.skill_cast(cast(1)).unwrap();
    zone_barrier(bot, id, |message| {
        matches!(
            message,
            ServerMessage::SkillFailed(_) | ServerMessage::SkillCastStart(_) | ServerMessage::AttackResult(_)
        )
    })
    .await;
    assert!(
        !selected(&server, id).await.1,
        "a room member's AttackStart is dropped"
    );

    bot.room_leave().unwrap();
    assert_eq!(social(bot, SocialAction::RoomLeave).await, SocialCode::Ok);
    bot.attack_start(near).unwrap();
    bot.skill_cast(cast(2)).unwrap();
    let failed = receive(bot, |message| match message {
        ServerMessage::SkillFailed(failure) => Some(failure),
        _ => None,
    })
    .await;
    assert_eq!(failed.seq, Some(2));
    hp(bot, near).await;
    assert!(
        selected(&server, id).await.1,
        "AttackStart is handled after leaving"
    );
    server.shutdown().await.unwrap();
}
