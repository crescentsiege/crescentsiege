//! Package-backed CPU world assembly for ZON-090 through ZON-092.

use std::{collections::BTreeMap, sync::Arc};

use cs_formats::{
    effect, environment as format_env, shape::ShapeAsset, terrain as format_terrain, zone as format_zone,
};
use cs_profile::{Profile, ProfileSource};
use glam::{Vec2, Vec3};

use crate::collision::{CellKind, CollisionSettings, Face, Grid, MainCell, ZoneCollision};
use crate::environment::{self, Environment, PresentationRandom, WeatherState};
use crate::terrain::{Terrain, TerrainSettings};
use crate::zone::{AreaEvent, AreaSettings, AreaState, ZoneRow, Zones, ZonesError};

type Cause = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("world asset {id}: {source}")]
    Asset { id: String, source: Cause },
    #[error(transparent)]
    Environment(#[from] environment::Error),
    #[error(transparent)]
    CollisionProfile(#[from] crate::collision::ProfileSettingError),
}

fn asset<T, E: Into<Cause>>(id: &str, result: Result<T, E>) -> Result<T, Error> {
    result.map_err(|source| Error::Asset {
        id: id.to_owned(),
        source: source.into(),
    })
}

/// The package adapter checks the declared kind and verifies the bytes being read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetKind {
    Zone,
    Terrain,
    Environment,
    Shape,
    Effect,
}

pub fn zone_table(profile: &Profile, source: &dyn ProfileSource) -> Result<Zones, ZonesError> {
    Zones::open_from(
        profile.tables(),
        source,
        environment::ClockSettings::from_profile(profile).day_length,
    )
}

/// Resolve the row's preload list in file order, even for a retained world.
pub fn preload(row: &ZoneRow<'_>, mut load: impl FnMut(&str) -> Result<(), Cause>) -> Result<(), Error> {
    for id in row.preload.iter() {
        asset(id, load(id))?;
    }
    Ok(())
}

/// Decoded map assets. Rendering can take ownership of the terrain and shape data.
#[derive(Debug)]
pub struct ZoneAssets {
    pub zone: format_zone::Zone,
    pub terrain: Terrain,
    pub shapes: BTreeMap<String, ShapeAsset>,
    pub object_effects: BTreeMap<String, Arc<effect::Effect>>,
    pub collision: ZoneCollision,
    pub collision_settings: CollisionSettings,
}

impl ZoneAssets {
    pub fn load(
        row: &ZoneRow<'_>,
        profile: &Profile,
        mut read: impl FnMut(&str, AssetKind) -> Result<Vec<u8>, Cause>,
    ) -> Result<Self, Error> {
        let bytes = asset(row.zone, read(row.zone, AssetKind::Zone))?;
        let zone = asset(row.zone, format_zone::Zone::from_slice(&bytes))?;
        let id = &zone.header.terrain;
        let bytes = asset(id, read(id, AssetKind::Terrain))?;
        let terrain = asset(id, format_terrain::read(&bytes))?;
        let terrain = asset(id, Terrain::new(terrain, TerrainSettings::from_profile(profile)))?;

        let mut shapes = BTreeMap::new();
        for id in zone
            .shapes
            .iter()
            .chain(zone.birds.iter().map(|bird| &bird.shape))
        {
            if !shapes.contains_key(id) {
                let bytes = asset(id, read(id, AssetKind::Shape))?;
                shapes.insert(id.clone(), asset(id, ShapeAsset::from_slice(&bytes))?);
            }
        }
        let mut object_effects = BTreeMap::new();
        for placement in &zone.object_effects {
            let id = &placement.effect;
            if !object_effects.contains_key(id) {
                let bytes = asset(id, read(id, AssetKind::Effect))?;
                object_effects.insert(id.clone(), Arc::new(asset(id, effect::read(&bytes))?));
            }
        }
        Ok(Self {
            collision: map_collision(&zone),
            collision_settings: CollisionSettings::from_profile(profile)?,
            zone,
            terrain,
            shapes,
            object_effects,
        })
    }
}

/// Maps a validated zone's collision sections without loading its presentation assets.
pub fn map_collision(zone: &format_zone::Zone) -> ZoneCollision {
    let header = &zone.header;
    let count = usize::from(header.sub_cells_per_cell).pow(2);
    let mut lists = zone.grid.lists.iter();
    let mut arrival_lists = zone.arrival.as_ref().map(|arrival| arrival.lists.iter());
    let face = |face: &format_zone::Face| Face {
        vertices: face.vertices.map(Vec3::from_array),
        flags: (u8::from(face.wall) * Face::WALL) | (u8::from(face.arrival) * Face::ARRIVAL),
    };
    ZoneCollision {
        grid: Grid {
            origin: Vec2::from_array(header.grid_origin),
            sub_cell_size: header.sub_cell_size,
            sub_cells_per_cell: header.sub_cells_per_cell,
            cells_x: header.cells_x,
            cells_z: header.cells_z,
        },
        ray_top: header.ray_top,
        cells: zone
            .grid
            .cell_types
            .iter()
            .map(|kind| {
                let (kind, list_count) = match kind {
                    format_zone::CellType::Absent => (CellKind::Absent, 0),
                    format_zone::CellType::Normal => (CellKind::Normal, count),
                    format_zone::CellType::NoCamera => (CellKind::NoCamera, count),
                };
                MainCell {
                    kind,
                    face_lists: lists.by_ref().take(list_count).map(<[u32]>::to_vec).collect(),
                    arrival_face_lists: arrival_lists.as_mut().map_or_else(Vec::new, |lists| {
                        lists.by_ref().take(list_count).map(<[u32]>::to_vec).collect()
                    }),
                }
            })
            .collect(),
        faces: zone.faces.iter().map(face).collect(),
        arrival_faces: zone
            .arrival
            .as_ref()
            .map(|arrival| arrival.faces.iter().map(face).collect()),
    }
}

