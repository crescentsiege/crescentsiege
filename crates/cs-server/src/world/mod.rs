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

#[derive(Debug, PartialEq)]
struct Start {
    zone: ZoneId,
    position: Option<[f32; 2]>,
}

/// CHA-011: each nation's start from `characters.start`.
fn starts(profile: &cs_profile::Profile) -> BTreeMap<u8, Start> {
    profile
        .list("characters.start")
        .into_iter()
        .flatten()
        .filter_map(start)
        .collect()
}

/// One `characters.start` row; its `position` is metres, integer or float alike (Q-1841).
fn start(row: &ProfileValue) -> Option<(u8, Start)> {
    let ProfileValue::Record(fields) = row else {
        return None;
    };
    let (ProfileValue::Int(nation), ProfileValue::Int(zone)) = (fields.get("nation")?, fields.get("zone")?)
    else {
        return None;
    };
    let position = fields
        .get("position")
        .and_then(crate::content::metres::metres_list);
    Some((
        u8::try_from(*nation).ok()?,
        Start {
            zone: ZoneId::try_from(*zone).ok()?,
            position,
        },
    ))
}

impl WorldData {
    pub(crate) fn load(
        content: &ContentBundle,
        config: &ServerConfig,
        storage: cs_storage::StorageHandle,
        database: std::path::PathBuf,
    ) -> Result<Self, ContentError> {
        let starts = starts(&content.profile);
        let combat_delay = content
            .profile
            .int("logout.combat_delay")
            .and_then(|seconds| u64::try_from(seconds).ok())
            .map_or(Duration::ZERO, Duration::from_secs);
        let wars = Arc::new(crate::war::Wars::new(content, config)?);
        let mut stats = Stats::load(content)?;
        stats.set_wars(&wars);
        let stats = Arc::new(stats);
        let maps = Arc::new(zone::load(content)?);
        // SVD-010: room spawns no event names.
        crate::event_rooms::warn_unused_room_spawns(
            &maps,
            &crate::event_rooms::events::event_zones(&crate::event_rooms::events::load(&content.profile)),
        );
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
            maps,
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
        // SVD-012 (Q-2007, Q-2014): a spawn with `id_index` takes 10000 + those indexes; the other
        // start-up copies take the next indexes above every one the release gives, in the release's
        // zone order (zone ids ascending), each zone's in file order, whatever order the zones
        // start in.
        let fixed_end = self
            .maps
            .values()
            .flat_map(|map| map.server.data.spawns.iter())
            .filter_map(|row| row.id_index?.checked_add(u32::from(row.count)))
            .max()
            .unwrap_or(0);
        population
            .reserve_initial_npcs(
                fixed_end,
                self.maps.keys().map(|&id| {
                    let count = self
                        .simulation
                        .data
                        .spawns(id)
                        .filter(|spawn| spawn.spawn.id_index.is_none())
                        .map(|spawn| u32::from(spawn.spawn.count))
                        .sum::<u32>();
                    (id, count)
                }),
            )
            .ok_or(ZoneError::EntityIds)?;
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
        Some(player) => player.resident_key().and_then(|zone| world.zone(zone)),
        None => world.zones.values().next().cloned(),
    }
    .ok_or("event zone is unavailable")?;
    actor
        .run_event_set(character.map(|player| player.char_id), event)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(characters: &str) -> cs_profile::Profile {
        let source = cs_profile::MemorySource::new()
            .with(
                cs_profile::MANIFEST_ID,
                "name='test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['characters']",
            )
            .with("profile/characters.toml", characters);
        cs_profile::Profile::load(
            &source,
            &cs_profile::engine::profile_schema().unwrap(),
            &cs_profile::engine::engine_tables().unwrap(),
        )
        .unwrap()
    }

    fn row(position: Option<Vec<ProfileValue>>) -> ProfileValue {
        let mut fields = BTreeMap::from([("nation".to_owned(), 1.into()), ("zone".to_owned(), 21.into())]);
        if let Some(position) = position {
            fields.insert("position".to_owned(), ProfileValue::List(position));
        }
        ProfileValue::Record(fields)
    }

    /// CHA-011 (Q-1841): a start `position` is metres as TOML numbers, integer or float alike in any mix, and
    /// each sets the nation's start point; a pair that is not two numbers leaves the point unset, so the zone's
    /// own start applies.
    #[test]
    fn cha_011_q_1841_start_positions_take_integer_float_and_mixed_metres() {
        let start_at = |position| Start { zone: 21, position };
        let int = ProfileValue::Int;
        let float = ProfileValue::Float;
        for (position, expected) in [
            (vec![int(817), int(-511)], Some([817.0, -511.0])),
            (vec![float(817.5), float(-511.25)], Some([817.5, -511.25])),
            (vec![int(817), float(-511.25)], Some([817.0, -511.25])),
            (vec![float(817.5), int(-511)], Some([817.5, -511.0])),
            (vec!["817".into(), "-511".into()], None),
            (vec![int(817), "-511".into()], None),
            (vec![ProfileValue::Bool(true), float(1.0)], None),
            (vec![int(817)], None),
        ] {
            assert_eq!(
                start(&row(Some(position.clone()))),
                Some((1, start_at(expected))),
                "{position:?}"
            );
        }
        assert_eq!(start(&row(None)), Some((1, start_at(None))));

        let loaded = starts(&profile(
            "start = [{ nation = 1, zone = 21, position = [817, -511] }, \
             { nation = 2, zone = 21, position = [817.5, -511.25] }, \
             { nation = 3, zone = 21, position = [817, -511.25] }, { nation = 4, zone = 21 }]",
        ));
        assert_eq!(
            loaded,
            BTreeMap::from([
                (1, start_at(Some([817.0, -511.0]))),
                (2, start_at(Some([817.5, -511.25]))),
                (3, start_at(Some([817.0, -511.25]))),
                (4, start_at(None)),
            ])
        );
    }
}
