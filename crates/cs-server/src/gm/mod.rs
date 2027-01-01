//! GM command execution and audit (GM-001 to GM-003).

mod item_extras;
pub(crate) mod item_log;
mod line;
mod moderation;
pub(crate) mod ruler_line;
mod social;
mod war_line;

use std::time::Duration;

use cs_formats::strings::player::TextLimits;
use cs_proto::{GmResult, Notice, ServerMessage};
use cs_storage::{CharId, Character, ItemPlace, WorldId, ZoneId};
use tracing::info;

use self::line::{COMMANDS, Command};
use crate::net::ShutdownState;
use crate::world::WorldContext;
use crate::zone::{GmItems, GmQuests, GmSkills, GmVitals, Placement, ZoneError, ZoneHandle, ZoneSession};
pub(crate) use item_log::ItemLogReader;
pub(crate) use line::Money;
pub(crate) use moderation::report_row as moderation_report_row;

pub(crate) async fn dispatch(
    ctx: &WorldContext<'_>,
    caller: &ZoneSession,
    zone: &ZoneHandle,
    line: &str,
) -> bool {
    let level = caller.gm_level().as_u8();
    if let Some(command) = war_line::parse(line, level) {
        use crate::war::Adjustment;
        use war_line::Command as C;
        let simulation = &ctx.data.simulation;
        let wars = &simulation.wars;
        let world = ctx.world.config.id;
        let war_context = crate::war::Context {
            world,
            storage: ctx.storage,
            simulation,
            maps: &ctx.data.maps,
        };
        let (ok, text) = match command {
            Err(reason) => (false, reason.into()),
            Ok(C::List) => {
                return match wars.list(simulation, world) {
                    Ok(lines) => reply_report(ctx, caller, line, lines).await,
                    Err(error) => reply(ctx, caller, line, false, error),
                };
            }
            Ok(C::Counts(war)) => match wars.live_counts(&war_context, war) {
                Ok(messages) => {
                    for message in messages {
                        if !ctx.send(message) {
                            break;
                        }
                    }
                    (true, format!("war {war} counts"))
                }
                Err(code) => (false, code.into()),
            },
            Ok(C::Objective(war, index, nation)) => wars.gm_objective(&war_context, war, index, nation).await,
            Ok(C::Points(name, delta)) => {
                wars.gm_standing(&war_context, "points", name, Adjustment::Points(delta))
                    .await
            }
            Ok(C::Title(name, title)) => {
                wars.gm_standing(&war_context, "title", name, Adjustment::Title(title))
                    .await
            }
            Ok(C::Open(war, minutes)) => wars.change_command(&war_context, "open", war, minutes).await,
            Ok(C::Close(war)) => wars.change_command(&war_context, "close", war, None).await,
            Ok(C::End(war)) => wars.change_command(&war_context, "end", war, None).await,
            Ok(C::Waves(war)) => wars.change_command(&war_context, "waves", war, None).await,
            Ok(C::Winner(war, nation)) => {
                wars.change_command(&war_context, "winner", war, Some(nation.into()))
                    .await
            }
            Ok(C::Commanders(war)) => wars.change_command(&war_context, "commanders", war, None).await,
        };
        return reply(ctx, caller, line, ok, text);
    }
    if let Some(parsed) = ruler_line::parse(line, level) {
        let (ok, text) = match parsed {
            Ok(command) => {
                ctx.data
                    .simulation
                    .wars
                    .gm_rulers(
                        &crate::war::Context {
                            world: ctx.world.config.id,
                            storage: ctx.storage,
                            simulation: &ctx.data.simulation,
                            maps: &ctx.data.maps,
                        },
                        command,
                    )
                    .await
            }
            Err(code) => (false, code.into()),
        };
        return reply(ctx, caller, line, ok, text);
    }
    if let Some(parsed) = moderation::parse(line, level) {
        return match parsed {
            Ok(command) => moderation::run(ctx, caller, line, command).await,
            Err(reason) => reply(ctx, caller, line, false, reason.into()),
        };
    }
    let parsed = line::parse(line, level);
    // GM-003, GM-010 (Q-1700): the reason a moderation command gives goes into its audit line.
    let given = parsed.as_ref().ok().and_then(Command::reason);
    let result = match parsed {
        Ok(command) => execute(ctx, caller, zone, level, command).await,
        Err(reason) => Err(reason.into()),
    };
    let answer = |ok, text| {
        let result = GmResult { ok, text };
        audit(caller, line, &result, given, None);
        ctx.send(ServerMessage::GmResult(result))
    };
    match result {
        Ok(Outcome::Reply(text)) => answer(true, text),
        Ok(Outcome::Report(lines)) => reply_report(ctx, caller, line, lines).await,
        Ok(Outcome::KickSelf(text, target)) => {
            let sent = answer(true, text);
            target.kick();
            sent
        }
        Ok(Outcome::Shutdown(seconds)) => request_shutdown(ctx, caller, line, seconds),
        Err(failure) => {
            let result = GmResult {
                ok: false,
                text: failure.text,
            };
            audit(caller, line, &result, given, failure.reason.as_deref());
            ctx.send(ServerMessage::GmResult(result))
        }
    }
}