/// Event transitions and sound-set membership. The caller chooses how to consume events.
#[derive(Debug)]
pub struct Areas {
    event: AreaState,
    settings: AreaSettings,
    pub sound_sets: Vec<u16>,
}

impl Areas {
    pub fn new(settings: AreaSettings) -> Self {
        Self {
            event: AreaState::default(),
            settings,
            sound_sets: Vec::new(),
        }
    }

    pub fn update<'a>(&mut self, zone: &'a format_zone::Zone, eye: Vec3, emit: impl FnMut(AreaEvent<'a>)) {
        let point = [eye.x, eye.z];
        self.event.update(&zone.areas, point, self.settings, emit);
        self.sound_sets.clear();
        self.sound_sets.extend(
            zone.sound_areas
                .iter()
                .filter(|area| area.rect.contains(point))
                .map(|area| area.set),
        );
    }
}

/// An environment decoded against the effective profile's game day.
#[derive(Debug)]
pub struct EnvironmentAsset {
    pub data: format_env::Environment,
    pub settings: environment::Settings,
}

impl EnvironmentAsset {
    pub fn load(
        row: &ZoneRow<'_>,
        profile: &Profile,
        mut read: impl FnMut(&str, AssetKind) -> Result<Vec<u8>, Cause>,
    ) -> Result<Self, Error> {
        let id = row.environment;
        let settings = environment::Settings::from_profile(profile);
        let bytes = asset(id, read(id, AssetKind::Environment))?;
        let data = asset(id, format_env::parse(id, &bytes, settings.clock.day_length))?;
        Ok(Self { data, settings })
    }
}

#[derive(Debug)]
pub struct WorldEnvironment {
    pub runtime: Environment,
    pub day_length: u32,
    pub presets: Vec<format_env::Preset>,
    pub base: WeatherState,
    random: PresentationRandom,
    requested_weather: WeatherState,
    weather_lock: Option<u8>,
}

impl WorldEnvironment {
    pub fn load(
        asset: EnvironmentAsset,
        row: &ZoneRow<'_>,
        camera: environment::Camera,
        previous: Option<&Self>,
        seed: u64,
    ) -> Result<Self, Error> {
        let mut random = previous.map_or_else(|| PresentationRandom::new(seed), |old| old.random.clone());
        let presets = asset.data.weather.presets.clone();
        let mut runtime = Environment::load(
            asset.data,
            asset.settings,
            0.0,
            row.environment_holds(),
            None,
            camera,
            &mut random,
        )?;
        if let Some(previous) = previous {
            runtime.carry_visibility(previous.runtime.visibility());
        }
        let base = runtime.weather();
        let mut state = Self {
            runtime,
            day_length: asset.settings.clock.day_length,
            presets,
            base,
            random,
            requested_weather: base,
            weather_lock: row.weather_lock,
        };
        if row.weather_lock.is_some() {
            state.set_weather(base)?;
        }
        Ok(state)
    }

    pub fn change_row(&mut self, row: &ZoneRow<'_>) -> Result<(), Error> {
        self.runtime.change_zone(row.environment_holds())?;
        if self.weather_lock != row.weather_lock {
            self.runtime
                .receive_weather(self.requested_weather, &mut self.random)?;
            self.weather_lock = row.weather_lock;
        }
        Ok(())
    }

    /// ENV-003: stores the server's date, sets its time and applies its weather (ENV-070). The
    /// weather is kept as requested, so a later row with another `weather_lock` sees it again.
    pub fn receive_server_time(&mut self, server: environment::ServerTime) -> Result<(), Error> {
        self.runtime.receive_server_time(server, &mut self.random)?;
        self.requested_weather = server.weather;
        Ok(())
    }

    /// ENV-004: sets the time and date of a server time received before this environment
    /// loaded, keeping the weather the load gave it.
    pub fn set_server_clock(&mut self, game_time: f64, date: environment::Date) -> Result<(), Error> {
        self.runtime.set_server_clock(game_time, date)?;
        Ok(())
    }

    pub fn set_weather(&mut self, weather: WeatherState) -> Result<(), Error> {
        self.runtime.receive_weather(weather, &mut self.random)?;
        self.requested_weather = weather;
        Ok(())
    }

    /// Keep the underlying requested preset when changing intensity under a row's weather lock.
    pub fn set_weather_intensity(&mut self, intensity: f32) -> Result<(), Error> {
        self.set_weather(WeatherState {
            intensity,
            ..self.requested_weather
        })
    }

    /// How many random words the environment's presentation has drawn.
    pub fn random_draws(&self) -> u64 {
        self.random.draws()
    }

    pub fn advance(&mut self, now: f64, camera: environment::Camera) -> Result<(), Error> {
        self.advance_with_weather_sounds(now, camera, |_| {})
    }

    pub fn advance_with_weather_sounds(
        &mut self,
        now: f64,
        camera: environment::Camera,
        sound: impl FnMut(environment::WeatherSound),
    ) -> Result<(), Error> {
        self.runtime.advance(now, camera, &mut self.random)?;
        self.runtime.drain_weather_sounds().for_each(sound);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
