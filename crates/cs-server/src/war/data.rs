//! Runtime data from the C6 bindings (WAR-001 to WAR-006).

use std::{collections::BTreeMap, sync::Arc, time::Duration};

use cs_formats::table::{KeyRef, RowRef, Table, Value};
use cs_profile::ProfileValue as V;
use cs_storage::ZoneId;
use serde::Deserialize;

use crate::content::{ContentBundle, ContentError};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    Nation,
    Event,
    Siege,
}

#[derive(Clone, Debug, Deserialize)]
pub(super) struct Definition {
    pub id: u16,
    pub name: String,
    pub kind: Kind,
    pub zones: Vec<ZoneId>,
    pub nations: Vec<u8>,
    pub min_level: u16,
    pub max_level: u16,
    pub cap: u16,
    pub max_minutes: u32,
    pub hostility: Option<u8>,
    #[serde(default)]
    pub victory: Vec<super::victory::Victory>,
    #[serde(default = "default_captures")]
    pub captures_needed: u16,
    #[serde(default)]
    pub hold_points: u32,
    #[serde(default = "default_close")]
    pub close_on_victory: bool,
    #[serde(default)]
    pub reward_min_seconds: u32,
    #[serde(default)]
    pub reward_online: bool,
    #[serde(default)]
    pub commanders: u8,
    pub commanders_after: Option<u32>,
    pub closing: Vec<Step>,
    #[serde(default)]
    pub steps: Vec<Step>,
    pub waves_after: Option<u32>,
    pub clear_on_open: Vec<ZoneId>,
    pub crossings: Vec<Crossing>,
    pub count_interval: f64,
    pub show_counts: bool,
    pub timer: Option<Timer>,
    pub notices: BTreeMap<String, Notice>,
    pub joinable: bool,
    pub arrival_protect: u8,
}

fn default_captures() -> u16 {
    4
}

fn default_close() -> bool {
    true
}

impl Definition {
    pub fn interval(&self) -> Duration {
        Duration::from_secs_f64(self.count_interval)
    }

    pub fn waves_due(&self, opened: i64) -> Option<i64> {
        self.waves_after
            .map(|delay| opened.saturating_add(i64::from(delay)))
    }
}

