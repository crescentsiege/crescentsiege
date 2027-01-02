//! The GM's `room` commands (ROM-041) and the status line's rooms (ROM-043).

use std::time::Duration;

use super::RoomError;
use crate::world::WorldContext;
use crate::zone::{RoomEntry, ZoneKey, ZoneSession};

/// How long a GM's `room enter` waits for a room it opened to become ready.
const READY_WAIT: Duration = Duration::from_secs(30);

fn ms(duration: Duration) -> String {
    format!("{:.2}", duration.as_secs_f64() * 1000.0)
}

/// `room list`: each numbered room of the world with its state, players and tick times.
pub(crate) fn list(ctx: &WorldContext<'_>) -> Vec<String> {
    let Some(rooms) = ctx.data.simulation.rooms(ctx.world.config.id) else {
        return Vec::new();
    };
    let views = rooms.rooms();
    if views.is_empty() {
        return vec!["no event rooms are open".into()];
    }
    let heading = format!("{} event rooms", views.len());
    std::iter::once(heading)
        .chain(views.into_iter().map(|view| {
            let (players, ticks) = view.handle.as_ref().map_or((None, None), |handle| {
                let sample = handle.status_snapshot(false);
                (sample.characters, sample.tick_times)
            });
            let players = players.map_or_else(|| "-".into(), |count| count.to_string());
            let ticks = ticks.map_or_else(
                || "-".into(),
                |(mean, worst)| format!("{}/{} ms", ms(mean), ms(worst)),
            );
            format!(
                "{} {} players {players} seats {} tick {ticks}",
                view.key, view.state, view.seats
            )
        }))
        .collect()
}

/// `room enter <zone> <room>`: the GM moves in as an onlooker in no team, with a return place. A free number the zone
/// offers is opened first (paced like any other room, Q-2651).
pub(crate) async fn enter(
    ctx: &WorldContext<'_>,
    caller: &ZoneSession,
    key: ZoneKey,
) -> Result<String, String> {
    let world = ctx.world.config.id;
    let simulation = &ctx.data.simulation;
    let rooms = simulation.rooms(world).ok_or("no event rooms in this world")?;
    if !rooms.is_open(key) {
        super::moves::request(simulation, world, key.zone, Some(key.room))
            .map_err(|error| error.to_string())?;
    }
    let ready = tokio::time::timeout(READY_WAIT, async {
        loop {
            let seen = rooms.change_count();
            super::pump(&ctx.world.room_parts(ctx.data)).await;
            if rooms.handle(key).is_some() {
                return Ok(());
            }
            if !rooms.is_open(key) {
                return Err(RoomError::Failed);
            }
            rooms.changed_since(seen).await;
        }
    })
    .await;
    match ready {
        Ok(Ok(())) => {}
        Ok(Err(error)) => return Err(error.to_string()),
        Err(_) => return Err("the room is still opening".into()),
    }
    let entry = RoomEntry {
        key,
        event: 0,
        run: 0,
        nation: 0,
        rejoin: true,
        at: None,
    };
    super::moves::enter(simulation, world, caller, entry)
        .await
        .map_err(|error| error.to_string())?;
    Ok(format!("entering room {key} as an onlooker"))
}

/// ROM-004A: a GM's `goto` to a player in a room goes in as an onlooker, at that player's side.
pub(crate) async fn follow(
    ctx: &WorldContext<'_>,
    caller: &ZoneSession,
    key: ZoneKey,
    at: ([f32; 3], f32),
) -> Result<(), String> {
    let entry = RoomEntry {
        key,
        event: 0,
        run: 0,
        nation: 0,
        rejoin: true,
        at: Some(at),
    };
    super::moves::enter(&ctx.data.simulation, ctx.world.config.id, caller, entry)
        .await
        .map_err(|error| error.to_string())
}

/// `room end <zone> <room> [nation]`: with a nation, a playing room is decided for it now, with the result's notices,
/// rewards and move out after `result_seconds` (ROM-030 to ROM-032, Q-2684); without one, or in a room that plays no
/// event, everyone goes back to their return places at once and the room closes, without result, reward or cost. A
/// decided room still paying its rewards is refused until they are paid.
pub(crate) async fn end(ctx: &WorldContext<'_>, key: ZoneKey, nation: Option<u8>) -> Result<String, String> {
    let world = ctx.world.config.id;
    if let Some(nation) = nation
        && super::results::decide_for(&ctx.data.simulation, world, key, nation)?
    {
        return Ok(format!("decided room {key} for nation {nation}"));
    }
    // ROM-031: a room whose result is still paying its rewards is not ended under them; once paid it may be.
    if super::results::is_paying(&ctx.data.simulation, world, key) {
        return Err(format!(
            "room {key} is paying its rewards; end it again once they are paid"
        ));
    }
    let moved = super::moves::end(&ctx.data.simulation, world, key)
        .await
        .map_err(|error| error.to_string())?;
    Ok(format!("ended room {key}: {moved} moved out"))
}

/// `room start <event> [seconds]`: opens the event's sign-up, of that length when given (ROM-011).
pub(crate) fn start(ctx: &WorldContext<'_>, event: u16, seconds: Option<u32>) -> Result<String, String> {
    let length = seconds.map(|seconds| Duration::from_secs(u64::from(seconds)));
    let run = super::signup::open(&ctx.data.simulation, ctx.world.config.id, event, length)
        .map_err(|code| format!("sign-up not opened: {code:?}"))?;
    Ok(format!("sign-up of event {event} opened (run {run})"))
}

/// `room form <event> [solo]`: ends the sign-up now and forms its rooms (ROM-013); `solo` ignores `team_min`.
pub(crate) fn form(ctx: &WorldContext<'_>, event: u16, solo: bool) -> Result<String, String> {
    let rooms = super::signup::form(&ctx.data.simulation, ctx.world.config.id, event, solo)
        .map_err(|code| format!("not formed: {code:?}"))?;
    Ok(format!("event {event} formed {rooms} rooms"))
}
