//! World entry, profile-bound characters and their transition into a zone.
pub(crate) mod board;
mod characters;
pub(crate) mod party;
mod ruler_requests;
pub(crate) mod schedules;
mod session;
mod stats;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use cs_profile::ProfileValue;
use cs_storage::{CharacterState, WorldId, ZoneId};

use crate::config::ServerConfig;
use crate::content::{ContentBundle, ContentError};
use crate::zone::{self, Population, Simulation, ZoneError, ZoneMaps, ZoneSupervisor, Zones};
use crate::{chat, clock};

pub(crate) use self::characters::{CharacterError, Characters};
pub(crate) use self::session::{WorldContext, WorldSession};
pub(crate) use self::stats::{CharacterView, Stats, experience_at_percent, level_rows, per_level};

pub(crate) struct WorldData {
    pub(crate) item_log: crate::gm::ItemLogReader,
    pub(crate) characters: Characters,
    pub(crate) stats: Arc<Stats>,
    pub(crate) combat_delay: Duration,
    pub(crate) chat: chat::Settings,
    pub(crate) clock: clock::Settings,
    pub(crate) schedule_rows: Option<Arc<cs_formats::table::Table>>,
    pub(crate) script_log_days: i64,
    /// OPS-033: `social.pending_days`, how long a `social_pending` row waits for its character.
    pub(crate) social_pending_days: i64,
    pub(crate) maps: Arc<ZoneMaps>,
    pub(crate) simulation: Arc<Simulation>,
    /// GM-002 (Q-1350): `hud.coords.z_sign`, the sign of z as the HUD shows it (specs/29 HUD-013).
    pub(crate) z_sign: f32,
    /// ACC-006, GM-010: where a GM's ban tells the account's sessions to check it; set when the
    /// network starts.
    pub(crate) bans: Option<tokio::sync::broadcast::Sender<crate::login::BanEvent>>,
    starts: BTreeMap<u8, Start>,
}

/// The profile's displayed z sign: -1 mirrors z; the schema allows only -1 and 1.
fn z_sign(profile: &cs_profile::Profile) -> f32 {
    if profile.int("hud.coords.z_sign") == Some(-1) {
        -1.0
    } else {
        1.0
    }
}

struct Start {
    zone: ZoneId,
    position: Option<[f32; 2]>,
}

impl WorldData {
    pub(crate) fn load(
        content: &ContentBundle,
        config: &ServerConfig,
        storage: cs_storage::StorageHandle,
        database: std::path::PathBuf,
    ) -> Result<Self, ContentError> {
        let starts = content
            .profile
            .list("characters.start")
            .into_iter()
            .flatten()
            .filter_map(|row| {
                let ProfileValue::Record(fields) = row else {
                    return None;
                };
                let (ProfileValue::Int(nation), ProfileValue::Int(zone)) =
                    (fields.get("nation")?, fields.get("zone")?)
                else {
                    return None;
                };
                let position = match fields.get("position") {
                    Some(ProfileValue::List(points)) => match points.as_slice() {
                        [ProfileValue::Float(x), ProfileValue::Float(z)] => Some([*x as f32, *z as f32]),
                        _ => None,
                    },
                    _ => None,
                };
                Some((
                    u8::try_from(*nation).ok()?,
                    Start {
                        zone: ZoneId::try_from(*zone).ok()?,
                        position,
                    },
                ))
            })
            .collect();
        let combat_delay = content
            .profile
            .int("logout.combat_delay")
            .and_then(|seconds| u64::try_from(seconds).ok())
            .map_or(Duration::ZERO, Duration::from_secs);
        let wars = Arc::new(crate::war::Wars::new(content, config)?);
        let mut stats = Stats::load(content)?;
        stats.set_wars(&wars);
        let stats = Arc::new(stats);
        Ok(Self {
            item_log: crate::gm::ItemLogReader::new(database),
            characters: Characters::new(content),
            stats: stats.clone(),
            combat_delay,
            chat: chat::Settings::from_profile(&content.profile),
            clock: clock::Settings::load(content)?,
            schedule_rows: content.tables.get("schedules").cloned(),
            script_log_days: content.profile.int("events.log_days").unwrap_or(90),
            social_pending_days: content.profile.int("social.pending_days").unwrap_or(30),
            maps: Arc::new(zone::load(content)?),
            simulation: Arc::new(Simulation::new(content, config, stats, wars, storage)?),
            z_sign: z_sign(&content.profile),
            bans: None,
            starts,
        })
    }