/// GM-013 (Q-1700): the answer to a GM command over GM-002's rate limit (LIM-011's GM bucket).
/// Every such command is audited; `answer` (at most once a second per caller) sends `rate
/// limited`. The command does not run.
pub(crate) fn rate_limited(
    ctx: &WorldContext<'_>,
    caller: CharId,
    name: &str,
    line: &str,
    answer: bool,
) -> bool {
    let result = GmResult {
        ok: false,
        text: RATE_LIMITED.into(),
    };
    audit_line(caller, name, line, &result, None, None);
    !answer || ctx.send(ServerMessage::GmResult(result))
}

/// GM-013: the answer to a command over the rate limit.
pub(crate) const RATE_LIMITED: &str = "rate limited";

fn request_shutdown(ctx: &WorldContext<'_>, caller: &ZoneSession, line: &str, seconds: u32) -> bool {
    let mut sent = false;
    ctx.world.gm_shutdown.send_if_modified(|request| {
        if let Some(left) = request.remaining() {
            sent = reply(
                ctx,
                caller,
                line,
                false,
                format!("shutdown already in progress ({left}s left)"),
            );
            return false;
        }
        // Queue the result before the runtime can close the connection for a zero-second request.
        sent = reply(
            ctx,
            caller,
            line,
            true,
            format!("shutdown scheduled in {seconds}s"),
        );
        *request = ShutdownState::Requested(Duration::from_secs(u64::from(seconds)));
        true
    });
    sent
}

fn reply(ctx: &WorldContext<'_>, caller: &ZoneSession, line: &str, ok: bool, text: String) -> bool {
    let result = GmResult { ok, text };
    audit(caller, line, &result, None, None);
    ctx.send(ServerMessage::GmResult(result))
}

async fn reply_report(ctx: &WorldContext<'_>, caller: &ZoneSession, line: &str, lines: Vec<String>) -> bool {
    // GmResult.text is limited to 1,024 bytes. Keep complete rows together.
    const PAGE_BYTES: usize = 1_000;
    let mut pages = Vec::new();
    let mut page = String::new();
    let heading = lines.first().cloned().unwrap_or_default();
    let rows = lines.len().saturating_sub(1);
    for row in lines {
        if page.len() + row.len() + 1 > PAGE_BYTES && !page.is_empty() {
            pages.push(std::mem::take(&mut page));
        }
        if !page.is_empty() {
            page.push('\n');
        }
        page.push_str(&row);
    }
    if rows == 0 {
        return reply(ctx, caller, line, true, page);
    }
    pages.push(page);
    let total = pages.len();
    audit(
        caller,
        line,
        &GmResult {
            ok: true,
            text: format!("{heading} ({rows} rows, {total} pages)"),
        },
        None,
        None,
    );
    for (index, page) in pages.into_iter().enumerate() {
        let text = if total == 1 {
            page
        } else {
            format!("[{}/{total}]\n{page}", index + 1)
        };
        if !ctx.output.send_gm_page(GmResult { ok: true, text }).await {
            return false;
        }
    }
    true
}

pub(crate) fn absent(
    ctx: &WorldContext<'_>,
    character: &Character,
    session: Option<&ZoneSession>,
    line: &str,
) -> bool {
    let level = session.map_or(0, |session| session.gm_level().as_u8());
    let result = GmResult {
        ok: false,
        text: line::parse(line, level)
            .err()
            .unwrap_or("character is changing zones")
            .into(),
    };
    // GM-003: the same audit line as a command run in a zone, with the session's current name
    // where there is one.
    let name = session.map_or_else(|| character.name.clone(), ZoneSession::name);
    audit_line(character.id, &name, line, &result, None, None);
    ctx.send(ServerMessage::GmResult(result))
}

/// `given` is the reason the command line gives (GM-010); `refusal` says why a target was
/// treated as not online.
fn audit(caller: &ZoneSession, command: &str, result: &GmResult, given: Option<&str>, refusal: Option<&str>) {
    audit_line(caller.char_id, &caller.name(), command, result, given, refusal);
}

/// The one GM command line (GM-003): the caller, the command line, any reason and the result.
/// Its `event` makes it an audit line, never dropped from a full log queue (Q-1682).
fn audit_line(
    character_id: CharId,
    character: &str,
    command: &str,
    result: &GmResult,
    given: Option<&str>,
    refusal: Option<&str>,
) {
    info!(event = crate::logging::GM_COMMAND_EVENT, character_id = %character_id, character = %character, command = ?command, ok = result.ok, result = %result.text, reason = given, audit_reason = refusal, "GM command");
}

