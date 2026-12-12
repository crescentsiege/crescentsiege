//! REF-030 machine form shared by sessions and capture sidecars.

use std::collections::{BTreeMap, BTreeSet};

use cs_engine::{assets::Result, capture::model::Weather};
use serde::{Deserialize, Deserializer, de::Error as _};

use super::{model::tick, setup};

/// The `skill_points` key for the unspent pool, as REF-020A setups give it (the same as `free_skill_points`).
pub(super) const UNSPENT: &str = "unspent";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Start {
    account: Option<Account>,
    pub character: Character,
    #[serde(default)]
    pub equipment: Vec<Equipment>,
    #[serde(default)]
    pub skills: Vec<Id>,
    #[serde(default, deserialize_with = "read_time")]
    pub time_of_day: Option<u32>,
    #[serde(default, deserialize_with = "read_weather")]
    pub weather: Vec<WeatherChange>,
    #[serde(default)]
    pub notices: Vec<String>,
    /// Q-1735 (REF-020A): the event strip's entry items, sent as WAR-112's entry `StripItems`.
    #[serde(default)]
    pub strip: Vec<StripEntry>,
    pub camera: Option<Camera>,
    pub hotkey_page: Option<u8>,
    #[serde(default)]
    pub hotkeys: Vec<Hotkey>,
    #[serde(default, alias = "bag")]
    pub inventory: Vec<Inventory>,
    #[serde(alias = "gold")]
    pub money: Option<u64>,
    /// Q-1726 (REF-020A): the inn storage's items, in the bag's item form, and its coins.
    #[serde(default)]
    pub storage: Vec<Inventory>,
    pub storage_gold: Option<u64>,
    pub compare: Option<Compare>,
    pub premium: Option<u8>,
    pub king: Option<bool>,
    pub clan: Option<setup::Clan>,
    #[serde(default)]
    pub letters: Vec<setup::Letter>,
    #[serde(default)]
    pub placements: Vec<setup::Placement>,
    #[serde(default)]
    pub server_events: Vec<setup::TimedEvent>,
    pub party: Option<setup::Party>,
    /// Q-1733 (REF-020A): a profile war ID, open before the character enters.
    pub war: Option<u16>,
    pub npcs: Option<toml::Value>,
    pub screen: Option<StartScreen>,
}

#[derive(Deserialize)]
#[serde(try_from = "toml::Value")]
enum Account {
    Name(String),
    Login(Login),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Login {
    name: String,
    password: Option<String>,
    world: Option<u16>,
}

impl TryFrom<toml::Value> for Account {
    type Error = toml::de::Error;

    fn try_from(value: toml::Value) -> std::result::Result<Self, Self::Error> {
        if let toml::Value::String(name) = value {
            Ok(Self::Name(name))
        } else {
            Ok(Self::Login(value.try_into()?))
        }
    }
}

impl Account {
    pub fn login(&self) -> (&str, Option<&str>, Option<u16>) {
        match self {
            Self::Name(name) => (name, None, None),
            Self::Login(Login {
                name,
                password,
                world,
            }) => (name, password.as_deref(), *world),
        }
    }
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum StartScreen {
    #[serde(alias = "character_list")]
    CharacterSelect,
    World,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Character {
    pub name: Option<String>,
    pub race: u16,
    pub class: u16,
    pub nation: Option<Nation>,
    pub appearance: Option<Vec<u16>>,
    pub face: Option<u16>,
    pub hair: Option<u16>,
    pub level: u16,
    pub hp: Option<u32>,
    pub mp: Option<u32>,
    pub zone: Zone,
    pub position: [f32; 3],
    pub heading: f32,
    pub king: Option<bool>,
    pub rank_mark: Option<u16>,
    /// Q-1726 (REF-020A): the account has game-master authority. Q-1728: at the higher of `hud.gm_level` and
    /// `controls.gm_level`.
    pub gm: Option<bool>,
    /// Q-1728: the experience bar's fill (0–100) as HUD-032 measures it; the server gives the experience.
    pub experience_percent: Option<f64>,
    /// Q-1728 (client side only): `true` keeps the client's first-session tips and National Point box; `false`
    /// treats the quests offered at the start as done and closes the entry pop-ups.
    pub first_session: Option<bool>,
    /// Q-1726: the character's national points (WAR-042's total; the month's count stays 0).
    pub national_points: Option<i64>,
    #[serde(default, alias = "bag")]
    pub inventory: Vec<Inventory>,
    #[serde(alias = "gold")]
    pub money: Option<u64>,
    #[serde(default)]
    pub skill_points: BTreeMap<String, u16>,
    /// Q-1002 (REF-030): the stat values per profile stat key, as the reference character window shows them.
    #[serde(default)]
    pub stats: BTreeMap<String, i32>,
    /// Q-1002: the unallocated stat points.
    pub free_stat_points: Option<u32>,
    /// Q-1009: the unspent skill points.
    pub free_skill_points: Option<u32>,
    /// Q-1005: quest progress, seeded before entry.
    #[serde(default)]
    pub quests: Vec<QuestStart>,
    #[serde(default)]
    pub equipment: Vec<Equipment>,
    #[serde(default)]
    pub skills: Vec<Id>,
    /// Q-1735: the record of the familiar item worn in `familiars.slot`, over its kind's defaults.
    pub familiar: Option<FamiliarStart>,
}

/// Q-1735 (REF-020A, FMS-010): what a setup sets in the worn familiar's record. Q-1740: satiety is a percent, as
/// `familiarfeed` takes it (0 to 100, at most two decimals), stored × 100.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FamiliarStart {
    pub name: Option<String>,
    pub level: Option<u16>,
    pub satiety: Option<f64>,
}

impl FamiliarStart {
    /// The record's satiety (FMS-010: hundredths of a percent) for the start's percent.
    pub fn satiety_hundredths(&self) -> Option<u16> {
        self.satiety.and_then(hundredths)
    }
}

/// A percent from 0 to 100 with at most two decimals, in hundredths; `None` for any other value.
fn hundredths(percent: f64) -> Option<u16> {
    let scaled = percent * 100.0;
    let rounded = scaled.round();
    ((0.0..=10_000.0).contains(&rounded) && (scaled - rounded).abs() < 1e-6).then_some(rounded as u16)
}

/// Q-1735: one entry item of the event strip, as an `[[item]]` of WAR-112's `strip_file`: literal title and text.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StripEntry {
    pub title: String,
    pub text: String,
}

/// Q-1733 (REF-020A): a nation is its ID (an integer, or a string of digits) or its name.
#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Nation {
    Number(u8),
    Name(String),
}

