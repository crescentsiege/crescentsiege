use std::{
    collections::BTreeSet,
    time::{Duration, Instant},
};

use cs_engine::assets::Result;
use cs_formats::{
    table::{RowRef, Value},
    zone_server::{Spawn, SpawnArea},
};
use cs_profile::engine::hud::HudSettings;
use cs_server::{content::ContentCheckReport, data::NpcKind};
use cs_storage::{CharId, GmLevel};
use cs_world::entities::EntityId;
use serde::Serialize;

use super::{Embedded, Live, motion::nearest_monster, paced_frame, uint};
use crate::session::{
    messages::{ClientMessage, ServerMessage},
    skills::SkillPointsReason,
};

const SPAWN_STANDOFF_METRES: f32 = 10.0;
const SPAWN_WAIT: Duration = Duration::from_secs(20);

#[derive(Serialize)]
pub(super) struct CommandResult {
    command: String,
    ok: bool,
    reply: String,
}

#[derive(Serialize)]
pub(super) struct MonsterSpawn {
    zone: u16,
    zone_file: String,
    spawn_index: usize,
    template: u32,
    template_level: u16,
    centre_xz: [f32; 2],
    distance_metres: f32,
}

pub(super) fn monster(
    live: &mut Live<'_>,
    server: &Embedded,
    qualifying_only: bool,
    chosen: &mut Option<MonsterSpawn>,
    prepared: &mut Vec<CommandResult>,
) -> Result<(EntityId, f32)> {
    if !qualifying_only && let Some(target) = nearest_monster(&live.front, |_| true)? {
        return Ok(target);
    }
    let player = live
        .front
        .world_player()
        .ok_or("no world character for preparation")?;
    let [x, _, z] = player.position;
    let zone = player.zone;
    let level = live
        .front
        .hud
        .as_ref()
        .ok_or("no HUD state for preparation")?
        .items
        .player
        .level;
    let max_level = level.max(5);
    let content = server.content();
    let hosted = content
        .hosted_zones
        .get(&zone)
        .ok_or("player zone is not hosted")?;
    let failed_templates = failed_damage_checks(&server.check_content()?)?;
    let qualifies = |id| {
        !failed_templates.contains(&id)
            && content
                .server_data
                .npc(id)
                .is_some_and(|npc| npc.template.kind == NpcKind::Monster && npc.template.level <= max_level)
    };
    if qualifying_only && let Some(target) = nearest_monster(&live.front, qualifies)? {
        return Ok(target);
    }
    let spawn = (0..hosted.data.spawns.len())
        .filter_map(|index| content.server_data.spawn(zone, index))
        .filter(|row| qualifies(row.npc.template.id))
        .filter_map(|row| {
            let [cx, cz] = spawn_centre(row.spawn)?;
            Some(MonsterSpawn {
                zone,
                zone_file: hosted.asset_id.to_string(),
                spawn_index: row.index,
                template: row.npc.template.id,
                template_level: row.npc.template.level,
                centre_xz: [cx, cz],
                distance_metres: (cx - x).hypot(cz - z),
            })
        })
        .min_by(|a, b| a.distance_metres.total_cmp(&b.distance_metres))
        .ok_or_else(|| {
            format!(
                "{}: no spawn of a monster at level {max_level} or lower passing TST-041 damageability",
                hosted.asset_id
            )
        })?;
    let [cx, cz] = spawn.centre_xz;
    let distance = spawn.distance_metres;
    let fraction = if distance > 0.0 {
        (distance - SPAWN_STANDOFF_METRES) / distance
    } else {
        0.0
    };
    let (x, z) = (x + (cx - x) * fraction, z + (cz - z) * fraction);
    let displayed_z = z * f32::from(HudSettings::from_profile(&live.front.content.profile).coords_z_sign);
    let template = spawn.template;
    *chosen = Some(spawn);
    gm(
        live,
        server,
        GmLevel::GameMaster,
        format!("goto {zone} {x} {displayed_z}"),
        prepared,
    )?;

    let deadline = Instant::now() + SPAWN_WAIT;
    loop {
        if let Some(target) = nearest_monster(&live.front, qualifies)? {
            return Ok(target);
        }
        if Instant::now() >= deadline {
            break;
        }
        paced_frame(live)?;
    }
    gm(
        live,
        server,
        GmLevel::GameMaster,
        format!("spawn {template}"),
        prepared,
    )?;
    live.until("a qualifying live monster within 40 m after spawn", |front| {
        nearest_monster(front, qualifies).is_ok_and(|target| target.is_some())
    })?;
    nearest_monster(&live.front, qualifies)?.ok_or_else(|| "spawned monster unavailable".into())
}

fn spawn_centre(spawn: &Spawn) -> Option<[f32; 2]> {
    match spawn.area {
        Some(SpawnArea::Rect {
            rect: [x1, z1, x2, z2],
        }) => Some([x1.midpoint(x2), z1.midpoint(z2)]),
        Some(SpawnArea::Circle { circle: [x, z, _] }) => Some([x, z]),
        None => spawn.position.map(|[x, _, z]| [x, z]),
    }
}

fn failed_damage_checks(report: &ContentCheckReport) -> Result<BTreeSet<u32>> {
    // The server exposes TST-041 through release diagnostics. Use the reported IDs for both
    // errors and warnings, since this step needs a damageable target regardless of severity.
    const PREFIX: &str = "TST-041 damageability: ";
    let mut failed = BTreeSet::new();
    for problem in report.problems.iter().chain(&report.warnings) {
        let Some(details) = problem.message.strip_prefix(PREFIX) else {
            continue;
        };
        if let Some((ids, _)) = details
            .strip_prefix("monster template IDs ")
            .and_then(|group| group.split_once(" ("))
        {
            for id in ids.split(", ") {
                failed.insert(id.parse().map_err(|_| problem.to_string())?);
            }
        } else if let Some((id, _)) = details
            .strip_prefix("monster template ")
            .and_then(|detail| detail.split_once(','))
        {
            failed.insert(id.parse().map_err(|_| problem.to_string())?);
        } else {
            return Err(problem.to_string().into());
        }
    }
    Ok(failed)
}