    /// Size the default entry queue for both players and startup NPCs.
    pub(crate) fn max_startup_npcs(&self) -> usize {
        self.maps
            .keys()
            .map(|&id| {
                self.simulation
                    .data
                    .spawns(id)
                    .map(|spawn| usize::from(spawn.spawn.count))
                    .sum::<usize>()
                    + crate::war::gated_spawn_count(self.maps.get(&id))
            })
            .max()
            .unwrap_or(0)
    }

    pub(crate) fn start_zones(
        &self,
        world: WorldId,
        population: &Arc<Population>,
        clock: &Arc<clock::WorldClock>,
        supervisor: &mut ZoneSupervisor,
    ) -> Result<Zones, ZoneError> {
        self.maps
            .iter()
            .map(|(&id, map)| {
                supervisor
                    .start(
                        world,
                        map.clone(),
                        population.clone(),
                        clock.clone(),
                        self.simulation.clone(),
                        self.maps.clone(),
                    )
                    .map(|handle| (id, handle))
            })
            .collect()
    }

    pub(crate) fn start_zone(&self, nation: u8, zones: &Zones) -> Option<ZoneId> {
        self.start(nation, zones).map(|(zone, _)| zone)
    }

    fn start(&self, nation: u8, zones: &Zones) -> Option<(ZoneId, Option<[f32; 2]>)> {
        if let Some(start) = self
            .starts
            .get(&nation)
            .filter(|start| zones.get(&start.zone).is_some_and(zone::ZoneHandle::available))
        {
            return Some((start.zone, start.position));
        }
        zones
            .iter()
            .find(|(_, zone)| zone.available())
            .map(|(&id, _)| (id, None))
    }

    /// Place a new character or repair unusable persisted coordinates (CHA-011).
    pub(crate) fn place(&self, nation: u8, saved: &mut CharacterState, zones: &Zones) -> Option<bool> {
        if let Some(corrected) = self
            .maps
            .get(&saved.zone)
            .filter(|_| zones.get(&saved.zone).is_some_and(zone::ZoneHandle::available))
            .and_then(|map| map.correct_arrival(saved.position, saved.heading))
        {
            let changed = saved.position != corrected;
            if changed {
                tracing::debug!(
                    zone = saved.zone,
                    from = ?saved.position,
                    to = ?corrected,
                    "arrival check moved the saved position (ZON-050)"
                );
            }
            saved.position = corrected;
            return Some(changed);
        }
        tracing::debug!(
            zone = saved.zone,
            position = ?saved.position,
            "saved position unusable; placing at the nation's start (CHA-011)"
        );

        let (zone, position) = self.start(nation, zones)?;
        let map = self.maps.get(&zone)?;
        let start = &map.server.data.start;
        let (position, heading) = position
            .and_then(|[x, z]| map.arrival([x, 0.0, z], 0.0).map(|position| (position, 0.0)))
            .or_else(|| {
                map.arrival(start.position, start.heading)
                    .map(|position| (position, start.heading))
            })?;
        tracing::debug!(zone, ?position, heading, "placed at the start");
        saved.zone = zone;
        saved.position = position;
        saved.heading = heading;
        Some(true)
    }
}

/// The scheduled entry point has no character or zone. A GM may supply a character.
pub(crate) async fn run_event_set(
    world: &crate::net::HostedWorld,
    character: Option<&crate::zone::ZoneSession>,
    event: u32,
) -> Result<&'static str, &'static str> {
    let actor = match character {
        Some(player) => player.resident_zone().and_then(|zone| world.zones.get(&zone)),
        None => world.zones.values().next(),
    }
    .ok_or("event zone is unavailable")?;
    actor
        .run_event_set(character.map(|player| player.char_id), event)
        .await
}
