//! SRV-003 (Q-1690): the moves a player sent that still wait in the zone's inbox when the
//! character leaves (a logout, a disconnect, the shutdown's save, a zone change) are run
//! through the validation a tick runs and applied before the character's save, so a player who
//! moves and leaves at once comes back where they stopped. A move the validation refuses is
//! refused as at a tick: it gets its `MoveCorrection` and is not saved.
//!
//! The harness runs no tick unless a test asks for one, so every move here is still waiting
//! when the leave arrives: a later request answered through the zone (`zone_barrier`) shows
//! that the session has handed it to the zone.

use cs_bot::proto::{
    ClientMessage, DisconnectReason, Logout, MoveCorrection, MoveInput, MoveMode, TownReturn,
};

use super::helper::{NO_REGEN, helper_content};
use super::*;

/// Where every character of these tests starts: zone 1 at (6, 0, 4) (`Seed::new`).
const START: [f32; 3] = [6.0, 0.0, 4.0];
/// A walk of 0.4 m: within the speed limit after the settling ticks.
const WALKED: [f32; 3] = [6.4, 0.0, 4.0];
/// A jump of about 50 m in one report: far too fast.
const JUMPED: [f32; 3] = [40.0, 0.0, 40.0];

fn report(position: [f32; 3], seq: u16) -> MoveInput {
    MoveInput {
        seq,
        tick: u32::MAX,
        position,
        heading: 0.0,
        mode: MoveMode::Walk,
        speed: None,
    }
}

/// A player of its own account in the world at [`START`], with the zone's clock run on so
/// that a walk from the arrival is within the speed limit, as in `zones`.
async fn walker(world: &World, name: &'static str) -> (Bot, CharId, EntityId) {
    let id = world.player(Seed::new(name)).await;
    let (bot, entity, _) = world.join(name, id).await;
    world.tick_zone(WORLD, 1, 20).await.unwrap();
    (bot, id, entity)
}

/// Sends `reports` and waits until the zone holds them, without a tick.
async fn send_waiting(bot: &mut Bot, entity: EntityId, reports: &[MoveInput]) {
    for input in reports {
        bot.move_input(input.clone()).unwrap();
    }
    let seen = zone_barrier(bot, entity).await;
    assert!(
        !seen
            .iter()
            .any(|message| matches!(message, ServerMessage::MoveCorrection(_))),
        "a move was judged before the leave: {seen:?}"
    );
}

/// The messages up to the server's close of `bot`, and the close's reason.
async fn until_closed(bot: &mut Bot) -> (Vec<ServerMessage>, DisconnectReason) {
    let mut seen = Vec::new();
    let reason = timeout(WATCHDOG, async {
        loop {
            match bot.recv().await {
                Ok(message) => seen.push(message),
                Err(cs_bot::BotError::Disconnected(reason)) => return reason,
                Err(error) => panic!("{error}"),
            }
        }
    })
    .await
    .expect("the server did not close the connection");
    (seen, reason)
}

fn same_place(saved: &CharacterState, at: [f32; 3]) -> bool {
    (saved.position[0] - at[0]).abs() < 1e-3 && (saved.position[2] - at[2]).abs() < 1e-3
}

/// SRV-003 (Q-1690): a walk sent right before `Logout` is saved; a too-fast report sent with
/// it is refused as at a tick, and the save holds the last accepted position.
#[tokio::test]
async fn srv_003_q1690_a_move_sent_right_before_logout_is_saved() {
    let _timed = Timed::start("srv_003_logout_moves");
    let world = World::start(Content::new()).await;

    let (mut bot, id, entity) = walker(&world, "Leaver").await;
    send_waiting(&mut bot, entity, &[report(WALKED, 1)]).await;
    bot.send(ClientMessage::Logout(Logout {})).unwrap();
    until_closed(&mut bot).await;
    let saved = world.saved(id).await;
    assert!(same_place(&saved, WALKED), "saved at {:?}", saved.position);

    // A walk, then a jump: the walk is applied, the jump is refused, not applied as sent.
    let (mut bot, id, entity) = walker(&world, "Jumper").await;
    send_waiting(&mut bot, entity, &[report(WALKED, 1), report(JUMPED, 2)]).await;
    bot.send(ClientMessage::Logout(Logout {})).unwrap();
    until_closed(&mut bot).await;
    let saved = world.saved(id).await;
    assert!(same_place(&saved, WALKED), "saved at {:?}", saved.position);

    // Only a jump: the character stays where it stood.
    let (mut bot, id, entity) = walker(&world, "Leaper").await;
    send_waiting(&mut bot, entity, &[report(JUMPED, 1)]).await;
    bot.send(ClientMessage::Logout(Logout {})).unwrap();
    until_closed(&mut bot).await;
    let saved = world.saved(id).await;
    assert!(same_place(&saved, START), "saved at {:?}", saved.position);
    world.end().await;
}

