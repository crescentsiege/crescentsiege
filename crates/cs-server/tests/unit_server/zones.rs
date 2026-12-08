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
