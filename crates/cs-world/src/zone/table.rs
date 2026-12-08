use cs_formats::{
    table::{BindError, Elems, EnumIndex, Nullable, Str},
    typed_table,
};
use cs_profile::{EffectiveTables, ProfileSource, TableOpenError, compiled_table_id, engine::zone::ZONES};

use crate::environment::{Date, ZoneHolds};

typed_table! {
    pub struct Zones => ZoneRow {
        id: u32 = "id",
        name: Str = "name",
        label: Str = "label",
        area_effect_filter: bool = "area_effect_filter",
        zone: Str = "zone",
        environment: Str = "environment",
        server: Nullable<Str> = "server",
        minimap: Nullable<Str> = "minimap",
        view_factor: f32 = "view_factor",
        sun_hour: Nullable<u8> = "sun_hour",
        clock_lock: Nullable<u32> = "clock_lock",
        clock_lock_date: Nullable<Elems<u64>> = "clock_lock_date",
        weather_lock: Nullable<u8> = "weather_lock",
        minimap_other_nations: bool = "minimap_other_nations",
        name_distance: f32 = "name_distance",
        name_ranked_unlimited: bool = "name_ranked_unlimited",
        npc_collision: EnumIndex = "npc_collision",
        music_town: Nullable<u32> = "music_town",
        music_battle: Elems<u32> = "music_battle",
        preload: Elems<Str> = "preload",
        arrival_notice: bool = "arrival_notice",
        arrival_warp_list_only: bool = "arrival_warp_list_only",
        room_titles_readable: bool = "room_titles_readable",
        home_nation: u8 = "home_nation",
        hostility: Nullable<u8> = "hostility",
        trade_other_nations: bool = "trade_other_nations",
        talk_other_nations: bool = "talk_other_nations",
        tax_nation: u8 = "tax_nation",
        tax_castle: u8 = "tax_castle",
        tax_town: u8 = "tax_town",
        vote_picture: Nullable<Str> = "vote_picture",
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ZonesError {
    #[error(transparent)]
    Open(#[from] TableOpenError),
    #[error("zones: {0}")]
    Columns(#[from] BindError),
    #[error(
        "{file}: row key {id}, column clock_lock: {seconds} must be below the game day length {day_length}"
    )]
    ClockLock {
        file: String,
        id: u32,
        seconds: u32,
        day_length: u32,
    },
    #[error("{file}: row key {id}, column {missing}: required when {present} is set")]
    ClockLockPair {
        file: String,
        id: u32,
        missing: &'static str,
        present: &'static str,
    },
    #[error(
        "{file}: row key {id}, column clock_lock_date: expected [year, month, day] with u16 month and day"
    )]
    ClockLockDate { file: String, id: u32 },
}

impl Zones {
    pub fn open(tables: &EffectiveTables, bytes: &[u8], day_length: u32) -> Result<Self, ZonesError> {
        Self::with_day_length(Self::bind(tables.open(ZONES, bytes)?)?, day_length)
    }

    pub fn open_from(
        tables: &EffectiveTables,
        source: &dyn ProfileSource,
        day_length: u32,
    ) -> Result<Self, ZonesError> {
        Self::with_day_length(Self::bind(tables.open_from(source, ZONES)?)?, day_length)
    }

    fn with_day_length(zones: Self, day_length: u32) -> Result<Self, ZonesError> {
        for row in zones.iter() {
            let missing = match (row.clock_lock, row.clock_lock_date) {
                (Some(_), None) => Some(("clock_lock_date", "clock_lock")),
                (None, Some(_)) => Some(("clock_lock", "clock_lock_date")),
                _ => None,
            };
            if let Some((missing, present)) = missing {
                return Err(ZonesError::ClockLockPair {
                    file: compiled_table_id(ZONES),
                    id: row.id,
                    missing,
                    present,
                });
            }
            if row.clock_lock_date.is_some() && row.locked_date().is_none() {
                return Err(ZonesError::ClockLockDate {
                    file: compiled_table_id(ZONES),
                    id: row.id,
                });
            }
            if let Some(seconds) = row.clock_lock
                && seconds >= day_length
            {
                return Err(ZonesError::ClockLock {
                    file: compiled_table_id(ZONES),
                    id: row.id,
                    seconds,
                    day_length,
                });
            }
        }
        Ok(zones)
    }
}

impl ZoneRow<'_> {
    fn locked_date(&self) -> Option<Date> {
        let values = self.clock_lock_date?;
        Some(Date {
            year: values.get(0)?,
            month: u16::try_from(values.get(1)?).ok()?,
            day: u16::try_from(values.get(2)?).ok()?,
        })
    }

    pub fn environment_holds(&self) -> ZoneHolds {
        ZoneHolds {
            sun_hour: self.sun_hour.map(f64::from),
            clock_lock: self.clock_lock.map(f64::from),
            clock_lock_date: self.locked_date(),
            weather_lock: self.weather_lock,
        }
    }

    /// A row change can retain the loaded world when both asset IDs match (ZON-011).
    pub fn shares_world_with(&self, other: &ZoneRow<'_>) -> bool {
        self.zone == other.zone && self.environment == other.environment
    }
}