/// SRV-003 (Q-1690): a walk sent right before the connection drops is saved by the
/// disconnect's save.
#[tokio::test]
async fn srv_003_q1690_a_move_sent_right_before_a_disconnect_is_saved() {
    let _timed = Timed::start("srv_003_disconnect_moves");
    let world = World::start(Content::new()).await;
    let (mut bot, id, entity) = walker(&world, "Dropper").await;
    send_waiting(&mut bot, entity, &[report(WALKED, 1), report(JUMPED, 2)]).await;
    drop(bot);
    // The account is free again once the disconnect's save has finished.
    drop(world.relogged("Dropper").await);
    let saved = world.saved(id).await;
    assert!(same_place(&saved, WALKED), "saved at {:?}", saved.position);
    world.end().await;
}

/// SRV-003 (Q-1690): a walk sent right before the server shuts down is in the shutdown's save,
/// and the next server finds the character there.
#[tokio::test]
async fn srv_003_q1690_a_move_sent_right_before_shutdown_is_saved() {
    let _timed = Timed::start("srv_003_shutdown_moves");
    let world = World::start_restartable(Content::new(), |_| ()).await;
    let (mut bot, id, entity) = walker(&world, "Lingerer").await;
    send_waiting(&mut bot, entity, &[report(WALKED, 1), report(JUMPED, 2)]).await;
    let world = world.restart().await;
    let (seen, reason) = until_closed(&mut bot).await;
    assert_eq!(reason, DisconnectReason::Shutdown, "{seen:?}");
    let saved = world.saved(id).await;
    assert!(same_place(&saved, WALKED), "saved at {:?}", saved.position);
    world.end().await;
}

/// SRV-003 (Q-1690): a zone change is a leave too. The reports waiting when a return to town
/// takes the character to zone 2 are judged in zone 1 first: the walk is applied, so the jump
/// after it is corrected back to the walked position, before `ZoneChange`. The zone change's
/// save holds the arrival.
#[tokio::test]
async fn srv_003_q1690_moves_sent_right_before_a_zone_change_are_judged_before_it() {
    let _timed = Timed::start("srv_003_zone_change_moves");
    let profile = r#"
[town]
sources = ["table"]
[[town.points]]
zone = 1
nation = 1
to_zone = 2
area = [12, 13, 12, 13]
heading = 0.5
whole_metres = true
"#;
    let world = World::start(helper_content(profile, NO_REGEN)).await;
    let (mut bot, id, entity) = walker(&world, "Traveller").await;
    send_waiting(&mut bot, entity, &[report(WALKED, 1), report(JUMPED, 2)]).await;
    bot.town_return(TownReturn { seq: 3 }).unwrap();
    // HLS-003: `ZoneChange`, then the request's `TownResult`.
    let mut seen = until(&mut bot, |message| {
        matches!(message, ServerMessage::ZoneChange(_))
    })
    .await;
    until(&mut bot, |message| {
        matches!(message, ServerMessage::TownResult(_))
    })
    .await;
    let corrections: Vec<_> = seen
        .iter()
        .filter_map(|message| match message {
            ServerMessage::MoveCorrection(MoveCorrection { seq, position, .. }) => Some((*seq, *position)),
            _ => None,
        })
        .collect();
    assert_eq!(corrections, [(2, WALKED)], "{seen:?}");
    let Some(ServerMessage::ZoneChange(change)) = seen.pop() else {
        unreachable!()
    };
    assert_eq!(
        (change.zone, change.position[0], change.position[2]),
        (2, 12.0, 13.0)
    );
    bot.zone_ready(2).await.unwrap();
    bot.send(ClientMessage::Logout(Logout {})).unwrap();
    until_closed(&mut bot).await;
    let saved = world.saved(id).await;
    assert_eq!(
        (saved.zone, saved.position[0], saved.position[2]),
        (2, 12.0, 13.0)
    );
    world.end().await;
}
