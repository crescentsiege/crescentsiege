//! REF-020A scenario fields beyond the recorded player and input state.

use std::collections::BTreeSet;

use cs_engine::assets::Result;
use cs_formats::zone_server::ObjectService;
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
    /// Q-1806: a path in the reference repository to a PNG of `clans.symbol.size`, the clan's approved symbol.
    pub symbol: Option<String>,
}

impl Clan {
    pub fn validate(&self) -> Result<()> {
        if self.grade == Some(0) || self.tier == Some(0) {
            return Err("clan.grade and clan.type must be positive".into());
        }
        // Q-1806: the symbol is a file the reference repository holds, named from its root.
        if let Some(symbol) = &self.symbol
            && (symbol.is_empty()
                || std::path::Path::new(symbol).is_absolute()
                || symbol.starts_with(['/', '\\']))
        {
            return Err(format!(
                "clan.symbol {symbol:?} must be a path relative to the reference repository's root"
            )
            .into());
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
    /// Q-1890 (REF-020A): the member leading the party, a placement `id` of a party member, or `"character"` (the
    /// default).
    pub leader: Option<String>,
    /// Q-1975 (REF-020A): whether the start's party holds the character (the default). Without it the party is the
    /// placements' alone, led by the placement `leader` names, and the character joins it through an invitation in
    /// its steps or server events.
    pub character: Option<bool>,
}

impl Party {
    /// Q-1890: the placement ID of the party member that leads the party, `None` when the character leads.
    pub fn leader(&self) -> Option<&str> {
        self.leader.as_deref().filter(|id| !is_own(id))
    }

    /// Q-1975: whether the start's party holds the character; `character`, default true.
    pub fn character(&self) -> bool {
        self.character.unwrap_or(true)
    }

    /// Q-1890: `leader` is `"character"` or the ID of a player placement in the world with `party = true`.
    /// Q-1975: a party without the character needs such a placement to lead it.
    pub fn validate(&self, placements: &[Placement]) -> Result<()> {
        let Some(leader) = self.leader() else {
            if !self.character() {
                return Err(
                    "party.character = false needs party.leader to name a player placement with party = true (Q-1975)"
                        .into(),
                );
            }
            return Ok(());
        };
        let placement = placements
            .iter()
            .find(|placement| placement.id == leader)
            .ok_or_else(|| {
                format!("party.leader {leader:?} is neither \"character\" nor a placement id (Q-1890)")
            })?;
        if !placement.party || placement.kind != PlacementKind::Player || placement.online == Some(false) {
            return Err(format!(
                "party.leader {leader:?} must be a player placement in the world with party = true (Q-1890)"
            )
            .into());
        }
        Ok(())
    }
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
    /// REF-020A (Q-1819): with `type`, the NPC's routing feature: one of WAR-007's actions, or `"none"`.
    pub feature: Option<String>,
    /// REF-020A (Q-1940): with `type`, the key of the release's `item_services` row the NPC's talk opens, as the
    /// `service` of a template of that type would. Q-2210: an `object` placement's zone object service (ZON-101
    /// `[[object]]` `service`, such as `"warp"`).
    pub service: Option<String>,
    #[serde(default)]
    pub dead: bool,
    pub name: Option<String>,
    /// A player's nation; Q-2210: an `object` placement's zone object nation, 0 (none, the default) or a nation.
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
    /// Q-1906 (REF-020A): the share, from 0 to 1, of a placed player's derived maximum HP it has; 1 when left out.
    /// For bars a frame shows part-full.
    pub hp_fraction: Option<f64>,
    /// Q-1906 (REF-020A): as `hp_fraction`, for MP.
    pub mp_fraction: Option<f64>,
    /// Q-2054 (REF-020A): a monster placement's drop at its death; the template's drop table when left out.
    pub loot: Option<Loot>,
    /// TST-050 (Q-2324): a monster that takes hits and never strikes back. A placed monster is held (Q-1761), and a
    /// held NPC runs no AI, so it neither searches, pursues nor reacts to a strike: the replay holds it.
    #[serde(default)]
    pub peaceful: bool,
    /// REF-020A (Q-2349): the placement is the character's selection before t = 0, as if it had been picked. Left
    /// out, a played start's `target` placement takes true (TST-050, [`default_played_selection`]) and every other
    /// placement false.
    pub selected: Option<bool>,
    /// Q-2645 (REF-020A): a monster's or npc's recorded path, timed points `[t, x, z]` in the capture's time and the
    /// placement's coordinates ([`super::walk`]). Such a placement is held: it has no AI of its own.
    pub walk: Option<Vec<Vec<f64>>>,
    /// Q-2681 (REF-020A): instead of a `walk`, the recording's own movement messages `[t, x, z, speed]` in the
    /// capture's time and the placement's coordinates, each sent as it was ([`super::walk::move_rows`]). Such a
    /// placement is held as a walking one is.
    pub moves: Option<Vec<Vec<f64>>>,
}

impl Placement {
    /// Q-2645 (REF-020A): the placement's `walk` points; `None` without a walk. Checked by [`Self::validate`].
    pub fn walk_points(&self) -> Result<Option<Vec<super::walk::WalkPoint>>> {
        Ok(self
            .walk
            .as_deref()
            .map(|raw| super::walk::points(&self.id, raw))
            .transpose()?)
    }

    /// Q-2681 (REF-020A): the placement's `moves` rows; `None` without them. Checked by [`Self::validate`].
    pub fn move_rows(&self) -> Result<Option<Vec<super::walk::MoveRow>>> {
        Ok(self
            .moves
            .as_deref()
            .map(|raw| super::walk::move_rows(&self.id, raw))
            .transpose()?)
    }

    /// Q-2645, Q-2681 (REF-020A): whether the placement follows a recorded path, a `walk` or `moves`, and so has no AI
    /// of its own.
    pub fn follows_path(&self) -> bool {
        self.walk.is_some() || self.moves.is_some()
    }

    /// REF-020A (Q-2349): whether the placement starts selected.
    pub fn selected(&self) -> bool {
        self.selected == Some(true)
    }
}

/// REF-020A (Q-2349): the placement ID a played start (TST-050) selects unless it says `selected = false`.
pub(super) const PLAYED_TARGET: &str = "target";

/// REF-020A (Q-2349): in a played start, the `target` placement leaving `selected` out takes true, when it is a
/// monster, an npc or a player (the kinds that can be selected); a non-played start keeps every default false.
pub(super) fn default_played_selection(placements: &mut [Placement]) {
    for placement in placements.iter_mut().filter(|placement| {
        placement.id == PLAYED_TARGET
            && placement.selected.is_none()
            && placement.kind != PlacementKind::Object
    }) {
        placement.selected = Some(true);
    }
}

/// Q-2054 (REF-020A): what a placed monster drops at its death.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Loot {
    /// The template's drop table rolls, as in play.
    #[default]
    Table,
    /// No drop.
    None,
    /// A drop always appears: the table's roll, or the template's money alone when the roll is empty.
    Chest,
}

impl Loot {
    /// The value's spelling in a setup, for messages.
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Table => "table",
            Self::None => "none",
            Self::Chest => "chest",
        }
    }
}

#[derive(Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum PlacementKind {
    #[default]
    Player,
    Npc,
    Monster,
    /// Q-2210 (REF-020A): spawns nothing; names the start zone's placed object with its `service` and `nation`
    /// nearest the character's start, which a step's `entity` acts on where CS draws its shape.
    Object,
}

/// Q-2210 (REF-020A): the zone object services (ZON-101 `[[object]]` `service`) an `object` placement may name.
const OBJECT_SERVICES: [(&str, ObjectService); 5] = [
    ("bind", ObjectService::Bind),
    ("warp", ObjectService::Warp),
    ("event", ObjectService::Event),
    ("service", ObjectService::Service),
    ("none", ObjectService::None),
];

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
    pub(super) fn name(&self) -> &'static str {
        match self {
            Self::Player => "player",
            Self::Npc => "npc",
            Self::Monster => "monster",
            Self::Object => "object",
        }
    }
}

impl Placement {
    /// Q-1731: whether the placement gives a position (`ground`, `ahead` or `within`). A player without one stands
    /// at the zone's start point; an npc without one is the zone's own spawn of its template.
    pub fn has_position(&self) -> bool {
        self.ground.is_some() || self.ahead.is_some() || self.within.is_some()
    }