impl Nation {
    /// The nation ID this names directly: the integer, or a name made only of ASCII digits (surrounding spaces
    /// ignored). A digit string that does not fit an ID is no ID, and [`Self::is_valid`] refuses it.
    pub fn id(&self) -> Option<u8> {
        match self {
            Self::Number(id) => Some(*id),
            Self::Name(name) => Self::digits(name)?.parse().ok(),
        }
    }

    fn digits(name: &str) -> Option<&str> {
        let name = name.trim();
        (!name.is_empty() && name.bytes().all(|b| b.is_ascii_digit())).then_some(name)
    }

    /// A positive ID, or a name with at least one letter or digit.
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Name(name) if Self::digits(name).is_none() => !loose(name).is_empty(),
            nation => nation.id().is_some_and(|id| id != 0),
        }
    }

    /// Whether `text`, a nation's name, is the name this gives (Q-1733: ignoring case, spaces and punctuation).
    pub fn names(&self, text: &str) -> bool {
        match self {
            Self::Name(name) if Self::digits(name).is_none() => {
                let name = loose(name);
                !name.is_empty() && name == loose(text)
            }
            _ => false,
        }
    }
}

impl std::fmt::Display for Nation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Number(id) => write!(f, "{id}"),
            Self::Name(name) => write!(f, "{name:?}"),
        }
    }
}