pub(crate) fn broadcast_notice(
    simulation: &crate::zone::Simulation,
    worlds: impl IntoIterator<Item = WorldId>,
    text: &str,
    from: Option<String>,
) -> Result<(), &'static str> {
    let text = TextLimits {
        max_bytes: 512,
        max_graphemes: 512,
        allow_line_breaks: false,
    }
    .sanitize(text.trim());
    if text.is_empty() {
        return Err("notice has no text");
    }
    let message = ServerMessage::Notice(Notice {
        kind: "gm".into(),
        text: None,
        args: Vec::new(),
        literal: Some(text),
        from,
    });
    for world in worlds {
        for peer in simulation.world_sessions(world) {
            peer.send_if_resident(message.clone());
        }
    }
    Ok(())
}

struct Failure {
    text: String,
    reason: Option<String>,
}

impl From<&str> for Failure {
    fn from(text: &str) -> Self {
        Self {
            text: text.into(),
            reason: None,
        }
    }
}

impl From<String> for Failure {
    fn from(text: String) -> Self {
        Self { text, reason: None }
    }
}

fn higher_target(caller: u8, target: u8) -> Failure {
    Failure {
        text: "no such player".into(),
        reason: Some(format!(
            "target GM level {target} exceeds caller GM level {caller}"
        )),
    }
}

fn zone_failure(caller: u8, error: ZoneError) -> Failure {
    match error {
        ZoneError::GmHigherTarget(target) => higher_target(caller, target),
        error => error.to_string().into(),
    }
}

enum Outcome {
    Reply(String),
    Report(Vec<String>),
    KickSelf(String, Box<ZoneSession>),
    Shutdown(u32),
}