    /// REF-020A (Q-1819): the routing feature the placement's `feature` gives the NPC beside its `type`: None
    /// without one, `Some(None)` for `"none"` (it clears the NPC's feature), else one of WAR-007's actions.
    pub fn routing_feature(&self) -> Result<Option<Option<cs_server::data::NpcFeature>>> {
        use cs_server::data::NpcFeature;
        let Some(feature) = &self.feature else {
            return Ok(None);
        };
        Ok(Some(match feature.as_str() {
            "none" => None,
            "board" => Some(NpcFeature::Board),
            "election" => Some(NpcFeature::Election),
            "treasury" => Some(NpcFeature::Treasury),
            "castle_guard" => Some(NpcFeature::CastleGuard),
            "castle_admin" => Some(NpcFeature::CastleAdmin),
            "cloaks" => Some(NpcFeature::Cloaks),
            "arenas" => Some(NpcFeature::Arenas),
            "map_vote" => Some(NpcFeature::MapVote),
            _ => {
                return Err(format!(
                    "{} placement {:?}: feature {feature:?} is not one of board, election, treasury, castle_guard, \
                     castle_admin, cloaks, arenas, map_vote or none",
                    self.kind.name(),
                    self.id
                )
                .into());
            }
        }))
    }

    /// Q-1906: a player placement's `hp_fraction` and `mp_fraction`, each 1 when left out; `None` when it gives
    /// neither, and for an npc or monster, whose `hp_fraction` is [`Self::npc_hp_fraction`] (Q-2054).
    pub fn fractions(&self) -> Option<[f64; 2]> {
        (self.kind == PlacementKind::Player && (self.hp_fraction.is_some() || self.mp_fraction.is_some()))
            .then(|| [self.hp_fraction.unwrap_or(1.0), self.mp_fraction.unwrap_or(1.0)])
    }

    /// Q-2054: an npc or monster placement's `hp_fraction`, its starting HP as a share of its template's maximum;
    /// `None` when left out (full HP) and for a player.
    pub fn npc_hp_fraction(&self) -> Option<f64> {
        self.hp_fraction.filter(|_| self.kind != PlacementKind::Player)
    }

    /// Q-2210 (REF-020A): an `object` placement's zone object service, by its ZON-101 name; `None` for another
    /// kind, or a service that is no such name.
    pub fn object_service(&self) -> Option<ObjectService> {
        let name = self
            .service
            .as_deref()
            .filter(|_| self.kind == PlacementKind::Object)?;
        OBJECT_SERVICES
            .iter()
            .find(|(service, _)| *service == name)
            .map(|&(_, service)| service)
    }