pub(super) fn skill(
    live: &mut Live<'_>,
    server: &Embedded,
    id: u32,
    prepared: &mut Vec<CommandResult>,
) -> Result<bool> {
    let hud = live.front.hud.as_ref().ok_or("no skill window state")?;
    let player = &hud.items.player;
    let tables = &live.front.content.tables;
    let skill = tables
        .get("skills")
        .and_then(|table| table.get(id))
        .ok_or("speed skill row unavailable")?;
    let page = uint(skill, "page")
        .and_then(|value| u8::try_from(value).ok())
        .unwrap_or(0);
    let required = uint(skill, "required")
        .and_then(|value| u16::try_from(value).ok())
        .unwrap_or(0);
    let skill_classes = classes(skill);
    let allows_skill = |class| skill_classes.is_empty() || skill_classes.contains(&class);
    let assigned = hud.skill_window.point_count(page);
    let needs_points = page != 0 && assigned < required;
    let points_page = tables
        .get("skill_pages")
        .and_then(|table| table.get(u32::from(page)));
    let page_classes = points_page.map(classes).unwrap_or_default();
    let class = if needs_points && !(allows_skill(player.class) && page_classes.contains(&player.class)) {
        page_classes.iter().copied().find(|&class| allows_skill(class))
    } else {
        None
    }
    .or_else(|| {
        skill_classes
            .first()
            .copied()
            .filter(|_| !allows_skill(player.class))
    });
    let min_level = if page == 0
        || (needs_points
            && points_page.is_some_and(|row| matches!(row.get("cap_level"), Some(Value::Bool(true)))))
    {
        required
    } else {
        0
    };
    let level = player.level;
    if let Some(class) = class {
        gm(
            live,
            server,
            GmLevel::Administrator,
            format!("class {class}"),
            prepared,
        )?;
    }
    if level < min_level {
        gm(
            live,
            server,
            GmLevel::GameMaster,
            format!("level {min_level}"),
            prepared,
        )?;
    }
    if needs_points {
        let needed = required - assigned;
        let free = live
            .front
            .hud
            .as_ref()
            .ok_or("no skill window state")?
            .skill_window
            .free_points();
        if free < needed {
            gm(
                live,
                server,
                GmLevel::GameMaster,
                format!("skillpoints {needed}"),
                prepared,
            )?;
        }
        for total in assigned + 1..=required {
            spend(live, page, total, prepared)?;
        }
    }
    Ok(needs_points)
}

fn classes(row: RowRef<'_>) -> Vec<u16> {
    let Some(Value::List(list)) = row.get("classes") else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|value| match value {
            Value::UInt(class) => u16::try_from(*class).ok(),
            _ => None,
        })
        .collect()
}

fn gm(
    live: &mut Live<'_>,
    server: &Embedded,
    privilege: GmLevel,
    command: String,
    prepared: &mut Vec<CommandResult>,
) -> Result<()> {
    let player = live
        .front
        .world_player()
        .ok_or("no world character for preparation")?;
    let (zone, character) = (player.zone, CharId(player.character.summary.id));
    if !server.set_character_gm_level(zone, character, privilege) {
        return record(
            prepared,
            command,
            Err("could not grant GM privileges to the smoke character".into()),
        );
    }
    let result = (|| -> Result<_> {
        live.front.send_world(ClientMessage::GmCommand {
            line: command.clone(),
        })?;
        live.link.borrow_mut().gm_result()
    })();
    let restored = server.set_character_gm_level(zone, character, GmLevel::Player);
    record(prepared, command, result)?;
    if !restored {
        return Err("could not restore the smoke character's player privileges".into());
    }
    live.step()
}

fn spend(live: &mut Live<'_>, page: u8, expected: u16, prepared: &mut Vec<CommandResult>) -> Result<()> {
    let command = format!("SkillPointSpend page {page} +1");
    let result = (|| -> Result<_> {
        // The skill window learns page-gated skills by spending one point per request.
        live.front
            .send_world(ClientMessage::SkillPointSpend { page, points: 1 })?;
        let mut reply = None;
        live.link.borrow_mut().wait_for_world(&command, |message| {
            if let ServerMessage::SkillPoints { reason, free, pages } = message
                && matches!(reason, SkillPointsReason::Spend | SkillPointsReason::Refused)
            {
                let total = pages
                    .iter()
                    .find(|entry| entry.page == page)
                    .map_or(0, |entry| entry.points);
                reply = Some((
                    *reason == SkillPointsReason::Spend && total == expected,
                    format!("SkillPoints {reason:?}, page {page}: {total}, free: {free}"),
                ));
            }
            Ok(reply.is_some())
        })?;
        reply.ok_or_else(|| "no SkillPoints reply".into())
    })();
    record(prepared, command, result)?;
    live.step()
}

fn record(prepared: &mut Vec<CommandResult>, command: String, result: Result<(bool, String)>) -> Result<()> {
    let (ok, reply) = result.unwrap_or_else(|error| (false, error.to_string()));
    let error = (!ok).then(|| format!("{command}: {reply}"));
    prepared.push(CommandResult { command, ok, reply });
    match error {
        Some(error) => Err(error.into()),
        None => Ok(()),
    }
}