/// Q-1733: a nation name as names compare: lower case, without whitespace or ASCII punctuation.
fn loose(name: &str) -> String {
    name.chars()
        .filter(|c| !c.is_whitespace() && !c.is_ascii_punctuation())
        .flat_map(char::to_lowercase)
        .collect()
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(super) enum Zone {
    Row(u16),
    Asset(String),
}

impl Zone {
    pub fn validate(&self) -> Result<()> {
        if matches!(self, Self::Row(0))
            || matches!(self, Self::Asset(asset) if asset.parse::<cs_pack_core::AssetId>().is_err())
        {
            return Err("invalid zone ID or asset path".into());
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(super) enum Id {
    Number(u32),
    Asset(String),
}

pub(super) enum Equipment {
    Slotted(Slot, Id),
    Item(Id),
}

impl Equipment {
    pub fn validate(&self) -> Result<()> {
        let item = match self {
            Self::Slotted(_, item) | Self::Item(item) => item,
        };
        item.validate("equipment.item", true)
    }
}

impl<'de> Deserialize<'de> for Equipment {
    fn deserialize<D: Deserializer<'de>>(de: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Named {
            slot: Slot,
            item: Id,
        }

        let value = toml::Value::deserialize(de)?;
        match value {
            toml::Value::Table(_) => {
                let Named { slot, item } = value.try_into().map_err(D::Error::custom)?;
                Ok(Self::Slotted(slot, item))
            }
            toml::Value::Array(_) => {
                let (slot, item) = value.try_into().map_err(D::Error::custom)?;
                Ok(Self::Slotted(slot, item))
            }
            _ => Ok(Self::Item(value.try_into().map_err(D::Error::custom)?)),
        }
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Slot {
    Index(u8),
    Name(String),
}

impl Slot {
    pub fn validate(&self) -> Result<()> {
        if let Self::Name(key) = self
            && (key.is_empty()
                || !key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
        {
            return Err(format!("invalid equipment slot key {key:?}").into());
        }
        Ok(())
    }

    pub fn argument(&self) -> String {
        match self {
            Self::Index(index) => index.to_string(),
            Self::Name(key) => key.clone(),
        }
    }
}

/// Q-1005 (REF-030): one quest's converted id, its state (`available`, `active`, `ready` or `done`) and the
/// current step's kill or item count (`kills` names a hunt's count).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct QuestStart {
    pub id: u32,
    pub state: QuestState,
    #[serde(alias = "kills")]
    pub count: Option<u32>,
}

/// A quest state by name, or by the legacy client's state number (0 available, 1 active, 2 done, 3 ready).
#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum QuestState {
    Name(String),
    Number(u8),
}

impl QuestState {
    pub fn status(&self) -> Option<cs_storage::QuestStatus> {
        use cs_storage::QuestStatus;
        match self {
            Self::Name(name) => QuestStatus::parse(name),
            Self::Number(0) => Some(QuestStatus::Available),
            Self::Number(1) => Some(QuestStatus::Active),
            Self::Number(2) => Some(QuestStatus::Done),
            Self::Number(3) => Some(QuestStatus::Ready),
            Self::Number(_) => None,
        }
    }
}

impl std::fmt::Debug for QuestState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Name(name) => write!(f, "{name:?}"),
            Self::Number(number) => write!(f, "{number}"),
        }
    }
}

#[derive(Deserialize)]
#[serde(try_from = "toml::Value")]
pub(super) struct Inventory {
    pub slot: u16,
    pub item: Id,
    pub count: u32,
    pub durability: Option<u32>,
}

impl TryFrom<toml::Value> for Inventory {
    type Error = toml::de::Error;

    fn try_from(value: toml::Value) -> std::result::Result<Self, Self::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Named {
            slot: u16,
            item: Id,
            count: u32,
            durability: Option<u32>,
        }

