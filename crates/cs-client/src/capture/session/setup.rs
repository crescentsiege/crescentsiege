//! REF-020A scenario fields beyond the recorded player and input state.

use std::collections::BTreeSet;

use cs_engine::assets::Result;
use serde::Deserialize;

use super::{
    model,
    start::{Equipment, Nation, Slot, Zone},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Clan {
    pub grade: u8,
    pub role: ClanRole,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum ClanRole {
    #[serde(alias = "leader")]
    Chief,
    Member,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Letter {
    pub from: String,
    pub title: String,
    pub text: String,
    #[serde(default)]
    pub coins: u64,
    #[serde(default)]
    pub read: bool,
    #[serde(default)]
    pub coins_taken: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Party {
    pub size: u8,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Gm {
    Enabled(bool),
    Level(u8),
}

impl Gm {
    pub fn level(&self) -> Result<cs_storage::GmLevel> {
        let number = match self {
            Self::Enabled(enabled) => {
                if *enabled {
                    2
                } else {
                    0
                }
            }
            Self::Level(number) => *number,
        };
        Ok(cs_storage::GmLevel::try_from(number)?)
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Placement {
    pub id: String,
    pub kind: PlacementKind,
    pub template: Option<u32>,
    #[serde(rename = "type")]
    pub npc_type: Option<u16>,
    #[serde(default)]
    pub dead: bool,
    pub name: Option<String>,
    pub nation: Option<Nation>,
    pub race: Option<u16>,
    pub class: Option<u16>,
    pub level: Option<u16>,
    pub gm: Option<Gm>,
    #[serde(default)]
    pub equipment: Vec<Equipment>,
    #[serde(default)]
    pub party: bool,
    #[serde(default)]
    pub friend: bool,
    #[serde(default)]
    pub king: bool,
    pub command_rank: Option<u16>,
    pub ground: Option<[f32; 2]>,
    pub ahead: Option<f32>,
    pub within: Option<f32>,
    pub heading: Option<f32>,
    #[serde(default)]
    pub hold: bool,
}

#[derive(Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum PlacementKind {
    #[default]
    Player,
    Npc,
    Monster,
}

impl Placement {
    pub fn validate(&self) -> Result<()> {
        model::identifier(&self.id, "placement id")?;
        if [self.ground.is_some(), self.ahead.is_some(), self.within.is_some()]
            .into_iter()
            .filter(|&specified| specified)
            .count()
            != 1
            || self
                .ground
                .is_some_and(|ground| !ground.into_iter().all(f32::is_finite))
            || self
                .ahead
                .is_some_and(|metres| !metres.is_finite() || metres < 0.0)
            || self
                .within
                .is_some_and(|metres| !metres.is_finite() || metres <= 0.0)
            || self.heading.is_some_and(|heading| !heading.is_finite())
        {
            return Err(format!(
                "placement {:?} requires a valid id and one finite ground, ahead or within position",
                self.id
            )
            .into());
        }
        if self.kind == PlacementKind::Player {
            if self.template.is_some()
                || self.npc_type.is_some()
                || self.hold
                || self.name.as_ref().is_some_and(|name| name.trim().is_empty())
                || matches!(
                    (&self.nation, self.race, self.class, self.level),
                    (Some(Nation::Number(0)), _, _, _)
                        | (_, Some(0), _, _)
                        | (_, _, Some(0), _)
                        | (_, _, _, Some(0))
                )
            {
                return Err(format!("invalid player fields for placement {:?}", self.id).into());
            }
            if let Some(gm) = &self.gm {
                gm.level()?;
            }
            for entry in &self.equipment {
                entry.validate()?;
            }
        } else if self.template.is_none_or(|template| template == 0)
            || self.party
            || self.friend
            || self.king
            || self.command_rank.is_some()
            || self.name.is_some()
            || self.nation.is_some()
            || self.gm.is_some()
            || self.race.is_some()
            || self.class.is_some()
            || self.level.is_some()
            || !self.equipment.is_empty()
        {
            return Err(format!(
                "NPC placement {:?} needs a positive template and only NPC fields",
                self.id
            )
            .into());
        }
        Ok(())
    }

    pub fn position(
        &self,
        terrain: &cs_world::terrain::Terrain,
        [px, _, pz]: [f32; 3],
        heading: f32,
    ) -> Option<[f32; 3]> {
        let ground = |[x, z]: [f32; 2]| terrain.height_at([x, z].into()).map(|y| [x, y, z]);
        let offset = |distance, heading: f32| {
            let (sin, cos) = heading.sin_cos();
            [px + sin * distance, pz + cos * distance]
        };
        if let Some([x, z]) = self.ground {
            return ground([x, z]);
        }
        if let Some(distance) = self.ahead {
            return ground(offset(distance, heading));
        }
        let distance = self.within? / 2.0;
        (0..4)
            .find_map(|turn| {
                ground(offset(
                    distance,
                    heading + (turn as f32) * std::f32::consts::FRAC_PI_2,
                ))
            })
            .or_else(|| ground([px, pz]))
    }
}

#[derive(Deserialize)]
#[serde(try_from = "toml::Value")]
pub(super) struct TimedEvent {
    pub t: f64,
    pub event: Event,
}

impl TryFrom<toml::Value> for TimedEvent {
    type Error = String;

    fn try_from(value: toml::Value) -> std::result::Result<Self, Self::Error> {
        let toml::Value::Table(mut fields) = value else {
            return Err("server_events requires a table per event".into());
        };
        let t = fields
            .remove("t")
            .and_then(|value| match value {
                toml::Value::Float(t) => Some(t),
                toml::Value::Integer(t) => Some(t as f64),
                _ => None,
            })
            .ok_or("server_events entry requires a numeric t")?;
        if !fields.contains_key("event")
            && let Some(key) = ["action", "type", "kind"]
                .into_iter()
                .find(|key| fields.get(*key).is_some_and(toml::Value::is_str))
            && let Some(name) = fields.remove(key)
        {
            fields.insert("event".into(), name);
        }
        let name = fields
            .get("event")
            .and_then(toml::Value::as_str)
            .ok_or("server_events entry requires an event name")?
            .to_owned();
        let event = toml::Value::Table(fields)
            .try_into()
            .map_err(|error| format!("server_events {name} at t={t}: {error}"))?;
        Ok(Self { t, event })
    }
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum Event {
    Die {
        killer: Option<String>,
        entity: Option<String>,
    },
    Experience {
        #[serde(alias = "delta")]
        amount: i64,
    },
    ZoneChange {
        zone: Zone,
        position: Option<[f32; 3]>,
        heading: Option<f32>,
    },
    NoticeTop {
        text: String,
    },
    LogosShout {
        from: Option<String>,
        text: String,
    },
    Whisper {
        from: String,
        text: String,
    },
    WarOpen {
        war: Option<u16>,
        zones: Option<Vec<u16>>,
        seconds: Option<u32>,
    },
    WarmapFlags {
        war: Option<u16>,
        owners: Vec<u8>,
    },
    WarmapScore {
        war: Option<u16>,
        nation1: i32,
        nation2: i32,
    },
    WarmapFlagChange {
        war: Option<u16>,
        flag: u8,
        owner: u8,
    },
    Durability {
        slot: Slot,
        value: u32,
        max: u32,
    },
    SelectWindow {
        kind: Option<WindowKind>,
        magic: Option<u32>,
    },
    ShowIcon {
        item: u32,
    },
    Provisions {
        nation: u8,
        points: u32,
    },
    #[serde(alias = "release")]
    ReleaseNpc {
        entity: String,
    },
    RemoteMove {
        entity: String,
        x: f32,
        z: f32,
        speed: Option<f32>,
        kind: Option<MoveKind>,
    },
    RemoteTurn {
        entity: String,
        heading: f32,
    },
    RemoteEmote {
        entity: String,
        emote: u16,
    },
    RemoteAttack {
        entity: String,
        target: String,
    },
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum WindowKind {
    Number(u16),
    Name(String),
}

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum MoveKind {
    Move,
    Stop,
}

impl Event {
    pub fn missing_feature(&self) -> Option<String> {
        match self {
            Self::SelectWindow { .. } => {
                Some("select_window needs a replay mapping to the item-extra window runtime".into())
            }
            Self::ShowIcon { item } => Some(format!(
                "show_icon for item {item} needs the item showcase runtime"
            )),
            Self::Provisions { nation, points } => Some(format!(
                "provisions ({points} for nation {nation}) needs a provisions message"
            )),
            _ => None,
        }
    }

    pub fn validate(&self, ids: &BTreeSet<&str>) -> Result<()> {
        let entity = |id: &str| -> Result<()> {
            if ids.contains(id) {
                return Ok(());
            }
            Err(format!("unknown placement {id:?}").into())
        };
        let literal = |text: &str, max| -> Result<()> {
            if !text.trim().is_empty() && text.len() <= max && !text.chars().any(char::is_control) {
                return Ok(());
            }
            Err("invalid event text".into())
        };
        match self {
            Self::Die {
                killer,
                entity: victim,
            } => {
                for id in [killer, victim]
                    .into_iter()
                    .flatten()
                    .filter(|id| id.as_str() != "self")
                {
                    entity(id)?;
                }
                if killer.is_some() && killer == victim {
                    return Err("die needs a killer other than its victim".into());
                }
            }
            Self::ZoneChange {
                zone,
                position,
                heading,
            } => {
                zone.validate()?;
                if position.is_some_and(|position| !position.into_iter().all(f32::is_finite))
                    || heading.is_some_and(|n| !n.is_finite())
                {
                    return Err("zone_change position and heading must be finite".into());
                }
            }
            Self::NoticeTop { text } => literal(text, 512)?,
            Self::LogosShout { from, text } => {
                if let Some(from) = from {
                    literal(from, 32)?;
                }
                literal(text, 512)?;
            }
            Self::Whisper { from, text } => {
                literal(from, 32)?;
                literal(text, 512)?;
            }
            Self::Durability { slot, value, max } => {
                slot.validate()?;
                if *max == 0 || value > max {
                    return Err("durability requires 0 <= value <= max and positive max".into());
                }
            }
            Self::SelectWindow { kind, magic } => match (kind, magic) {
                (Some(WindowKind::Number(kind)), None) if *kind != 0 => {}
                (Some(WindowKind::Name(kind)), Some(magic)) if kind == "disguise" && *magic != 0 => {}
                (None, Some(magic)) if *magic != 0 => {}
                _ => return Err("select_window needs a positive kind or disguise with a magic ID".into()),
            },
            Self::ShowIcon { item: 0 } => return Err("show_icon.item must be positive".into()),
            Self::Provisions { nation: 0, .. } => return Err("provisions.nation must be positive".into()),
            Self::WarOpen { zones, seconds, .. }
                if zones
                    .as_ref()
                    .is_some_and(|zones| zones.len() > 16 || zones.contains(&0))
                    || seconds.is_some_and(|seconds| seconds > 604800) =>
            {
                return Err("war_open needs at most 16 valid zones and up to 604800 seconds".into());
            }
            Self::WarmapFlags { owners, .. } if owners.len() > 256 => {
                return Err("warmap_flags may list at most 256 owners".into());
            }
            Self::RemoteMove {
                entity: id,
                x,
                z,
                speed,
                ..
            } => {
                entity(id)?;
                if !x.is_finite() || !z.is_finite() || speed.is_some_and(|n| !(0.0..=100.0).contains(&n)) {
                    return Err("remote_move requires finite x and z and speed in 0..=100".into());
                }
            }
            Self::RemoteTurn { entity: id, heading } => {
                entity(id)?;
                if !heading.is_finite() {
                    return Err("remote_turn heading must be finite".into());
                }
            }
            Self::ReleaseNpc { entity: id } | Self::RemoteEmote { entity: id, .. } => entity(id)?,
            Self::RemoteAttack { entity: id, target } => {
                entity(id)?;
                if target != "self" {
                    entity(target)?;
                }
                if id == target {
                    return Err("remote_attack cannot target the attacker".into());
                }
            }
            _ => {}
        }
        Ok(())
    }
}

pub(super) fn validate(placements: &[Placement], events: &[TimedEvent], rate: f64) -> Result<()> {
    let mut ids = BTreeSet::new();
    for placement in placements {
        placement.validate()?;
        if !ids.insert(placement.id.as_str()) || placement.id == "self" {
            return Err(format!("duplicate or reserved placement id {:?}", placement.id).into());
        }
    }
    for (index, event) in events.iter().enumerate() {
        if model::tick(event.t, rate).is_none()
            || index
                .checked_sub(1)
                .and_then(|prior| events.get(prior))
                .is_some_and(|prior| prior.t > event.t)
        {
            return Err(format!(
                "server_events entry {} requires a finite, nondecreasing t",
                index + 1
            )
            .into());
        }
        event
            .event
            .validate(&ids)
            .map_err(|error| format!("server_events entry {}: {error}", index + 1))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::session::start::Start;

    const CHARACTER: &str = r#"
[character]
race = 1
class = 1
level = 1
zone = 1
position = [5, 0, 5]
heading = 0
king = true
equipment = [["upper", 1], ["belt", 0], ["lower", 0], ["hands", 0], ["feet", 0]]
"#;

    const SCENARIO: &str = r#"
compare = "ui"
premium = 5
server_notes = "Rates captured in the test realm"
clan = { grade = 2, role = "leader" }
party = { size = 2 }
letters = [{ from = "Sender", title = "Parcel", text = "Hi", coins = 4, read = true, coins_taken = true }]

[[placements]]
id = "guard"
kind = "npc"
template = 1
type = 2
ground = [5, 6]
hold = true
dead = false

[[placements]]
id = "mob"
kind = "monster"
template = 2
within = 2
dead = true

[[placements]]
id = "friend"
kind = "player"
name = "Friendly Bot"
nation = 1
level = 2
race = 1
class = 1
gm = false
equipment = [{ slot = "upper", item = 1 }]
ahead = 1
heading = 90
party = true
friend = true
king = true
command_rank = 2

[[server_events]]
t = 0
event = "notice_top"
text = "A notice"
[[server_events]]
t = 0
event = "logos_shout"
from = "Sender"
text = "A shout"
[[server_events]]
t = 1
event = "whisper"
from = "Sender"
text = "A whisper"
[[server_events]]
t = 1
event = "die"
killer = "mob"
[[server_events]]
t = 2
event = "experience"
amount = -25
[[server_events]]
t = 2
event = "zone_change"
zone = 2
position = [6, 0, 6]
heading = 180
[[server_events]]
t = 2
event = "select_window"
kind = 11
[[server_events]]
t = 2
event = "select_window"
kind = "disguise"
magic = 200
[[server_events]]
t = 2
event = "show_icon"
item = 12
[[server_events]]
t = 2
event = "durability"
slot = "upper"
max = 100
value = 11
[[server_events]]
t = 3
event = "war_open"
[[server_events]]
t = 3
event = "warmap_flags"
owners = [1, 2]
[[server_events]]
t = 3
event = "warmap_score"
nation1 = 12
nation2 = 1
[[server_events]]
t = 3
event = "warmap_flag_change"
flag = 2
owner = 2
[[server_events]]
t = 3
event = "provisions"
nation = 2
points = 500
[[server_events]]
t = 3
event = "remote_move"
entity = "friend"
x = 5
z = 7
speed = 1
kind = "move"
[[server_events]]
t = 3
event = "remote_turn"
entity = "friend"
heading = 270
[[server_events]]
t = 3
event = "remote_emote"
entity = "guard"
emote = 1
[[server_events]]
t = 3
event = "remote_attack"
entity = "guard"
target = "self"
[[server_events]]
t = 3
event = "release_npc"
entity = "guard"
"#;

    fn parse(input: &str) -> Result<Start> {
        let source = format!("{input}\n{CHARACTER}");
        let start: Start = model::parse_toml(source.as_bytes())?;
        start.validate(60.0)?;
        Ok(start)
    }

    #[test]
    fn t_ref_02_reads_ref_020a_placements_and_server_events() {
        let start = parse(SCENARIO).unwrap();
        assert_eq!(start.server_events.len(), 20);
        assert_eq!(start.placements.len(), 3);
        assert_eq!(start.letters.len(), 1);
        assert_eq!(start.party.unwrap().size, 2);
        assert_eq!(start.clan.unwrap().grade, 2);
        assert_eq!(start.premium, Some(5));
        assert_eq!(start.character.king, Some(true));
    }

    #[test]
    fn t_ref_02_refuses_malformed_scenario_fields() {
        for (valid, invalid, error) in [
            ("size = 2", "size = 0", "party.size"),
            ("role = \"leader\"", "role = \"visitor\"", "visitor"),
            ("coins = 4", "coins = -4", "coins"),
            ("name = \"Friendly Bot\"", "name = \"\"", "player fields"),
            ("template = 2", "template = 0", "positive template"),
            ("ground = [5, 6]", "ground = [5, nan]", "ground, ahead or within"),
            ("within = 2", "within = -2", "ground, ahead or within"),
            ("ahead = 1", "ahead = 1\nwithin = 2", "ground, ahead or within"),
            ("gm = false", "gm = 4", "GM"),
            (
                "t = 0\nevent = \"notice_top\"",
                "t = -1\nevent = \"notice_top\"",
                "server_events",
            ),
            ("killer = \"mob\"", "killer = \"absent\"", "unknown placement"),
            (
                "position = [6, 0, 6]",
                "position = [6, inf, 6]",
                "zone_change position",
            ),
            ("value = 11", "value = 101", "durability"),
            ("magic = 200", "magic = 0", "select_window"),
            ("item = 12", "item = 0", "show_icon.item"),
            ("points = 500", "points = -1", "provisions"),
            ("speed = 1", "speed = 200", "remote_move"),
            ("heading = 270", "heading = nan", "remote_turn"),
            ("emote = 1", "emote = -1", "emote"),
            ("target = \"self\"", "target = \"guard\"", "attacker"),
            (
                "event = \"release_npc\"",
                "event = \"release_player\"",
                "release_player",
            ),
        ] {
            let invalid = SCENARIO.replace(valid, invalid);
            let message = parse(&invalid).err().unwrap().to_string();
            assert!(message.contains(error), "{error:?} missing in {message}");
        }
    }
}
