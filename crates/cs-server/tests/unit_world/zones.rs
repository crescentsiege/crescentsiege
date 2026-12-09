//! Zones, interest, the suspect count, spawn data, time and weather, and warps (specs/43 §1, §2,
//! §3, §5 and §9).

use cs_bot::proto::{
    ChatChannel, ChatSend, ClientMessage, DisconnectReason, EntityDespawnReason, EntityKind, Posture,
    entity_state_bits::{SITTING, STUNNED},
};
use cs_bot::{BotError, LeaveAnswer};
use cs_formats::walk::{Flags, WalkGrid};
use cs_formats::zone::Face;

use super::*;

/// The ground height of the sloped terrain of [`Content::gradient`] at `x`.
fn slope(x: f32, gradient: f32) -> f32 {
    (x + 32.0) * gradient
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

/// WLD-001: the zone serves every server-side part of its asset: terrain heights, the walk
/// grid, collision faces, a warp, spawns, the binds of each nation and the weather settings.
#[tokio::test]
async fn wld_001_zone_loads_heights_walkability_collision_warps_spawns_binds_and_weather() {
    let _timed = Timed::start("wld_001");
    let gradient = 0.125;
    // 4 m cells from (16, 16): the column x = 24 … 28 is blocked.
    let cells = (0..16).map(|cell| u8::from(cell % 4 != 2)).collect();
    let grid = WalkGrid::new([16.0, 16.0], 4.0, 4, 4, Flags::default(), cells).unwrap();
    let content = Content::new()
        .gradient(gradient)
        .grid(grid.clone())
        .faces(vec![Face {
            vertices: [[28.0, 20.0, 2.0], [28.0, 20.0, 6.0], [32.0, 20.0, 2.0]],
            wall: false,
            arrival: false,
        }])
        .templates(&rows(&[(1, "nation = 2"), (2, "")]))
        .combat(&rows(&[
            (1, "aggression = 'peaceful'"),
            (2, "aggression = 'peaceful'"),
        ]))
        .zone(
            "
[weather]
presets = [{ id = 3, weight = 1, intensity = [37, 37] }]
interval = [600.0, 600.0]

[[spawn]]
template = 1
position = [10.0, 0.0, 10.0]
heading = 0.0

[[spawn]]
template = 2
area = { rect = [16.5, 16.5, 31.5, 31.5] }
count = 12

[[warp]]
id = 1
trigger = { circle = [4.8, 4.0, 0.1] }
to_zone = 1
to_position = [14.0, 5.75, 10.0]

[[bind]]
id = 1
nation = 2
position = [6.0, 0.0, 4.0]
heading = 0.8
radius = 0.0

[[bind]]
id = 2
nation = 1
position = [20.0, 0.0, 4.0]
heading = 0.4
radius = 0.0
",
        );
    let mut walker = player("Walker", 4.6, 4.0);
    walker.state.position[1] = slope(4.6, gradient);
    let mut arena = Arena::start(content, &[walker]).await;

    // Environment settings: the zone's only weather preset is in force on entry.
    let time = arena.entries[0].time.clone().unwrap();
    assert_eq!((time.weather, time.intensity), (3, 37));

    // Terrain heights: a spawn stands on the ground, and so does any point the zone is asked for.
    let (_, at) = arena.spawned(1).await;
    assert!(close(at[1], slope(10.0, gradient)), "{at:?}");
    let Some(Reply::GroundPoint(ground)) = arena.command(Command::GroundPoint([60.0, 12.0, 60.0])).await
    else {
        panic!("no ground at (60, 60)");
    };
    assert!(close(ground[1], slope(60.0, gradient)), "{ground:?}");

    // Collision: the zone asset's walkable face is the ground for a point just above it.
    let Some(Reply::GroundPoint(surface)) = arena.command(Command::GroundPoint([29.0, 20.5, 3.0])).await
    else {
        panic!("no surface at (29, 3)");
    };
    assert!(close(surface[1], 20.0), "{surface:?}");

    // Spawns and walkability: twelve copies drawn in the rectangle, none in the blocked column.
    let copies: Vec<_> = arena.entries[0]
        .npcs()
        .filter(|npc| npc.template == 2)
        .map(|npc| npc.position)
        .collect();
    assert_eq!(copies.len(), 12);
    for [x, y, z] in copies {
        assert!(grid.is_walkable([x, z]), "({x}, {z}) is blocked");
        assert!(!(24.0..28.0).contains(&x));
        assert!(close(y, slope(x, gradient)));
    }

    // Gates: walking into the warp's circle teleports.
    arena
        .walk(0, [4.8, slope(4.8, gradient), 4.0], 1, MoveMode::Walk)
        .await;
    arena.tick(1).await;
    let teleport = arena
        .wait(0, |message| match message {
            ServerMessage::Teleport(teleport) => Some(teleport),
            _ => None,
        })
        .await;
    assert_eq!(teleport.position, [14.0, 5.75, 10.0]);

    // Bind points per nation: a nation 1 character respawns at its nation's bind.
    arena.apply(Command::Kill(arena.ids[0])).await;
    arena.bots[0].respawn_request().unwrap();
    let respawn = arena
        .wait(0, |message| match message {
            ServerMessage::Respawn(respawn) => Some(respawn),
            _ => None,
        })
        .await;
    assert_eq!([respawn.position[0], respawn.position[2]], [20.0, 4.0]);
    assert!(close(respawn.position[1], slope(20.0, gradient)));
    assert_eq!(respawn.heading, 0.4);
    arena.stop().await;
}

/// WLD-002: spawns, moves, state changes and `say` reach only players whose interest area
/// holds the source; crossing a region border despawns with `out_of_range`, a zone change
/// with `zone`, leaving the world with `left`. A region left of x = 0 works as any other.
#[tokio::test]
async fn wld_002_interest_area_bounds_spawns_moves_states_and_say_with_despawn_reasons() {
    let _timed = Timed::start("wld_002");
    let content = Content::new().part("interest", "region_size = 8.0\nradius = 1\n");
    let mut arena = Arena::start(
        content,
        &[
            player("West", -2.0, 5.0),
            player("East", 17.0, 5.0),
            player("Neighbour", 17.0, 6.0),
            player("Runner", 7.9, 6.0),
        ],
    )
    .await;
    let (west, east, neighbour, runner) = (0, 1, 2, 3);
    let id = arena.ids[runner];
    let spawn_of = |messages: &[ServerMessage], of: EntityId| {
        messages.iter().find_map(|message| match message {
            ServerMessage::EntitySpawn(spawn) if spawn.id == of => Some(spawn.position),
            _ => None,
        })
    };
    let despawn_of = |messages: &[ServerMessage], of: EntityId| {
        messages.iter().find_map(|message| match message {
            ServerMessage::EntityDespawn(gone) if gone.id == of => Some(gone.reason),
            _ => None,
        })
    };
    let heard = |messages: &[ServerMessage]| {
        messages
            .iter()
            .any(|message| matches!(message, ServerMessage::ChatReceive(_)))
    };

    // Region (0, 0) is within one region of West's (−1, 0) and not of East's (2, 0).
    assert_eq!(spawn_of(&arena.messages(west).await, id), Some([7.9, 0.0, 6.0]));
    assert_eq!(spawn_of(&arena.messages(east).await, id), None);
    let say = |text: &str| ChatSend {
        channel: ChatChannel::Say,
        to: None,
        text: text.to_owned(),
    };
    arena.bots[runner].send_chat(say("from the west")).unwrap();
    arena
        .wait(runner, |message| {
            matches!(message, ServerMessage::ChatReceive(_)).then_some(())
        })
        .await;
    assert!(heard(&arena.messages(west).await));
    assert!(!heard(&arena.messages(east).await));

    // One accepted move into region (1, 0) changes both sides.
    arena.walk(runner, [8.3, 0.0, 6.0], 1, MoveMode::Walk).await;
    arena.tick(1).await;
    let own = arena.messages(runner).await;
    assert_eq!(
        despawn_of(&own, arena.ids[west]),
        Some(EntityDespawnReason::OutOfRange)
    );
    assert!(spawn_of(&own, arena.ids[east]).is_some());
    assert!(spawn_of(&own, arena.ids[neighbour]).is_some());
    assert_eq!(
        despawn_of(&arena.messages(west).await, id),
        Some(EntityDespawnReason::OutOfRange)
    );
    assert_eq!(spawn_of(&arena.messages(east).await, id), Some([8.3, 0.0, 6.0]));

    // A later move, a state change and a `say` reach East and no longer West.
    arena.walk(runner, [8.6, 0.0, 6.0], 2, MoveMode::Stop).await;
    arena.tick(2).await;
    arena.bots[runner]
        .send(ClientMessage::Posture(Posture { sitting: true }))
        .unwrap();
    arena.bots[runner].send_chat(say("from the east")).unwrap();
    arena
        .wait(runner, |message| {
            matches!(message, ServerMessage::ChatReceive(_)).then_some(())
        })
        .await;
    arena.messages(runner).await;
    let seen = arena.messages(east).await;
    assert!(seen.iter().any(
        |message| matches!(message, ServerMessage::EntityMove(movement) if movement.id == id && movement.position[0] == 8.6)
    ));
    assert!(seen.iter().any(
        |message| matches!(message, ServerMessage::EntityState(state) if state.id == id && state.state & SITTING != 0)
    ));
    assert!(heard(&seen));
    let unseen = arena.messages(west).await;
    assert!(unseen.is_empty(), "{unseen:?}");

    // Leaving the world despawns with `left`, changing zone with `zone`.
    arena.messages(neighbour).await;
    assert!(matches!(
        arena.bots[neighbour].logout().await.unwrap(),
        LeaveAnswer::Disconnected(DisconnectReason::Other)
    ));
    let gone = arena
        .wait(east, |message| match message {
            ServerMessage::EntityDespawn(gone) => Some(gone),
            _ => None,
        })
        .await;
    assert_eq!(
        (gone.id, gone.reason),
        (arena.ids[neighbour], EntityDespawnReason::Left)
    );
    arena
        .harness
        .server()
        .place_character_for_test(arena.chars[runner], 2, [24.0, 0.0, 24.0], 0.0)
        .await
        .unwrap();
    assert_eq!(
        despawn_of(&arena.messages(east).await, id),
        Some(EntityDespawnReason::Zone)
    );
    arena.stop().await;
}

/// T-WLD-01 addition, WLD-010 (Q-1592): a client running at 4.5 m/s reports every 0.1 s with a
/// 100 ms one-way delay and is stunned at server time t (tick T, 20 Hz). The reports it sent
/// before it learnt of the stun arrive up to t + 0.25 s and its stop report after them: each
/// is checked as any other move and accepted, with no `MoveCorrection`. A report applied at
/// t + 1.5 s, past `move.speed_grace` (default 1 s), that moves 1 m is corrected back to where
/// the stop report left it.
#[tokio::test]
async fn t_wld_01_stun_keeps_in_flight_reports_and_corrects_after_the_speed_grace() {
    let _timed = Timed::start("t_wld_01_stun_grace");
    let content = Content::new()
        .file(
            "profile/controls/controls.toml",
            "[move]\nwalk_speed=1.5\nrun_speed=4.5\n",
        )
        .file(
            "tables/statuses.toml",
            "[[row]]\nid=1\nkey='practice_speed'\nshown=false\n\
             [[row]]\nid=2\nkey='practice_hold'\nshown=false\nstates=['rooted']\n\
             [[row]]\nid=3\nkey='daze'\nshown=false\nstates=['stunned']\n",
        );
    let mut arena = Arena::start(
        content,
        &[player("Runner", 10.0, 10.0), player("Warden", 60.0, 60.0).gm()],
    )
    .await;
    let corrections = |messages: &[ServerMessage]| {
        messages
            .iter()
            .filter(|message| matches!(message, ServerMessage::MoveCorrection(_)))
            .count()
    };
    let mut x = 10.0;
    let mut seq = 0;
    // One second of running before the stun: a report applied every second tick.
    for _ in 0..10 {
        x += 0.45;
        seq += 1;
        let seen = arena.walk(0, [x, 0.0, 10.0], seq, MoveMode::Run).await;
        assert_eq!(corrections(&seen), 0, "{seen:?}");
        arena.tick(2).await;
    }
    assert_eq!(corrections(&arena.messages(0).await), 0);

    // Tick T: the stun starts.
    arena.gm(1, "status daze 5 Runner").await;
    let (_, _, state) = arena.player_vitals(0).await;
    assert_ne!(state & STUNNED, 0);
    let mut seen = arena.messages(0).await;
    // Reports sent at t - 0.05, t + 0.05 and t + 0.15 arrive at T + 1, T + 3 and T + 5.
    for wait in [0, 1, 1] {
        arena.tick(wait).await;
        x += 0.45;
        seq += 1;
        seen.extend(arena.walk(0, [x, 0.0, 10.0], seq, MoveMode::Run).await);
        arena.tick(1).await;
    }
    // The stop report, sent where the client stood when it learnt of the stun, at T + 6.
    x += 0.1;
    seq += 1;
    seen.extend(arena.walk(0, [x, 0.0, 10.0], seq, MoveMode::Stop).await);
    arena.tick(1).await;
    seen.extend(arena.messages(0).await);
    assert_eq!(corrections(&seen), 0, "{seen:?}");

    // T + 30 (t + 1.5 s): one metre on is past the grace and corrected.
    arena.tick(23).await;
    arena.messages(0).await;
    seq += 1;
    arena.walk(0, [x + 1.0, 0.0, 10.0], seq, MoveMode::Run).await;
    arena.tick(1).await;
    let correction = arena
        .wait(0, |message| match message {
            ServerMessage::MoveCorrection(correction) => Some(correction),
            _ => None,
        })
        .await;
    assert_eq!(correction.seq, seq);
    assert!(close(correction.position[0], x), "{correction:?}");
    arena.stop().await;
}

/// WLD-012: `move.suspect_count` corrections inside the window make the character a suspect,
/// and `move.suspect_kick` disconnects it with `kicked`. A correction within
/// `move.suspect_grace` of a placement or of the previous counted correction is not counted.
#[tokio::test]
async fn wld_012_counted_corrections_kick_and_grace_after_placement_and_correction() {
    let _timed = Timed::start("wld_012");
    let content = Content::new().part(
        "move",
        "suspect_count = 2\nsuspect_grace = 0.2\nsuspect_kick = true\n",
    );
    let mut arena = Arena::start(content, &[player("Walker", 4.0, 4.0)]).await;
    // Ten metres up in the air is never accepted.
    let mut seq = 0;
    let mut corrected = async |arena: &mut Arena, ticks: u64| {
        arena.tick(ticks).await;
        seq += 1;
        arena.walk(0, [4.0, 10.0, 4.0], seq, MoveMode::Stop).await;
        arena.tick(1).await;
        let bot = &mut arena.bots[0];
        timeout(WATCHDOG, async {
            loop {
                match bot.recv().await {
                    Ok(ServerMessage::MoveCorrection(correction)) => {
                        assert_eq!(correction.position, [4.0, 0.0, 4.0]);
                        return None;
                    }
                    Ok(_) => {}
                    Err(BotError::Disconnected(reason)) => return Some(reason),
                    Err(error) => panic!("{error:?}"),
                }
            }
        })
        .await
        .unwrap()
    };
    // Tick 1 is 0.05 s after the placement of `EnterWorld`: corrected, not counted.
    assert_eq!(corrected(&mut arena, 0).await, None);
    // Tick 5 is 0.25 s after it: the first counted correction.
    assert_eq!(corrected(&mut arena, 3).await, None);
    // Tick 6 is 0.05 s after a counted correction: not counted, so the count stays at one.
    assert_eq!(corrected(&mut arena, 0).await, None);
    // Tick 10 is 0.25 s after it: the second counted correction makes the character a suspect.
    let closed = match corrected(&mut arena, 3).await {
        Some(reason) => reason,
        None => loop {
            match arena.bots[0].recv().await {
                Ok(_) => {}
                Err(BotError::Disconnected(reason)) => break reason,
                Err(error) => panic!("{error:?}"),
            }
        },
    };
    assert_eq!(closed, DisconnectReason::Kicked);
    arena.stop().await;
}

/// WLD-020: each spawn entry gives its template, its point or area, its count, its heading and
/// its respawn time, and every copy gets its own `EntityId`.
#[tokio::test]
async fn wld_020_spawn_entries_give_template_place_count_heading_respawn_and_entity_ids() {
    let _timed = Timed::start("wld_020");
    let content = Content::new()
        .part("npc", "corpse_time = 0.0\n")
        .templates(&rows(&[
            (1, "kind = 'npc'\nnation = 2\nlevel = 13"),
            (2, "level = 8"),
        ]))
        .combat(&rows(&[
            (1, "aggression = 'peaceful'"),
            (2, "aggression = 'peaceful'"),
        ]))
        .zone(
            "
[[spawn]]
template = 1
position = [10.0, 0.0, 10.0]
heading = 0.5
count = 2
respawn = 1.0

[[spawn]]
template = 2
area = { rect = [20.0, 20.0, 24.0, 22.0] }
count = 4

[[spawn]]
template = 2
area = { circle = [30.0, 30.0, 2.0] }
count = 4
",
        );
    let mut arena = Arena::start(content, &[player("Watcher", 20.0, 20.0)]).await;
    let npcs: Vec<_> = arena.entries[0].npcs().cloned().collect();
    // Ten copies in file order, numbered before the first player.
    assert!(npcs.iter().map(|npc| npc.id).eq(1..=10));
    assert_eq!(arena.ids[0], 11);
    assert!(
        npcs.iter()
            .map(|npc| npc.template)
            .eq([1, 1, 2, 2, 2, 2, 2, 2, 2, 2])
    );
    for npc in &npcs[..2] {
        assert_eq!((npc.position, npc.heading), ([10.0, 0.0, 10.0], 0.5));
        assert_eq!((npc.kind, npc.nation, npc.level), (EntityKind::Npc, 2, 13));
    }
    for npc in &npcs[2..6] {
        let [x, _, z] = npc.position;
        assert!(
            (20.0..=24.0).contains(&x) && (20.0..=22.0).contains(&z),
            "{x} {z}"
        );
        assert_eq!((npc.kind, npc.level), (EntityKind::Monster, 8));
    }
    for npc in &npcs[6..] {
        let [x, _, z] = npc.position;
        assert!((x - 30.0).hypot(z - 30.0) <= 2.0, "{x} {z}");
    }

    // The entry's respawn time: one second after its death the copy is back under its id.
    arena.apply(Command::Kill(1)).await;
    arena.tick(HZ - 1).await;
    let early = arena.messages(0).await;
    assert!(
        !early
            .iter()
            .any(|message| matches!(message, ServerMessage::EntitySpawn(_)))
    );
    arena.tick(1).await;
    let back = arena
        .wait(0, |message| match message {
            ServerMessage::EntitySpawn(spawn) => Some(spawn),
            _ => None,
        })
        .await;
    assert_eq!((back.id, back.template, back.heading), (1, 1, 0.5));
    arena.stop().await;
}

/// SVD-012: at zone start every copy of every spawn without `war` exists, in file order, each with
/// its own `EntityId`, standing with full vitals; the copies of a spawn with `war` do not (they
/// wait for their war). `GmCommand spawn` makes copies at the caller's position that stand and
/// never respawn.
/// (The war holds zone 2: a closed war's own zone would send the GM home at entry.)
#[tokio::test]
async fn svd_012_zone_start_spawns_non_war_copies_in_file_order_and_gm_copies_never_respawn() {
    let _timed = Timed::start("svd_012");
    let content = Content::new()
        .part("npc", "corpse_time = 0.0\n")
        .part(
            "war",
            "[[war]]\nid = 4\nname = 'war.example'\nkind = 'event'\nzones = [2]\nmax_minutes = 5\n",
        )
        .templates(&rows(&[(1, "kind = 'npc'"), (2, "level = 3"), (3, "level = 5")]))
        .combat(&rows(&[
            (1, "aggression = 'peaceful'\nhp_max = 40"),
            (2, "aggression = 'peaceful'\nhp_max = 30"),
            (3, "aggression = 'peaceful'"),
        ]))
        .zone(
            "
[[spawn]]
template = 2
position = [10.0, 0.0, 10.0]
heading = 0.0
count = 2
respawn = 1.0

[[spawn]]
template = 3
position = [11.0, 0.0, 11.0]
count = 3
war = 4

[[spawn]]
template = 1
position = [12.0, 0.0, 12.0]
heading = 0.0
",
        );
    let mut arena = Arena::start(content, &[player("Master", 20.0, 20.0).gm()]).await;
    let npcs: Vec<_> = arena.entries[0].npcs().cloned().collect();
    assert!(npcs.iter().map(|npc| npc.template).eq([2, 2, 1]), "{npcs:?}");
    assert!(npcs.windows(2).all(|pair| pair[0].id < pair[1].id), "{npcs:?}");
    for npc in &npcs {
        assert_eq!((npc.hp_pct, npc.state), (100, 0), "{npc:?}");
    }
    let vitals = arena.vitals_of(npcs[0].id).await;
    assert_eq!(vitals.hp, 30);

    // Two GM copies at the caller's position, standing.
    // The copies may be announced before the result or at the next tick.
    let made_copy = |message: ServerMessage| match message {
        ServerMessage::EntitySpawn(spawn) if spawn.template == 2 => Some(spawn),
        _ => None,
    };
    let mut made = Vec::new();
    arena.bots[0].gm_command("spawn 2 2").unwrap();
    let result = arena
        .wait(0, |message| match message {
            ServerMessage::GmResult(result) => Some(result),
            other => {
                made.extend(made_copy(other));
                None
            }
        })
        .await;
    assert!(result.ok, "{result:?}");
    arena.tick(1).await;
    made.extend(arena.messages(0).await.into_iter().filter_map(made_copy));
    assert_eq!(made.len(), 2, "{made:?}");
    for spawn in &made {
        assert_eq!(spawn.position, [20.0, 0.0, 20.0]);
        assert!(npcs.iter().all(|npc| npc.id != spawn.id));
    }
    arena.tick(HZ).await;
    assert_eq!(arena.brain_of(made[0].id).await.position, [20.0, 0.0, 20.0]);

    // A killed GM copy never comes back, even after the default 60 s respawn; a copy of the
    // file's spawn does, after its own delay.
    arena.apply(Command::Kill(made[0].id)).await;
    arena.apply(Command::Kill(npcs[0].id)).await;
    arena.tick(61 * HZ).await;
    let back: Vec<_> = arena
        .messages(0)
        .await
        .into_iter()
        .filter_map(|message| match message {
            ServerMessage::EntitySpawn(spawn) => Some(spawn.id),
            _ => None,
        })
        .collect();
    assert_eq!(back, [npcs[0].id]);
    arena.stop().await;
}

/// WLD-041: the time of day runs at `time.scale`; `TimeOfDay` with the zone's weather is sent
/// on entering the world, on a zone change, when the weather changes and when the clock is set,
/// and not while the clock merely runs.
#[tokio::test]
async fn wld_041_time_of_day_runs_at_scale_and_is_sent_on_entry_weather_and_clock_changes() {
    let _timed = Timed::start("wld_041");
    let content = Content::new().part("time", "scale = 30.0\n").zone(
        "
[weather]
presets = [{ id = 3, weight = 1, intensity = [37, 37] }]
interval = [4.0, 4.0]
",
    );
    let mut arena = Arena::start(content, &[player("Operator", 4.0, 4.0).gm()]).await;
    let time_of_day = |message| match message {
        ServerMessage::TimeOfDay(time) => Some(time),
        _ => None,
    };
    let start = arena.entries[0].time.clone().unwrap();
    assert_eq!(
        (start.year, start.month, start.day, start.weather, start.intensity),
        (1, 1, 1, 3, 37)
    );

    // Two seconds of running clock send nothing.
    arena.harness.advance(Duration::from_secs(2)).await.unwrap();
    arena.tick(2).await;
    let quiet = arena.messages(0).await;
    assert!(quiet.into_iter().find_map(time_of_day).is_none());

    // A GM's weather is sent, and so is the zone's own roll when its interval ends.
    arena.gm(0, "weather 2 55").await;
    let forced = arena.wait(0, time_of_day).await;
    assert_eq!((forced.weather, forced.intensity), (2, 55));
    // 30 game seconds a second: 2 s after the start the clock shows about a minute.
    assert!((60..90).contains(&(forced.time - start.time)), "{forced:?}");
    arena.harness.advance(Duration::from_secs(4)).await.unwrap();
    let rolled = arena.wait(0, time_of_day).await;
    assert_eq!((rolled.weather, rolled.intensity), (3, 37));
    assert!((180..210).contains(&(rolled.time - start.time)), "{rolled:?}");

    // Setting the clock is sent; a zone change carries the time and the new zone's weather.
    arena.gm(0, "time 12.5").await;
    let set = arena.wait(0, time_of_day).await;
    assert!((45_000..45_030).contains(&set.time), "{set:?}");
    arena.harness.advance(Duration::from_secs(10)).await.unwrap();
    arena.gm(0, "zone 2").await;
    let change = arena
        .wait(0, |message| match message {
            ServerMessage::ZoneChange(change) => Some(change),
            _ => None,
        })
        .await;
    let arrived = arena.bots[0].zone_ready(change.zone).await.unwrap().time.unwrap();
    assert!((45_300..45_330).contains(&arrived.time), "{arrived:?}");
    // Zone 2's file has no weather of its own: the default preset.
    assert_eq!((arrived.weather, arrived.intensity), (1, 0));
    arena.stop().await;
}

const CHASER: &str = "[[row]]\nid = 1\nnation = 2\nrun_speed = 2.0\nwalk_speed = 1.0\n";
const WARPS: &str = "
[[spawn]]
template = 1
position = [10.0, 0.0, 10.0]
heading = 0.0

[[warp]]
id = 1
trigger = { circle = [4.4, 10.0, 0.1] }
to_zone = 1
to_position = [20.0, 0.0, 10.0]

[[warp]]
id = 2
trigger = { circle = [4.8, 10.0, 0.1] }
to_zone = 1
to_position = [14.0, 0.0, 10.0]

[[warp]]
id = 3
trigger = { circle = [14.4, 10.0, 0.1] }
to_zone = 2
to_position = [24.0, 0.0, 24.0]
";
const WARP_RULES: &str = r#"
return {
    hit_chance = function() return "normal" end,
    damage = function() return {hp = 1, mp = 0, attacker_hp = 0, attacker_mp = 0, stun = 0} end,
    warp_allowed = function(character, warp)
        assert(character.kind == "player" and character.zone == 1 and warp.to_position ~= nil)
        return {kind = if warp.id == 1 then "other" else "ok"}
    end,
}
"#;

fn warp_content() -> Content {
    Content::new()
        .part("interest", "region_size = 16.0\nradius = 1\n")
        .part("combat", "protect_own_nation = false\n")
        .part("regen", "interval = 600.0\n")
        .rules(WARP_RULES)
        .templates(CHASER)
        .combat("[[row]]\nid = 1\n")
        .zone(WARPS)
}

fn teleported(messages: &[ServerMessage]) -> Option<[f32; 3]> {
    messages.iter().find_map(|message| match message {
        ServerMessage::Teleport(teleport) => Some(teleport.position),
        _ => None,
    })
}

/// WLD-100: an NPC loses a target that teleports or changes zone, and keeps the target's
/// entry in its damage list.
#[tokio::test]
async fn wld_100_teleport_and_zone_change_lose_the_chasing_npc_and_keep_the_damage_entry() {
    let _timed = Timed::start("wld_100");
    let mut arena = Arena::start(warp_content(), &[player("Runner", 4.6, 10.0)]).await;
    let runner = arena.ids[0];
    arena.strike(0, 1).await;
    assert_eq!(arena.brain(1).await.target, Some(runner));

    arena.walk(0, [4.8, 0.0, 10.0], 1, MoveMode::Walk).await;
    arena.tick(1).await;
    assert_eq!(teleported(&arena.messages(0).await), Some([14.0, 0.0, 10.0]));
    let brain = arena.brain(1).await;
    assert_eq!(brain.target, None);
    assert!(brain.returning || brain.state == "standing", "{brain:?}");
    assert_eq!(arena.vitals(1).await.list[&arena.chars[0]], 1);

    arena.strike(0, 1).await;
    assert_eq!(arena.brain(1).await.target, Some(runner));
    arena.walk(0, [14.4, 0.0, 10.0], 2, MoveMode::Walk).await;
    arena.tick(1).await;
    let change = arena
        .wait(0, |message| match message {
            ServerMessage::ZoneChange(change) => Some(change),
            _ => None,
        })
        .await;
    assert_eq!(change.zone, 2);
    assert_eq!(arena.brain(1).await.target, None);
    assert_eq!(arena.vitals(1).await.list[&arena.chars[0]], 2);
    arena.bots[0].zone_ready(2).await.unwrap();
    arena.stop().await;
}

/// WLD-101: a dead character sets off no warp; a protected one does.
#[tokio::test]
async fn wld_101_dead_character_sets_off_no_warp_and_a_protected_one_does() {
    let _timed = Timed::start("wld_101");
    let mut arena = Arena::start(
        warp_content(),
        &[player("Doomed", 4.6, 10.0), player("Ward", 4.6, 10.5)],
    )
    .await;
    arena.apply(Command::Kill(arena.ids[0])).await;
    arena.bots[0]
        .move_input(input([4.8, 0.0, 10.0], 1, MoveMode::Walk))
        .unwrap();
    arena.session_messages(0).await;
    arena.tick(2).await;
    assert_eq!(teleported(&arena.session_messages(0).await), None);
    let identity = arena.harness.server().zone_identity_for_test(WORLD, "Doomed");
    assert_eq!(identity.unwrap().2, 1);

    arena.apply(Command::Protect(arena.ids[1], true)).await;
    arena.walk(1, [4.8, 0.0, 10.0], 1, MoveMode::Walk).await;
    arena.tick(1).await;
    assert_eq!(teleported(&arena.messages(1).await), Some([14.0, 0.0, 10.0]));
    arena.stop().await;
}

/// WLD-102: a warp fires only when `warp_allowed` returns `ok`; a rule that refuses one warp
/// leaves the others working.
#[tokio::test]
async fn wld_102_warp_allowed_rule_refuses_one_warp_and_lets_another_fire() {
    let _timed = Timed::start("wld_102");
    let mut arena = Arena::start(warp_content(), &[player("Runner", 4.0, 10.0)]).await;
    arena.walk(0, [4.4, 0.0, 10.0], 1, MoveMode::Walk).await;
    arena.tick(2).await;
    let refused = arena.messages(0).await;
    assert_eq!(teleported(&refused), None);
    assert!(
        !refused
            .iter()
            .any(|message| matches!(message, ServerMessage::MoveCorrection(_)))
    );
    arena.walk(0, [4.8, 0.0, 10.0], 2, MoveMode::Walk).await;
    arena.tick(1).await;
    assert_eq!(teleported(&arena.messages(0).await), Some([14.0, 0.0, 10.0]));
    arena.stop().await;
}

/// Runs one tick of zone 1 whose clock moved on by `clock` (a stalled tick, Q-1668).
async fn stall(arena: &Arena, clock: Duration) {
    let reply = arena.command(Command::StallTick(clock)).await;
    assert!(matches!(reply, Some(Reply::TickTimes { .. })), "{reply:?}");
}

fn move_corrections(messages: &[ServerMessage]) -> usize {
    messages
        .iter()
        .filter(|message| matches!(message, ServerMessage::MoveCorrection(_)))
        .count()
}

/// The line z = 30 the walker walks along, clear of the zone's warp triggers.
const WALK_Z: f32 = 30.0;

/// One second of walking (1.5 m/s): a 0.15 m report applied every second tick, from x = 10.
/// Returns the last position's x and sequence number.
async fn walk_one_second(arena: &mut Arena) -> (f32, u16) {
    let mut x = 10.0;
    for seq in 1..=10 {
        x += 0.15;
        let seen = arena.walk(0, [x, 0.0, WALK_Z], seq, MoveMode::Walk).await;
        assert_eq!(move_corrections(&seen), 0, "{seen:?}");
        arena.tick(2).await;
    }
    assert_eq!(move_corrections(&arena.messages(0).await), 0);
    (x, 10)
}

/// WLD-010 (Q-1668) on the stepped zone: when the zone clock moves 1.5 s across one tick, the
/// 2.5 m walked meanwhile is accepted. After a normal tick the bound is the tick's as before (2.5 m
/// is corrected). A 5 s stall counts only `move.stall_allowance` (2 s): 4.4 m is corrected, while
/// 4.0 m, inside walk speed × 2 s × tolerance + carry + slack (4.25 m), is accepted.
#[tokio::test]
async fn wld_010_stalled_tick_counts_the_clock_up_to_the_stall_allowance() {
    let _timed = Timed::start("wld_010_stall");
    let mut arena = Arena::start(Content::new(), &[player("Walker", 10.0, WALK_Z)]).await;
    let (mut x, mut seq) = walk_one_second(&mut arena).await;

    // The client's reproduction: a 1.5 s stall, and the walk done meanwhile arrives in it.
    x += 2.5;
    seq += 1;
    let mut seen = arena.walk(0, [x, 0.0, WALK_Z], seq, MoveMode::Walk).await;
    stall(&arena, Duration::from_millis(1500)).await;
    seen.extend(arena.messages(0).await);
    assert_eq!(move_corrections(&seen), 0, "{seen:?}");

    // A normal tick: 2.5 m is far past one tick's walk.
    seq += 1;
    arena.walk(0, [x + 2.5, 0.0, WALK_Z], seq, MoveMode::Walk).await;
    arena.tick(1).await;
    assert_eq!(move_corrections(&arena.messages(0).await), 1);

    // A 5 s stall counts 2 s.
    seq += 1;
    arena.walk(0, [x + 4.4, 0.0, WALK_Z], seq, MoveMode::Walk).await;
    stall(&arena, Duration::from_secs(5)).await;
    assert_eq!(move_corrections(&arena.messages(0).await), 1);
    seq += 1;
    let mut seen = arena.walk(0, [x + 4.0, 0.0, WALK_Z], seq, MoveMode::Walk).await;
    stall(&arena, Duration::from_secs(5)).await;
    seen.extend(arena.messages(0).await);
    assert_eq!(move_corrections(&seen), 0, "{seen:?}");
    arena.stop().await;
}

/// WLD-010 (Q-1668): `move.stall_allowance = 0` restores the tick-only bound, so the walk done
/// during a 1.5 s stall is corrected.
#[tokio::test]
async fn wld_010_zero_stall_allowance_keeps_the_tick_bound() {
    let _timed = Timed::start("wld_010_stall_zero");
    let content = Content::new().part("move", "stall_allowance = 0.0\n");
    let mut arena = Arena::start(content, &[player("Walker", 10.0, WALK_Z)]).await;
    let (x, seq) = walk_one_second(&mut arena).await;
    arena
        .walk(0, [x + 2.5, 0.0, WALK_Z], seq + 1, MoveMode::Walk)
        .await;
    stall(&arena, Duration::from_millis(1500)).await;
    assert_eq!(move_corrections(&arena.messages(0).await), 1);
    arena.stop().await;
}
