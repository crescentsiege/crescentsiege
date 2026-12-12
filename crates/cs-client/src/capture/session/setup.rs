//! REF-020A scenario fields beyond the recorded player and input state.

use std::collections::BTreeSet;

use cs_engine::assets::Result;
use serde::Deserialize;

use super::{
    model,
    start::{Equipment, Nation, Slot, Zone},
};

/// The character's clan. Q-1726: `type` is the clan's tier (the legacy clan type code); a grade left out is the one
/// the server gives the clan (CSS-023). Q-1728: with neither, the clan is created as a new clan would be.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Clan {
    pub grade: Option<u8>,
    pub role: ClanRole,
    #[serde(rename = "type")]
    pub tier: Option<u8>,
    #[serde(default)]
    pub points: u64,
    pub cloak: Option<Cloak>,
}

impl Clan {
    pub fn validate(&self) -> Result<()> {
        if self.grade == Some(0) || self.tier == Some(0) {
            return Err("clan.grade and clan.type must be positive".into());
        }
        if let Some(cloak) = &self.cloak {
            cloak.id()?;
        }
        Ok(())
    }
}

/// `"none"` or a `clan_cloaks` row ID (Q-1728: an ID with no row is refused when the replay seeds the clan).
#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum Cloak {
    Number(u32),
    Name(String),
}

impl Cloak {
    /// The cloak number, 0 for none.
    pub fn id(&self) -> Result<u16> {
        match self {
            Self::Name(name) if name == "none" => Ok(0),
            Self::Number(id) => u16::try_from(*id)
                .ok()
                .filter(|&id| id != 0)
                .ok_or_else(|| format!("clan.cloak {id} is not a cloak number").into()),
            Self::Name(name) => Err(format!("clan.cloak {name:?} must be \"none\" or a cloak number").into()),
        }
    }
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
    /// The placement's GM level. Q-1728: `gm = true` is `authority`, the level a start's character `gm` gives (the
    /// higher of `hud.gm_level` and `controls.gm_level`); a number is that level.
    pub fn level(&self, authority: cs_storage::GmLevel) -> Result<cs_storage::GmLevel> {
        match self {
            Self::Enabled(true) => Ok(authority),
            Self::Enabled(false) => Ok(cs_storage::GmLevel::Player),
            Self::Level(number) => Ok(cs_storage::GmLevel::try_from(*number)?),
        }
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
    /// REF-020A setups: a member of the character's clan.
    #[serde(default)]
    pub clan_member: bool,
    /// REF-020A setups: `false` keeps a placed player offline (a clan member or friend who is not in the world).
    pub online: Option<bool>,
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

/// Q-1731: the reserved ID that names the capture's own character wherever an event takes a placement ID. `self`
/// is kept as its older spelling.
pub(super) const CHARACTER: &str = "character";

/// Q-1731: whether an event's placement ID names the capture's own character.
pub(super) fn is_own(id: &str) -> bool {
    id == CHARACTER || id == "self"
}

/// An event's placement ID with the capture's own character always spelled `character`.
fn canonical(id: &str) -> &str {
    if is_own(id) { CHARACTER } else { id }
}

impl PlacementKind {
    fn name(&self) -> &'static str {
        match self {
            Self::Player => "player",
            Self::Npc => "npc",
            Self::Monster => "monster",
        }
    }
}

impl Placement {
    /// Q-1731: whether the placement gives a position (`ground`, `ahead` or `within`). A player without one stands
    /// at the zone's start point; an npc without one is the zone's own spawn of its template.
    pub fn has_position(&self) -> bool {
        self.ground.is_some() || self.ahead.is_some() || self.within.is_some()
    }