async fn execute(
    ctx: &WorldContext<'_>,
    caller: &ZoneSession,
    zone: &ZoneHandle,
    level: u8,
    command: Command<'_>,
) -> Result<Outcome, Failure> {
    let world = ctx.world.config.id;
    let find = |name: &str| -> Result<ZoneSession, Failure> {
        let target = ctx
            .data
            .simulation
            .session_by_name(world, name)
            .ok_or("no such player")?;
        let target_level = target.gm_level().as_u8();
        if target_level > level {
            return Err(higher_target(level, target_level));
        }
        Ok(target)
    };
    let as_text = |error: crate::zone::ZoneError| error.to_string();
    let items = |name: Option<&str>, action| {
        let target = name
            .map(find)
            .transpose()
            .map(|target| target.unwrap_or_else(|| caller.clone()));
        async move {
            let report = run_item_command(ctx, caller, &target?, action).await?;
            Ok(Outcome::Report(report))
        }
    };
    let quests = |name: Option<&str>, action| {
        let target = name
            .map(find)
            .transpose()
            .map(|target| target.unwrap_or_else(|| caller.clone()));
        async move {
            let target = target?;
            let caller_level = caller.gm_level();
            loop {
                let source = target.resident_key().ok_or("no such player")?;
                let zone = ctx.world.zone(source).ok_or("target zone is unavailable")?;
                match zone.gm_quests(target.char_id, caller_level, action).await {
                    Err(ZoneError::GmPlayer) if target.resident_key() != Some(source) => {}
                    result => {
                        return result
                            .map(Outcome::Report)
                            .map_err(|error| zone_failure(level, error));
                    }
                }
            }
        }
    };
    let target = |name: Option<&str>| {
        name.map(find)
            .transpose()
            .map(|target| target.unwrap_or_else(|| caller.clone()))
    };
    let companion = |name, action| {
        let target = target(name);
        async move {
            let target = target?;
            let source = target.resident_key().ok_or("no such player")?;
            let zone = ctx.world.zone(source).ok_or("target zone is unavailable")?;
            zone.gm_familiars(target.char_id, caller.gm_level(), action)
                .await
                .map(Outcome::Report)
                .map_err(|error| zone_failure(level, error))
        }
    };
    use crate::zone::familiars::Gm;
    let at = location(caller);
    let text = match command {
        Command::Familiar(name) => return companion(name, Gm::Show).await,
        Command::FamiliarLevel(level, name) => return companion(name, Gm::Level(level)).await,
        Command::FamiliarFeed(satiety, name) => return companion(name, Gm::Feed(satiety)).await,
        Command::RoomList => return Ok(Outcome::Report(crate::event_rooms::gm::list(ctx))),
        Command::RoomEnter(zone, room) => {
            crate::event_rooms::gm::enter(ctx, caller, crate::zone::ZoneKey::new(zone, room)).await?
        }
        Command::RoomEnd(zone, room, nation) => {
            crate::event_rooms::gm::end(ctx, crate::zone::ZoneKey::new(zone, room), nation).await?
        }
        Command::RoomStart(event, seconds) => crate::event_rooms::gm::start(ctx, event, seconds)?,
        Command::RoomForm(event, solo) => crate::event_rooms::gm::form(ctx, event, solo)?,
        Command::CastleOwner(castle, clan) => {
            let simulation = &ctx.data.simulation;
            let result = simulation
                .wars
                .gm_castle_owner(
                    &crate::war::Context {
                        world,
                        storage: ctx.storage,
                        simulation,
                        maps: &ctx.data.maps,
                    },
                    castle,
                    clan,
                )
                .await;
            return match result {
                Ok(cs_proto::WkcCode::Ok) => Ok(Outcome::Reply("castle owner set".into())),
                Ok(_) => Err("not_found".into()),
                Err(error) => {
                    tracing::warn!(%error, "castle owner could not be committed");
                    Err("failed".into())
                }
            };
        }
        Command::FamiliarMake(kind, familiar, name) => {
            return companion(name, Gm::Make(kind.to_owned(), familiar.to_owned())).await;
        }
        Command::CompanionDismiss(name) => return companion(name, Gm::Dismiss).await,
        Command::Stalls => {
            return Ok(Outcome::Report(
                zone.stalls().await.map_err(|error| zone_failure(level, error))?,
            ));
        }
        Command::StallClose(name) => {
            let owner = find(name)?;
            let source = owner.resident_key().ok_or("no such player")?;
            let zone = ctx.world.zone(source).ok_or("target zone is unavailable")?;
            if !zone
                .gm_close_stall(owner.char_id)
                .await
                .map_err(|error| zone_failure(level, error))?
            {
                return Err("that player has no stall".into());
            }
            format!("closed {}'s stall", owner.name())
        }
        Command::Help => COMMANDS
            .iter()
            .filter(|(_, minimum, _)| *minimum <= level)
            .map(|&(name, _, _)| name.to_owned())
            .chain(line::social_help(level))
            .chain(moderation::help(level).map(str::to_owned))
            .chain(ctx.data.simulation.wars.wave_help(level).map(str::to_owned))
            .collect::<Vec<_>>()
            .join(", "),
        Command::Social(command) => return social::execute(ctx, caller, level, find, command).await,
        Command::Quests(name) => return quests(name, GmQuests::List).await,
        Command::Quest(quest, status, step, name) => {
            return quests(
                name,
                GmQuests::Set(quest, cs_storage::QuestStatus::parse(status), step),
            )
            .await;
        }
        Command::QuestCount(quest, index, value, name) => {
            return quests(name, GmQuests::Counter(quest, index, value)).await;
        }
        Command::Where(name) => {
            let (name, location) = match name {
                Some(name) => {
                    let player = find(name)?;
                    let at = location(&player);
                    (player.name(), at)
                }
                None => (caller.name(), at),
            };
            let [x, y, z] = location.position;
            // GM-002 (Q-1350): z reads as the HUD shows it (adding 0 turns a mirrored 0 into "0.000").
            let z = z * ctx.data.z_sign + 0.0;
            format!("{name}: zone {} at ({x:.3}, {y:.3}, {z:.3})", location.zone)
        }
        Command::GotoName(name) => {
            let target = find(name)?;
            let destination = Placement {
                heading: at.heading,
                ..location(&target)
            };
            // ROM-004A (Q-2651): into a room as an onlooker, from outside any room.
            match target.resident_key() {
                Some(key) if key.is_room() && caller.resident_key().is_some_and(|own| !own.is_room()) => {
                    crate::event_rooms::gm::follow(
                        ctx,
                        caller,
                        key,
                        (destination.position, destination.heading),
                    )
                    .await?;
                }
                _ => place(zone, caller, destination).await?,
            }
            format!("teleported to {} in zone {}", target.name(), destination.zone)
        }
        Command::GotoPoint { zone: id, x, z } => {
            let map = map(ctx, id)?;
            // A coordinate in another zone has no current height there.
            let [_, current_y, _] = at.position;
            let reference_y = if at.zone == id { current_y } else { f32::MIN };
            // GM-002 (Q-1350): the typed z is the displayed one.
            let z = z * ctx.data.z_sign;
            let position = map
                .ground_point([x, reference_y, z])
                .ok_or("point is outside the terrain")?;
            place(
                zone,
                caller,
                Placement {
                    room: None,
                    zone: id,
                    position,
                    heading: at.heading,
                },
            )
            .await?;
            format!("teleported to zone {id}")
        }
        Command::Summon(name) => {
            let target = find(name)?;
            let destination = Placement {
                heading: location(&target).heading,
                ..at
            };
            loop {
                if target.summon_after_loading(destination) {
                    return Ok(Outcome::Reply(format!(
                        "summon queued for {} to zone {}",
                        target.name(),
                        destination.zone
                    )));
                }
                let source_zone = target.resident_key().ok_or("no such player")?;
                let source = ctx.world.zone(source_zone).ok_or("target zone is unavailable")?;
                match source.place_in(target.char_id, destination).await {
                    Ok(()) => break,
                    Err(crate::zone::ZoneError::Missing) if target.resident_key() != Some(source_zone) => {}
                    Err(error) => return Err(error.to_string().into()),
                }
            }
            format!("summoned {}", target.name())
        }
        Command::Zone(id) => {
            // GM-002, ZON-101 (Q-2335): the zone's arrival point for the caller's nation, else its
            // start, found by the caller's zone from the destination's data.
            map(ctx, id)?;
            zone.place_at_arrival(caller.char_id, id)
                .await
                .map_err(|error| error.to_string())?;
            format!("entered zone {id}")
        }
        Command::Spawn(template, count) => {
            zone.spawn_copies(caller.char_id, template, count)
                .await
                .map_err(as_text)?;
            format!("spawned {count} of template {template}")
        }
        Command::Kill(name) => {
            let target = name.map(find).transpose()?;
            zone.gm_kill(caller.char_id, target.as_ref().map(|player| player.char_id))
                .await
                .map_err(|error| zone_failure(level, error))?;
            match target {
                Some(target) => format!("killed {}", target.name()),
                None => "killed selected target".into(),
            }
        }
        Command::Heal(name) => {
            let target = name.map(find).transpose()?.unwrap_or_else(|| caller.clone());
            change_vitals(ctx, caller, &target, GmVitals::Heal).await?;
            format!("healed {}", target.name())
        }
        Command::Hold(hold) => {
            // GM-002 (Q-1779): the caller's selected NPC or monster keeps its place until released.
            let name = zone
                .gm_hold(caller.char_id, hold)
                .await
                .map_err(|error| zone_failure(level, error))?;
            if hold {
                format!("held {name}")
            } else {
                format!("released {name}")
            }
        }
        Command::Weaken(percent) => {
            // GM-002 (Q-1791): the damage the caller's selected NPC or monster deals, as a percent.
            let name = zone
                .gm_weaken(caller.char_id, percent)
                .await
                .map_err(|error| zone_failure(level, error))?;
            format!("{name} deals {percent}%")
        }
        Command::Immortal(state, name) => {
            // GM-002 (Q-1779): session state only, so it ends at logout and is never stored.
            let target = name.map(find).transpose()?.unwrap_or_else(|| caller.clone());
            if let Some(on) = state {
                target.set_immortal(on);
            }
            let state = if target.immortal() { "on" } else { "off" };
            format!("{} immortal {state}", target.name())
        }
        Command::Level(new_level, name) => {
            let target = name.map(find).transpose()?.unwrap_or_else(|| caller.clone());
            change_vitals(ctx, caller, &target, GmVitals::Level(new_level)).await?;
            format!("{} is now level {new_level}", target.name())
        }
        Command::Experience(change, name) => {
            let target = name.map(find).transpose()?.unwrap_or_else(|| caller.clone());
            let amount = change.unsigned_abs();
            if change > 0 {
                change_vitals(ctx, caller, &target, GmVitals::GainExperience(amount)).await?;
                format!("added {amount} experience to {}", target.name())
            } else {
                change_vitals(ctx, caller, &target, GmVitals::LoseExperience(amount)).await?;
                format!("removed {amount} experience from {}", target.name())
            }
        }
        Command::SkillPoints(points, name) => {
            let target = name.map(find).transpose()?.unwrap_or_else(|| caller.clone());
            change_skills(ctx, caller, &target, GmSkills::Points(points)).await?;
            format!("set {}'s free skill points to {points}", target.name())
        }
        Command::StatPoints(points, name) => {
            let target = name.map(find).transpose()?.unwrap_or_else(|| caller.clone());
            change_vitals(ctx, caller, &target, GmVitals::StatPoints(points)).await?;
            format!("set {}'s free stat points to {points}", target.name())
        }
        Command::SkillReset(name) => {
            let target = name.map(find).transpose()?.unwrap_or_else(|| caller.clone());
            change_skills(ctx, caller, &target, GmSkills::Reset).await?;
            format!("reset {}'s skills", target.name())
        }
        Command::StatReset(name) => {
            let target = name.map(find).transpose()?.unwrap_or_else(|| caller.clone());
            let free = reset_stats(ctx, caller, &target).await?;
            format!("reset {}'s stats ({free} free points)", target.name())
        }
        Command::Status(key, seconds, name) => {
            let target = name.map(find).transpose()?.unwrap_or_else(|| caller.clone());
            let status = ctx
                .data
                .simulation
                .data
                .skills
                .status_by_key(key)
                .ok_or("unknown status")?;
            change_skills(
                ctx,
                caller,
                &target,
                GmSkills::Status(status, seconds, caller.char_id),
            )
            .await?;
            format!("applied {key} to {}", target.name())
        }
        Command::Unstatus(key, name) => {
            let (status, target) = match (key, name) {
                (None | Some("*"), name) => (None, name.map(find).transpose()?),
                (Some(key), name) => match ctx.data.simulation.data.skills.status_by_key(key) {
                    Some(status) => (Some(status), name.map(find).transpose()?),
                    None if name.is_none() => (None, Some(find(key)?)),
                    None => return Err("unknown status".into()),
                },
            };
            let target = target.unwrap_or_else(|| caller.clone());
            change_skills(ctx, caller, &target, GmSkills::Unstatus(status)).await?;
            format!("ended statuses on {}", target.name())
        }
        Command::Cooldowns(name) => {
            let target = name.map(find).transpose()?.unwrap_or_else(|| caller.clone());
            change_skills(ctx, caller, &target, GmSkills::Cooldowns).await?;
            format!("cleared {}'s cooldowns", target.name())
        }
        Command::Cast(skill, name) => {
            let target = name.map(find).transpose()?;
            change_skills(
                ctx,
                caller,
                caller,
                GmSkills::Cast(skill, target.map(|player| player.char_id)),
            )
            .await?;
            format!("cast skill {skill}")
        }
        Command::Class(class, name) => {
            let target = name.map(find).transpose()?.unwrap_or_else(|| caller.clone());
            change_skills(ctx, caller, &target, GmSkills::Class(class)).await?;
            format!("set {}'s class to {class}", target.name())
        }
        Command::Speed(factor) => {
            zone.set_gm_speed(caller.char_id, factor).await.map_err(as_text)?;
            format!("speed factor set to {factor}")
        }
        Command::Equip(slot, item, name) => return items(name, GmItems::Equip(slot.into(), item)).await,
        Command::Give(item, count, name) => return items(name, GmItems::Give(item, count)).await,
        Command::Take(item, count, name) => return items(name, GmItems::Take(item, count)).await,
        Command::MallPoints(change, name) => {
            use cs_storage::mall::{Adjustment, Change, Request, Response};
            let target = name.map(find).transpose()?.unwrap_or_else(|| caller.clone());
            let account = target.account().ok_or("no such account")?;
            let request = if let Some(change) = change {
                Request::Change(Change {
                    account,
                    character: Some(target.char_id),
                    adjustment: match change {
                        Money::Add(n) => Adjustment::Grant(n),
                        Money::Subtract(n) => Adjustment::Take(n),
                        Money::Set(n) => Adjustment::Set(n),
                    },
                    maximum: ctx.data.simulation.mall.maximum,
                    by: caller.name(),
                    reason: String::new(),
                })
            } else {
                Request::Snapshot(account)
            };
            let result = ctx
                .storage
                .mall_request(request)
                .map_err(|_| "storage is busy")?
                .await
                .map_err(|_| "mall points operation failed")?;
            let balance = match result {
                Response::Snapshot(snapshot) => snapshot.balance,
                Response::Changed(balance) => {
                    ctx.data.simulation.publish_mall_balance(account, balance);
                    balance
                }
                _ => return Err("unexpected mall reply".into()),
            };
            format!("{} has {} mall points", target.name(), balance.points)
        }
        Command::MallGive(offer, name) => {
            let target = name.map(find).transpose()?.unwrap_or_else(|| caller.clone());
            let zone = target
                .resident_key()
                .and_then(|zone| ctx.data.simulation.zone_at(world, zone))
                .ok_or("no such player")?;
            zone.mall_give(target.char_id, offer, caller.name())
                .await
                .map_err(as_text)?;
            format!("delivered mall offer {offer} to {}", target.name())
        }
        Command::Money(change, name) => return items(name, GmItems::Money(change)).await,
        Command::Inventory(name) => return items(name, GmItems::Inventory).await,
        Command::Durability(slot, value, name) => {
            return items(name, GmItems::Durability(slot.into(), value)).await;
        }
        Command::State(area, index, state, name) => {
            return items(name, GmItems::State(ItemPlace { area, index }, state.into())).await;
        }
        Command::DropTest(table, rolls) => return items(None, GmItems::Drop(table, Some(rolls))).await,
        Command::Drop(table) => return items(None, GmItems::Drop(table, None)).await,
        Command::Showcase(item, name) => return items(name, GmItems::Showcase(item)).await,
        Command::FortuneReset(name) => {
            return item_extras::reset(ctx, caller, level, name).await;
        }
        Command::SealedList => return item_extras::list(ctx).await,
        Command::SealedRestore(character, account, slot) => {
            return item_extras::restore(ctx, cs_storage::CharId(character), account, slot).await;
        }
        Command::ItemLog(query, count, since) => {
            // GM-010: from a time (an RFC 3339 time, Unix seconds, or a duration ago such as `2h`).
            let since = since
                .map(|text| crate::admin::moderation::parse_time(text, crate::login::now()))
                .transpose()?;
            let (search, heading) = if line::integer_token(query) {
                let serial: u64 = query.parse().map_err(|_| "invalid item serial")?;
                if serial == 0 || serial >> 48 != u64::from(world) {
                    return Err("invalid item serial for this world".into());
                }
                (
                    item_log::Search::Serial(serial),
                    format!("item log for serial {serial}"),
                )
            } else {
                // GM-010: an offline character too.
                let (id, name) = moderation::target(ctx, level, query).await?;
                (item_log::Search::Character(id), format!("item log for {name}"))
            };
            // Serialize behind any writes already queued by commands completed in this session.
            ctx.storage
                .get_account_by_id(ctx.account)
                .map_err(|_| "storage is busy")?
                .await
                .map_err(|_| "could not read item log")?;
            let rows = ctx.data.item_log.read(search, count, since).await?;
            let mut report = vec![heading];
            if rows.is_empty() {
                report.push("no log rows".into());
            }
            report.extend(rows);
            return Ok(Outcome::Report(report));
        }
        Command::Clock(date) => {
            if let Some(date) = date {
                ctx.world
                    .clock
                    .set_date(date, &ctx.world.zones, ctx.storage)
                    .await
                    .map_err(|error| error.to_string())?;
            }
            let (date, hour, minute) = ctx.world.clock.game_stamp();
            format!(
                "{:04}-{:02}-{:02} {hour:02}:{minute:02}",
                date.year, date.month, date.day
            )
        }
        Command::Bind(id, name) => {
            let player = target(name)?;
            let bind = if let Some(id) = id {
                let zone = player
                    .resident_key()
                    .and_then(|zone| ctx.world.zone(zone))
                    .ok_or("player is changing zones")?;
                Some(zone.gm_save_bind(player.char_id, id).await.map_err(as_text)?)
            } else {
                player
                    .state
                    .borrow()
                    .events
                    .bind
                    .map(|(zone, id)| cs_storage::world::SavedBind { zone, id })
            };
            bind.map_or_else(
                || format!("{} has no saved bind", player.name()),
                |bind| format!("{} has bind {} in zone {}", player.name(), bind.id, bind.zone),
            )
        }
        Command::Schedule(id) => ctx.world.schedules.run_now(ctx.world, id).await?.into(),
        Command::Release(name) => {
            let simulation = &ctx.data.simulation;
            simulation
                .wars
                .gm_release(
                    &crate::war::Context {
                        world,
                        storage: ctx.storage,
                        simulation,
                        maps: &ctx.data.maps,
                    },
                    name,
                )
                .await?;
            format!("released {name}")
        }
        Command::EventMarks(war) => {
            let simulation = &ctx.data.simulation;
            simulation
                .wars
                .gm_event_marks(
                    &crate::war::Context {
                        world,
                        storage: ctx.storage,
                        simulation,
                        maps: &ctx.data.maps,
                    },
                    war,
                )
                .await?;
            format!("event marks {war}")
        }
        Command::Event(event, name) => {
            let player = target(name)?;
            crate::world::run_event_set(ctx.world, Some(&player), event)
                .await?
                .into()
        }
        Command::Var(key, value, name) => {
            let player = target(name)?;
            let actor = player
                .resident_key()
                .and_then(|id| ctx.world.zone(id))
                .ok_or("player is changing zones")?;
            let value = actor
                .gm_variable(
                    cs_storage::world::VariableScope::Character(player.char_id),
                    key.into(),
                    value,
                )
                .await?;
            format!("{key} = {}", value.unwrap_or(0))
        }
        Command::WorldVar(key, value) => {
            let actor = ctx.world.zones.values().next().ok_or("world has no zones")?;
            let value = actor
                .gm_variable(cs_storage::world::VariableScope::World(world), key.into(), value)
                .await?;
            format!("{key} = {}", value.unwrap_or(0))
        }
        Command::Party(name) => {
            let player = target(name)?;
            if let Some(party) = ctx
                .data
                .simulation
                .parties(world)
                .and_then(|parties| parties.snapshot(player.char_id))
            {
                let leader = party
                    .members
                    .iter()
                    .find(|member| member.id == party.leader.0)
                    .map_or("?", |member| member.name.as_str());
                let members = party
                    .members
                    .iter()
                    .map(|member| member.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                format!(
                    "Party {} leader {leader}, loot {:?}, members {members}",
                    party.id, party.loot
                )
            } else {
                format!("{} has no party", player.name())
            }
        }
        Command::PartyKick(name) | Command::PartyDisband(name) => {
            let player = target(Some(name))?;
            let disband = matches!(command, Command::PartyDisband(_));
            if !ctx
                .data
                .simulation
                .parties(world)
                .is_some_and(|parties| parties.gm_remove(player.char_id, disband))
            {
                return Err(format!("{} has no party", player.name()).into());
            }
            if disband {
                format!("disbanded {}'s party", player.name())
            } else {
                format!("removed {} from party", player.name())
            }
        }
        Command::Time(hours) => {
            ctx.world
                .clock
                .set_time(hours, &ctx.world.zones)
                .map_err(|error| error.to_string())?;
            format!("time set to {hours} hours")
        }
        Command::Weather(preset, intensity) => {
            ctx.world
                .clock
                .set_weather(at.zone, preset, intensity, &ctx.world.zones)?;
            format!("weather set to {preset} at {intensity}%")
        }
        Command::Notice(text) => {
            broadcast_notice(&ctx.data.simulation, [world], text, Some(caller.name()))?;
            "notice sent".into()
        }
        Command::Ban(name, seconds, reason) => moderation::ban(ctx, caller, name, seconds, reason).await?,
        Command::Unban(name) => moderation::unban(ctx, caller, name).await?,
        Command::Kick(name, _) => {
            let target = find(name)?;
            let text = format!("kicked {}", target.name());
            if caller.char_id == target.char_id {
                return Ok(Outcome::KickSelf(text, Box::new(target)));
            }
            if !target.kick() {
                return Err("no such player".into());
            }
            text
        }
        Command::Mute(name, minutes, reason) => {
            moderation::mute(ctx, caller, level, name, minutes, reason).await?
        }
        Command::Invisible(invisible) => {
            zone.set_invisible(caller.char_id, invisible)
                .await
                .map_err(as_text)?;
            if invisible {
                "invisible".into()
            } else {
                "visible".into()
            }
        }
        Command::Shutdown(seconds) => return Ok(Outcome::Shutdown(seconds)),
    };
    Ok(Outcome::Reply(text))
}

async fn run_item_command(
    ctx: &WorldContext<'_>,
    caller: &ZoneSession,
    target: &ZoneSession,
    action: GmItems,
) -> Result<Vec<String>, Failure> {
    let caller_level = caller.gm_level();
    loop {
        let source = target.resident_key().ok_or("no such player")?;
        let zone = ctx.world.zone(source).ok_or("target zone is unavailable")?;
        match zone.gm_items(target.char_id, caller_level, action.clone()).await {
            Err(ZoneError::GmPlayer) if target.resident_key() != Some(source) => {}
            result => return result.map_err(|error| zone_failure(caller_level.as_u8(), error)),
        }
    }
}

async fn change_skills(
    ctx: &WorldContext<'_>,
    caller: &ZoneSession,
    target: &ZoneSession,
    action: GmSkills,
) -> Result<(), Failure> {
    let caller_level = caller.gm_level();
    loop {
        let source = target.resident_key().ok_or("no such player")?;
        let zone = ctx.world.zone(source).ok_or("target zone is unavailable")?;
        match zone.gm_skills(target.char_id, caller_level, action).await {
            Err(ZoneError::GmPlayer) if target.resident_key() != Some(source) => {}
            result => return result.map_err(|error| zone_failure(caller_level.as_u8(), error)),
        }
    }
}

async fn change_vitals(
    ctx: &WorldContext<'_>,
    caller: &ZoneSession,
    target: &ZoneSession,
    action: GmVitals,
) -> Result<(), Failure> {
    let caller_level = caller.gm_level();
    loop {
        let source = target.resident_key().ok_or("no such player")?;
        let zone = ctx.world.zone(source).ok_or("target zone is unavailable")?;
        match zone.gm_vitals(target.char_id, caller_level, action).await {
            Err(ZoneError::GmPlayer) if target.resident_key() != Some(source) => {}
            result => return result.map_err(|error| zone_failure(caller_level.as_u8(), error)),
        }
    }
}

/// GM-002 `statreset` (Q-1603): NQS-091 at price 0 with no NPC; the free points it left.
async fn reset_stats(
    ctx: &WorldContext<'_>,
    caller: &ZoneSession,
    target: &ZoneSession,
) -> Result<u32, Failure> {
    let caller_level = caller.gm_level();
    loop {
        let source = target.resident_key().ok_or("no such player")?;
        let zone = ctx.world.zone(source).ok_or("target zone is unavailable")?;
        match zone.gm_stat_reset(target.char_id, caller_level).await {
            Err(ZoneError::GmPlayer) if target.resident_key() != Some(source) => {}
            result => return result.map_err(|error| zone_failure(caller_level.as_u8(), error)),
        }
    }
}

fn map<'a>(ctx: &'a WorldContext<'_>, id: ZoneId) -> Result<&'a crate::zone::ZoneMap, &'static str> {
    ctx.data
        .maps
        .get(&id)
        .map(AsRef::as_ref)
        .filter(|_| ctx.world.zones.get(&id).is_some_and(ZoneHandle::available))
        .ok_or("zone is not hosted")
}

/// Where `player` stands, in its event room when it is in one (ROM-004A: a GM's `goto` follows into the room).
fn location(player: &ZoneSession) -> Placement {
    let room = player.resident_key().map(|key| key.room);
    let state = player.state.borrow();
    Placement {
        room,
        zone: state.zone,
        position: state.position,
        heading: state.heading,
    }
}

async fn place(zone: &ZoneHandle, player: &ZoneSession, at: Placement) -> Result<(), String> {
    zone.place_in(player.char_id, at)
        .await
        .map_err(|error| error.to_string())
}