#[derive(Clone, Debug, Deserialize)]
pub(super) struct Step {
    pub at: u16,
    pub action: Action,
    pub text: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Action {
    Decide,
    Announce,
    AnnounceZone,
    AnnounceResult,
    Rewards,
    Demote,
    Banish,
    Despawn,
    End,
    Waves,
    Gather,
}

#[derive(Clone, Debug, Deserialize)]
pub(super) struct Crossing {
    pub home: u8,
    pub opens_on: String,
    #[serde(default)]
    pub from: Vec<ZoneId>,
}

#[derive(Clone, Debug, Deserialize)]
pub(super) struct Timer {
    pub kind: u16,
    pub slot: u8,
    pub zones: Vec<ZoneId>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub(super) enum Notice {
    Text(String),
    WithKind { text: String, kind: String },
}

#[derive(Default)]
pub(super) struct Data {
    pub definitions: BTreeMap<u16, Definition>,
    pub voted_definitions: BTreeMap<ZoneId, Definition>,
    pub zones: BTreeMap<ZoneId, Zone>,
    pub homes: BTreeMap<u8, Vec<Home>>,
    pub nations: BTreeMap<u8, String>,
    pub objectives: BTreeMap<u16, BTreeMap<u8, Objective>>,
    pub waves: BTreeMap<u16, Vec<Wave>>,
    pub wave_budget: super::waves::Budget,
    pub results_kept: u16,
    pub homes_closed: bool,
    pub notice_kind: String,
    pub objective_notice_kinds: Vec<String>,
    pub objective_kind: String,
    pub points: super::points::Points,
    pub command: super::commanders::Settings,
    pub castles: super::castles::Settings,
    pub cloaks: super::cloaks::Settings,
    pub board: super::board::Settings,
    pub battles: super::battles::Settings,
    pub rulers: super::rulers::Settings,
    pub arenas: super::arenas::Settings,
    pub duels: super::duels::Settings,
    pub reports: super::reports::Settings,
    pub questions: super::questions::Settings,
    #[cfg(feature = "test-hooks")]
    pub ruler_title: u16,
    pub hostility: Option<Arc<Table>>,
    pub areas: Option<Arc<Table>>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Wave {
    pub id: u32,
    pub at: u32,
    pub zone: Option<ZoneId>,
    pub template: u32,
    pub count: u16,
    pub centre: [f32; 2],
    pub range: f32,
    pub stage: u16,
}

impl Wave {
    fn load(row: RowRef<'_>) -> Option<Self> {
        let float = |name| match row.get(name) {
            Some(Value::F32(value)) => Some(value),
            _ => None,
        };
        Some(Self {
            id: key(row)?,
            at: uint(row, "at")?,
            zone: uint(row, "zone"),
            template: uint(row, "template")?,
            count: uint(row, "count")?,
            centre: [float("x")?, float("z")?],
            range: float("range")?,
            stage: uint(row, "stage")?,
        })
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Zone {
    pub home: u8,
    pub hostility: Option<u8>,
    pub trade: bool,
    pub talk: bool,
    pub tax_castle: u8,
    pub tax_town: u8,
    pub tax_nation: u8,
}

#[derive(Clone, Copy)]
pub(super) struct Home {
    pub zone: ZoneId,
    pub area: [f32; 4],
    pub heading: f32,
}

#[derive(Debug)]
pub(super) struct Objective {
    pub id: u32,
    pub zone: ZoneId,
    pub link: u32,
    pub kind: ObjectiveKind,
    pub destroy: Destroy,
    pub name: Option<String>,
    pub notice: Option<String>,
    pub owner: u8,
    pub points: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ObjectiveKind {
    Keeper,
    Monument,
    Flag,
    Lever,
    Gate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Destroy {
    Count,
    Capture,
    OpenCrossing,
    None,
}

impl Objective {
    fn load(row: RowRef<'_>) -> Option<Self> {
        let kind = match string(row, "kind")?.as_str() {
            "keeper" => ObjectiveKind::Keeper,
            "monument" => ObjectiveKind::Monument,
            "flag" => ObjectiveKind::Flag,
            "lever" => ObjectiveKind::Lever,
            "gate" => ObjectiveKind::Gate,
            _ => return None,
        };
        let destroy = match string(row, "on_destroy").as_deref() {
            Some("capture") => Destroy::Capture,
            Some("open_crossing") => Destroy::OpenCrossing,
            Some("none") => Destroy::None,
            _ => Destroy::Count,
        };
        Some(Self {
            id: key(row)?,
            zone: uint(row, "zone")?,
            link: uint(row, "link").unwrap_or_default(),
            kind,
            destroy,
            name: string(row, "name"),
            notice: string(row, "notice"),
            owner: uint(row, "nation").unwrap_or_default(),
            points: uint(row, "points").unwrap_or_default(),
        })
    }
}

fn string(row: RowRef<'_>, key: &str) -> Option<String> {
    match row.get(key)? {
        Value::Str(s) | Value::Text(s) | Value::Enum { name: s, .. } => Some(s.to_owned()),
        _ => None,
    }
}

impl Data {
    pub(super) fn load_definitions(
        profile: &cs_profile::Profile,
    ) -> Result<BTreeMap<u16, Definition>, ContentError> {
        profile
            .list("war.definitions")
            .unwrap_or_default()
            .iter()
            .map(|entry| {
                let definition: Definition = toml_value(entry)
                    .try_into()
                    .map_err(|error| ContentError::Profile(format!("war.definitions: {error}")))?;
                Ok((definition.id, definition))
            })
            .collect()
    }

    pub(super) fn load_objectives(
        tables: &BTreeMap<String, Arc<Table>>,
    ) -> BTreeMap<u16, BTreeMap<u8, Objective>> {
        let mut objectives: BTreeMap<_, BTreeMap<_, _>> = BTreeMap::new();
        for row in tables.get("war_objectives").iter().flat_map(|table| table.rows()) {
            if let (Some(war), Some(index), Some(objective)) =
                (uint(row, "war"), uint(row, "index"), Objective::load(row))
            {
                objectives.entry(war).or_default().insert(index, objective);
            }
        }
        objectives
    }

    pub fn load(content: &ContentBundle) -> Result<Self, ContentError> {
        let profile = &content.profile;
        if !content.tables.contains_key(cs_profile::engine::zone::ZONES) {
            return Err(ContentError::Profile("missing zones table".into()));
        }
        let definitions = Self::load_definitions(profile)?;
        let rows = |table| {
            content
                .tables
                .get(table)
                .into_iter()
                .flat_map(|table| table.rows())
        };
        let mut data = Self {
            definitions,
            objectives: Self::load_objectives(&content.tables),
            wave_budget: super::waves::Budget::load(profile),
            results_kept: profile
                .int("war.results_kept")
                .and_then(|value| u16::try_from(value).ok())
                .unwrap_or(100),
            homes_closed: profile.bool("war.homes_closed").unwrap_or(false),
            notice_kind: profile.str("war.notice_kind").unwrap_or("war").to_owned(),
            objective_notice_kinds: profile.list("war.objective_notice_kinds").map_or_else(
                || vec!["war".into()],
                |values| {
                    values
                        .iter()
                        .filter_map(|value| match value {
                            V::Str(kind) => Some(kind.clone()),
                            _ => None,
                        })
                        .collect()
                },
            ),
            objective_kind: profile.str("war.objective_kind").unwrap_or("war_chat").into(),
            points: super::points::Points::load(profile)?,
            command: super::commanders::Settings::load(content),
            board: super::board::Settings::load(profile, &content.tables)?,
            battles: super::battles::Settings::load(profile)?,
            rulers: super::rulers::Settings::load(content)?,
            arenas: super::arenas::Settings::load(profile, &content.tables)?,
            duels: super::duels::Settings::load(profile, content.tables.get("hostility").map(Arc::as_ref))?,
            reports: super::reports::Settings::load(content),
            questions: super::questions::Settings::load(profile)?,
            #[cfg(feature = "test-hooks")]
            ruler_title: profile
                .int("ruler.title")
                .and_then(|id| u16::try_from(id).ok())
                .unwrap_or(1),
            hostility: content.tables.get("hostility").cloned(),
            areas: content.tables.get("hostility_areas").cloned(),
            ..Self::default()
        };
        for row in rows("zones") {
            let Some(id) = key(row) else { continue };
            let flag = |name| matches!(row.get(name), Some(Value::Bool(true)));
            data.zones.insert(
                id,
                Zone {
                    home: uint(row, "home_nation").unwrap_or_default(),
                    hostility: uint(row, "hostility"),
                    trade: flag("trade_other_nations"),
                    talk: flag("talk_other_nations"),
                    tax_castle: uint(row, "tax_castle").unwrap_or_default(),
                    tax_town: uint(row, "tax_town").unwrap_or_default(),
                    tax_nation: uint(row, "tax_nation").unwrap_or_default(),
                },
            );
        }
        for row in rows("nations") {
            if let (Some(id), Some(Value::Text(name) | Value::Str(name))) = (key(row), row.get("name")) {
                data.nations.insert(id, name.to_owned());
            }
        }
        for row in rows("nation_homes") {
            if let Some((nation, home)) = home(row) {
                data.homes.entry(nation).or_default().push(home);
            }
        }
        for row in rows("war_waves") {
            if let Some(id) = uint(row, "war")
                && data.definitions.contains_key(&id)
                && let Some(wave) = Wave::load(row)
            {
                data.waves.entry(id).or_default().push(wave);
            }
        }
        for waves in data.waves.values_mut() {
            waves.sort_unstable_by_key(|wave| (wave.at, wave.id));
        }
        data.castles =
            super::castles::Settings::load(profile, &content.tables, &data.definitions, &data.objectives)?;
        data.cloaks = super::cloaks::Settings::load(profile, &content.tables)?;
        if let Some(vote) = &data.rulers.map_vote {
            data.voted_definitions = super::map_vote::definitions(vote, &mut data.definitions, &data.zones)?;
        }
        Ok(data)
    }
}

pub(super) fn key<T: TryFrom<u32>>(row: RowRef<'_>) -> Option<T> {
    let KeyRef::U32(id) = row.key() else { return None };
    T::try_from(id).ok()
}

pub(super) fn uint<T: TryFrom<u64>>(row: RowRef<'_>, field: &str) -> Option<T> {
    let n = match row.get(field)? {
        Value::UInt(n) => n,
        _ => return None,
    };
    T::try_from(n).ok()
}

fn home(row: RowRef<'_>) -> Option<(u8, Home)> {
    let Value::List(area) = row.get("area")? else {
        return None;
    };
    let [
        Value::F32(xmin),
        Value::F32(zmin),
        Value::F32(xmax),
        Value::F32(zmax),
    ] = area.as_slice()
    else {
        return None;
    };
    let heading = match row.get("heading") {
        Some(Value::F32(value)) => value,
        _ => 0.0,
    };
    Some((
        uint(row, "nation")?,
        Home {
            zone: uint(row, "zone")?,
            area: [*xmin, *zmin, *xmax, *zmax],
            heading,
        },
    ))
}

pub(super) fn toml_value(value: &V) -> toml::Value {
    match value {
        V::Int(value) => toml::Value::Integer(*value),
        V::Float(value) => toml::Value::Float(*value),
        V::Bool(value) => toml::Value::Boolean(*value),
        V::Str(value) => toml::Value::String(value.clone()),
        V::List(values) => toml::Value::Array(values.iter().map(toml_value).collect()),
        V::Record(fields) => toml::Value::Table(
            fields
                .iter()
                .filter(|(_, value)| !matches!(value, V::Unset))
                .map(|(name, value)| (name.clone(), toml_value(value)))
                .collect(),
        ),
        V::Unset | V::Duration(_) => toml::Value::String(value.to_string()),
    }
}