    /// Q-2210: an `object` placement takes only `service` and `nation` beside its `id` and `kind`; the first other
    /// key it gives, by its setup name.
    fn object_extra(&self) -> Option<&'static str> {
        [
            ("template", self.template.is_some()),
            ("type", self.npc_type.is_some()),
            ("feature", self.feature.is_some()),
            ("dead", self.dead),
            ("name", self.name.is_some()),
            ("race", self.race.is_some()),
            ("class", self.class.is_some()),
            ("level", self.level.is_some()),
            ("gm", self.gm.is_some()),
            ("equipment", !self.equipment.is_empty()),
            ("party", self.party),
            ("friend", self.friend),
            ("clan_member", self.clan_member),
            ("online", self.online.is_some()),
            ("king", self.king),
            ("command_rank", self.command_rank.is_some()),
            ("ground", self.ground.is_some()),
            ("ahead", self.ahead.is_some()),
            ("within", self.within.is_some()),
            ("heading", self.heading.is_some()),
            ("hold", self.hold),
            ("hp_fraction", self.hp_fraction.is_some()),
            ("mp_fraction", self.mp_fraction.is_some()),
            ("loot", self.loot.is_some()),
            ("peaceful", self.peaceful),
            ("selected", self.selected.is_some()),
            ("walk", self.walk.is_some()),
            ("moves", self.moves.is_some()),
        ]
        .into_iter()
        .find_map(|(key, given)| given.then_some(key))
    }

    /// Q-2210 (REF-020A): an `object` placement spawns nothing, so it takes a `service` (a zone object service) and
    /// an optional `nation` (0, none, or a nation's ID or name) and none of the npc, monster and player keys.
    fn validate_object(&self) -> Result<()> {
        if let Some(key) = self.object_extra() {
            return Err(format!(
                "object placement {:?}: {key} is not an object placement key; it takes only service and nation \
                 (Q-2210)",
                self.id
            )
            .into());
        }
        let Some(service) = &self.service else {
            return Err(format!("object placement {:?} needs a service (Q-2210)", self.id).into());
        };
        if self.object_service().is_none() {
            return Err(format!(
                "object placement {:?}: service {service:?} is not one of {} (Q-2210)",
                self.id,
                OBJECT_SERVICES.map(|(name, _)| name).join(", ")
            )
            .into());
        }
        if let Some(nation) = self
            .nation
            .as_ref()
            .filter(|nation| nation.id() != Some(0) && !nation.is_valid())
        {
            return Err(format!(
                "object placement {:?}: nation {nation} is not 0, a nation ID or a name (Q-2210)",
                self.id
            )
            .into());
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        model::identifier(&self.id, "placement id")?;
        if self.kind == PlacementKind::Object {
            return self.validate_object();
        }
        // Q-1906, Q-2054: `hp_fraction` and `mp_fraction` are numbers from 0 to 1 wherever they are taken.
        for (key, fraction) in [
            ("hp_fraction", self.hp_fraction),
            ("mp_fraction", self.mp_fraction),
        ] {
            if let Some(fraction) = fraction.filter(|fraction| !(0.0..=1.0).contains(fraction)) {
                return Err(format!(
                    "placement {:?}: {key} {fraction} is not a number from 0 to 1 (Q-1906)",
                    self.id
                )
                .into());
            }
        }
        // Q-2054: `loot` is a monster's.
        if self.loot.is_some() && self.kind != PlacementKind::Monster {
            return Err(format!(
                "{} placement {:?}: loot is taken only by a monster placement (Q-2054)",
                self.kind.name(),
                self.id
            )
            .into());
        }
        // Q-2645: `walk` is a monster's or an npc's, never beside `hold`, and its points are checked.
        if self.walk.is_some() {
            if !matches!(self.kind, PlacementKind::Monster | PlacementKind::Npc) {
                return Err(format!(
                    "{} placement {:?}: walk is taken only by a monster or npc placement (Q-2645)",
                    self.kind.name(),
                    self.id
                )
                .into());
            }
            if self.hold {
                return Err(format!("placement {:?}: hold beside walk is an error (Q-2645)", self.id).into());
            }
            self.walk_points()?;
        }
        // Q-2681: `moves` is as `walk`, and never beside it.
        if self.moves.is_some() {
            if !matches!(self.kind, PlacementKind::Monster | PlacementKind::Npc) {
                return Err(format!(
                    "{} placement {:?}: moves is taken only by a monster or npc placement (Q-2681)",
                    self.kind.name(),
                    self.id
                )
                .into());
            }
            if self.walk.is_some() {
                return Err(
                    format!("placement {:?}: walk beside moves is an error (Q-2681)", self.id).into(),
                );
            }
            if self.hold {
                return Err(
                    format!("placement {:?}: hold beside moves is an error (Q-2681)", self.id).into(),
                );
            }
            self.move_rows()?;
        }
        // TST-050: `peaceful` is a monster's.
        if self.peaceful && self.kind != PlacementKind::Monster {
            return Err(format!(
                "{} placement {:?}: peaceful is taken only by a monster placement (TST-050)",
                self.kind.name(),
                self.id
            )
            .into());
        }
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
            // Q-1819: `feature` comes with `type` and names one of WAR-007's actions or `none`.
            if let Some(feature) = &self.feature {
                if self.npc_type.is_none() {
                    return Err(format!(
                        "{} placement {:?}: feature {feature:?} needs a type",
                        self.kind.name(),
                        self.id
                    )
                    .into());
                }
                self.routing_feature()?;
            }
            // Q-1940: `service` comes with `type` too and names a service key; the release check is the server's.
            if let Some(service) = &self.service {
                if self.npc_type.is_none() {
                    return Err(format!(
                        "{} placement {:?}: service {service:?} needs a type",
                        self.kind.name(),
                        self.id
                    )
                    .into());
                }
                if service.trim().is_empty() {
                    return Err(
                        format!("{} placement {:?}: service is empty", self.kind.name(), self.id).into(),
                    );
                }
            }
        }
        if self.kind == PlacementKind::Player {
            if self.online == Some(false) && (self.party || self.hold) {
                return Err(format!("offline placement {:?} cannot be in the party", self.id).into());
            }
            if self.template.is_some()
                || self.npc_type.is_some()
                || self.feature.is_some()
                || self.service.is_some()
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
            // Q-1906: each share is of a living player's maximum, which only a player in the world has.
            if self.fractions().is_some() && (self.dead || self.online == Some(false)) {
                return Err(format!(
                    "placement {:?}: hp_fraction and mp_fraction need a living player in the world (Q-1906)",
                    self.id
                )
                .into());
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
            // Q-2054: `hp_fraction` is an npc's or monster's too; `mp_fraction` stays a player's.
            || self.mp_fraction.is_some()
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

    /// REF-020A: where the placement stands from the start character at `origin` facing `heading` (radians): its
    /// `ground`, `ahead` or `within` point, at ZON-044's ground height there with `origin`'s y as the reference height,
    /// so a placement on a raised floor stands on the floor the character stands on (Q-2236). That y is the height
    /// INP-097 gives for the start ([`ZoneGround::start_height`], the height the client places itself at), for every
    /// kind of placement (Q-2245); none stands below the terrain ([`ZoneGround::height`]). None off the terrain.
    pub fn position(&self, ground: &ZoneGround, [px, py, pz]: [f32; 3], heading: f32) -> Option<[f32; 3]> {
        let ground = |[x, z]: [f32; 2]| ground.height([x, z], py).map(|y| [x, y, z]);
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

/// The replay zone's ground for its placements (REF-020A, Q-2236) and their reference height (Q-2245): its terrain
/// (TER-031) and the surfaces of its collision faces (ZON-043), with the profile's collision and movement settings.
pub(super) struct ZoneGround {
    terrain: cs_world::terrain::Terrain,
    collision: cs_world::collision::ZoneCollision,
    settings: cs_world::collision::CollisionSettings,
    movement: cs_world::movement::MovementSettings,
}

impl ZoneGround {
    /// The ground of the zone asset `zone` over `terrain`, with the collision settings of `profile`.
    pub fn new(
        terrain: cs_world::terrain::Terrain,
        zone: &cs_formats::zone::Zone,
        profile: &cs_profile::Profile,
    ) -> Result<Self> {
        Ok(Self {
            terrain,
            collision: cs_world::assembly::map_collision(zone),
            settings: cs_world::collision::CollisionSettings::from_profile(profile)?,
            movement: cs_world::movement::MovementSettings::from_profile(profile),
        })
    }

    pub fn terrain(&self) -> &cs_world::terrain::Terrain {
        &self.terrain
    }

    /// ZON-044's ground height at `[x, z]` with reference height `reference_y`: the terrain height, or the nearest
    /// surface when that is higher, searched from no lower than the terrain, as the server places a point. None off
    /// the terrain.
    pub fn height(&self, [x, z]: [f32; 2], reference_y: f32) -> Option<f32> {
        let xz = [x, z].into();
        let terrain = self.terrain.height_at(xz)?;
        self.collision
            .ground_height(xz, reference_y.max(terrain), &self.settings, |_| Some(terrain))
            .map(|ground| ground.height)
    }

    /// Q-2245 (REF-020A): the start `[x, y, z]` in zone `zone` at the height INP-097 gives for it, the client's own
    /// placement rule ([`cs_world::movement::placement_height`]) applied once to the start's given `y`: the reference
    /// height of the start's placements. Off the terrain, the given `y`.
    pub fn start_height(&self, zone: u16, [x, y, z]: [f32; 3]) -> [f32; 3] {
        let point = cs_world::movement::Vec2::new(x, z);
        let y = cs_world::movement::placement_height(&StartWorld(self), &self.movement, zone, point, y)
            .unwrap_or(y);
        [x, y, z]
    }
}

/// Q-2245: the replay zone's ground as the client's movement world (`ZoneGeometry`) gives INP-097 its terrain and
/// surfaces: the terrain's height and the zone's collision faces, without placed objects or characters.
struct StartWorld<'a>(&'a ZoneGround);

impl cs_world::movement::MovementWorld for StartWorld<'_> {
    fn inside(&self, point: cs_world::movement::Vec2) -> bool {
        self.0.terrain.is_inside(point)
    }

    fn terrain_height(&self, point: cs_world::movement::Vec2) -> Option<f32> {
        self.0.terrain.height_at(point)
    }

    fn terrain_allows(&self, from: cs_world::movement::Vec2, to: cs_world::movement::Vec2) -> bool {
        self.0.terrain.allows_move(from, to, true, false)
    }

    fn surface(&self, point: cs_world::movement::Vec2, reference_y: f32) -> Option<cs_world::collision::Hit> {
        self.0.collision.nearest_surface(point, reference_y)
    }

    fn probe(
        &self,
        _: cs_world::movement::Vec3,
        _: cs_world::movement::Vec3,
        _: f32,
        _: Option<f32>,
    ) -> Option<cs_world::collision::Hit> {
        None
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
    /// Q-2305: `hp = "kept"` keeps the character's client from being told its HP reached 0 (a death of the
    /// character only); the death happens otherwise as without it.
    Die {
        killer: Option<String>,
        entity: Option<String>,
        hp: Option<String>,
    },
    /// Q-2343: a `monster` placement leaves the world at `t` without dying: no death, reward or corpse.
    Despawn {
        entity: String,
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
    /// Q-1731: `from` is the sender, a placement ID or `character`. Q-2304: `text` is sent whole, as given, and
    /// `kind` names a notice kind of the profile (default its first unnamed `show = "top"` kind).
    NoticeTop {
        text: String,
        kind: Option<String>,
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
    /// Q-2575: the server's own opening of that war (WAR-011), with `minutes`, when given, as its `max_minutes`.
    WarOpen {
        war: Option<u16>,
        minutes: Option<u32>,
    },
    /// Q-2305: the war timer alone, `seconds` left, opening no war; Q-2309: the timer of `war`, else of the profile's
    /// only war that has one.
    WarTimer {
        seconds: u32,
        war: Option<u16>,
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
    /// An item-extra window the server opens (specs/2K), as [`SelectedWindow`] reads it (Q-2187): `kind` 11 the
    /// preview (MAP-854), 9 the familiar service (MAP-755), 16 the fortune (MAP-859) and `disguise` with `magic` the
    /// form chooser of that skill; other kinds are refused as missing features.
    SelectWindow {
        kind: Option<WindowKind>,
        magic: Option<u32>,
    },
    /// The showcase of `item` (IXC-030), as the server's own showcase sends it.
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
    /// it opens at: the first npc placement of that template that is alive, else the zone's own spawn of it. For no
    /// NPC, `text` (a string key) replaces the greeting's text and `portrait` (a `portraits` ID) is the portrait the
    /// client shows (Q-1828).
    QuestMenu {
        greeting: u32,
        npc: u32,
        text: Option<String>,
        portrait: Option<u32>,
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

/// The `select_window` kind of the preview (MAP-854).
const PREVIEW_KIND: u16 = 11;
/// The `select_window` kind of the familiar service (MAP-755).
const FAMILIAR_SERVICE_KIND: u16 = 9;
/// The `select_window` kind of the fortune (MAP-859).
const FORTUNE_KIND: u16 = 16;

/// REF-020A (Q-2187): the window a `select_window` opens, each through the server's own opening.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SelectedWindow {
    /// Kind 11: the preview at its first tab with no NPC (MAP-854).
    Preview,
    /// Kind 9: the familiar service at the NPC that offers it (MAP-755).
    FamiliarService,
    /// Kind 16: a fortune session with no NPC (IXS-011).
    Fortune,
    /// `disguise` with `magic`: the form chooser of that skill's choice list (IXS-002).
    FormChoice(u32),
    /// Any other kind, which no engine window answers.
    Unmapped(u16),
}

impl SelectedWindow {
    /// The message the server's opening sends the character.
    pub(super) fn opened(self) -> Option<&'static str> {
        match self {
            Self::Preview => Some("FeatureOpen"),
            Self::FamiliarService => Some("ServiceOpen"),
            Self::Fortune => Some("FortuneOpen"),
            Self::FormChoice(_) => Some("FormChoiceOpen"),
            Self::Unmapped(_) => None,
        }
    }
}

impl Event {
    /// The window a `select_window` opens; None for other events.
    pub(super) fn selected_window(&self) -> Option<SelectedWindow> {
        let Self::SelectWindow { kind, magic } = self else {
            return None;
        };
        Some(match kind {
            Some(WindowKind::Number(PREVIEW_KIND)) => SelectedWindow::Preview,
            Some(WindowKind::Number(FAMILIAR_SERVICE_KIND)) => SelectedWindow::FamiliarService,
            Some(WindowKind::Number(FORTUNE_KIND)) => SelectedWindow::Fortune,
            Some(WindowKind::Number(kind)) => SelectedWindow::Unmapped(*kind),
            // `validate` takes a name only as `disguise` with a positive `magic`.
            _ => SelectedWindow::FormChoice(magic.unwrap_or_default()),
        })
    }

    pub fn missing_feature(&self) -> Option<String> {
        match self {
            Self::SelectWindow { .. } => match self.selected_window() {
                Some(SelectedWindow::Unmapped(kind)) => {
                    Some(format!("select_window kind {kind} has no engine window mapping"))
                }
                _ => None,
            },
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
            Self::Despawn { .. } => "despawn",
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
            Self::SelectWindow { .. } => "select_window",
            Self::ShowIcon { .. } => "show_icon",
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
                hp,
            } => {
                for id in [killer, victim].into_iter().flatten() {
                    entity(id)?;
                }
                let victim = victim.as_deref().map_or(CHARACTER, canonical);
                if killer.as_deref().map(canonical) == Some(victim) {
                    return Err("die needs a killer other than its victim".into());
                }
                // Q-2305: `hp` takes only "kept", and only for the character's own death.
                match hp.as_deref() {
                    None => {}
                    Some(DIE_HP_KEPT) if victim == CHARACTER => {}
                    Some(DIE_HP_KEPT) => {
                        return Err(format!(
                            "die.hp = \"kept\" keeps the character's HP, so its victim must be the character, \
                             not {victim:?} (Q-2305)"
                        )
                        .into());
                    }
                    Some(other) => {
                        return Err(format!(
                            "die.hp {other:?} is not \"kept\", the only value it takes (Q-2305)"
                        )
                        .into());
                    }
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
            Self::NoticeTop { text, kind, from } => {
                literal(text, 512)?;
                if kind.as_ref().is_some_and(|kind| kind.trim().is_empty()) {
                    return Err("notice_top.kind must name a notice kind".into());
                }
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
            // Q-1828: a string key as a message's text ID (at most 128 bytes); a positive `portraits` ID.
            Self::QuestMenu { text: Some(text), .. }
                if text.is_empty()
                    || text.len() > 128
                    || text.chars().any(|c| c.is_whitespace() || c.is_control()) =>
            {
                return Err("quest_menu.text must be a string key of 1 to 128 bytes".into());
            }
            Self::QuestMenu {
                portrait: Some(0), ..
            } => {
                return Err("quest_menu.portrait must be a positive portraits ID".into());
            }
            Self::Provisions { nation, .. } if !nation.is_valid() => {
                return Err("provisions.nation must be a positive ID or a name".into());
            }
            // Q-2575: the war's `max_minutes` for this opening, a positive number of minutes.
            Self::WarOpen { minutes: Some(0), .. } => {
                return Err("war_open.minutes must be a positive number of minutes".into());
            }
            Self::WarTimer { seconds, .. } if *seconds > 604800 => {
                return Err("war_timer.seconds must be at most 604800 (Timer.seconds)".into());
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
            Self::ReleaseNpc { entity: id }
            | Self::RemoteEmote { entity: id, .. }
            | Self::Despawn { entity: id } => entity(id)?,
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

/// Q-2352 (REF-020A): the hit points a monster placement's `remote_attack` at the character takes; the blow always
/// lands.
pub(super) const MONSTER_BLOW_HP: u32 = 5;

/// Q-2305: the one value `die.hp` takes.
pub(super) const DIE_HP_KEPT: &str = "kept";

impl Event {
    /// Q-2305: whether this is a `die` of the character with `hp = "kept"`.
    pub(super) fn keeps_hp(&self) -> bool {
        matches!(self, Self::Die { hp: Some(hp), .. } if hp == DIE_HP_KEPT)
    }
}

/// `Notice.literal`'s bound in bytes, which a `logos_shout`'s whole line must fit (Q-2222).
pub(super) const NOTICE_LITERAL_MAX: usize = 512;

/// The line a `logos_shout` sends (Q-2209): `<name> : <text>`, or the text alone without a sender. Its `from` is the
/// sender's name as the line shows it, not a placement, so the line is known when the setup loads.
pub(super) fn shout_line(from: Option<&str>, text: &str) -> String {
    match from {
        Some(name) => format!("{name} : {text}"),
        None => text.to_owned(),
    }
}

/// Q-2222: a `logos_shout` whose line is longer than `Notice.literal`'s bound is a setup error of the capture named
/// `capture`, refused when the setup loads and never cut.
pub(super) fn validate_shout_lines(capture: &str, events: &[TimedEvent]) -> Result<()> {
    for (index, event) in events.iter().enumerate() {
        if let Event::LogosShout { from, text } = &event.event {
            let length = shout_line(from.as_deref(), text).len();
            if length > NOTICE_LITERAL_MAX {
                return Err(format!(
                    "capture {capture:?}: server_events entry {}: logos_shout line is {length} bytes, over the \
                     notice's {NOTICE_LITERAL_MAX} (Q-2222)",
                    index + 1
                )
                .into());
            }
        }
    }
    Ok(())
}

pub(super) fn validate(placements: &[Placement], events: &[TimedEvent], rate: f64) -> Result<()> {
    // REF-020A (Q-2349): one placement at most starts selected.
    let selected: Vec<&str> = placements
        .iter()
        .filter(|placement| placement.selected())
        .map(|placement| placement.id.as_str())
        .collect();
    if selected.len() > 1 {
        return Err(format!(
            "placements {}: at most one placement is selected (REF-020A, Q-2349)",
            selected.join(", ")
        )
        .into());
    }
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
    // The placements an event may name: the characters and NPCs the replay places.
    let characters: BTreeSet<&str> = placements
        .iter()
        .filter(|placement| placement.kind != PlacementKind::Object)
        .map(|placement| placement.id.as_str())
        .collect();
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
        // Q-2210: an `object` placement spawns nothing, so no server event may name it.
        if let Err(error) = event.event.validate(&characters) {
            let message = if event.event.validate(&ids).is_ok() {
                format!(
                    "{} names an object placement, which spawns nothing (Q-2210)",
                    event.event.name()
                )
            } else {
                error.to_string()
            };
            return Err(format!("server_events entry {}: {message}", index + 1).into());
        }
        // Q-2343: only a placed monster is taken away.
        if let Event::Despawn { entity } = &event.event
            && !placements
                .iter()
                .any(|placement| placement.id == *entity && placement.kind == PlacementKind::Monster)
        {
            return Err(format!(
                "server_events entry {}: despawn needs {entity:?} to be a monster placement (Q-2343)",
                index + 1
            )
            .into());
        }
        // Q-2352: a monster placement's `remote_attack` is its one blow at the character.
        if let Event::RemoteAttack { entity, target } = &event.event
            && !is_own(target)
            && placements
                .iter()
                .any(|placement| placement.id == *entity && placement.kind == PlacementKind::Monster)
        {
            return Err(format!(
                "server_events entry {}: remote_attack of the monster placement {entity:?} takes only target = \
                 \"character\" (Q-2352)",
                index + 1
            )
            .into());
        }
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

    /// Q-1890 (REF-020A): `party.leader` is `"character"`, the default, or the id of a player placement in the world
    /// with `party = true`; an unknown id, or a placement outside the party, is a setup error.
    #[test]
    fn q1890_party_leader_is_the_character_or_a_placed_party_member() {
        const PARTY: &str = "party = { size = 2 }";
        let leader =
            |leader: &str| SCENARIO.replace(PARTY, &format!("party = {{ size = 2, leader = {leader:?} }}"));
        assert!(SCENARIO.contains(PARTY));
        let start = parse(SCENARIO).unwrap();
        let party = start.party.unwrap();
        assert_eq!((party.leader.as_deref(), party.leader()), (None, None));
        let start = parse(&leader("character")).unwrap();
        assert_eq!(start.party.unwrap().leader(), None);
        let start = parse(&leader("friend")).unwrap();
        assert_eq!(start.party.unwrap().leader(), Some("friend"));
        let error = parse(&leader("stranger")).err().unwrap().to_string();
        assert_eq!(
            error,
            "party.leader \"stranger\" is neither \"character\" nor a placement id (Q-1890)"
        );
        let outside = leader("friend").replace("party = true\nfriend = true", "friend = true");
        assert_ne!(outside, leader("friend"));
        for (start, id) in [(outside, "friend"), (leader("guard"), "guard")] {
            let error = parse(&start).err().unwrap().to_string();
            assert_eq!(
                error,
                format!(
                    "party.leader {id:?} must be a player placement in the world with party = true (Q-1890)"
                ),
            );
        }
    }

    /// Q-1975 (REF-020A): `party.character` is true by default; false needs `leader` to name a player placement in
    /// the world with `party = true`, which leads the placements' party.
    #[test]
    fn q1975_party_character_defaults_to_true_and_false_needs_a_placed_leader() {
        const PARTY: &str = "party = { size = 2 }";
        let party = |keys: &str| SCENARIO.replace(PARTY, &format!("party = {{ size = 2{keys} }}"));
        assert!(SCENARIO.contains(PARTY));
        assert!(parse(SCENARIO).unwrap().party.unwrap().character());
        assert!(
            parse(&party(", character = true"))
                .unwrap()
                .party
                .unwrap()
                .character()
        );
        let start = parse(&party(", leader = 'friend', character = false")).unwrap();
        let placed = start.party.unwrap();
        assert_eq!((placed.character(), placed.leader()), (false, Some("friend")));
        for keys in [", character = false", ", leader = 'character', character = false"] {
            assert_eq!(
                parse(&party(keys)).err().unwrap().to_string(),
                "party.character = false needs party.leader to name a player placement with party = true (Q-1975)",
                "{keys}"
            );
        }
        assert_eq!(
            parse(&party(", leader = 'guard', character = false"))
                .err()
                .unwrap()
                .to_string(),
            "party.leader \"guard\" must be a player placement in the world with party = true (Q-1890)"
        );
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
            .replace("premium = 5", "premium = 5\nnotes = \"setup prose\"");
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

    /// Q-1906 (REF-020A): a player placement takes `hp_fraction` and `mp_fraction`, each from 0 to 1 (both ends
    /// included) and 1 when left out; a value outside that range, an infinite one and NaN are refused.
    #[test]
    fn q1906_player_placements_take_hp_and_mp_fractions_from_0_to_1() {
        let player =
            |fields: &str| SCENARIO.replace("command_rank = 2\n", &format!("command_rank = 2\n{fields}"));
        let fractions = |fields: &str| {
            let start = parse(&player(fields)).unwrap();
            let friend = start
                .placements
                .iter()
                .find(|placement| placement.id == "friend")
                .unwrap();
            friend.fractions()
        };
        assert_eq!(fractions(""), None);
        assert_eq!(
            fractions("hp_fraction = 0.75\nmp_fraction = 0.25\n"),
            Some([0.75, 0.25])
        );
        assert_eq!(fractions("hp_fraction = 0.5\n"), Some([0.5, 1.0]));
        assert_eq!(fractions("mp_fraction = 0\n"), Some([1.0, 0.0]));
        assert_eq!(fractions("hp_fraction = 0\nmp_fraction = 1\n"), Some([0.0, 1.0]));
        for (fields, shown) in [
            ("hp_fraction = 1.5\n", "hp_fraction 1.5"),
            ("hp_fraction = -0.25\n", "hp_fraction -0.25"),
            ("mp_fraction = 2\n", "mp_fraction 2"),
            ("hp_fraction = nan\n", "hp_fraction NaN"),
            ("mp_fraction = inf\n", "mp_fraction inf"),
        ] {
            let message = refusal(&player(fields));
            assert!(
                message.contains(&format!(
                    "placement \"friend\": {shown} is not a number from 0 to 1"
                )),
                "{fields}: {message}"
            );
        }
    }

    /// Q-1906 (REF-020A): `mp_fraction` is a share of a player's maximum, so an npc or monster placement may not take
    /// it (Q-2054 gives them `hp_fraction` only); a `dead` player or one kept offline takes neither.
    #[test]
    fn q1906_mp_fraction_is_refused_on_npcs_and_monsters_and_both_on_dead_and_offline_players() {
        for (anchor, kind, id) in [
            ("hold = true\n", "npc", "guard"),
            ("within = 2\n", "monster", "mob"),
        ] {
            let message = refusal(&SCENARIO.replace(anchor, &format!("{anchor}mp_fraction = 0.5\n")));
            assert!(
                message.contains(&format!("{kind} placement \"{id}\" takes only NPC fields")),
                "{kind}: {message}"
            );
        }
        for state in ["dead = true\n", "online = false\nparty = false\n"] {
            let scenario = SCENARIO.replace("party = true\n", "").replace(
                "command_rank = 2\n",
                &format!("command_rank = 2\n{state}hp_fraction = 0.5\n"),
            );
            let message = refusal(&scenario);
            assert!(
                message.contains(
                    "placement \"friend\": hp_fraction and mp_fraction need a living player in the world"
                ),
                "{state}: {message}"
            );
        }
    }

    /// Q-2054 (REF-020A): an npc or monster placement takes `hp_fraction`, its starting HP as a share of its
    /// template's maximum, from 0 to 1; it is not a player's bar share.
    #[test]
    fn q2054_npc_and_monster_placements_take_hp_fraction_from_0_to_1() {
        for (anchor, id) in [("hold = true\n", "guard"), ("within = 2\n", "mob")] {
            let placement = |field: &str| {
                let start = parse(&SCENARIO.replace(anchor, &format!("{anchor}{field}"))).unwrap();
                let placement = start
                    .placements
                    .into_iter()
                    .find(|placement| placement.id == id)
                    .unwrap();
                (placement.npc_hp_fraction(), placement.fractions())
            };
            assert_eq!(placement(""), (None, None));
            assert_eq!(placement("hp_fraction = 0.25\n"), (Some(0.25), None));
            assert_eq!(placement("hp_fraction = 0\n"), (Some(0.0), None));
            assert_eq!(placement("hp_fraction = 1\n"), (Some(1.0), None));
            for (field, shown) in [
                ("hp_fraction = 1.5\n", "hp_fraction 1.5"),
                ("hp_fraction = nan\n", "hp_fraction NaN"),
            ] {
                let message = refusal(&SCENARIO.replace(anchor, &format!("{anchor}{field}")));
                assert!(
                    message.contains(&format!(
                        "placement \"{id}\": {shown} is not a number from 0 to 1"
                    )),
                    "{field}: {message}"
                );
            }
        }
        let start =
            parse(&SCENARIO.replace("command_rank = 2\n", "command_rank = 2\nhp_fraction = 0.5\n")).unwrap();
        let friend = start
            .placements
            .iter()
            .find(|placement| placement.id == "friend")
            .unwrap();
        assert_eq!(
            (friend.npc_hp_fraction(), friend.fractions()),
            (None, Some([0.5, 1.0]))
        );
    }

    /// Q-2054 (REF-020A): `loot` is `table` (the default), `none` or `chest`, on a monster placement only.
    #[test]
    fn q2054_loot_is_a_monster_placement_key_of_table_none_or_chest() {
        let loot = |field: &str| {
            let start = parse(&SCENARIO.replace("within = 2\n", &format!("within = 2\n{field}"))).unwrap();
            start
                .placements
                .into_iter()
                .find(|placement| placement.id == "mob")
                .unwrap()
                .loot
        };
        assert_eq!(loot(""), None);
        assert_eq!(loot("loot = \"table\"\n"), Some(Loot::Table));
        assert_eq!(loot("loot = \"none\"\n"), Some(Loot::None));
        assert_eq!(loot("loot = \"chest\"\n"), Some(Loot::Chest));
        assert!(parse(&SCENARIO.replace("within = 2\n", "within = 2\nloot = \"gold\"\n")).is_err());
        for (anchor, kind, id) in [
            ("hold = true\n", "npc", "guard"),
            ("command_rank = 2\n", "player", "friend"),
        ] {
            let message = refusal(&SCENARIO.replace(anchor, &format!("{anchor}loot = \"chest\"\n")));
            assert!(
                message.contains(&format!(
                    "{kind} placement \"{id}\": loot is taken only by a monster placement"
                )),
                "{kind}: {message}"
            );
        }
    }

    /// TST-050 (Q-2324): `peaceful` is a monster placement's key, refused on an npc or a player.
    #[test]
    fn tst_050_peaceful_is_a_monster_placement_key() {
        let peaceful = |field: &str| {
            let start = parse(&SCENARIO.replace("within = 2\n", &format!("within = 2\n{field}"))).unwrap();
            start
                .placements
                .into_iter()
                .find(|placement| placement.id == "mob")
                .unwrap()
                .peaceful
        };
        assert!(!peaceful(""));
        assert!(peaceful("peaceful = true\n"));
        for (anchor, kind, id) in [
            ("hold = true\n", "npc", "guard"),
            ("command_rank = 2\n", "player", "friend"),
        ] {
            let message = refusal(&SCENARIO.replace(anchor, &format!("{anchor}peaceful = true\n")));
            assert!(
                message.contains(&format!(
                    "{kind} placement \"{id}\": peaceful is taken only by a monster placement (TST-050)"
                )),
                "{kind}: {message}"
            );
        }
    }

    /// Q-2645 (REF-020A): a monster or npc placement takes a `walk` of `[t, x, z]` points and a recorded id such as
    /// `"902d"`; a walk on a player, beside `hold`, or with a point of the wrong arity or a time that does not rise is
    /// refused with a message naming the placement and the rule.
    #[test]
    fn ref_020a_q2645_walk_is_a_monster_or_npc_key_with_rising_points() {
        let walker = |kind: &str, fields: &str| {
            format!(
                "[[placements]]\nid = \"902d\"\nkind = \"{kind}\"\ntemplate = 2\nground = [5, 6]\n{fields}"
            )
        };
        for kind in ["monster", "npc"] {
            let start = parse(&walker(kind, "walk = [[1.5, 6, 6], [3, 8, 6.5]]\n")).unwrap();
            let [placement] = start.placements.as_slice() else {
                panic!("one placement");
            };
            assert_eq!(placement.id, "902d");
            let points = placement.walk_points().unwrap().unwrap();
            assert_eq!(
                points.iter().map(|point| (point.t, point.at)).collect::<Vec<_>>(),
                [(1.5, [6.0, 6.0]), (3.0, [8.0, 6.5])],
                "{kind}"
            );
        }
        // Without a walk, a placement has none.
        let start = parse(&walker("monster", "")).unwrap();
        assert!(start.placements[0].walk_points().unwrap().is_none());
        for (fields, message) in [
            (
                "walk = [[1, 6], [2, 8, 6]]\n",
                "placement \"902d\": walk point 1 has 2 numbers; each point is [t, x, z] (Q-2645)",
            ),
            (
                "walk = [[2, 6, 6], [2, 8, 6]]\n",
                "placement \"902d\": walk point 2's t 2 is not above point 1's t 2 (Q-2645)",
            ),
            (
                "walk = [[3, 6, 6], [2, 8, 6]]\n",
                "placement \"902d\": walk point 2's t 2 is not above point 1's t 3 (Q-2645)",
            ),
            (
                "walk = [[0, 6, 6]]\n",
                "placement \"902d\": walk point 1's t 0 is not above 0 (Q-2645)",
            ),
            (
                "walk = []\n",
                "placement \"902d\": walk needs at least one [t, x, z] point (Q-2645)",
            ),
            (
                "hold = true\nwalk = [[1, 6, 6]]\n",
                "placement \"902d\": hold beside walk is an error (Q-2645)",
            ),
        ] {
            assert_eq!(refusal(&walker("npc", fields)), message, "{fields}");
        }
        let player = "[[placements]]\nid = \"902d\"\nkind = \"player\"\nahead = 1\nwalk = [[1, 6, 6]]\n";
        assert_eq!(
            refusal(player),
            "player placement \"902d\": walk is taken only by a monster or npc placement (Q-2645)"
        );
    }

    /// Q-2681 (REF-020A): a monster or npc placement takes `moves` of `[t, x, z, speed]` rows instead of a walk; moves
    /// beside a walk or `hold`, on a player, or with a row of the wrong arity, a time that falls or a negative speed
    /// is refused with a message naming the placement and the rule.
    #[test]
    fn ref_020a_q2681_moves_is_a_monster_or_npc_key_never_beside_walk() {
        let mover = |kind: &str, fields: &str| {
            format!(
                "[[placements]]\nid = \"902d\"\nkind = \"{kind}\"\ntemplate = 2\nground = [5, 6]\n{fields}"
            )
        };
        for kind in ["monster", "npc"] {
            let start = parse(&mover(kind, "moves = [[0, 5, 6, 0], [0.4, 6, 6, 2.5]]\n")).unwrap();
            let [placement] = start.placements.as_slice() else {
                panic!("one placement");
            };
            let rows = placement.move_rows().unwrap().unwrap();
            assert_eq!(
                rows.iter()
                    .map(|row| (row.t, row.at, row.speed))
                    .collect::<Vec<_>>(),
                [(0.0, [5.0, 6.0], 0.0), (0.4, [6.0, 6.0], 2.5)],
                "{kind}"
            );
            assert!(placement.walk_points().unwrap().is_none());
            assert!(placement.follows_path());
        }
        // Without moves, a placement has none and follows no path.
        let start = parse(&mover("monster", "")).unwrap();
        assert!(start.placements[0].move_rows().unwrap().is_none());
        assert!(!start.placements[0].follows_path());
        for (fields, message) in [
            (
                "walk = [[1, 6, 6]]\nmoves = [[0, 5, 6, 0]]\n",
                "placement \"902d\": walk beside moves is an error (Q-2681)",
            ),
            (
                "hold = true\nmoves = [[0, 5, 6, 0]]\n",
                "placement \"902d\": hold beside moves is an error (Q-2681)",
            ),
            (
                "moves = [[0, 5, 6]]\n",
                "placement \"902d\": moves row 1 has 3 numbers; each row is [t, x, z, speed] (Q-2681)",
            ),
            (
                "moves = [[1, 5, 6, 0], [0.5, 6, 6, 1]]\n",
                "placement \"902d\": moves row 2's t 0.5 is not above row 1's t 1 (Q-2681)",
            ),
            (
                "moves = [[0, 5, 6, -1.5]]\n",
                "placement \"902d\": moves row 1's speed -1.5 is below 0 (Q-2681)",
            ),
            (
                "moves = []\n",
                "placement \"902d\": moves needs at least one [t, x, z, speed] row (Q-2681)",
            ),
        ] {
            assert_eq!(refusal(&mover("npc", fields)), message, "{fields}");
        }
        let player = "[[placements]]\nid = \"902d\"\nkind = \"player\"\nahead = 1\nmoves = [[0, 6, 6, 0]]\n";
        assert_eq!(
            refusal(player),
            "player placement \"902d\": moves is taken only by a monster or npc placement (Q-2681)"
        );
    }

    /// REF-020A (Q-2349): `selected` is taken by a monster, an npc or a player; outside a played start a `target`
    /// placement keeps the default false, so existing captures do not change.
    #[test]
    fn ref_020a_selected_is_a_monster_npc_or_player_key() {
        let placement = "[[placements]]\nid = \"target\"\nkind = \"monster\"\ntemplate = 2\nahead = 1\n";
        let with = |extra: &str| {
            SCENARIO.replacen(
                "[[server_events]]",
                &format!("{placement}{extra}\n[[server_events]]"),
                1,
            )
        };
        let selected = |scenario: &str| {
            parse(scenario)
                .unwrap()
                .placements
                .into_iter()
                .filter(Placement::selected)
                .map(|placement| placement.id)
                .collect::<Vec<_>>()
        };
        assert!(selected(&with("")).is_empty(), "not a played start");
        assert_eq!(selected(&with("selected = true")), ["target"]);
        assert!(selected(&with("selected = false")).is_empty());
        for (anchor, id) in [("hold = true\n", "guard"), ("command_rank = 2\n", "friend")] {
            assert_eq!(
                selected(&SCENARIO.replace(anchor, &format!("{anchor}selected = true\n"))),
                [id]
            );
        }
        let message =
            refusal(&with("selected = true").replace("hold = true\n", "hold = true\nselected = true\n"));
        assert!(
            message
                .contains("placements guard, target: at most one placement is selected (REF-020A, Q-2349)"),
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
            Event::Die { killer, entity, .. } => Some((killer.as_deref(), entity.as_deref())),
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

    /// Q-2304: `notice_top` takes an optional `kind`, read as given; the profile check is the replay server's.
    #[test]
    fn ref_020a_q2304_notice_top_takes_an_optional_kind() {
        let text = "### Notice : A notice ###";
        let scenario = SCENARIO.replace(
            "text = \"A notice\"",
            &format!("text = \"{text}\"\nkind = \"war\""),
        );
        let start = parse(&scenario).unwrap();
        assert!(matches!(&start.server_events[0].event,
                Event::NoticeTop { text: read, kind: Some(kind), from: None } if read == text && kind == "war"),);
        let message = refusal(&SCENARIO.replace("text = \"A notice\"", "text = \"A notice\"\nkind = \" \""));
        assert!(message.contains("notice_top.kind"), "{message}");
    }

    /// Q-2343 (TST-052): `despawn` takes a `monster` placement away at its `t`; any other placement is refused.
    #[test]
    fn tst_050_q2343_despawn_takes_a_monster_placement() {
        let despawn = |entity: &str| {
            format!("{SCENARIO}\n[[server_events]]\nt = 4\nevent = \"despawn\"\nentity = \"{entity}\"\n")
        };
        let start = parse(&despawn("mob")).unwrap();
        assert!(
            start.server_events.iter().any(|timed| timed.t == 4.0
                && matches!(&timed.event, Event::Despawn { entity } if entity == "mob"))
        );
        for (entity, expected) in [
            (
                "guard",
                "despawn needs \"guard\" to be a monster placement (Q-2343)",
            ),
            ("friend", "despawn needs \"friend\" to be a monster placement"),
            (
                "character",
                "despawn needs \"character\" to be a monster placement",
            ),
            ("ghost", "unknown placement \"ghost\""),
        ] {
            let message = refusal(&despawn(entity));
            assert!(message.contains(expected), "{entity}: {message}");
        }
    }

    /// Q-2352 (REF-020A): `remote_attack` with a `monster` placement as its `entity` takes only `target =
    /// "character"`, its one blow at the character; any other target for a monster is refused. Other attackers keep
    /// their targets.
    #[test]
    fn ref_020a_q2352_a_monster_remote_attack_strikes_only_the_character() {
        let attack = |entity: &str, target: &str| {
            format!(
                "{SCENARIO}\n[[server_events]]\nt = 4\nevent = \"remote_attack\"\nentity = \"{entity}\"\n\
                 target = \"{target}\"\n"
            )
        };
        let start = parse(&attack("mob", "character")).unwrap();
        assert!(start.server_events.iter().any(|timed| timed.t == 4.0
            && matches!(&timed.event, Event::RemoteAttack { entity, target } if entity == "mob" && target == "character")));
        parse(&attack("guard", "friend")).unwrap();
        parse(&attack("friend", "guard")).unwrap();
        for (target, expected) in [
            (
                "guard",
                "remote_attack of the monster placement \"mob\" takes only target = \"character\" (Q-2352)",
            ),
            ("friend", "takes only target = \"character\""),
            ("mob", "remote_attack cannot target the attacker"),
            ("ghost", "unknown placement \"ghost\""),
        ] {
            let message = refusal(&attack("mob", target));
            assert!(message.contains(expected), "{target}: {message}");
        }
    }

    /// Q-2305: `die` takes an optional `hp = "kept"`, for the character's own death only; any other value is refused
    /// at load, naming the key.
    #[test]
    fn ref_020a_q2305_die_takes_hp_kept_for_the_character_only() {
        let die = |fields: &str| SCENARIO.replace("killer = \"mob\"", &format!("killer = \"mob\"\n{fields}"));
        let kept = |start: &Start| {
            start
                .server_events
                .iter()
                .filter(|timed| matches!(timed.event, Event::Die { .. }))
                .map(|timed| timed.event.keeps_hp())
                .collect::<Vec<_>>()
        };
        assert_eq!(kept(&parse(SCENARIO).unwrap()), [false]);
        assert_eq!(kept(&parse(&die("hp = \"kept\"")).unwrap()), [true]);
        assert_eq!(
            kept(&parse(&die("hp = \"kept\"\nentity = \"self\"")).unwrap()),
            [true]
        );
        let message = refusal(&die("hp = \"full\""));
        assert!(
            message.contains("die.hp \"full\" is not \"kept\", the only value it takes (Q-2305)"),
            "{message}"
        );
        let message = refusal(&die("hp = \"kept\"\nentity = \"friend\""));
        assert!(
            message.contains("its victim must be the character, not \"friend\""),
            "{message}"
        );
    }

    /// Q-2305: `war_timer` takes `seconds`, at most `Timer.seconds`' 604800; Q-2309: and an optional `war`.
    #[test]
    fn ref_020a_q2305_war_timer_takes_seconds() {
        let event =
            |body: &str| format!("{SCENARIO}\n[[server_events]]\nt = 4\nevent = 'war_timer'\n{body}\n");
        let start = parse(&event("seconds = 604800")).unwrap();
        assert!(matches!(
            start.server_events.last().unwrap().event,
            Event::WarTimer {
                seconds: 604800,
                war: None
            }
        ));
        let start = parse(&event("seconds = 5\nwar = 3")).unwrap();
        assert!(matches!(
            start.server_events.last().unwrap().event,
            Event::WarTimer {
                seconds: 5,
                war: Some(3)
            }
        ));
        for (body, error) in [
            ("seconds = 604801", "war_timer.seconds must be at most 604800"),
            ("", "seconds"),
            ("seconds = 5\nzone = 3", "zone"),
        ] {
            let message = refusal(&event(body));
            assert!(message.contains(error), "{body}: {message}");
        }
    }

    /// Q-2575: `war_open` takes an optional `minutes`, a positive integer (the opened war's `max_minutes`), beside its
    /// optional `war`; no other event takes `minutes`.
    #[test]
    fn ref_020a_q2575_war_open_takes_positive_minutes() {
        let event = |name: &str, body: &str| {
            format!("{SCENARIO}\n[[server_events]]\nt = 4\nevent = '{name}'\n{body}\n")
        };
        for (body, war, minutes) in [
            ("", None, None),
            ("minutes = 120", None, Some(120)),
            ("war = 1\nminutes = 1", Some(1), Some(1)),
        ] {
            let start = parse(&event("war_open", body)).unwrap();
            assert!(
                matches!(
                    start.server_events.last().unwrap().event,
                    Event::WarOpen { war: w, minutes: m } if w == war && m == minutes
                ),
                "{body}"
            );
        }
        for (name, body, error) in [
            (
                "war_open",
                "minutes = 0",
                "war_open.minutes must be a positive number of minutes",
            ),
            ("war_open", "minutes = -5", "expected u32"),
            ("war_open", "minutes = 1.5", "expected u32"),
            ("war_open", "seconds = 60", "seconds"),
            ("war_timer", "seconds = 5\nminutes = 120", "minutes"),
            (
                "warmap_score",
                "nation1 = 1\nnation2 = 2\nminutes = 120",
                "minutes",
            ),
            ("notice_top", "text = 'x'\nminutes = 120", "minutes"),
        ] {
            let message = refusal(&event(name, body));
            assert!(message.contains(error), "{name} {body}: {message}");
        }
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

    /// REF-020A (Q-2187): `select_window` kinds 11 (the preview, MAP-854), 9 (the familiar service, MAP-755) and 16
    /// (the fortune, IXS-011), `disguise` with `magic` (the form chooser, IXS-002) and `show_icon` (the showcase,
    /// IXC-030) are replayed, so they are not refused as missing; each kind reads as its window. Any other kind has
    /// no mapping, and its reason names it.
    #[test]
    fn ref_020a_select_window_kinds_and_show_icon_are_replayed() {
        let with = |body: &str| format!("{SCENARIO}\n[[server_events]]\nt = 4\n{body}\n");
        let last = |body: &str| {
            let start = parse(&with(body)).unwrap();
            let event = &start.server_events.last().unwrap().event;
            (event.missing_feature(), event.selected_window())
        };
        for (body, window) in [
            (
                "event = 'select_window'\nkind = 11",
                Some(SelectedWindow::Preview),
            ),
            (
                "event = 'select_window'\nkind = 9",
                Some(SelectedWindow::FamiliarService),
            ),
            (
                "event = 'select_window'\nkind = 16",
                Some(SelectedWindow::Fortune),
            ),
            (
                "event = 'select_window'\nkind = 'disguise'\nmagic = 200",
                Some(SelectedWindow::FormChoice(200)),
            ),
            (
                "event = 'select_window'\nmagic = 7",
                Some(SelectedWindow::FormChoice(7)),
            ),
            ("event = 'show_icon'\nitem = 12", None),
        ] {
            assert_eq!(last(body), (None, window), "{body}");
        }
        assert_eq!(
            last("event = 'select_window'\nkind = 3"),
            (
                Some("select_window kind 3 has no engine window mapping".into()),
                Some(SelectedWindow::Unmapped(3))
            )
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

    /// REF-020A (Q-1828): a `quest_menu` may give `text`, a string key of 1 to 128 bytes, and `portrait`, a positive
    /// `portraits` ID; both are optional.
    #[test]
    fn q1828_quest_menu_takes_an_optional_text_key_and_portrait() {
        let with =
            |body: &str| format!("{SCENARIO}\n[[server_events]]\nt = 4\nevent = 'quest_menu'\n{body}\n");
        for (body, text, portrait) in [
            ("greeting = 3\nnpc = 0", None, None),
            (
                "greeting = 3\nnpc = 0\ntext = 'quest.pick_one'\nportrait = 7",
                Some("quest.pick_one"),
                Some(7),
            ),
            ("greeting = 3\nnpc = 0\nportrait = 1", None, Some(1)),
        ] {
            let start = parse(&with(body)).unwrap();
            let Event::QuestMenu {
                text: parsed,
                portrait: shown,
                ..
            } = &start.server_events.last().unwrap().event
            else {
                panic!("{body}");
            };
            assert_eq!((parsed.as_deref(), *shown), (text, portrait), "{body}");
        }
        let long = format!("text = '{}'", "k".repeat(129));
        for (body, refused) in [
            (
                "greeting = 3\nnpc = 0\nportrait = 0",
                "quest_menu.portrait must be a positive portraits ID",
            ),
            (
                "greeting = 3\nnpc = 0\ntext = ''",
                "quest_menu.text must be a string key of 1 to 128 bytes",
            ),
            (
                "greeting = 3\nnpc = 0\ntext = 'two words'",
                "quest_menu.text must be a string key of 1 to 128 bytes",
            ),
            (
                long.as_str(),
                "quest_menu.text must be a string key of 1 to 128 bytes",
            ),
        ] {
            let body = if body.starts_with("text") {
                format!("greeting = 3\nnpc = 0\n{body}")
            } else {
                body.to_owned()
            };
            let message = refusal(&with(&body));
            assert!(message.contains(refused), "{refused:?} missing in {message}");
        }
    }

    /// REF-020A (Q-1819): a placement's `feature` comes with its `type` and is one of WAR-007's actions, or `none`,
    /// which clears the NPC's feature; a feature without a type, on a player, or naming anything else is refused.
    #[test]
    fn q1819_placement_feature_needs_a_type_and_names_a_war_action() {
        use cs_server::data::NpcFeature;
        let guard =
            |feature: &str| SCENARIO.replace("type = 2\n", &format!("type = 2\nfeature = {feature:?}\n"));
        let feature = |scenario: &str| {
            let start = parse(scenario).unwrap();
            let guard = start
                .placements
                .iter()
                .find(|placement| placement.id == "guard")
                .unwrap();
            guard.routing_feature().unwrap()
        };
        assert_eq!(feature(SCENARIO), None);
        assert_eq!(feature(&guard("board")), Some(Some(NpcFeature::Board)));
        assert_eq!(feature(&guard("map_vote")), Some(Some(NpcFeature::MapVote)));
        assert_eq!(feature(&guard("none")), Some(None));
        for (scenario, refused) in [
            (
                guard("shop"),
                "npc placement \"guard\": feature \"shop\" is not one of board, election",
            ),
            (
                SCENARIO.replace("type = 2\n", "feature = 'board'\n"),
                "npc placement \"guard\": feature \"board\" needs a type",
            ),
            (
                SCENARIO.replace(
                    "name = \"Friendly Bot\"\n",
                    "name = \"Friendly Bot\"\nfeature = 'board'\n",
                ),
                "invalid player fields for placement \"friend\"",
            ),
        ] {
            let message = refusal(&scenario);
            assert!(message.contains(refused), "{refused:?} missing in {message}");
        }
    }

    /// REF-020A (Q-1940): a placement's `service` comes with its `type` and names a service key, read as given with
    /// its `service_notes` prose; a service without a type, an empty one, or one on a player is refused.
    #[test]
    fn q1940_placement_service_needs_a_type() {
        let guard = |service: &str| {
            SCENARIO.replace(
                "type = 2\n",
                &format!(
                    "type = 162\nservice = {service:?}\nservice_notes = \"the exchange of that type\"\n"
                ),
            )
        };
        let service = |scenario: &str| {
            let start = parse(scenario).unwrap();
            let guard = start
                .placements
                .iter()
                .find(|placement| placement.id == "guard")
                .unwrap();
            (guard.npc_type, guard.service.clone())
        };
        assert_eq!(service(SCENARIO), (Some(2), None));
        assert_eq!(
            service(&guard("test_exchange")),
            (Some(162), Some("test_exchange".to_owned()))
        );
        for (scenario, refused) in [
            (
                SCENARIO.replace("type = 2\n", "service = 'test_exchange'\n"),
                "npc placement \"guard\": service \"test_exchange\" needs a type",
            ),
            (guard(" "), "npc placement \"guard\": service is empty"),
            (
                SCENARIO.replace(
                    "name = \"Friendly Bot\"\n",
                    "name = \"Friendly Bot\"\nservice = 'test_exchange'\n",
                ),
                "invalid player fields for placement \"friend\"",
            ),
        ] {
            let message = refusal(&scenario);
            assert!(message.contains(refused), "{refused:?} missing in {message}");
        }
    }

    /// Q-1818 (REF-020A): an unread letter in the start raises the entry alarm, which the replay closes before the
    /// first step unless the start gives `mail_alarm = "open"`; read letters raise none.
    #[test]
    fn q1818_unread_letters_close_the_entry_alarm_unless_mail_alarm_is_open() {
        let read = "read = true, coins_taken = true }]";
        let unread = "read = false }]";
        assert!(SCENARIO.contains(read));
        assert!(!parse(SCENARIO).unwrap().closes_mail_alarm());
        let start = parse(&SCENARIO.replace(read, unread)).unwrap();
        assert_eq!(start.mail_alarm, None);
        assert!(start.closes_mail_alarm());
        for (value, closes) in [("open", false), ("closed", true)] {
            let start =
                parse(&SCENARIO.replace(read, &format!("{unread}\nmail_alarm = \"{value}\""))).unwrap();
            assert_eq!(start.closes_mail_alarm(), closes, "{value}");
        }
        assert!(parse(&SCENARIO.replace(read, &format!("{unread}\nmail_alarm = \"shut\""))).is_err());
    }

    /// Q-2210 (REF-020A): an `object` placement takes a zone object `service` and an optional `nation` (0, none,
    /// when left out; an ID or a name otherwise) and nothing else: an npc, monster or player key on it, a missing or
    /// unknown service and a nation that is neither 0 nor a nation are refused, each naming the placement. It spawns
    /// nothing, so no server event may name it.
    #[test]
    fn ref_020a_q2210_object_placements_take_only_service_and_nation() {
        let gate = |keys: &str| format!("[[placements]]\nid = \"gate\"\nkind = \"object\"\n{keys}");
        for (keys, service, nation) in [
            ("service = \"warp\"\nnation = 1\n", ObjectService::Warp, Some(1)),
            ("service = \"bind\"\n", ObjectService::Bind, None),
            ("service = \"warp\"\nnation = 0\n", ObjectService::Warp, Some(0)),
            (
                "service = \"warp\"\nnation = \"Synthetic Nation\"\n",
                ObjectService::Warp,
                None,
            ),
        ] {
            let start = parse(&gate(keys)).unwrap_or_else(|error| panic!("{keys}: {error}"));
            let [placement] = start.placements.as_slice() else {
                panic!("{keys}: one placement");
            };
            assert!(placement.kind == PlacementKind::Object, "{keys}");
            assert_eq!(placement.kind.name(), "object");
            assert_eq!(placement.object_service(), Some(service), "{keys}");
            assert_eq!(placement.nation.as_ref().and_then(Nation::id), nation, "{keys}");
            assert!(!placement.has_position(), "{keys}");
        }
        let warp = "service = \"warp\"\n";
        for (keys, refused) in [
            (
                String::new(),
                "object placement \"gate\" needs a service (Q-2210)".to_owned(),
            ),
            (
                "service = \"portal\"\n".to_owned(),
                "object placement \"gate\": service \"portal\" is not one of bind, warp, event, service, none \
                 (Q-2210)"
                    .to_owned(),
            ),
            (
                format!("{warp}nation = \" \"\n"),
                "object placement \"gate\": nation \" \" is not 0, a nation ID or a name (Q-2210)".to_owned(),
            ),
            (
                format!("{warp}nation = \"999\"\n"),
                "object placement \"gate\": nation \"999\" is not 0, a nation ID or a name (Q-2210)".to_owned(),
            ),
        ]
        .into_iter()
        .chain(
            [
                ("template", "template = 1"),
                ("type", "type = 2"),
                ("feature", "feature = \"none\""),
                ("dead", "dead = true"),
                ("name", "name = \"Gate\""),
                ("race", "race = 1"),
                ("level", "level = 1"),
                ("gm", "gm = true"),
                ("party", "party = true"),
                ("online", "online = true"),
                ("ground", "ground = [5, 6]"),
                ("ahead", "ahead = 1"),
                ("within", "within = 2"),
                ("heading", "heading = 90"),
                ("hold", "hold = true"),
                ("hp_fraction", "hp_fraction = 0.5"),
                ("mp_fraction", "mp_fraction = 0.5"),
                ("loot", "loot = \"none\""),
                ("peaceful", "peaceful = true"),
                ("walk", "walk = [[1, 5, 6]]"),
                ("moves", "moves = [[0, 5, 6, 0]]"),
            ]
            .map(|(key, line)| {
                (
                    format!("{warp}{line}\n"),
                    format!(
                        "object placement \"gate\": {key} is not an object placement key; it takes only service \
                         and nation (Q-2210)"
                    ),
                )
            }),
        ) {
            let message = refusal(&gate(&keys));
            assert_eq!(message, refused, "{keys}");
        }
        // No server event names it, while the same event naming an npc placement is taken.
        let mob = "[[placements]]\nid = \"mob\"\nkind = \"monster\"\ntemplate = 1\nahead = 1\n";
        let turn = |entity: &str| {
            format!(
                "{}{mob}[[server_events]]\nt = 0\nevent = \"remote_turn\"\nentity = \"{entity}\"\nheading = 0\n",
                gate(warp)
            )
        };
        assert!(parse(&turn("mob")).is_ok());
        assert_eq!(
            refusal(&turn("gate")),
            "server_events entry 1: remote_turn names an object placement, which spawns nothing (Q-2210)"
        );
    }
}