    pub fn validate(&self) -> Result<()> {
        model::identifier(&self.id, "placement id")?;
        if [self.ground.is_some(), self.ahead.is_some(), self.within.is_some()]
            .into_iter()
            .filter(|&specified| specified)
            .count()
            > 1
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
                "placement {:?} requires a valid id and at most one finite ground, ahead or within position",
                self.id
            )
            .into());
        }
        if self.kind != PlacementKind::Player {
            // Q-1731: an npc or monster needs its template; only an npc may leave out its position (the zone's own
            // spawn of the template).
            if self.template.is_none_or(|template| template == 0) {
                return Err(format!(
                    "{} placement {:?} needs a positive template",
                    self.kind.name(),
                    self.id
                )
                .into());
            }
            if self.kind == PlacementKind::Monster && !self.has_position() {
                return Err(format!(
                    "monster placement {:?} needs a ground, ahead or within position",
                    self.id
                )
                .into());
            }
            // REF-020A: the server takes an NPC type as one byte.
            if let Some(kind) = self.npc_type.filter(|&kind| kind > u16::from(u8::MAX)) {
                return Err(format!(
                    "{} placement {:?}: type {kind} is above 255",
                    self.kind.name(),
                    self.id
                )
                .into());
            }
        }
        if self.kind == PlacementKind::Player {
            if self.online == Some(false) && (self.party || self.hold) {
                return Err(format!("offline placement {:?} cannot be in the party", self.id).into());
            }
            if self.template.is_some()
                || self.npc_type.is_some()
                || self.hold
                || self.name.as_ref().is_some_and(|name| name.trim().is_empty())
                || self.nation.as_ref().is_some_and(|nation| !nation.is_valid())
                || matches!(
                    (self.race, self.class, self.level),
                    (Some(0), _, _) | (_, Some(0), _) | (_, _, Some(0))
                )
            {
                return Err(format!("invalid player fields for placement {:?}", self.id).into());
            }
            if let Some(gm) = &self.gm {
                gm.level(cs_storage::GmLevel::Player)?;
            }
            for entry in &self.equipment {
                entry.validate()?;
            }
        } else if self.party
            || self.friend
            || self.clan_member
            || self.online.is_some()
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
                "{} placement {:?} takes only NPC fields",
                self.kind.name(),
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
    /// Q-1728: `amount` (a change) or `percent` (the experience bar's fill afterwards, as `experience_percent`).
    Experience {
        #[serde(alias = "delta")]
        amount: Option<i64>,
        percent: Option<f64>,
    },
    ZoneChange {
        zone: Zone,
        position: Option<[f32; 3]>,
        heading: Option<f32>,
    },
    /// Q-1731: `from` is the sender, a placement ID or `character`.
    NoticeTop {
        text: String,
        from: Option<String>,
    },
    LogosShout {
        from: Option<String>,
        text: String,
    },
    Whisper {
        from: String,
        text: String,
    },
    /// Q-1731: without `war`, the profile's war holding the next `zone_change` zone, else its only nation war.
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
        nation: Nation,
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
    // The README-listed events of REF-020A setups (Q-1726): `from`, `member` and `clan` name placements.
    TradeRequest {
        from: String,
    },
    TradeOffer {
        from: String,
        item: u32,
        count: u32,
    },
    TradeDecide {
        from: String,
    },
    TradeCancel {
        from: String,
    },
    PartyInvite {
        from: String,
    },
    /// Status layer `kind` (1 to 255) of `member`, the character or a placed player in its party, turned on for a
    /// nonzero `value` and off for 0.
    PartyStatus {
        member: String,
        kind: u16,
        value: i64,
    },
    /// The quest list of the NPC template `greeting` (an engine template ID, as a placement's `template`; REF-020A,
    /// Q-1750). `npc` 0 sends it with no NPC; any other `npc`, also an engine template ID, is the template of the NPC
    /// it opens at: the first npc placement of that template that is alive, else the zone's own spawn of it.
    QuestMenu {
        greeting: u32,
        npc: u32,
    },
    AllianceInvite {
        from: String,
    },
    AllianceJoin {
        clan: String,
        main: Option<String>,
    },
    AllianceLeave {
        clan: String,
    },
    RoomJoin {
        from: String,
        /// Q-1747: the room's password, when the room is locked.
        #[serde(default)]
        password: Option<String>,
    },
    RoomChat {
        from: String,
        text: String,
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
            // Q-1731: the replay drives placed characters and its own NPCs, not the capture's own character.
            Self::RemoteMove { entity, .. }
            | Self::RemoteTurn { entity, .. }
            | Self::RemoteEmote { entity, .. }
            | Self::RemoteAttack { entity, .. }
            | Self::ReleaseNpc { entity }
                if is_own(entity) =>
            {
                Some(format!(
                    "{} of the capture's own character needs a replay hook",
                    self.name()
                ))
            }
            // A placed player's request: the capture's own character makes its requests through the steps.
            _ if self.players().any(is_own) => Some(format!(
                "{} of the capture's own character needs a replay hook",
                self.name()
            )),
            _ => None,
        }
    }

    /// The placed players whose clients make this event's request: the requester, and for `alliance_join` the
    /// joining clan's chief, who answers (and `main`, the inviter, when it is a placed player). The capture's own
    /// character as `main` invites through the replay's own client.
    pub fn players(&self) -> impl Iterator<Item = &str> {
        let (first, second) = match self {
            Self::TradeRequest { from }
            | Self::TradeOffer { from, .. }
            | Self::TradeDecide { from }
            | Self::TradeCancel { from }
            | Self::PartyInvite { from }
            | Self::AllianceInvite { from }
            | Self::RoomJoin { from, .. }
            | Self::RoomChat { from, .. }
            | Self::AllianceLeave { clan: from } => (Some(from.as_str()), None),
            Self::AllianceJoin { clan, main } => {
                (Some(clan.as_str()), main.as_deref().filter(|main| !is_own(main)))
            }
            _ => (None, None),
        };
        first.into_iter().chain(second)
    }

    /// The placed players that lead a clan of their own for this event: the chief that invites the character's
    /// clan, and the clan that joins (or leaves) an alliance and the alliance's inviting `main`.
    pub fn clan_chiefs(&self) -> impl Iterator<Item = &str> {
        let chiefs = matches!(
            self,
            Self::AllianceInvite { .. } | Self::AllianceJoin { .. } | Self::AllianceLeave { .. }
        );
        chiefs.then(|| self.players()).into_iter().flatten()
    }

    /// The event's name in a setup, for messages.
    pub fn name(&self) -> &'static str {
        match self {
            Self::RemoteMove { .. } => "remote_move",
            Self::RemoteTurn { .. } => "remote_turn",
            Self::RemoteEmote { .. } => "remote_emote",
            Self::RemoteAttack { .. } => "remote_attack",
            Self::ReleaseNpc { .. } => "release_npc",
            Self::TradeRequest { .. } => "trade_request",
            Self::TradeOffer { .. } => "trade_offer",
            Self::TradeDecide { .. } => "trade_decide",
            Self::TradeCancel { .. } => "trade_cancel",
            Self::PartyInvite { .. } => "party_invite",
            Self::AllianceInvite { .. } => "alliance_invite",
            Self::AllianceJoin { .. } => "alliance_join",
            Self::AllianceLeave { .. } => "alliance_leave",
            Self::RoomJoin { .. } => "room_join",
            Self::RoomChat { .. } => "room_chat",
            Self::PartyStatus { .. } => "party_status",
            Self::QuestMenu { .. } => "quest_menu",
            _ => "server event",
        }
    }

    pub fn validate(&self, ids: &BTreeSet<&str>) -> Result<()> {
        // Q-1731: `character` (or `self`) names the capture's own character wherever an event takes a placement ID.
        let entity = |id: &str| -> Result<()> {
            if is_own(id) || ids.contains(id) {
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
                for id in [killer, victim].into_iter().flatten() {
                    entity(id)?;
                }
                let victim = victim.as_deref().map_or(CHARACTER, canonical);
                if killer.as_deref().map(canonical) == Some(victim) {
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
            Self::Experience { amount, percent } => match (amount, percent) {
                (Some(_), None) => {}
                (None, Some(percent)) if (0.0..=100.0).contains(percent) => {}
                _ => return Err("experience needs an amount or a percent in 0..=100, not both".into()),
            },
            Self::NoticeTop { text, from } => {
                literal(text, 512)?;
                if let Some(from) = from {
                    entity(from)?;
                }
            }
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
            Self::PartyStatus { kind, .. } if !(1..=u16::from(u8::MAX)).contains(kind) => {
                return Err(format!("party_status.kind {kind} must be 1 to 255").into());
            }
            Self::QuestMenu { greeting: 0, .. } => {
                return Err("quest_menu.greeting must be a positive NPC template".into());
            }
            Self::Provisions { nation, .. } if !nation.is_valid() => {
                return Err("provisions.nation must be a positive ID or a name".into());
            }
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
            Self::TradeRequest { from }
            | Self::TradeDecide { from }
            | Self::TradeCancel { from }
            | Self::PartyInvite { from }
            | Self::AllianceInvite { from }
            | Self::RoomJoin { from, .. }
            | Self::PartyStatus { member: from, .. }
            | Self::AllianceLeave { clan: from } => entity(from)?,
            Self::AllianceJoin { clan, main } => {
                entity(clan)?;
                if let Some(main) = main {
                    entity(main)?;
                }
            }
            Self::RoomChat { from, text } => {
                entity(from)?;
                literal(text, 512)?;
            }
            Self::TradeOffer { from, item, count } => {
                entity(from)?;
                if *item == 0 || *count == 0 {
                    return Err("trade_offer needs a positive item and count".into());
                }
            }
            Self::RemoteAttack { entity: id, target } => {
                entity(id)?;
                entity(target)?;
                if id == target || (is_own(id) && is_own(target)) {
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
        if is_own(&placement.id) {
            return Err(format!(
                "placement id {:?} is reserved for the capture's own character",
                placement.id
            )
            .into());
        }
        if !ids.insert(placement.id.as_str()) {
            return Err(format!("duplicate placement id {:?}", placement.id).into());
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
        // A party member's status is the character's, or a placed player's in the world.
        let member = match &event.event {
            Event::PartyStatus { member, .. } => Some(member.as_str()),
            _ => None,
        };
        // A placed player's request needs a player placement in the world to make it.
        if let Some(id) = event.event.players().chain(member).find(|id| {
            !is_own(id)
                && !placements.iter().any(|placement| {
                    placement.id == *id
                        && placement.kind == PlacementKind::Player
                        && placement.online != Some(false)
                })
        }) {
            return Err(format!(
                "server_events entry {}: {} needs {id:?} to be a player placement in the world",
                index + 1,
                event.event.name()
            )
            .into());
        }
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
        assert_eq!(start.clan.unwrap().grade, Some(2));
        assert_eq!(start.premium, Some(5));
        assert_eq!(start.character.king, Some(true));
    }

    /// Q-1733: a player placement's and a `provisions` event's `nation` is an ID or a name; a zero ID or an empty
    /// name is refused.
    #[test]
    fn q1733_placement_and_provisions_take_a_nation_name() {
        let named = SCENARIO
            .replace(
                "name = \"Friendly Bot\"\nnation = 1",
                "name = \"Friendly Bot\"\nnation = \"Sea Harbor\"",
            )
            .replace(
                "event = \"provisions\"\nnation = 2",
                "event = \"provisions\"\nnation = \"hill\"",
            );
        let start = parse(&named).unwrap();
        let friend = start
            .placements
            .iter()
            .find(|placement| placement.id == "friend")
            .unwrap();
        assert!(friend.nation.as_ref().unwrap().names("sea-harbor"));
        let provisions = start
            .server_events
            .iter()
            .find_map(|timed| matches!(timed.event, Event::Provisions { .. }).then_some(&timed.event))
            .unwrap();
        assert_eq!(
            provisions.missing_feature().unwrap(),
            "provisions (500 for nation \"hill\") needs a provisions message"
        );
        for (valid, invalid, error) in [
            ("nation = 1", "nation = \"0\"", "player fields"),
            ("nation = 1", "nation = \" \"", "player fields"),
            ("nation = 2\npoints", "nation = 0\npoints", "provisions.nation"),
            ("nation = 2\npoints", "nation = \"\"\npoints", "provisions.nation"),
        ] {
            assert!(SCENARIO.contains(valid), "{valid}");
            let message = parse(&SCENARIO.replacen(valid, invalid, 1))
                .err()
                .unwrap()
                .to_string();
            assert!(message.contains(error), "{error:?} missing in {message}");
        }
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

    /// Q-1728: `notes` and the labels `race_name` and `class_name` are comments anywhere; an `experience` event takes
    /// `amount` or `percent`, not both.
    #[test]
    fn q1728_reads_notes_labels_and_experience_percent() {
        let scenario = SCENARIO
            .replace(
                "event = \"experience\"\namount = -25",
                "event = \"experience\"\npercent = 37.5\nnotes = \"the bar's fill\"",
            )
            .replace(
                "name = \"Friendly Bot\"",
                "name = \"Friendly Bot\"\nrace_name = \"Synthetic\"\nclass_name = \"Tester\"\nnotes = \"x\"",
            )
            .replace("compare = \"ui\"", "compare = \"ui\"\nnotes = \"setup prose\"");
        let start = parse(&format!(
            "{scenario}\n[[server_events]]\nt = 4\nevent = \"die\"\ncause_notes = \"a fall\""
        ))
        .unwrap();
        let percent = start.server_events.iter().find_map(|timed| match timed.event {
            Event::Experience { amount, percent } => Some((amount, percent)),
            _ => None,
        });
        assert_eq!(percent, Some((None, Some(37.5))));
        let character = CHARACTER.replace(
            "king = true",
            "king = true\nrace_name = \"Synthetic\"\nclass_name = \"Tester\"",
        );
        let start: Start = model::parse_toml(format!("{SCENARIO}\n{character}").as_bytes()).unwrap();
        start.validate(60.0).unwrap();
        for (valid, invalid) in [
            ("percent = 37.5", "percent = 37.5\namount = 2"),
            ("percent = 37.5", "percent = 100.5"),
            ("percent = 37.5", "percent_of = 37.5"),
        ] {
            assert!(scenario.contains(valid));
            let message = parse(&scenario.replace(valid, invalid))
                .err()
                .unwrap()
                .to_string();
            assert!(message.contains("experience"), "{invalid}: {message}");
        }
    }

    fn refusal(scenario: &str) -> String {
        parse(scenario).err().unwrap().to_string()
    }

    /// Q-1731: a player may leave out its position (the zone's start point), and an npc with a template may (the
    /// zone's own spawn of it); an npc with neither template nor position is refused.
    #[test]
    fn q1731_player_and_npc_placements_may_leave_out_their_position() {
        let start = parse(
            &SCENARIO
                .replace("ground = [5, 6]\n", "")
                .replace("ahead = 1\n", ""),
        )
        .unwrap();
        assert!(start.placements.iter().all(|placement| match placement.kind {
            PlacementKind::Monster => placement.has_position(),
            _ => !placement.has_position(),
        }));
        let message = refusal(
            &SCENARIO
                .replace("template = 1\n", "")
                .replace("ground = [5, 6]\n", ""),
        );
        assert!(
            message.contains("npc placement \"guard\" needs a positive template"),
            "{message}"
        );
    }

    /// Q-1731: a monster placement needs a template, and (as before) a position.
    #[test]
    fn q1731_monster_without_a_template_is_refused() {
        let message = refusal(&SCENARIO.replace("template = 2\n", ""));
        assert!(
            message.contains("monster placement \"mob\" needs a positive template"),
            "{message}"
        );
        let message = refusal(&SCENARIO.replace("within = 2\n", ""));
        assert!(
            message.contains("monster placement \"mob\" needs a ground, ahead or within position"),
            "{message}"
        );
    }

    /// Q-1731: `character` is the capture's own character as an event's killer, target, entity or sender, and no
    /// placement may take it as its ID.
    #[test]
    fn q1731_character_is_the_reserved_id_of_the_capture_own_character() {
        let own = SCENARIO
            .replace("killer = \"mob\"", "killer = \"character\"\nentity = \"friend\"")
            .replace("target = \"self\"", "target = \"character\"")
            .replace("text = \"A notice\"", "text = \"A notice\"\nfrom = \"character\"");
        let start = parse(&own).unwrap();
        let die = start.server_events.iter().find_map(|timed| match &timed.event {
            Event::Die { killer, entity } => Some((killer.as_deref(), entity.as_deref())),
            _ => None,
        });
        assert_eq!(die, Some((Some("character"), Some("friend"))));
        // The character cannot kill itself, by either spelling.
        for victim in ["", "\nentity = \"character\"", "\nentity = \"self\""] {
            let message =
                refusal(&SCENARIO.replace("killer = \"mob\"", &format!("killer = \"character\"{victim}")));
            assert!(
                message.contains("killer other than its victim"),
                "{victim}: {message}"
            );
        }
        let message = refusal(&own.replace("entity = \"guard\"\ntarget", "entity = \"self\"\ntarget"));
        assert!(message.contains("cannot target the attacker"), "{message}");
        let message = refusal(&SCENARIO.replace("id = \"friend\"", "id = \"character\""));
        assert!(
            message.contains("placement id \"character\" is reserved for the capture's own character"),
            "{message}"
        );
        // The replay drives placed characters and NPCs, not the capture's own character.
        let turn = SCENARIO.replace("entity = \"friend\"\nheading", "entity = \"character\"\nheading");
        let start = parse(&turn).unwrap();
        let reasons: Vec<_> = start
            .server_events
            .iter()
            .filter_map(|timed| timed.event.missing_feature())
            .filter(|reason| reason.contains("own character"))
            .collect();
        assert_eq!(
            reasons,
            ["remote_turn of the capture's own character needs a replay hook"]
        );
    }

    /// Q-1731: `notice_top` takes an optional `from`, a placement ID or `character`.
    #[test]
    fn q1731_notice_top_takes_a_sender() {
        for from in ["friend", "guard", "character"] {
            let scenario = SCENARIO.replace(
                "text = \"A notice\"",
                &format!("text = \"A notice\"\nfrom = \"{from}\""),
            );
            let start = parse(&scenario).unwrap();
            assert!(
                matches!(&start.server_events[0].event, Event::NoticeTop { from: Some(id), .. } if id == from),
                "{from}"
            );
        }
        let message =
            refusal(&SCENARIO.replace("text = \"A notice\"", "text = \"A notice\"\nfrom = \"stranger\""));
        assert!(message.contains("unknown placement \"stranger\""), "{message}");
    }

    /// REF-020A: the placed players' requests (`trade_*`, `party_invite`, `alliance_*`, `room_*`) are replayed, so they
    /// are not refused as missing; `provisions` still needs a provisions message. A request
    /// needs a player placement in the world to make it; the capture's own character makes its requests through the
    /// steps, except as an `alliance_join`'s `main`.
    /// Q-1747: `room_join` takes an optional `password`, none by default.
    #[test]
    fn q1747_room_join_takes_an_optional_password() {
        let event = |body: &str| {
            format!("{SCENARIO}\n[[server_events]]\nt = 4\nevent = 'room_join'\nfrom = 'friend'\n{body}\n")
        };
        for (body, password) in [("", None), ("password = 'pw'", Some("pw".to_owned()))] {
            let start = parse(&event(body)).unwrap();
            let Event::RoomJoin { password: read, .. } = &start.server_events.last().unwrap().event else {
                unreachable!("a room_join event");
            };
            assert_eq!(read, &password, "{body}");
        }
    }

    #[test]
    fn ref_020a_placed_player_events_need_a_player_placement() {
        let with = |events: &str| format!("{SCENARIO}\n{events}");
        let event = |body: &str| format!("[[server_events]]\nt = 4\n{body}\n");
        let replayed = [
            "event = 'trade_request'\nfrom = 'friend'",
            "event = 'trade_offer'\nfrom = 'friend'\nitem = 1\ncount = 2",
            "event = 'trade_decide'\nfrom = 'friend'",
            "event = 'trade_cancel'\nfrom = 'friend'",
            "event = 'party_invite'\nfrom = 'friend'",
            "event = 'alliance_invite'\nfrom = 'friend'",
            "event = 'alliance_join'\nclan = 'friend'",
            "event = 'alliance_join'\nclan = 'friend'\nmain = 'character'",
            "event = 'alliance_leave'\nclan = 'friend'",
            "event = 'room_join'\nfrom = 'friend'",
            "event = 'room_chat'\nfrom = 'friend'\ntext = 'Hi'",
        ];
        for body in replayed {
            let start = parse(&with(&event(body))).unwrap();
            let last = &start.server_events.last().unwrap().event;
            assert_eq!(last.missing_feature(), None, "{body}");
            assert_eq!(last.players().collect::<Vec<_>>(), ["friend"], "{body}");
        }
        let start = parse(&with(&event("event = 'alliance_join'\nclan = 'friend'\nmain = 'friend2'")).replace(
            "[[server_events]]\nt = 0\nevent = \"notice_top\"",
            "[[placements]]\nid = 'friend2'\nkind = 'player'\n[[server_events]]\nt = 0\nevent = \"notice_top\"",
        ))
        .unwrap();
        let join = &start.server_events.last().unwrap().event;
        assert_eq!(join.players().collect::<Vec<_>>(), ["friend", "friend2"]);
        assert_eq!(join.clan_chiefs().collect::<Vec<_>>(), ["friend", "friend2"]);
        for (body, reason) in [
            (
                "event = 'trade_request'\nfrom = 'character'",
                "trade_request of the capture's own character needs a replay hook",
            ),
            (
                "event = 'alliance_join'\nclan = 'self'\nmain = 'friend'",
                "alliance_join of the capture's own character needs a replay hook",
            ),
        ] {
            let start = parse(&with(&event(body))).unwrap();
            let last = &start.server_events.last().unwrap().event;
            assert_eq!(last.missing_feature().as_deref(), Some(reason), "{body}");
        }
        for (body, refused) in [
            ("event = 'room_join'\nfrom = 'guard'", "room_join needs \"guard\""),
            (
                "event = 'alliance_leave'\nclan = 'mob'",
                "alliance_leave needs \"mob\"",
            ),
            (
                "event = 'room_chat'\nfrom = 'friend'\ntext = ' '",
                "invalid event text",
            ),
            (
                "event = 'trade_offer'\nfrom = 'friend'\nitem = 0\ncount = 1",
                "positive item",
            ),
        ] {
            let message = refusal(&with(&event(body)));
            assert!(message.contains(refused), "{refused:?} missing in {message}");
        }
        let offline = SCENARIO.replace("party = true\nfriend = true", "friend = true\nonline = false");
        let message = refusal(&format!(
            "{offline}\n{}",
            event("event = 'party_invite'\nfrom = 'friend'")
        ));
        assert!(
            message.contains("party_invite needs \"friend\" to be a player placement in the world"),
            "{message}"
        );
    }

    /// REF-020A: `party_status` and `quest_menu` run through the server's replay hooks, so they are not refused as
    /// missing. `party_status` takes a kind of 1 to 255 (the server's one-byte layer) for the character or a player
    /// placement in the world; `quest_menu` a positive greeting template; a placement's `type` is at most 255.
    #[test]
    fn ref_020a_party_status_quest_menu_and_type_take_the_server_hook_ranges() {
        let with = |body: &str| format!("{SCENARIO}\n[[server_events]]\nt = 4\n{body}\n");
        for body in [
            "event = 'party_status'\nmember = 'friend'\nkind = 255\nvalue = 0",
            "event = 'party_status'\nmember = 'character'\nkind = 1\nvalue = -3",
            "event = 'quest_menu'\ngreeting = 3\nnpc = 0",
            "event = 'quest_menu'\ngreeting = 3\nnpc = 3",
        ] {
            let start = parse(&with(body)).unwrap();
            assert_eq!(
                start.server_events.last().unwrap().event.missing_feature(),
                None,
                "{body}"
            );
        }
        for (body, refused) in [
            (
                "event = 'party_status'\nmember = 'friend'\nkind = 256\nvalue = 1",
                "party_status.kind 256 must be 1 to 255",
            ),
            (
                "event = 'party_status'\nmember = 'friend'\nkind = 0\nvalue = 1",
                "party_status.kind 0 must be 1 to 255",
            ),
            (
                "event = 'party_status'\nmember = 'guard'\nkind = 1\nvalue = 1",
                "party_status needs \"guard\" to be a player placement in the world",
            ),
            (
                "event = 'quest_menu'\ngreeting = 0\nnpc = 0",
                "quest_menu.greeting must be a positive NPC template",
            ),
        ] {
            let message = refusal(&with(body));
            assert!(message.contains(refused), "{refused:?} missing in {message}");
        }
        let message = refusal(&SCENARIO.replace("type = 2", "type = 256"));
        assert!(
            message.contains("npc placement \"guard\": type 256 is above 255"),
            "{message}"
        );
        parse(&SCENARIO.replace("type = 2", "type = 255")).unwrap();
    }
}
