//! The server's zone data (specs/17 ZON-050, ZON-100, ZON-102) on the running server: the
//! hosted zone's terrain, faces and server file, the arrival check at world entry and the
//! movement check's correction and GM exemption.

use cs_bot::proto::{MoveInput, MoveMode};
use cs_formats::zone::Face;

use super::*;

const GRADIENT: f32 = 0.125;

/// The ground height of the sloped terrain of [`Content::gradient`] at `x`.
fn slope(x: f32) -> f32 {
    (x + 32.0) * GRADIENT
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

fn step(position: [f32; 3], seq: u16) -> MoveInput {
    MoveInput {
        seq,
        tick: u32::MAX,
        position,
        heading: 0.0,
        mode: MoveMode::Walk,
        speed: None,
    }
}

/// Send one move, let the zone's next tick apply it, and return what the mover was sent.
async fn walk(world: &World, bot: &mut Bot, entity: EntityId, input: MoveInput) -> Vec<ServerMessage> {
    bot.move_input(input).unwrap();
    // The input is in the zone's queue once a later request through the session is answered.
    let mut seen = zone_barrier(bot, entity).await;
    world.tick_zone(WORLD, 1, 1).await.unwrap();
    seen.extend(zone_barrier(bot, entity).await);
    seen
}

/// ZON-100: the server reads each hosted zone's terrain heights, the zone asset's grid and
/// faces, and the zone's server file: a point's ground is the terrain or a face of the asset,
/// a character saved off the terrain is placed at the server file's `start`, and a server file
/// whose `start` lies off the terrain stops the server from starting.
#[tokio::test]
async fn zon_100_server_reads_the_zones_terrain_faces_and_server_file() {
    let _timed = Timed::start("zon_100");
    let floor = Face {
        vertices: [[8.0, 20.0, 8.0], [8.0, 20.0, 24.0], [24.0, 20.0, 8.0]],
        wall: false,
        arrival: false,
    };
    let world = World::start(Content::new().gradient(GRADIENT).faces(vec![floor]).zone("")).await;

    // Terrain heights.
    let CombatTestReply::GroundPoint(ground) = world
        .zone(CombatTestCommand::GroundPoint([60.0, 12.0, 60.0]))
        .await
    else {
        panic!("no ground at (60, 60)");
    };
    assert!(close(ground[1], slope(60.0)), "{ground:?}");
    // The asset's face, found through its grid, is the ground just above it.
    let CombatTestReply::GroundPoint(surface) = world
        .zone(CombatTestCommand::GroundPoint([10.0, 20.5, 10.0]))
        .await
    else {
        panic!("no surface at (10, 10)");
    };
    assert!(close(surface[1], 20.0), "{surface:?}");

    // The server file's start (4, 0, 4) on the terrain: where a character saved off the map goes.
    let lost = world.player(Seed::new("Lost").at(500.0, 500.0)).await;
    let (mut bot, _) = world.world_session("Lost").await;
    let entered = bot.select_character(lost.0).await.unwrap();
    assert_eq!(
        (entered.zone, entered.position[0], entered.position[2]),
        (1, 4.0, 4.0)
    );
    assert!(close(entered.position[1], slope(4.0)), "{:?}", entered.position);
    drop(bot);
    world.end().await;

    // A start off the usable terrain is refused when the zone is loaded.
    let release = Content::new()
        .file(
            "zones/synthetic.cszsrv",
            "format = 1\nstart = { position = [500.0, 0.0, 4.0], heading = 0.0 }\n",
        )
        .build();
    let config = Harness::config(&release.root, REALM).unwrap();
    assert!(Harness::start(config).await.is_err());
}

/// ZON-050: entering the world runs the arrival check on the saved position: a character saved
/// facing an `arrival` face 0.3 m away is placed 1 m (`arrival.push`) back from it.
#[tokio::test]
async fn zon_050_entering_the_world_places_the_character_off_a_nearby_arrival_face() {
    let _timed = Timed::start("zon_050");
    let wall = Face {
        vertices: [[0.0, -10.0, 10.3], [40.0, -10.0, 10.3], [20.0, 40.0, 10.3]],
        wall: false,
        arrival: true,
    };
    let world = World::start(Content::new().faces(vec![wall])).await;
    let near = world.player(Seed::new("Near").at(10.0, 10.0)).await;
    let open = world.player(Seed::new("Open").at(30.0, 30.0)).await;

    let (mut bot, _) = world.world_session("Near").await;
    let entered = bot.select_character(near.0).await.unwrap();
    assert!(
        close(entered.position[0], 10.0)
            && close(entered.position[1], 0.0)
            && close(entered.position[2], 9.0),
        "{:?}",
        entered.position
    );
    // The placement is saved.
    drop(bot);
    let saved = world.saved(near).await;
    assert!(close(saved.position[2], 9.0), "{:?}", saved.position);

    // Away from the face the saved position is used as it is.
    let (mut bot, _) = world.world_session("Open").await;
    let entered = bot.select_character(open.0).await.unwrap();
    assert_eq!(entered.position, [30.0, 0.0, 30.0]);
    drop(bot);
    world.end().await;
}

/// ZON-102 on the server: a player's move through a face from its front is answered with
/// `MoveCorrection` back to the accepted position; a game master's same move is accepted.
#[tokio::test]
async fn zon_102_a_move_through_a_wall_is_corrected_and_a_game_master_is_exempt() {
    let _timed = Timed::start("zon_102");
    // A wall in the plane x = 16 facing −x.
    let wall = Face {
        vertices: [[16.0, -10.0, -10.0], [16.0, -10.0, 40.0], [16.0, 40.0, 4.0]],
        wall: false,
        arrival: false,
    };
    let world = World::start(Content::new().faces(vec![wall])).await;
    let walker = world.player(Seed::new("Walker").at(15.9, 20.0)).await;
    let gm = world
        .player(Seed::new("Warden").at(15.9, 22.0).gm(GmLevel::Administrator))
        .await;
    let (mut walker_bot, walker_entity, _) = world.join("Walker", walker).await;
    let (mut gm_bot, gm_entity, _) = world.join("Warden", gm).await;
    world.tick_zone(WORLD, 1, 20).await.unwrap();

    // Along the wall: accepted.
    let corrected = |seen: &[ServerMessage]| {
        seen.iter().find_map(|message| match message {
            ServerMessage::MoveCorrection(correction) => Some((correction.seq, correction.position)),
            _ => None,
        })
    };
    let seen = walk(&world, &mut walker_bot, walker_entity, step([15.9, 0.0, 20.2], 1)).await;
    assert_eq!(corrected(&seen), None, "{seen:?}");
    // Through it: corrected to the last accepted position.
    let seen = walk(&world, &mut walker_bot, walker_entity, step([16.1, 0.0, 20.2], 2)).await;
    assert_eq!(corrected(&seen), Some((2, [15.9, 0.0, 20.2])), "{seen:?}");
    // The game master walks through.
    let seen = walk(&world, &mut gm_bot, gm_entity, step([16.1, 0.0, 22.0], 1)).await;
    assert_eq!(corrected(&seen), None, "{seen:?}");
    drop((walker_bot, gm_bot));
    world.end().await;
}

/// The looks of the synthetic package with look 9, a bridge that leans 90° when open, at once (3,600°/s).
const BRIDGE_LOOKS: &str = "[[row]]\nid = 1\nlabel = 'Synthetic player'\ncharacter = 'looks/1.cschr'\nbody = 1\n\
    face_pattern = 'looks/parts/face{nn}.part.glb'\nhair_pattern = 'looks/parts/hair{nn}.part.glb'\njoint_right = 7\n\
    death_effect = 1\n\n[[row]]\nid = 2\nlabel = 'Synthetic NPC'\ncharacter = 'looks/2.cschr'\n\n\
    [[row]]\nid = 3\nlabel = 'Synthetic whole character'\ncharacter = 'looks/3.cschr'\n\n\
    [[row]]\nid = 9\nlabel = 'Bridge'\ncharacter = 'looks/2.cschr'\nwalk_on = true\nopen_lean = 90.0\nlean_speed = 3600.0\n";

/// An upward face over the rectangle x 0–10 (plus `x`), z 0–10, at 3 m: a ledge.
fn ledge(x: f32) -> [Face; 2] {
    let corner = |dx: f32, dz: f32| [x + dx, 3.0, dz];
    [
        Face {
            vertices: [corner(0.0, 0.0), corner(0.0, 10.0), corner(10.0, 0.0)],
            wall: false,
            arrival: false,
        },
        Face {
            vertices: [corner(10.0, 0.0), corner(0.0, 10.0), corner(10.0, 10.0)],
            wall: false,
            arrival: false,
        },
    ]
}

/// T-ZON-105 (ZON-105, ENT-084, Q-2672, Q-2678): two ledges 3 m up with a 2 m gap between them (x 10 to 12); a bridge
/// NPC on the first ledge whose surface, an upright slab, is a deck across the gap once leaned open. A player crosses
/// the gap on it without a correction; before the copy is there (dead, before its respawn), while it is not open
/// (upright) and after it is gone, the same walk is corrected.
#[tokio::test]
async fn t_zon_105_a_player_crosses_a_gap_on_an_open_walkable_npc() {
    let _timed = Timed::start("t_zon_105");
    let [a1, a2] = ledge(0.0);
    let [b1, b2] = ledge(12.0);
    let content = Content::new()
        .faces(vec![a1, a2, b1, b2])
        .part("move", "fall_time = 0.0\n")
        .file("tables/looks.toml", BRIDGE_LOOKS)
        .templates("[[row]]\nid = 7\nkind = 'npc'\nnation = 0\nlook = 9\nrun_speed = 0.0\n")
        .combat("[[row]]\nid = 7\naggression = 'peaceful'\n")
        .zone(
            "[[spawn]]\ntemplate = 7\nposition = [9.0, 3.0, 5.0]\nheading = 1.5707964\nrespawn = 0.5\n\
             surface = 'bridge'\n\n\
             [[surface]]\nname = 'bridge'\n\
             triangles = [[-3, 0, 0, 3, 12, 0, 3, 0, 0], [-3, 0, 0, -3, 12, 0, 3, 12, 0]]\n",
        );
    let world = World::start(content).await;
    let walker = world
        .player(Seed {
            position: [9.7, 3.0, 5.0],
            ..Seed::new("Walker")
        })
        .await;
    let (mut bot, entity, _) = world.join("Walker", walker).await;
    world.tick_zone(WORLD, 1, 20).await.unwrap();
    let CombatTestReply::NpcSpawn {
        id: bridge, position, ..
    } = world.zone(CombatTestCommand::SpawnedNpc(7)).await
    else {
        panic!("no bridge");
    };
    assert!(
        close(position[1], 3.0),
        "the bridge stands on the ledge: {position:?}"
    );

    // Walks from `from` to `to` in 0.2 m steps at 3 m up; the first correction, if any.
    let mut seq = 0u16;
    let mut cross = async |world: &World, bot: &mut Bot, from: f32, to: f32| {
        let steps = ((to - from).abs() / 0.2).round() as u16;
        let direction = (to - from).signum();
        for step_index in 1..=steps {
            seq += 1;
            let x = from + direction * 0.2 * f32::from(step_index);
            let seen = walk(world, bot, entity, step([x, 3.0, 5.0], seq)).await;
            if let Some(corrected) = seen.iter().find_map(|message| match message {
                ServerMessage::MoveCorrection(correction) => Some(correction.position),
                _ => None,
            }) {
                return Some(corrected);
            }
        }
        None
    };

    // Before the copy is there: the bridge is dead and not yet back.
    assert!(matches!(
        world.zone(CombatTestCommand::Kill(bridge)).await,
        CombatTestReply::Applied
    ));
    let corrected = cross(&world, &mut bot, 9.7, 12.5).await.expect("no bridge yet");
    assert!(close(corrected[0], 9.9), "{corrected:?}");

    // Back, upright (not open): still corrected.
    let mut back = false;
    for _ in 0..40 {
        world.tick_zone(WORLD, 1, 1).await.unwrap();
        if timeout(
            WATCHDOG,
            world
                .server()
                .test_combat(WORLD, 1, CombatTestCommand::SpawnedNpc(7)),
        )
        .await
        .unwrap()
        .is_some()
        {
            back = true;
            break;
        }
    }
    assert!(back, "the bridge respawns");
    let corrected = cross(&world, &mut bot, 9.9, 12.5)
        .await
        .expect("an upright bridge");
    assert!(close(corrected[0], 9.9), "{corrected:?}");

    // Open and leaned: the gap is crossed without a correction.
    assert!(matches!(
        world.zone(CombatTestCommand::OpenNpc(bridge, true)).await,
        CombatTestReply::Applied
    ));
    world.tick_zone(WORLD, 1, 3).await.unwrap();
    assert_eq!(cross(&world, &mut bot, 9.9, 12.5).await, None);

    // Gone: the walk back is corrected over the gap.
    assert!(matches!(
        world.zone(CombatTestCommand::DespawnNpc(bridge)).await,
        CombatTestReply::Applied
    ));
    let corrected = cross(&world, &mut bot, 12.5, 9.7)
        .await
        .expect("the bridge is gone");
    assert!(close(corrected[0], 12.1), "{corrected:?}");
    drop(bot);
    world.end().await;
}