        if value.is_array() {
            let (slot, item, count) = value.try_into()?;
            Ok(Self {
                slot,
                item,
                count,
                durability: None,
            })
        } else {
            let Named {
                slot,
                item,
                count,
                durability,
            } = value.try_into()?;
            Ok(Self {
                slot,
                item,
                count,
                durability,
            })
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Compare {
    Ui,
}

#[derive(Deserialize)]
#[serde(try_from = "toml::Value")]
pub(super) enum Camera {
    Default(DefaultCamera),
    Pose(CameraPose),
}

impl TryFrom<toml::Value> for Camera {
    type Error = toml::de::Error;

    fn try_from(value: toml::Value) -> std::result::Result<Self, Self::Error> {
        if value.is_table() {
            Ok(Self::Pose(value.try_into()?))
        } else {
            Ok(Self::Default(value.try_into()?))
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum DefaultCamera {
    Default,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CameraPose {
    pub yaw: f32,
    pub pitch: f32,
    pub distance: f32,
}

impl CameraPose {
    pub(super) fn apply(&self, camera: &mut crate::world::camera::FollowCamera, heading: f32) {
        camera.set_replay_orbit(
            heading + clockwise_radians(self.yaw),
            self.pitch.to_radians(),
            self.distance,
        );
    }
}

/// REF-030 bearings increase clockwise from +Z. ARCH-111 headings increase counter-clockwise.
pub(super) fn clockwise_radians(degrees: f32) -> f32 {
    (-degrees).rem_euclid(360.0).to_radians()
}

/// A hot-key bar entry: a skill, or an item stack (REF-020A setups).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Hotkey {
    pub page: u8,
    pub slot: u8,
    pub skill: Option<Id>,
    pub item: Option<Id>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WeatherChange {
    pub t: f64,
    #[serde(rename = "type")]
    pub preset: u32,
    pub amount: u16,
}

impl WeatherChange {
    pub fn legacy(weather: LegacyWeather) -> Self {
        Self {
            t: 0.0,
            preset: weather.preset,
            amount: u16::from(weather.percent),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LegacyWeather {
    pub preset: u32,
    pub percent: u8,
}

impl From<Weather> for LegacyWeather {
    fn from(Weather { preset, percent }: Weather) -> Self {
        Self { preset, percent }
    }
}

fn read_time<'de, D: Deserializer<'de>>(de: D) -> std::result::Result<Option<u32>, D::Error> {
    let value = toml::Value::deserialize(de)?;
    let seconds = match &value {
        toml::Value::Integer(seconds) => u32::try_from(*seconds).ok().filter(|&s| s < 86400),
        toml::Value::String(clock) => clock
            .split_once(':')
            .filter(|(h, m)| {
                h.len() == 2 && m.len() == 2 && h.bytes().chain(m.bytes()).all(|b| b.is_ascii_digit())
            })
            .and_then(|(h, m)| h.parse::<u32>().ok().zip(m.parse::<u32>().ok()))
            .filter(|&(h, m)| h < 24 && m < 60)
            .map(|(h, m)| 3600 * h + 60 * m),
        _ => None,
    };
    seconds
        .map(Some)
        .ok_or_else(|| D::Error::custom("time_of_day must be HH:MM (00:00–23:59)"))
}

fn read_weather<'de, D: Deserializer<'de>>(de: D) -> std::result::Result<Vec<WeatherChange>, D::Error> {
    let value = toml::Value::deserialize(de)?;
    if value.is_array() {
        value.try_into().map_err(D::Error::custom)
    } else {
        let legacy: LegacyWeather = value.try_into().map_err(D::Error::custom)?;
        Ok(vec![WeatherChange::legacy(legacy)])
    }
}

impl Id {
    pub fn number(&self) -> Option<u32> {
        match self {
            Self::Number(id) => Some(*id),
            Self::Asset(id) => id.parse().ok(),
        }
    }

    fn validate(&self, field: &str, zero: bool) -> Result<()> {
        if let Some(id) = self.number() {
            if id != 0 || zero {
                return Ok(());
            }
        } else if let Self::Asset(asset) = self
            && asset.parse::<cs_pack_core::AssetId>().is_ok()
        {
            return Ok(());
        }
        Err(format!("invalid {field} id {self:?}").into())
    }
}

impl Start {
    pub fn login(&self) -> (Option<&str>, Option<&str>, Option<u16>) {
        self.account.as_ref().map_or((None, None, None), |account| {
            let (name, password, world) = account.login();
            (Some(name), password, world)
        })
    }

    pub fn validate(&self, rate: f64) -> Result<()> {
        let (name, password, world) = self.login();
        if name.is_some_and(|name| name.trim().is_empty())
            || password.is_some_and(str::is_empty)
            || world == Some(0)
        {
            return Err("session.start.account needs a name and valid login options".into());
        }
        let c = &self.character;
        if c.name.as_ref().is_some_and(|name| name.trim().is_empty())
            || c.race == 0
            || c.class == 0
            || c.level == 0
            || c.nation.as_ref().is_some_and(|nation| !nation.is_valid())
        {
            return Err("session.start.character needs a valid name, race, class, level and nation".into());
        }
        c.zone
            .validate()
            .map_err(|error| format!("session.start.character.zone: {error}"))?;
        setup::validate(&self.placements, &self.server_events, rate)?;
        if self
            .party
            .as_ref()
            .is_some_and(|party| !(1..=8).contains(&party.size))
        {
            return Err("party.size must be in 1..=8".into());
        }
        for letter in &self.letters {
            if letter.from.trim().is_empty()
                || letter.title.trim().is_empty()
                || letter.coins > cs_storage::MAX_ITEM_MONEY
            {
                return Err("letters need a sender and title, with coins within the item limit".into());
            }
        }
        if !c.position.iter().all(|x| x.is_finite()) || !c.heading.is_finite() {
            return Err("session.start.character.position and heading must be finite".into());
        }
        if self.time_of_day.is_some_and(|seconds| seconds >= 86400) {
            return Err("time_of_day must be before midnight".into());
        }
        if self.notices.len() > 16 {
            return Err("session.start.notices may contain at most 16 lines".into());
        }
        if self.notices.iter().any(|line| line.len() > 256) {
            return Err("session.start.notices lines may contain at most 256 UTF-8 bytes".into());
        }
        // WAR-112's `strip_file` limits: 20 title and text pairs of at most 64 and 2,048 UTF-8 bytes.
        if self.strip.len() > 20
            || self
                .strip
                .iter()
                .any(|item| item.title.len() > 64 || item.text.len() > 2048)
        {
            return Err(
                "session.start.strip holds at most 20 items, each a title of at most 64 and a text of at most 2,048 \
                 UTF-8 bytes"
                    .into(),
            );
        }
        if let Some(familiar) = &c.familiar
            && (familiar.name.as_ref().is_some_and(|name| name.len() > 32)
                || familiar.level == Some(0)
                || familiar
                    .satiety
                    .is_some_and(|satiety| hundredths(satiety).is_none()))
        {
            return Err(
                "session.start.character.familiar needs a name of at most 32 UTF-8 bytes, a level from 1 and a \
                 satiety percent from 0 to 100 with at most two decimals"
                    .into(),
            );
        }
        if self.weather.first().is_some_and(|weather| weather.t != 0.0)
            || self
                .weather
                .windows(2)
                .any(|pair| matches!(pair, [a, b] if a.t >= b.t))
        {
            return Err("weather times must start at t = 0 and increase strictly".into());
        }
        if self.weather.iter().any(|weather| {
            tick(weather.t, rate).is_none()
                || weather.preset > 255
                || weather.amount > 100
                || (weather.preset == 0 && (weather.t != 0.0 || weather.amount != 0))
        }) {
            return Err("invalid weather t, type or amount (expected type 1–255 and amount 0–100)".into());
        }
        if let Some(Camera::Pose(pose)) = &self.camera
            && (!pose.yaw.is_finite()
                || !(-90.0..=90.0).contains(&pose.pitch)
                || !pose.distance.is_finite()
                || pose.distance <= 0.0)
        {
            return Err("camera needs finite yaw, pitch in -90..=90 and positive finite distance".into());
        }
        if self.hotkey_page == Some(0) {
            return Err("hotkey_page is 1-based".into());
        }
        let mut keys = BTreeSet::new();
        for hotkey in &self.hotkeys {
            if hotkey.page == 0 || hotkey.slot == 0 || !keys.insert((hotkey.page, hotkey.slot)) {
                return Err("hotkeys require unique 1-based page and slot pairs".into());
            }
            match (&hotkey.skill, &hotkey.item) {
                (Some(skill), None) => skill.validate("hotkeys.skill", false)?,
                (None, Some(item)) => item.validate("hotkeys.item", false)?,
                _ => return Err("each hotkey needs either a skill or an item".into()),
            }
        }
        for skill in self.skills.iter().chain(&c.skills) {
            skill.validate("character.skills", false)?;
        }
        for quest in &c.quests {
            if quest.state.status().is_none() {
                return Err(format!(
                    "quest {} state {:?} is not available, active, ready or done",
                    quest.id, quest.state
                )
                .into());
            }
        }
        for tree in c.skill_points.keys() {
            if tree.trim().is_empty() || tree.parse::<u8>() == Ok(0) {
                return Err("skill_points must use a positive page number or a tree key".into());
            }
        }
        if c.skill_points.contains_key(UNSPENT) && c.free_skill_points.is_some() {
            return Err(
                "give the unspent skill points as skill_points.unspent or free_skill_points, not both".into(),
            );
        }
        if c.experience_percent
            .is_some_and(|percent| !(0.0..=100.0).contains(&percent))
        {
            return Err("session.start.character.experience_percent must be in 0..=100".into());
        }
        if c.national_points
            .is_some_and(|points| i32::try_from(points).is_err())
        {
            return Err("session.start.character.national_points must fit a 32-bit stat".into());
        }
        for (field, items) in [
            (
                "inventory",
                self.inventory.iter().chain(&c.inventory).collect::<Vec<_>>(),
            ),
            ("storage", self.storage.iter().collect()),
        ] {
            let mut slots = BTreeSet::new();
            for item in items {
                if !(1..=cs_storage::MAX_ITEM_STACK).contains(&item.count) || !slots.insert(item.slot) {
                    return Err(format!(
                        "{field} needs unique slots and positive counts within the item limit"
                    )
                    .into());
                }
                item.item.validate(&format!("{field}.item"), false)?;
            }
        }
        if [self.money, c.money]
            .into_iter()
            .flatten()
            .any(|money| money > cs_storage::MAX_ITEM_MONEY)
        {
            return Err("character money exceeds the item limit".into());
        }
        if self
            .storage_gold
            .is_some_and(|money| money > cs_storage::MAX_ITEM_MONEY)
        {
            return Err("storage_gold exceeds the item limit".into());
        }
        if let Some(clan) = &self.clan {
            clan.validate()?;
        }
        for entry in self.equipment.iter().chain(&c.equipment) {
            entry.validate()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MACHINE: &str = r#"
time_of_day = "14:37"
time_of_day_notes = "an observation"
weather = [{ t = 0, type = 4, amount = 3 }, { t = 151, type = 1, amount = 42 }]
camera = { yaw = 45, pitch = 20, distance = 4.2, yaw_notes = "relative" }
hotkey_page = 2
hotkeys = [{ page = 2, slot = 1, skill = 300 }]
account = { name = "Fixture", world = 2, world_notes = "ignored" }

[character]
name = "Fixture"
nation = 2
race = 1
class = 2
level = 14
zone = "zones/synthetic.cszone"
position = [8, 2.5, -11]
heading = 270
skills = [300, 301]
skills_notes = ["ignored here, too"]
skill_points = { "1" = 4, tactics = 10 }
stats = { strength = 60, health = 65 }
free_stat_points = 3
free_skill_points = 2
quests = [{ id = 500, state = "active", count = 2 }, { id = 501, state = "done" }]
money = 100
inventory = [{ slot = 5, item = 1001, count = 2 }]
equipment = [{ slot = "right_hand", item = 1002 }]
"#;

    fn parse(input: &str) -> Result<Start> {
        let start: Start = super::super::model::parse_toml(input.as_bytes())?;
        start.validate(20.0)?;
        Ok(start)
    }

    #[test]
    fn ref_030_notices_parse_as_authored() {
        let input = format!("notices = ['Welcome', '', '#Event', 'Today']\n{MACHINE}");
        assert_eq!(parse(&input).unwrap().notices, ["Welcome", "", "#Event", "Today"]);
        assert!(parse(MACHINE).unwrap().notices.is_empty());
    }

    #[test]
    fn ref_030_rank_mark_is_optional() {
        assert_eq!(parse(MACHINE).unwrap().character.rank_mark, None);
        assert_eq!(
            parse(&format!("{MACHINE}\nrank_mark = 513\n"))
                .unwrap()
                .character
                .rank_mark,
            Some(513)
        );
    }

    #[test]
    fn ref_030_rejects_invalid_notices() {
        let sixteen = "'Welcome', ".repeat(16);
        let input = format!("notices = [{sixteen}]\n{MACHINE}");
        assert_eq!(parse(&input).unwrap().notices.len(), 16);
        let input = format!("notices = [{sixteen}'Overflow']\n{MACHINE}");
        assert!(
            parse(&input)
                .err()
                .unwrap()
                .to_string()
                .contains("session.start.notices may contain at most 16 lines")
        );
        let long = "é".repeat(129);
        let input = format!("notices = ['{long}']\n{MACHINE}");
        assert!(
            parse(&input)
                .err()
                .unwrap()
                .to_string()
                .contains("session.start.notices lines may contain at most 256 UTF-8 bytes")
        );
        assert!(parse(&format!("notices = [17]\n{MACHINE}")).is_err());
    }

    #[test]
    fn t_ref_02_machine_form_and_prose_notes() {
        let start = parse(MACHINE).unwrap();
        assert_eq!(start.time_of_day, Some(52_620));
        assert_eq!(
            start
                .weather
                .iter()
                .map(|w| (w.t, w.preset, w.amount))
                .collect::<Vec<_>>(),
            [(0.0, 4, 3), (151.0, 1, 42)]
        );
        let Some(Camera::Pose(CameraPose { yaw, pitch, distance })) = start.camera else {
            panic!("missing camera pose")
        };
        assert_eq!((yaw, pitch, distance), (45.0, 20.0, 4.2));
        let [key] = start.hotkeys.as_slice() else {
            panic!("missing hotkey")
        };
        assert_eq!(
            (
                start.hotkey_page,
                key.page,
                key.slot,
                key.skill.as_ref().and_then(Id::number)
            ),
            (Some(2), 2, 1, Some(300))
        );
        assert_eq!(start.login(), (Some("Fixture"), None, Some(2)));
        let c = start.character;
        assert!(matches!(c.zone, Zone::Asset(ref id) if id == "zones/synthetic.cszone"));
        assert_eq!((c.position, c.heading), ([8.0, 2.5, -11.0], 270.0));
        assert_eq!(
            c.skills.iter().map(Id::number).collect::<Vec<_>>(),
            [Some(300), Some(301)]
        );
        assert_eq!(c.skill_points.get("1"), Some(&4));
        assert_eq!(c.skill_points.get("tactics"), Some(&10));
        // Q-1002: stats and free points.
        assert_eq!(c.stats.get("strength"), Some(&60));
        assert_eq!(c.stats.get("health"), Some(&65));
        assert_eq!(c.free_stat_points, Some(3));
        assert_eq!(c.free_skill_points, Some(2));
        // Q-1005: quest progress.
        assert_eq!(c.quests.len(), 2);
        assert_eq!(
            (c.quests[0].id, c.quests[0].state.status(), c.quests[0].count),
            (500, Some(cs_storage::QuestStatus::Active), Some(2))
        );
        assert_eq!(
            (c.quests[1].id, c.quests[1].state.status(), c.quests[1].count),
            (501, Some(cs_storage::QuestStatus::Done), None)
        );
        assert_eq!(c.money, Some(100));
        assert!(matches!(
            c.inventory.as_slice(),
            [Inventory {
                slot: 5,
                item: Id::Number(1001),
                count: 2,
                ..
            }]
        ));
        assert!(
            matches!(c.equipment.as_slice(), [Equipment::Slotted(Slot::Name(slot), Id::Number(1002))] if slot == "right_hand")
        );

        let default = MACHINE.replace(
            "{ yaw = 45, pitch = 20, distance = 4.2, yaw_notes = \"relative\" }",
            "\"default\"",
        );
        assert!(matches!(
            parse(&default).unwrap().camera,
            Some(Camera::Default(DefaultCamera::Default))
        ));
    }

    const Q1726: &str = r#"
storage_gold = 50
storage = [[0, 1001, 1], { slot = 4, item = 2001, count = 1 }]
hotkeys = [{ page = 1, slot = 2, item = 1001 }, { page = 1, slot = 3, skill = 300 }]
clan = { role = "chief", type = 2, points = 10, cloak = "none" }
[character]
race = 1
class = 1
level = 3
zone = 1
position = [1, 0, 1]
heading = 0
gm = true
experience_percent = 40.5
first_session = false
national_points = 9
skill_points = { unspent = 4 }
quests = [{ id = 7, state = 1, kills = 3 }, { id = 8, state = 2 }]
"#;

    #[test]
    fn q1726_validates_new_start_fields() {
        let start = parse(Q1726).unwrap();
        let c = &start.character;
        assert_eq!(
            (c.gm, c.experience_percent, c.first_session, c.national_points),
            (Some(true), Some(40.5), Some(false), Some(9))
        );
        assert_eq!(
            c.quests
                .iter()
                .map(|quest| (quest.id, quest.state.status(), quest.count))
                .collect::<Vec<_>>(),
            [
                (7, Some(cs_storage::QuestStatus::Active), Some(3)),
                (8, Some(cs_storage::QuestStatus::Done), None)
            ]
        );
        assert_eq!(c.skill_points.get(UNSPENT), Some(&4));
        assert_eq!(start.storage.len(), 2);
        assert_eq!(start.storage_gold, Some(50));
        assert!(matches!(
            start.hotkeys.as_slice(),
            [
                Hotkey {
                    skill: None,
                    item: Some(Id::Number(1001)),
                    ..
                },
                Hotkey {
                    skill: Some(Id::Number(300)),
                    item: None,
                    ..
                }
            ]
        ));
        for (valid, bad, field) in [
            (
                "experience_percent = 40.5",
                "experience_percent = 100.5",
                "experience_percent",
            ),
            (
                "national_points = 9",
                "national_points = 3000000000",
                "national_points",
            ),
            ("[0, 1001, 1]", "[4, 1001, 1]", "storage needs unique slots"),
            ("[0, 1001, 1]", "[0, 1001, 0]", "storage needs unique slots"),
            (
                "storage_gold = 50",
                "storage_gold = 9007199254740992",
                "storage_gold",
            ),
            ("type = 2", "type = 0", "clan.type"),
            ("cloak = \"none\"", "cloak = \"red\"", "clan.cloak"),
            ("cloak = \"none\"", "cloak = 70000", "clan.cloak"),
            (
                "item = 1001 }, { page",
                "item = 1001, skill = 2 }, { page",
                "either a skill or an item",
            ),
            ("state = 1,", "state = 7,", "state 7"),
            (
                "{ unspent = 4 }",
                "{ unspent = 4 }\nfree_skill_points = 4",
                "unspent",
            ),
        ] {
            assert!(Q1726.contains(valid), "{valid}");
            let error = parse(&Q1726.replacen(valid, bad, 1)).err().unwrap().to_string();
            assert!(error.contains(field), "{valid} → {bad}: {error}");
        }
    }

    /// Q-1733: `nation` is an integer ID, a digit string or a name, and the start's root may give a profile `war`.
    #[test]
    fn q1733_reads_nation_forms_and_a_start_war() {
        let start = parse(&format!("war = 3\n{MACHINE}")).unwrap();
        assert_eq!(start.war, Some(3));
        assert_eq!(parse(MACHINE).unwrap().war, None);
        let nation = |form: &str| parse(&MACHINE.replace("nation = 2", &format!("nation = {form}")));
        for (form, id) in [("2", Some(2)), ("' 2 '", Some(2)), ("'Sea Harbor'", None)] {
            assert_eq!(nation(form).unwrap().character.nation.unwrap().id(), id, "{form}");
        }
        let named = nation("'Sea Harbor'").unwrap().character.nation.unwrap();
        for text in [
            "Sea Harbor",
            "seaharbor",
            "SEA-HARBOR",
            " sea_harbor! ",
            "Sea\tHarbor.",
        ] {
            assert!(named.names(text), "{text}");
        }
        for text in ["Sea Harbour", "Harbor", ""] {
            assert!(!named.names(text), "{text}");
        }
        assert!(!nation("'2'").unwrap().character.nation.unwrap().names("2"));
        for bad in ["0", "'0'", "'300'", "' '", "'-.'"] {
            let error = nation(bad).err().unwrap().to_string();
            assert!(error.contains("nation"), "{bad}: {error}");
        }
        for bad in ["war = 'three'\n", "war = -1\n", "war = { id = 3 }\n"] {
            assert!(parse(&format!("{bad}{MACHINE}")).is_err(), "{bad}");
        }
    }

    /// Q-1735 (REF-020A): a start's root takes `strip` items as WAR-112's `strip_file` pairs, and its character a
    /// `familiar` record; both refuse unknown keys and values outside their limits.
    #[test]
    fn q1735_reads_strip_items_and_the_familiar_record() {
        let input = format!(
            "strip = [{{ title = 'Event', text = 'One|Two' }}, {{ title = 'Notice', text = '' }}]\n{MACHINE}\
             familiar = {{ name = 'Juniper', level = 3, satiety = 50.25 }}\n"
        );
        let start = parse(&input).unwrap();
        let strip: Vec<_> = start
            .strip
            .iter()
            .map(|item| (item.title.as_str(), item.text.as_str()))
            .collect();
        assert_eq!(strip, [("Event", "One|Two"), ("Notice", "")]);
        let familiar = start.character.familiar.unwrap();
        assert_eq!(
            (familiar.name.as_deref(), familiar.level, familiar.satiety),
            (Some("Juniper"), Some(3), Some(50.25))
        );
        assert_eq!(familiar.satiety_hundredths(), Some(5025));
        let start = parse(&format!("{MACHINE}familiar = {{}}\n")).unwrap();
        let familiar = start.character.familiar.unwrap();
        assert!(familiar.name.is_none() && familiar.level.is_none() && familiar.satiety.is_none());
        assert!(parse(MACHINE).unwrap().strip.is_empty());
        assert!(parse(MACHINE).unwrap().character.familiar.is_none());

        let item = |title: &str, text: &str| format!("{{ title = '{title}', text = '{text}' }}");
        let many = vec![item("Event", "One"); 21].join(", ");
        for (bad, field) in [
            (format!("strip = [{many}]\n{MACHINE}"), "session.start.strip"),
            (
                format!("strip = [{}]\n{MACHINE}", item(&"t".repeat(65), "")),
                "session.start.strip",
            ),
            (
                format!("strip = [{}]\n{MACHINE}", item("Event", &"t".repeat(2049))),
                "session.start.strip",
            ),
            (format!("strip = [{{ title = 'Event' }}]\n{MACHINE}"), "text"),
            (
                format!("strip = [{{ title = 'Event', text = '', minutes = 3 }}]\n{MACHINE}"),
                "minutes",
            ),
            (format!("{MACHINE}familiar = {{ level = 0 }}\n"), "familiar"),
            (
                format!("{MACHINE}familiar = {{ satiety = 100.01 }}\n"),
                "familiar",
            ),
            (
                format!("{MACHINE}familiar = {{ satiety = 12.345 }}\n"),
                "familiar",
            ),
            (format!("{MACHINE}familiar = {{ satiety = -1 }}\n"), "familiar"),
            (
                format!("{MACHINE}familiar = {{ name = '{}' }}\n", "n".repeat(33)),
                "familiar",
            ),
            (
                format!("{MACHINE}familiar = {{ name = 'Juniper', stance = 'guard' }}\n"),
                "stance",
            ),
        ] {
            let error = parse(&bad)
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default();
            assert!(error.contains(field), "{bad}: {error}");
        }
        let many = vec![item(&"t".repeat(64), &"t".repeat(2048)); 20].join(", ");
        assert_eq!(
            parse(&format!("strip = [{many}]\n{MACHINE}"))
                .unwrap()
                .strip
                .len(),
            20
        );
    }

    #[test]
    fn t_ref_02_invalid_machine_form_names_the_field() {
        for (valid, bad, field) in [
            ("14:37", "24:00", "time_of_day"),
            ("14:37", "4:37", "time_of_day"),
            ("t = 0", "t = 1", "weather"),
            ("t = 151", "t = 0", "weather"),
            ("type = 4", "type = 256", "weather"),
            ("amount = 3", "amount = 101", "weather"),
            ("distance = 4.2", "distance = -1", "camera"),
            ("pitch = 20", "pitch = 91", "camera"),
            ("hotkey_page = 2", "hotkey_page = 0", "hotkey_page"),
            ("slot = 1", "slot = 0", "hotkeys"),
            ("skill = 300", "skill = 0", "hotkeys.skill"),
            ("zones/synthetic.cszone", "../zone", "zone"),
            ("8, 2.5, -11", "8, inf, -11", "position"),
            ("heading = 270", "heading = nan", "heading"),
            ("skills = [300, 301]", "skills = [0]", "character.skills"),
            ("\"1\" = 4", "\"0\" = 4", "skill_points"),
            ("count = 2", "count = 0", "inventory"),
            ("money = 100", "money = 9007199254740992", "money"),
        ] {
            let error = parse(&MACHINE.replace(valid, bad)).err().unwrap().to_string();
            assert!(error.contains(field), "{valid} → {bad}: {error}");
        }
    }
}
