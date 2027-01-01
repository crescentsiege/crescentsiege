//! REF-030 machine form shared by sessions and capture sidecars.

use std::collections::{BTreeMap, BTreeSet};

use cs_engine::{
    assets::Result,
    capture::model::{CaptureDate, Weather},
};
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
    /// Q-1986 (REF-030): the game date at the session's start, `"YYYY-MM-DD"`, read as `capture.toml`'s `date`; see
    /// [`Start::start_clock`].
    pub date: Option<CaptureDate>,
    #[serde(default, deserialize_with = "read_weather")]
    pub weather: Vec<WeatherChange>,
    /// Q-1880 (REF-030): both cloud UV sets' offsets at the session's t = 0, `[u1, v1, u2, v2]` (ENV-043); see
    /// [`Start::start_clouds`].
    #[serde(default, deserialize_with = "read_cloud_offset")]
    pub cloud_offset: Option<[[f64; 2]; 2]>,
    /// Q-2071 (REF-030): every object effect's time (WRN-052) at the session's t = 0, in seconds, as if it had run
    /// so long, whatever `objects.effect_clock` says; without it each runs from its zone's load, as in the game. See
    /// [`super::object_effect::StartEffects`].
    #[serde(default, deserialize_with = "read_object_effect_time")]
    pub object_effect_time: Option<f32>,
    #[serde(default)]
    pub notices: Vec<String>,
    /// Q-1898 (REF-030): seconds after entry at which `notices` are sent instead of at entry; see
    /// [`Start::notices_at`].
    #[serde(rename = "notices_at")]
    notices_delay: Option<f64>,
    /// Q-1972 (REF-020A): the text id of the tip the notice window shows in place of the client's random pick
    /// (HUD-141); the client's tip list (`hud.notice.tips`) must hold it.
    pub notice_tip: Option<u32>,
    /// Q-1735 (REF-020A): the event strip's entry items, sent as WAR-112's entry `StripItems`.
    #[serde(default)]
    pub strip: Vec<StripEntry>,
    /// Q-1793 (REF-020A): the quest tracker as the per-character restore leaves it (NQP-049), client side.
    pub tracker: Option<Tracker>,
    /// Q-1794 (REF-020A): window IDs, front first, raised after the start-up restore and before the first step.
    #[serde(default)]
    pub window_order: Vec<String>,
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
    pub premium: Option<u8>,
    pub king: Option<bool>,
    pub clan: Option<setup::Clan>,
    #[serde(default)]
    pub letters: Vec<setup::Letter>,
    /// Q-1818 (REF-020A): `open` keeps the entry alarm that unread `letters` raise; otherwise the replay closes it
    /// with its `btn_ok` before the first step, as the capture operators did.
    pub mail_alarm: Option<MailAlarm>,
    #[serde(default)]
    pub placements: Vec<setup::Placement>,
    #[serde(default)]
    pub server_events: Vec<setup::TimedEvent>,
    pub party: Option<setup::Party>,
    /// Q-1897, Q-1899 (REF-020A): bag slots holding a `char_seal.sealed_items` item, each sealed before entry with a
    /// copy of the start character under another name.
    #[serde(default)]
    pub sealed: Vec<Sealed>,
    /// Q-1733 (REF-020A): a profile war ID, open before the character enters.
    pub war: Option<u16>,
    pub npcs: Option<toml::Value>,
    pub screen: Option<StartScreen>,
    /// Q-1770 (REF-020A): `false` when the recorded server had the premium store off; the replay's embedded server
    /// runs with `mall.enabled` on otherwise ([`Start::mall_enabled`]).
    pub mall: Option<bool>,
    /// Q-1824 (REF-020A): the character's mailbox capacity as the recorded client showed it (10 without premium, 20
    /// with), 1 – 200.
    pub mail_capacity: Option<u16>,
    /// Q-1905 (REF-020A): server profile values the replay's server runs with in place of the release's.
    pub server: Option<ServerProfile>,
    /// Q-1965 (REF-020A, WAR-094): nations' tax rates the replay sets before entry.
    #[serde(default)]
    pub nation_tax: Vec<NationTax>,
    /// Q-1965: the note naming the frame that shows the taxed price; required with `nation_tax`.
    nation_tax_notes: Option<toml::Value>,
    /// Q-1966 (REF-020A, WAR-103): castles' town rates the replay sets before entry, whoever owns the castle.
    #[serde(default)]
    pub castle_tax: Vec<CastleTax>,
    /// Q-1966: the note naming the frame that shows the taxed price; required with `castle_tax`.
    castle_tax_notes: Option<toml::Value>,
    /// Q-1993 (REF-030): the measured facings of the start zone's NPCs whose facing the recording's client drew at
    /// random; the replay's server gives each matching spawn that heading in place of its own draw.
    #[serde(default)]
    pub npc_facing: Vec<NpcFacing>,
    /// Q-2029 (REF-033): the measured idle poses of the start zone's NPCs whose idle the recording's client drew at
    /// random; the replay plays each one's pinned clip alone, phased to show its frame at its checkpoint.
    #[serde(default)]
    pub npc_pose: Vec<NpcPose>,
    /// Q-2002 (REF-035): quests the replay's server neither starts nor completes during the session, whatever event
    /// would; their records stay absent.
    #[serde(default)]
    pub quests_held: Vec<u32>,
    /// Q-2002: the note saying why the start holds them; required with `quests_held`.
    quests_held_notes: Option<toml::Value>,
    /// Q-2157 (REF-030): clan symbol source files the replay writes under the client's `<settings>/<realm>/symbols/`
    /// before the client starts.
    #[serde(default)]
    pub symbol_files: Vec<super::symbol_files::SymbolFile>,
    /// Q-2645 (REF-020A): circles `[x, z, radius]` in the start zone that the zone's own monsters stay out of for the
    /// capture ([`Start::clear_circles`], [`super::clear_spawns`]).
    #[serde(default)]
    clear_spawns: Vec<Vec<f64>>,
}

/// Q-1993 (REF-030): one `[[npc_facing]]` entry: the NPC's template, its spawn position `at` = [x, z] (metres, CS
/// coordinates) and its heading in CS radians, read from the recording.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NpcFacing {
    pub template: u32,
    pub at: [f32; 2],
    pub heading: f32,
}

impl NpcFacing {
    /// The heading in [0, 2π): a measured heading outside it (a negative one, or a whole turn) names the same facing.
    pub fn radians(&self) -> f32 {
        let heading = self.heading.rem_euclid(std::f32::consts::TAU);
        // `rem_euclid` can round a tiny negative heading up to 2π itself.
        if heading >= std::f32::consts::TAU {
            0.0
        } else {
            heading
        }
    }
}

/// Q-2029 (REF-033): one `[[npc_pose]]` entry: the NPC's template and its spawn position `at` = [x, z], as an
/// `[[npc_facing]]` entry names its NPC; `clip`, an index into the clip list of the NPC's `idle` binding row (ENT-056);
/// `frame`, the frame of that clip counted from its first frame; and `checkpoint`, the checkpoint at whose time the
/// NPC shows that frame, the capture's first when absent.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NpcPose {
    pub template: u32,
    pub at: [f32; 2],
    pub clip: u16,
    pub frame: f32,
    pub checkpoint: Option<String>,
}

/// Q-1965, Q-1966 (REF-020A), Q-2002 (REF-035): the `*_notes` keys of a start's root the reader keeps, as the notes
/// the start must give with `nation_tax`, `castle_tax` and `quests_held`; every other `*_notes` key is prose (Q-1728).
pub(super) const START_NOTES: [&str; 3] = ["nation_tax_notes", "castle_tax_notes", "quests_held_notes"];

/// Q-1965 (REF-020A): one `nation_tax` entry: a nation (its ID or name, as the character's `nation`) and its tax rate
/// in percent (WAR-094).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NationTax {
    pub nation: Nation,
    pub rate: u8,
}

/// Q-1966 (REF-020A): one `castle_tax` entry: a `castle.definitions` castle's ID, the index of one of its towns and
/// that town's rate in percent (WAR-103).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CastleTax {
    pub castle: u8,
    pub town: u8,
    pub rate: u8,
}

impl Start {
    /// Q-1965 (REF-020A): the start's `nation_tax_notes`, the note naming the frame that shows the taxed price.
    pub fn nation_tax_note(&self) -> Option<&str> {
        self.nation_tax_notes.as_ref().and_then(toml::Value::as_str)
    }

    /// Q-1966 (REF-020A): the start's `castle_tax_notes`, as [`Self::nation_tax_note`].
    pub fn castle_tax_note(&self) -> Option<&str> {
        self.castle_tax_notes.as_ref().and_then(toml::Value::as_str)
    }

    /// Q-2002 (REF-035): the start's `quests_held_notes`, the note saying why the start holds its quests.
    pub fn quests_held_note(&self) -> Option<&str> {
        self.quests_held_notes.as_ref().and_then(toml::Value::as_str)
    }

    /// Q-2228, Q-2229 (REF-035): the status of the record the replay's seeding gives each held quest that has one, at
    /// its first step: the state the character's `quests` lists for it (none for `none`), or, unlisted, `active` in a
    /// start that is no first session and no record in a first session.
    pub fn held_records(&self) -> BTreeMap<u32, cs_storage::QuestStatus> {
        let later = self.character.first_session != Some(true);
        self.quests_held
            .iter()
            .filter_map(|&id| {
                let status = match self.character.quests.iter().find(|quest| quest.id == id) {
                    Some(quest) => quest.state.status(),
                    None => later.then_some(cs_storage::QuestStatus::Active),
                };
                status.map(|status| (id, status))
            })
            .collect()
    }

    /// Q-2002 (REF-035): what can be checked without the release: `quests_held` comes with `quests_held_notes`, a
    /// non-empty string, and it lists each quest once. A held quest the character's `quests` lists keeps that state
    /// (Q-2228). That the release's `quests` table has each held quest is checked when the replay builds its server's
    /// copy of the release.
    fn validate_quests_held(&self) -> Result<()> {
        match &self.quests_held_notes {
            Some(toml::Value::String(note)) if !note.trim().is_empty() => {}
            Some(_) => {
                return Err("session.start.quests_held_notes must be a non-empty string (Q-2002)".into());
            }
            None if !self.quests_held.is_empty() => {
                return Err("session.start.quests_held needs quests_held_notes (Q-2002)".into());
            }
            None => {}
        }
        let mut seen = BTreeSet::new();
        for &id in &self.quests_held {
            if !seen.insert(id) {
                return Err(format!("session.start.quests_held lists quest {id} twice (Q-2002)").into());
            }
        }
        Ok(())
    }

    /// Q-2645 (REF-020A): the start's `clear_spawns` circles, checked ([`super::clear_spawns::circles`]).
    pub fn clear_circles(&self) -> Result<Vec<super::clear_spawns::ClearCircle>> {
        Ok(super::clear_spawns::circles(&self.clear_spawns)?)
    }

    /// Q-1965, Q-1966 (REF-020A): what can be checked without the release: each key given with entries carries its
    /// note, a non-empty string; each `nation_tax` nation is a valid nation; and no castle town is listed twice. That
    /// the release defines each nation and castle town, and that each rate is within its maximum, is checked when the
    /// replay seeds them.
    fn validate_taxes(&self) -> Result<()> {
        for (key, given, notes, question) in [
            (
                "nation_tax",
                !self.nation_tax.is_empty(),
                &self.nation_tax_notes,
                "Q-1965",
            ),
            (
                "castle_tax",
                !self.castle_tax.is_empty(),
                &self.castle_tax_notes,
                "Q-1966",
            ),
        ] {
            match notes {
                Some(toml::Value::String(note)) if !note.trim().is_empty() => {}
                Some(_) => {
                    return Err(
                        format!("session.start.{key}_notes must be a non-empty string ({question})").into(),
                    );
                }
                None if given => {
                    return Err(format!(
                        "session.start.{key} needs {key}_notes, naming the frame that shows the taxed price \
                         ({question})"
                    )
                    .into());
                }
                None => {}
            }
        }
        if let Some(entry) = self.nation_tax.iter().find(|entry| !entry.nation.is_valid()) {
            return Err(format!(
                "session.start.nation_tax names nation {}, which is no valid nation ID or name (Q-1965)",
                entry.nation
            )
            .into());
        }
        let mut towns = BTreeSet::new();
        for entry in &self.castle_tax {
            if !towns.insert((entry.castle, entry.town)) {
                return Err(format!(
                    "session.start.castle_tax lists castle {} town {} twice (Q-1966)",
                    entry.castle, entry.town
                )
                .into());
            }
        }
        Ok(())
    }
}

/// Q-1905 (REF-020A): a start's `[server]` table: quoted dotted keys of the server profile with the values the
/// replay's server runs with, and `server_notes`, the note saying what in the capture shows them.
#[derive(Deserialize)]
#[serde(try_from = "toml::Table")]
pub(super) struct ServerProfile {
    /// The profile values by key, in key order.
    pub values: BTreeMap<String, toml::Value>,
    notes: Option<toml::Value>,
    /// Q-1905, REF-020A: each value's own note, `"<key>_notes"`, by the key it notes.
    key_notes: BTreeMap<String, toml::Value>,
}

/// Q-1905: the key of a start's `[server]` table that holds its note rather than a profile value.
const SERVER_NOTES: &str = "server_notes";

impl TryFrom<toml::Table> for ServerProfile {
    type Error = String;

    fn try_from(mut table: toml::Table) -> std::result::Result<Self, Self::Error> {
        let notes = table.remove(SERVER_NOTES);
        // REF-020A: prose may sit beside each key as `<key>_notes`; such a key is that value's note, not a value.
        let (key_notes, values): (BTreeMap<_, _>, BTreeMap<_, _>) =
            table.into_iter().partition(|(key, _)| key.ends_with("_notes"));
        let key_notes = key_notes
            .into_iter()
            .map(|(key, note)| (key.trim_end_matches("_notes").to_owned(), note))
            .collect();
        Ok(Self {
            values,
            notes,
            key_notes,
        })
    }
}

impl ServerProfile {
    /// Q-1905: each key is a server profile entry its value fits, and each value is noted: by the table's
    /// `server_notes`, or by its own `<key>_notes` (REF-020A). That the release's server profile sets each key is
    /// checked when the replay seeds it.
    fn validate(&self, schema: &cs_profile::ProfileSchema) -> Result<()> {
        fn note(value: &toml::Value) -> bool {
            matches!(value, toml::Value::String(note) if !note.trim().is_empty())
        }
        if self.notes.as_ref().is_some_and(|notes| !note(notes)) {
            return Err("session.start.server.server_notes must be a non-empty string (Q-1905)".into());
        }
        if let Some((key, _)) = self.key_notes.iter().find(|(_, notes)| !note(notes)) {
            return Err(
                format!("session.start.server \"{key}_notes\" must be a non-empty string (Q-1905)").into(),
            );
        }
        if self.notes.is_none()
            && let Some(key) = self.values.keys().find(|key| !self.key_notes.contains_key(*key))
        {
            return Err(format!(
                "session.start.server {key:?} needs a note, saying what in the capture shows it: its own \
                 \"{key}_notes\" or the table's server_notes (Q-1905)"
            )
            .into());
        }
        for (key, value) in &self.values {
            let Some(entry) = schema.entry(key) else {
                // Q-1967: a key that is no profile key may name a `<namespace>/constants` row, given as its encoded
                // number; that the release has the row is checked when the replay copies it.
                if !matches!(value, toml::Value::Integer(_) | toml::Value::Float(_)) {
                    return Err(format!(
                        "session.start.server {key:?} is not a server profile key, and a constants row takes a number \
                         (Q-1905, Q-1967)"
                    )
                    .into());
                }
                continue;
            };
            entry
                .ty
                .from_toml(value)
                .map_err(|problem| format!("session.start.server {key:?}: {problem} (Q-1905)"))?;
            if key == MALL_ENABLED {
                return Err(format!(
                    "session.start.server {key:?}: the start's `mall` sets it for the replay (Q-1770, Q-1905)"
                )
                .into());
            }
        }
        Ok(())
    }
}

/// Q-1770: the profile key the start's `mall` sets on the replay's server.
pub(super) const MALL_ENABLED: &str = "mall.enabled";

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

/// Q-1897, Q-1899 (REF-020A): one `[[sealed]]` entry: the bag slot whose `char_seal.sealed_items` item the replay
/// seals a copy of the start character into before entry.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Sealed {
    pub slot: u16,
}

/// Q-1818 (REF-020A): the start's `mail_alarm`.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum MailAlarm {
    /// The entry alarm stays open for the first step.
    Open,
    /// The replay closes it before the first step (the default).
    Closed,
}

impl Start {
    /// Q-1898 (REF-030): the seconds after entry at which the replay's server sends `notices`, 0 (at entry) unless
    /// the start gives `notices_at`.
    pub fn notices_at(&self) -> f64 {
        self.notices_delay.unwrap_or(0.0)
    }

    /// Q-1818 (REF-020A): whether the replay closes the entry alarm before the first step: the start has an unread
    /// letter, which raises it (CSC-131), and does not give `mail_alarm = "open"`.
    pub fn closes_mail_alarm(&self) -> bool {
        self.mail_alarm != Some(MailAlarm::Open) && self.letters.iter().any(|letter| !letter.read)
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
    /// Q-1761 (REF-020A), with `gm`: `true` keeps the GM's entry invisibility (`gm.start_invisible`); otherwise the
    /// replay makes the character visible before the first event ([`Character::entry_visibility`]).
    pub invisible: Option<bool>,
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

/// Q-1761 (REF-020A): the GM command a `gm` character's replay sends once in the world, before the first event.
pub(super) const ENTRY_VISIBLE: &str = "invisible off";

impl Character {
    /// Q-1761 (REF-020A): a `gm` character enters visible whatever `gm.start_invisible` says, unless the start gives
    /// `invisible = true`. `Some` holds the GM command the replay sends once in the world, before the first event,
    /// and the note it records; `None` sends nothing.
    pub fn entry_visibility(&self) -> Option<(&'static str, String)> {
        (self.gm == Some(true) && self.invisible != Some(true)).then(|| {
            (
                ENTRY_VISIBLE,
                format!(
                    "the gm character enters visible: the replay sent `{ENTRY_VISIBLE}` before the first event \
                     (Q-1761; `invisible = true` keeps the entry invisibility)"
                ),
            )
        })
    }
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
/// Q-1793: optionally a `wkc.strip.styles` name and WKC-050's order.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct StripEntry {
    pub title: String,
    pub text: String,
    /// A `wkc.strip.styles` name; without it the `notice` style.
    pub style: Option<String>,
    /// WKC-050's order; without it 0 (Q-1796).
    pub order: Option<u8>,
}

/// Q-1793 (REF-020A, NQP-049): the tracked quests the character setting `quests.tracked` restores, and whether the
/// tracker shows its bar alone, as `btn_mini` leaves it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Tracker {
    pub quests: Vec<u32>,
    #[serde(default)]
    pub minimized: bool,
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

/// Q-1005 (REF-030): one quest's converted id, its state (`available`, `active`, `ready` or `done`, or `none` for no
/// record, Q-1800) and the current step's kill or item count (`kills` names a hunt's count).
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
    /// Q-1800 (REF-020A): `state = "none"`: the character has no record of the quest, and the first-login seeding
    /// does not mark it done.
    pub fn is_none(&self) -> bool {
        matches!(self, Self::Name(name) if name == "none")
    }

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

/// REF-030 (Q-1871): the view a camera pose starts in.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum PoseView {
    Behind,
    Front,
    #[default]
    Orbit,
}

/// REF-030 `camera = { view, yaw, pitch, distance }`: degrees and metres. `yaw` (relative to the character's
/// heading) applies to `orbit` only, which also needs `yaw` and `distance`; `behind` and `front` without a
/// `distance` keep their zoom.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CameraPose {
    #[serde(default)]
    pub view: PoseView,
    pub yaw: Option<f32>,
    pub pitch: f32,
    pub distance: Option<f32>,
}

impl CameraPose {
    /// Sets the follow camera for a character with `heading` (radians) and model `height` (metres).
    pub(super) fn apply(
        &self,
        camera: &mut crate::world::camera::FollowCamera,
        profile: &cs_profile::Profile,
        heading: f32,
        height: f32,
    ) {
        use crate::world::camera::View;

        let pitch = self.pitch.to_radians();
        match self.view {
            PoseView::Orbit => camera.set_replay_orbit(
                profile,
                heading + clockwise_radians(self.yaw.unwrap_or_default()),
                pitch,
                self.distance.unwrap_or_default(),
            ),
            PoseView::Behind => camera.set_replay_view(profile, View::Behind, pitch, self.distance, height),
            PoseView::Front => camera.set_replay_view(profile, View::Front, pitch, self.distance, height),
        }
    }

    fn valid(&self) -> bool {
        let orbit = self.view == PoseView::Orbit;
        self.yaw.map_or(!orbit, f32::is_finite)
            && (-90.0..=90.0).contains(&self.pitch)
            && self
                .distance
                .map_or(!orbit, |distance| distance.is_finite() && distance > 0.0)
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

/// Q-1880: `cloud_offset = [u1, v1, u2, v2]`, four finite numbers, as the two UV sets' offsets.
fn read_cloud_offset<'de, D: Deserializer<'de>>(
    de: D,
) -> std::result::Result<Option<[[f64; 2]; 2]>, D::Error> {
    let values = Vec::<f64>::deserialize(de);
    match values.as_deref() {
        Ok(&[u1, v1, u2, v2]) if [u1, v1, u2, v2].iter().all(|v| v.is_finite()) => {
            Ok(Some([[u1, v1], [u2, v2]]))
        }
        _ => Err(D::Error::custom(
            "cloud_offset must be [u1, v1, u2, v2]: four finite numbers (Q-1880)",
        )),
    }
}

/// Q-2071: `object_effect_time = s`, a finite number of seconds ≥ 0 (one an f32 holds).
fn read_object_effect_time<'de, D: Deserializer<'de>>(de: D) -> std::result::Result<Option<f32>, D::Error> {
    f64::deserialize(de)
        .ok()
        .map(|seconds| seconds as f32)
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
        .map(Some)
        .ok_or_else(|| D::Error::custom("object_effect_time must be a finite number of seconds ≥ 0 (Q-2071)"))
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

/// Q-1768 (REF-020A `[session.start]`): the game time, in seconds, a replay sets when the start states no
/// `time_of_day`: 12:00.
const DEFAULT_TIME_OF_DAY: u32 = 12 * 3600;

impl Start {
    /// Q-1768 (REF-020A `[session.start]`): the game time, in seconds, the replay sets at the session's start, so the
    /// run's light does not follow the server's running clock: the stated `time_of_day`, or 12:00 with the setup note
    /// that records the default.
    pub fn start_time(&self) -> (u32, Option<String>) {
        match self.time_of_day {
            Some(seconds) => (seconds, None),
            None => (
                DEFAULT_TIME_OF_DAY,
                Some("time_of_day not given: the replay sets 12:00 (Q-1768)".into()),
            ),
        }
    }

    /// Q-1986 (REF-030 `[session.start]`): the GM `clock` line that sets the stated `date` at the session's start, with
    /// the start's game time ([`Self::start_time`]) as its hour and minute, and that date; `None` without a `date`, so
    /// the replay keeps its default date.
    pub fn start_clock(&self) -> Option<(String, CaptureDate)> {
        let date = self.date?;
        let CaptureDate { year, month, day } = date;
        let minutes = self.start_time().0 / 60;
        let (hour, minute) = (minutes / 60, minutes % 60);
        Some((format!("clock {year} {month} {day} {hour} {minute}"), date))
    }

    /// Q-1880 (REF-030 `[session.start]`): both cloud UV sets' offsets the replay sets at the session's t = 0, so the
    /// clouds do not depend on how long the setup ran in real time: the stated `cloud_offset`, or [0, 0, 0, 0] with
    /// the setup note that records the default.
    pub fn start_clouds(&self) -> ([[f64; 2]; 2], Option<String>) {
        match self.cloud_offset {
            Some(offsets) => (offsets, None),
            None => (
                [[0.0; 2]; 2],
                Some("cloud_offset not given: the replay sets [0, 0, 0, 0] at t = 0 (Q-1880)".into()),
            ),
        }
    }

    /// Q-1770 (REF-020A `[session.start]`): whether the replay's embedded server runs with `mall.enabled`, so NPC
    /// menus show their store choice (MCS-081): on unless the start gives `mall = false`, whatever the package's own
    /// setting.
    pub fn mall_enabled(&self) -> bool {
        self.mall.unwrap_or(true)
    }

    pub fn login(&self) -> (Option<&str>, Option<&str>, Option<u16>) {
        self.account.as_ref().map_or((None, None, None), |account| {
            let (name, password, world) = account.login();
            (Some(name), password, world)
        })
    }

    pub fn validate(&self, rate: f64) -> Result<()> {
        if self
            .mail_capacity
            .is_some_and(|capacity| !(1..=200).contains(&capacity))
        {
            return Err("session.start.mail_capacity must be 1 to 200 (Q-1824)".into());
        }
        let (name, password, world) = self.login();
        if name.is_some_and(|name| name.trim().is_empty())
            || password.is_some_and(str::is_empty)
            || world == Some(0)
        {
            return Err("session.start.account needs a name and valid login options".into());
        }
        let c = &self.character;
        // REF-030 (Q-1980): the replay's setup checks the name against the release's character creation rules.
        if c.name.as_ref().is_some_and(|name| name.trim().is_empty()) {
            return Err("session.start.character.name must not be empty (REF-030, Q-1980)".into());
        }
        if c.race == 0
            || c.class == 0
            || c.level == 0
            || c.nation.as_ref().is_some_and(|nation| !nation.is_valid())
        {
            return Err("session.start.character needs a valid race, class, level and nation".into());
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
        if let Some(party) = &self.party {
            party.validate(&self.placements)?;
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
        if let Some(delay) = self.notices_delay {
            if !delay.is_finite() || delay < 0.0 {
                return Err(
                    "session.start.notices_at must be a finite number of seconds, 0 or more (Q-1898)".into(),
                );
            }
            if self.notices.is_empty() {
                return Err("session.start.notices_at is given only with notices (Q-1898)".into());
            }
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
        if let Some(tracker) = &self.tracker {
            let mut seen = BTreeSet::new();
            for &id in &tracker.quests {
                if !seen.insert(id) {
                    return Err(
                        format!("session.start.tracker.quests lists quest {id} twice (Q-1793)").into(),
                    );
                }
                let state = c
                    .quests
                    .iter()
                    .find(|quest| quest.id == id)
                    .and_then(|quest| quest.state.status());
                if !matches!(
                    state,
                    Some(cs_storage::QuestStatus::Active | cs_storage::QuestStatus::Ready)
                ) {
                    return Err(format!(
                        "session.start.tracker.quests: quest {id} is not active or ready in the start's quests \
                         (Q-1793)"
                    )
                    .into());
                }
            }
        }
        let mut seen = BTreeSet::new();
        for window in &self.window_order {
            if window.trim().is_empty() || !seen.insert(window.as_str()) {
                return Err(format!(
                    "session.start.window_order needs distinct window IDs; {window:?} is empty or repeated (Q-1794)"
                )
                .into());
            }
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
            && !pose.valid()
        {
            return Err(
                "camera needs pitch in -90..=90, a finite yaw and positive finite distance when given, and both for orbit"
                    .into(),
            );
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
            if quest.state.status().is_none() && !quest.state.is_none() {
                return Err(format!(
                    "quest {} state {:?} is not available, active, ready, done or none",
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
        if c.invisible.is_some() && c.gm != Some(true) {
            return Err("session.start.character.invisible is given only with gm = true (Q-1761)".into());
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
        // Q-1897, Q-1899: each sealed slot is a distinct bag slot the start fills with one item; that the item is a
        // `char_seal.sealed_items` item, and that the account has a free character slot for the copy, are checked
        // against the release when the replay seeds it.
        let mut sealed = BTreeSet::new();
        for entry in &self.sealed {
            if !sealed.insert(entry.slot) {
                return Err(format!(
                    "session.start.sealed lists bag slot {} twice (Q-1897)",
                    entry.slot
                )
                .into());
            }
            match self
                .inventory
                .iter()
                .chain(&c.inventory)
                .find(|item| item.slot == entry.slot)
            {
                None => {
                    return Err(format!(
                        "session.start.sealed slot {} is not a bag slot the start fills; it needs a \
                         char_seal.sealed_items item in the start's inventory (Q-1897)",
                        entry.slot
                    )
                    .into());
                }
                Some(item) if item.count != 1 => {
                    return Err(format!(
                        "session.start.sealed slot {} holds {} items; a sealed item is a single item (Q-1897)",
                        entry.slot, item.count
                    )
                    .into());
                }
                Some(_) => {}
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
        super::symbol_files::validate(&self.symbol_files)?;
        for entry in self.equipment.iter().chain(&c.equipment) {
            entry.validate()?;
        }
        if let Some(server) = &self.server {
            server.validate(
                &cs_profile::engine::profile_schema().map_err(|error| format!("profile schema: {error}"))?,
            )?;
        }
        self.validate_taxes()?;
        self.validate_quests_held()?;
        self.clear_circles()?;
        for (index, facing) in self.npc_facing.iter().enumerate() {
            if !facing.at.iter().all(|x| x.is_finite()) || !facing.heading.is_finite() {
                return Err(format!(
                    "session.start.npc_facing entry {} (template {}) needs a finite `at` and `heading` (Q-1993)",
                    index + 1,
                    facing.template
                )
                .into());
            }
        }
        for (index, pose) in self.npc_pose.iter().enumerate() {
            let entry = format!(
                "session.start.npc_pose entry {} (template {})",
                index + 1,
                pose.template
            );
            if !pose.at.iter().all(|x| x.is_finite()) || !pose.frame.is_finite() || pose.frame < 0.0 {
                return Err(format!(
                    "{entry} needs a finite `at` and a finite, nonnegative `frame` (Q-2029)"
                )
                .into());
            }
            if pose
                .checkpoint
                .as_deref()
                .is_some_and(|name| name.trim().is_empty())
            {
                return Err(format!("{entry} needs a checkpoint name, not an empty one (Q-2029)").into());
            }
        }
        Ok(())
    }

    /// Q-1793, Q-1794 (REF-020A): the client-side fields checked against the release: the tracker holds at most
    /// `tracker_max` (`nqp.tracker.max`) quests, and each `window_order` ID is a registered window.
    pub fn validate_client(&self, tracker_max: usize, registered: impl Fn(&str) -> bool) -> Result<()> {
        if let Some(tracker) = &self.tracker
            && tracker.quests.len() > tracker_max
        {
            return Err(format!(
                "session.start.tracker.quests lists {} quests; nqp.tracker.max allows {tracker_max} (Q-1793)",
                tracker.quests.len()
            )
            .into());
        }
        if let Some(window) = self.window_order.iter().find(|window| !registered(window)) {
            return Err(format!(
                "session.start.window_order: {window:?} is not a registered window (Q-1794)"
            )
            .into());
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

    /// Q-1972 (REF-020A): `notice_tip` is the text id of the tip the notice window shows; without it the client picks.
    #[test]
    fn q1972_notice_tip_is_an_optional_text_id() {
        let input = format!("notices = ['Welcome']\nnotice_tip = 5002\n{MACHINE}");
        assert_eq!(parse(&input).unwrap().notice_tip, Some(5002));
        assert_eq!(parse(MACHINE).unwrap().notice_tip, None);
        assert!(parse(&format!("notice_tip = 'a tip'\n{MACHINE}")).is_err());
        assert!(parse(&format!("notice_tip = -1\n{MACHINE}")).is_err());
    }

    /// Q-1993 (REF-030): `[[npc_facing]]` entries give a template, its spawn position `at` = [x, z] and a heading in
    /// radians; any other key, and a non-finite `at` or heading, is refused. A heading outside [0, 2π) is the same
    /// facing within it.
    #[test]
    fn q1993_npc_facing_entries_parse_with_a_finite_position_and_heading() {
        let entry = |fields: &str| format!("{MACHINE}\n[[npc_facing]]\n{fields}\n");
        assert!(parse(MACHINE).unwrap().npc_facing.is_empty());
        let start = parse(&format!(
            "{}[[npc_facing]]\ntemplate = 9\nat = [-3, 4.5]\nheading = 6.5\n",
            entry("template = 1\nat = [20.25, 12]\nheading = 1.5\nheading_notes = 'the guard at the gate'")
        ))
        .unwrap();
        let facings: Vec<_> = start
            .npc_facing
            .iter()
            .map(|facing| (facing.template, facing.at, facing.heading))
            .collect();
        assert_eq!(facings, [(1, [20.25, 12.0], 1.5), (9, [-3.0, 4.5], 6.5)]);
        assert_eq!(start.npc_facing[0].radians(), 1.5);
        assert!((start.npc_facing[1].radians() - (6.5 - std::f32::consts::TAU)).abs() < 1e-6);
        for (fields, expected) in [
            (
                "template = 1\nat = [1, 2]\nheading = 0\nzone = 1",
                "unknown field `zone`",
            ),
            ("template = 1\nat = [1, 2, 3]\nheading = 0", "array"),
            ("template = 1\nheading = 0", "missing field `at`"),
            ("template = 1\nat = [1, 2]", "missing field `heading`"),
            ("template = -1\nat = [1, 2]\nheading = 0", "template"),
            (
                "template = 1\nat = [1, nan]\nheading = 0",
                "npc_facing entry 1 (template 1) needs a finite",
            ),
            (
                "template = 1\nat = [1, 2]\nheading = inf",
                "npc_facing entry 1 (template 1) needs a finite",
            ),
        ] {
            let error = parse(&entry(fields))
                .err()
                .unwrap_or_else(|| panic!("{fields} must be refused"))
                .to_string();
            assert!(error.contains(expected), "{fields}: {error}");
        }
        let turned = |heading: f32| {
            NpcFacing {
                template: 1,
                at: [0.0, 0.0],
                heading,
            }
            .radians()
        };
        assert_eq!(turned(std::f32::consts::TAU), 0.0);
        assert_eq!(turned(-1e-9), 0.0);
        assert!((turned(-0.5) - (std::f32::consts::TAU - 0.5)).abs() < 1e-6);
        assert_eq!(turned(0.0), 0.0);
    }

    /// Q-2029 (REF-033): `[[npc_pose]]` entries give a template, its spawn position `at` = [x, z], a clip index of its
    /// idle binding and a frame, and optionally the checkpoint, the capture's first when absent; any other key, a
    /// missing one, a non-finite `at` or `frame`, a negative frame or clip and an empty checkpoint are refused.
    #[test]
    fn q2029_npc_pose_entries_parse_with_a_clip_frame_and_optional_checkpoint() {
        let entry = |fields: &str| format!("{MACHINE}\n[[npc_pose]]\n{fields}\n");
        assert!(parse(MACHINE).unwrap().npc_pose.is_empty());
        let start = parse(&format!(
            "{}[[npc_pose]]\ntemplate = 9\nat = [-3, 4.5]\nclip = 0\nframe = 0\ncheckpoint = 'shop'\n",
            entry(
                "template = 1\nat = [20.25, 12]\nclip = 3\nframe = 14\nframe_notes = 'the keeper at the gate'"
            )
        ))
        .unwrap();
        let poses: Vec<_> = start
            .npc_pose
            .iter()
            .map(|pose| {
                (
                    pose.template,
                    pose.at,
                    pose.clip,
                    pose.frame,
                    pose.checkpoint.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            poses,
            [
                (1, [20.25, 12.0], 3, 14.0, None),
                (9, [-3.0, 4.5], 0, 0.0, Some("shop"))
            ]
        );
        for (fields, expected) in [
            (
                "template = 1\nat = [1, 2]\nclip = 0\nframe = 0\nzone = 1",
                "unknown field `zone`",
            ),
            ("template = 1\nat = [1, 2, 3]\nclip = 0\nframe = 0", "array"),
            ("template = 1\nclip = 0\nframe = 0", "missing field `at`"),
            ("at = [1, 2]\nclip = 0\nframe = 0", "missing field `template`"),
            ("template = 1\nat = [1, 2]\nframe = 0", "missing field `clip`"),
            ("template = 1\nat = [1, 2]\nclip = 0", "missing field `frame`"),
            ("template = 1\nat = [1, 2]\nclip = -1\nframe = 0", "clip"),
            (
                "template = 1\nat = [1, nan]\nclip = 0\nframe = 0",
                "npc_pose entry 1 (template 1) needs a finite `at`",
            ),
            (
                "template = 1\nat = [inf, 2]\nclip = 0\nframe = 0",
                "npc_pose entry 1 (template 1) needs a finite `at`",
            ),
            (
                "template = 1\nat = [1, 2]\nclip = 0\nframe = nan",
                "npc_pose entry 1 (template 1) needs a finite `at` and a finite, nonnegative `frame`",
            ),
            (
                "template = 1\nat = [1, 2]\nclip = 0\nframe = -1",
                "npc_pose entry 1 (template 1) needs a finite `at` and a finite, nonnegative `frame`",
            ),
            (
                "template = 1\nat = [1, 2]\nclip = 0\nframe = 0\ncheckpoint = ' '",
                "npc_pose entry 1 (template 1) needs a checkpoint name",
            ),
        ] {
            let error = parse(&entry(fields))
                .err()
                .unwrap_or_else(|| panic!("{fields} must be refused"))
                .to_string();
            assert!(error.contains(expected), "{fields}: {error}");
        }
    }

    /// REF-030 (Q-1980): `character.name` is optional; a blank or non-string one is refused naming the key.
    #[test]
    fn q1980_character_name_is_optional_and_refused_blank() {
        assert_eq!(parse(MACHINE).unwrap().character.name.as_deref(), Some("Fixture"));
        let without = MACHINE.replace("name = \"Fixture\"\nnation", "nation");
        assert_ne!(without, MACHINE);
        assert_eq!(parse(&without).unwrap().character.name, None);
        for name in ["''", "'   '"] {
            let error = parse(&without.replace("nation = 2", &format!("name = {name}\nnation = 2")))
                .err()
                .unwrap_or_else(|| panic!("{name} must be refused"))
                .to_string();
            assert!(error.contains("session.start.character.name"), "{name}: {error}");
        }
        let error = parse(&without.replace("nation = 2", "name = 7\nnation = 2"))
            .err()
            .expect("a non-string name must be refused")
            .to_string();
        assert!(error.contains("name"), "{error}");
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

    /// Q-1898 (REF-030): `notices_at` is the seconds after entry at which the notices are sent, 0 (at entry) when left
    /// out; it is a finite number of seconds, 0 or more, and is given only with `notices`.
    #[test]
    fn q1898_notices_at_is_seconds_after_entry_given_with_notices() {
        let with = |delay: &str| format!("notices = ['Welcome']\nnotices_at = {delay}\n{MACHINE}");
        assert_eq!(
            parse(&format!("notices = ['Welcome']\n{MACHINE}"))
                .unwrap()
                .notices_at(),
            0.0
        );
        assert_eq!(parse(MACHINE).unwrap().notices_at(), 0.0);
        // The published setups give a float; an integer reads the same.
        assert_eq!(parse(&with("26.0")).unwrap().notices_at(), 26.0);
        assert_eq!(parse(&with("26")).unwrap().notices_at(), 26.0);
        assert_eq!(parse(&with("0.5")).unwrap().notices_at(), 0.5);
        assert_eq!(parse(&with("0.0")).unwrap().notices_at(), 0.0);
        for delay in ["-1", "-0.25", "inf", "nan"] {
            assert_eq!(
                parse(&with(delay)).err().map(|error| error.to_string()),
                Some(
                    "session.start.notices_at must be a finite number of seconds, 0 or more (Q-1898)".into()
                ),
                "{delay}"
            );
        }
        assert!(parse(&with("'soon'")).is_err());
        assert_eq!(
            parse(&format!("notices_at = 26.0\n{MACHINE}"))
                .err()
                .map(|error| error.to_string()),
            Some("session.start.notices_at is given only with notices (Q-1898)".into())
        );
    }

    /// [`MACHINE`] as a setup's `start.toml` writes it, under `[session.start]`, with `root` added to the start's
    /// own keys and `tables` after the character's table.
    fn session_form(root: &str, tables: &str) -> std::result::Result<Start, String> {
        let text = format!(
            "[session.start]\n{root}{}{tables}",
            MACHINE.replace("[character]", "[session.start.character]")
        );
        let value = super::super::model::parse_toml(text.as_bytes()).map_err(|error| error.to_string())?;
        let start = super::super::model::start_value(value)?;
        start.validate(20.0).map_err(|error| error.to_string())?;
        Ok(start)
    }

    /// Q-1897, Q-1899 (REF-020A): the published form, `[[session.start.sealed]]` with `slot = 11` after the
    /// character's table, names the bag slot of the start's sealed item; a start without it seals nothing.
    #[test]
    fn q1899_sealed_reads_the_published_session_start_form() {
        let start = session_form(
            "inventory = [{ slot = 11, item = 3001, count = 1 }]\n",
            "[[session.start.sealed]]\nslot = 11\nslot_notes = 'the ring the frame inspects'\n",
        )
        .unwrap();
        let slots: Vec<_> = start.sealed.iter().map(|sealed| sealed.slot).collect();
        assert_eq!(slots, [11]);
        assert!(session_form("", "").unwrap().sealed.is_empty());
        assert!(parse(MACHINE).unwrap().sealed.is_empty());
    }

    /// Q-1897 (REF-020A): a sealed slot is a bag slot the start fills with one item, listed once; an entry has only
    /// `slot`.
    #[test]
    fn q1899_rejects_a_sealed_slot_listed_twice_empty_or_holding_a_stack() {
        let ring =
            "inventory = [{ slot = 11, item = 3001, count = 1 }, { slot = 12, item = 3001, count = 2 }]\n";
        for (sealed, expected) in [
            (
                "[[session.start.sealed]]\nslot = 11\n[[session.start.sealed]]\nslot = 11\n",
                "session.start.sealed lists bag slot 11 twice (Q-1897)",
            ),
            (
                "[[session.start.sealed]]\nslot = 7\n",
                "session.start.sealed slot 7 is not a bag slot the start fills; it needs a char_seal.sealed_items \
                 item in the start's inventory (Q-1897)",
            ),
            (
                "[[session.start.sealed]]\nslot = 12\n",
                "session.start.sealed slot 12 holds 2 items; a sealed item is a single item (Q-1897)",
            ),
        ] {
            assert_eq!(
                session_form(ring, sealed).err().as_deref(),
                Some(expected),
                "{sealed}"
            );
        }
        // The character's own `inventory` fills bag slots too.
        assert!(session_form("", "[[session.start.sealed]]\nslot = 5\n").is_err());
        let own = MACHINE.replace("count = 2 }]", "count = 1 }]");
        assert!(parse(&format!("{own}[[sealed]]\nslot = 5\n")).is_ok());
        let error = session_form(ring, "[[session.start.sealed]]\nslot = 11\nname = 'Copy'\n")
            .err()
            .unwrap();
        assert!(error.contains("unknown field `name`"), "{error}");
        assert!(session_form(ring, "[[session.start.sealed]]\n").is_err());
    }

    /// Q-1905 (REF-020A): the published form, `[session.start.server]` with quoted dotted server profile keys and
    /// `server_notes`, reads each key's value; `server_notes` is the table's note, not a profile value. A start
    /// without the table changes no profile value.
    #[test]
    fn q1905_server_reads_profile_values_with_their_note() {
        let start = session_form(
            "",
            "[session.start.server]\n\"char_seal.enabled\" = true\n\"char_seal.min_level\" = 30\n\
             server_notes = 'the fixture realm answered the lookup'\n",
        )
        .unwrap();
        let values: Vec<_> = start.server.unwrap().values.into_iter().collect();
        assert_eq!(
            values,
            [
                ("char_seal.enabled".to_owned(), toml::Value::Boolean(true)),
                ("char_seal.min_level".to_owned(), toml::Value::Integer(30)),
            ]
        );
        // A setup's start at the root reads the same table.
        let start = parse(&format!(
            "{MACHINE}[server]\n\"char_seal.enabled\" = false\nserver_notes = 'a fixture note'\n"
        ))
        .unwrap();
        assert_eq!(start.server.unwrap().values.len(), 1);
        // A value noted by its own `<key>_notes` (REF-020A) needs no `server_notes`; the note is no profile value.
        let start = session_form(
            "",
            "[session.start.server]\n\"respawn.protect_on\" = ['respawn']\n\
             \"respawn.protect_on_notes\" = 'the fixture server does not protect an entry'\n",
        )
        .unwrap();
        let values: Vec<_> = start.server.unwrap().values.into_keys().collect();
        assert_eq!(values, ["respawn.protect_on"]);
        assert!(session_form("", "").unwrap().server.is_none());
        assert!(parse(MACHINE).unwrap().server.is_none());
    }

    /// Q-1905 (REF-020A): each value of a `[server]` table needs a note, the table's `server_notes` or its own
    /// `<key>_notes`, and each other key is a server profile key its value fits; `mall.enabled` is the start's `mall`.
    #[test]
    fn q1905_server_refuses_values_without_a_note_unknown_keys_and_wrong_types() {
        for (table, expected) in [
            (
                "\"char_seal.enabled\" = true\n",
                "session.start.server \"char_seal.enabled\" needs a note, saying what in the capture shows it: its own \
                 \"char_seal.enabled_notes\" or the table's server_notes (Q-1905)",
            ),
            (
                "\"char_seal.enabled\" = true\n\"char_seal.min_level\" = 30\n\"char_seal.enabled_notes\" = 'a note'\n",
                "session.start.server \"char_seal.min_level\" needs a note, saying what in the capture shows it: its own \
                 \"char_seal.min_level_notes\" or the table's server_notes (Q-1905)",
            ),
            (
                "\"char_seal.enabled\" = true\n\"char_seal.enabled_notes\" = ''\n",
                "session.start.server \"char_seal.enabled_notes\" must be a non-empty string (Q-1905)",
            ),
            (
                "\"char_seal.enabled\" = true\nserver_notes = ' '\n",
                "session.start.server.server_notes must be a non-empty string (Q-1905)",
            ),
            (
                "\"char_seal.enabled\" = true\nserver_notes = 3\n",
                "session.start.server.server_notes must be a non-empty string (Q-1905)",
            ),
            (
                "\"char_seal.opened\" = true\nserver_notes = 'a fixture note'\n",
                "session.start.server \"char_seal.opened\" is not a server profile key, and a constants row takes a number \
                 (Q-1905, Q-1967)",
            ),
            (
                "notes = 'a fixture note'\nserver_notes = 'a fixture note'\n",
                "session.start.server \"notes\" is not a server profile key, and a constants row takes a number \
                 (Q-1905, Q-1967)",
            ),
            (
                "\"mall.enabled\" = true\nserver_notes = 'a fixture note'\n",
                "session.start.server \"mall.enabled\": the start's `mall` sets it for the replay (Q-1770, Q-1905)",
            ),
        ] {
            assert_eq!(
                session_form("", &format!("[session.start.server]\n{table}"))
                    .err()
                    .as_deref(),
                Some(expected),
                "{table}"
            );
        }
        // Q-1967: a number under a key that is no profile key may name a constants row; the release check comes
        // when the replay copies it.
        for value in ["0", "2.5"] {
            let table = format!("\"rule.switch\" = {value}\nserver_notes = 'a fixture note'\n");
            assert!(
                session_form("", &format!("[session.start.server]\n{table}")).is_ok(),
                "{table}"
            );
        }
        for (key, value) in [
            ("char_seal.enabled", "1"),
            ("char_seal.enabled", "'yes'"),
            ("char_seal.min_level", "true"),
            ("char_seal.seal_items", "3000"),
        ] {
            let error = session_form(
                "",
                &format!("[session.start.server]\n{key:?} = {value}\nserver_notes = 'a fixture note'\n"),
            )
            .err()
            .unwrap();
            assert!(
                error.starts_with(&format!("session.start.server {key:?}: wrong type: expected ")),
                "{error}"
            );
        }
        // An empty table sets nothing and needs no note.
        assert!(session_form("", "[session.start.server]\n").is_ok());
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
        let Some(Camera::Pose(CameraPose {
            view,
            yaw,
            pitch,
            distance,
        })) = start.camera
        else {
            panic!("missing camera pose")
        };
        assert_eq!(
            (view, yaw, pitch, distance),
            (PoseView::Orbit, Some(45.0), 20.0, Some(4.2))
        );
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

    /// Q-1761 (REF-020A): a `gm` character's replay sends `invisible off` once in the world, before the first event,
    /// and notes it; `invisible = true` keeps the entry invisibility and sends nothing, as does a character without
    /// `gm`. `invisible` is given only with `gm = true`; without it the start is refused, naming the key.
    #[test]
    fn q1761_gm_character_enters_visible_unless_the_start_keeps_it_invisible() {
        let visibility = |extra: &str| {
            parse(&Q1726.replace("gm = true\n", extra))
                .unwrap()
                .character
                .entry_visibility()
        };
        for gm in ["gm = true\n", "gm = true\ninvisible = false\n"] {
            let (line, note) = visibility(gm).unwrap();
            assert_eq!(line, "invisible off", "{gm}");
            assert!(
                note.contains("sent `invisible off` before the first event") && note.contains("Q-1761"),
                "{note}"
            );
        }
        assert_eq!(visibility("gm = true\ninvisible = true\n"), None);
        for not_gm in ["", "gm = false\n"] {
            assert_eq!(visibility(not_gm), None, "{not_gm:?}");
        }
        for refused in [
            "invisible = true\n",
            "invisible = false\n",
            "gm = false\ninvisible = true\n",
        ] {
            let error = parse(&Q1726.replace("gm = true\n", refused))
                .err()
                .unwrap()
                .to_string();
            assert_eq!(
                error, "session.start.character.invisible is given only with gm = true (Q-1761)",
                "{refused:?}"
            );
        }
        assert!(parse(&Q1726.replace("gm = true\n", "gm = true\ninvisible = 1\n")).is_err());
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

    /// Q-1793, Q-1794 (REF-020A): the setup shapes as written: strip entries with empty text, a `style` and an
    /// `order`, a minimized `tracker` of an active quest, and a `window_order`; each refuses unknown keys.
    #[test]
    fn q1793_q1794_reads_strip_style_tracker_and_window_order() {
        let setup = r#"
window_order = ["chat", "hotkeys"]
strip = [{ title = "PLATINUM ROYAL", text = "", style = "premium" }, { title = "Event Schedule", text = "" }]
tracker = { quests = [101], minimized = true }
"#;
        let input = format!(
            "{setup}{}",
            MACHINE.replace("{ id = 501, state = \"done\" }", "{ id = 101, state = 1 }")
        );
        let start = parse(&input).unwrap();
        let strip: Vec<_> = start
            .strip
            .iter()
            .map(|item| {
                (
                    item.title.as_str(),
                    item.text.as_str(),
                    item.style.as_deref(),
                    item.order,
                )
            })
            .collect();
        assert_eq!(
            strip,
            [
                ("PLATINUM ROYAL", "", Some("premium"), None),
                ("Event Schedule", "", None, None)
            ]
        );
        let tracker = start.tracker.as_ref().unwrap();
        assert_eq!((tracker.quests.as_slice(), tracker.minimized), (&[101][..], true));
        assert_eq!(start.window_order, ["chat", "hotkeys"]);
        // `minimized` defaults to false; `order` is WKC-050's 0–255.
        let start = parse(&format!(
            "tracker = {{ quests = [500] }}\nstrip = [{{ title = 'A', text = '', order = 0 }}]\n{MACHINE}"
        ))
        .unwrap();
        assert!(!start.tracker.unwrap().minimized);
        assert_eq!(start.strip[0].order, Some(0));
        let start = parse(MACHINE).unwrap();
        assert!(start.tracker.is_none() && start.window_order.is_empty());

        for (bad, field) in [
            ("strip = [{ title = 'A', text = '', colour = 1 }]\n", "colour"),
            ("strip = [{ title = 'A', text = '', order = 256 }]\n", "order"),
            ("strip = [{ title = 'A', text = '', style = 2 }]\n", "style"),
            ("tracker = { quests = [500], pinned = true }\n", "pinned"),
            ("tracker = { minimized = true }\n", "quests"),
            (
                "tracker = { quests = [501] }\n",
                "session.start.tracker.quests: quest 501 is not active or ready",
            ),
            (
                "tracker = { quests = [77] }\n",
                "session.start.tracker.quests: quest 77 is not active or ready",
            ),
            ("tracker = { quests = [500, 500] }\n", "lists quest 500 twice"),
            ("window_order = ['chat', 'chat']\n", "session.start.window_order"),
            ("window_order = ['']\n", "session.start.window_order"),
            ("window_order = 'chat'\n", "window_order"),
        ] {
            let error = parse(&format!("{bad}{MACHINE}"))
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default();
            assert!(error.contains(field), "{bad}: {error}");
        }
    }

    /// Q-1793, Q-1794 (REF-020A): the client-side fields checked against the release: at most `nqp.tracker.max`
    /// tracked quests, and registered window IDs only.
    #[test]
    fn q1793_q1794_client_fields_are_checked_against_the_release() {
        let start = parse(&format!(
            "tracker = {{ quests = [500] }}\nwindow_order = ['chat', 'hotkeys']\n{MACHINE}"
        ))
        .unwrap();
        let registered = |name: &str| ["chat", "hotkeys"].contains(&name);
        start.validate_client(1, registered).unwrap();
        let error = start.validate_client(0, registered).unwrap_err().to_string();
        assert!(
            error.contains("session.start.tracker.quests lists 1 quests; nqp.tracker.max allows 0"),
            "{error}"
        );
        let error = start
            .validate_client(4, |name| name == "chat")
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("session.start.window_order: \"hotkeys\" is not a registered window"),
            "{error}"
        );
        parse(MACHINE).unwrap().validate_client(1, |_| false).unwrap();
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

    /// Q-1768 (REF-020A `[session.start]`): a start without `time_of_day` starts the replay at 12:00 and notes the
    /// default.
    #[test]
    fn q1768_start_without_time_of_day_starts_at_noon_with_a_note() -> Result<()> {
        let start = parse(&MACHINE.replace(
            "time_of_day = \"14:37\"\ntime_of_day_notes = \"an observation\"\n",
            "",
        ))?;
        assert_eq!(start.time_of_day, None);
        let (seconds, note) = start.start_time();
        assert_eq!(seconds, 43_200);
        assert_eq!(
            note.as_deref(),
            Some("time_of_day not given: the replay sets 12:00 (Q-1768)")
        );
        Ok(())
    }

    /// Q-1768: a stated `time_of_day`, midnight included, is the replay's start time, with no note.
    #[test]
    fn q1768_stated_time_of_day_is_kept_without_a_note() -> Result<()> {
        assert_eq!(parse(MACHINE)?.start_time(), (52_620, None));
        for (stated, seconds) in [("00:00", 0), ("12:00", 43_200), ("23:59", 86_340)] {
            let start = parse(&MACHINE.replace("14:37", stated))?;
            assert_eq!(start.start_time(), (seconds, None), "{stated}");
        }
        Ok(())
    }

    /// Q-1986 (REF-030 `[session.start]`): `date = "YYYY-MM-DD"` is read as `capture.toml`'s `date`, year 0001
    /// included; the replay sets it with the GM `clock` line at the start's game time. Without it the start sets no
    /// date, so the replay keeps its default, and a date not in that form is refused.
    #[test]
    fn q1986_start_date_is_read_as_the_capture_date_and_set_at_the_start_time() -> Result<()> {
        let absent = parse(MACHINE)?;
        assert_eq!(absent.date, None);
        assert_eq!(absent.start_clock(), None);

        let stated = parse(&format!(
            "date = \"2120-05-30\"\ndate_notes = \"read off the frame\"\n{MACHINE}"
        ))?;
        let date = CaptureDate {
            year: 2120,
            month: 5,
            day: 30,
        };
        assert_eq!(stated.date, Some(date));
        assert_eq!(stated.start_clock(), Some(("clock 2120 5 30 14 37".into(), date)));

        // Year 0001; without `time_of_day` the line carries the default 12:00.
        let first = parse(&format!(
            "date = \"0001-01-02\"\n{}",
            MACHINE.replace(
                "time_of_day = \"14:37\"\ntime_of_day_notes = \"an observation\"\n",
                ""
            )
        ))?;
        let date = CaptureDate {
            year: 1,
            month: 1,
            day: 2,
        };
        assert_eq!(first.date, Some(date));
        assert_eq!(first.start_clock(), Some(("clock 1 1 2 12 0".into(), date)));

        for (bad, message) in [
            ("\"2120-5-30\"", "YYYY-MM-DD"),
            ("\"21200-05-30\"", "YYYY-MM-DD"),
            ("\"2120-05-30-01\"", "YYYY-MM-DD"),
            ("\"2120/05/30\"", "YYYY-MM-DD"),
            ("\"\"", "YYYY-MM-DD"),
            ("2120", "string"),
        ] {
            let error = parse(&format!("date = {bad}\n{MACHINE}"))
                .err()
                .map(|error| error.to_string());
            assert!(
                error.as_deref().is_some_and(|error| error.contains(message)),
                "{bad}: {error:?}"
            );
        }
        Ok(())
    }

    /// Q-1880 (REF-030 `[session.start]`): a stated `cloud_offset` is both UV sets' offsets at t = 0, with no note;
    /// without it the replay sets [0, 0, 0, 0] and notes the default.
    #[test]
    fn q1880_cloud_offset_is_stated_or_zero_with_a_note() -> Result<()> {
        let start = parse(MACHINE)?;
        assert_eq!(start.cloud_offset, None);
        assert_eq!(
            start.start_clouds(),
            (
                [[0.0; 2]; 2],
                Some("cloud_offset not given: the replay sets [0, 0, 0, 0] at t = 0 (Q-1880)".into())
            )
        );
        let start = parse(&format!(
            "cloud_offset = [0.25, 1, -3.5, 9.75]\ncloud_offset_notes = \"measured\"\n{MACHINE}"
        ))?;
        let offsets = [[0.25, 1.0], [-3.5, 9.75]];
        assert_eq!(start.cloud_offset, Some(offsets));
        assert_eq!(start.start_clouds(), (offsets, None));
        Ok(())
    }

    /// Q-2071 (REF-030 `[session.start]`): a stated `object_effect_time` is every object effect's time at t = 0 in
    /// seconds, a whole number or not; without it there is none (nothing changes).
    #[test]
    fn q2071_object_effect_time_is_stated_seconds_or_none() -> Result<()> {
        let start = parse(MACHINE)?;
        assert_eq!(start.object_effect_time, None);
        for (text, seconds) in [("12.75", 12.75), ("3", 3.0), ("0", 0.0), ("0.0", 0.0)] {
            let start = parse(&format!(
                "object_effect_time = {text}\nobject_effect_time_notes = \"fitted\"\n{MACHINE}"
            ))?;
            assert_eq!(start.object_effect_time, Some(seconds), "{text}");
        }
        Ok(())
    }

    /// Q-2071: `object_effect_time` takes a finite number of seconds ≥ 0; a negative, non-finite or non-number value
    /// is refused, naming the key.
    #[test]
    fn q2071_object_effect_time_refuses_negative_or_non_finite_seconds() {
        for bad in [
            "-0.5", "-1", "inf", "nan", "-inf", "1e40", "\"12\"", "[1]", "true",
        ] {
            let error = parse(&format!("object_effect_time = {bad}\n{MACHINE}"))
                .err()
                .map(|error| error.to_string())
                .unwrap_or_default();
            assert!(
                error.contains("object_effect_time must be a finite number of seconds ≥ 0 (Q-2071)"),
                "{bad}: {error}"
            );
        }
    }

    /// Q-1880: `cloud_offset` takes exactly four finite numbers; anything else is refused, naming the key.
    #[test]
    fn q1880_cloud_offset_rejects_a_wrong_length_or_non_finite_values() {
        for bad in [
            "[0.25, 1, -3.5]",
            "[0.25, 1, -3.5, 9.75, 0]",
            "[]",
            "[nan, 1, -3.5, 9.75]",
            "[0.25, inf, -3.5, 9.75]",
            "[0.25, 1, -inf, 9.75]",
            "[0.25, 1, -3.5, \"9.75\"]",
            "0.25",
        ] {
            let error = parse(&format!("cloud_offset = {bad}\n{MACHINE}"))
                .err()
                .unwrap_or_else(|| panic!("{bad} was accepted"))
                .to_string();
            assert!(
                error.contains("cloud_offset must be [u1, v1, u2, v2]: four finite numbers (Q-1880)"),
                "{bad}: {error}"
            );
        }
    }

    /// Q-1770 (REF-020A `[session.start]`): the optional `mall` key; without it the replay's server runs with
    /// `mall.enabled` on, and only `mall = false` turns it off.
    #[test]
    fn q1770_mall_is_on_unless_the_start_gives_false() -> Result<()> {
        let start = parse(MACHINE)?;
        assert_eq!((start.mall, start.mall_enabled()), (None, true));
        let start = parse(&format!(
            "mall = true\nmall_notes = \"an observation\"\n{MACHINE}"
        ))?;
        assert_eq!((start.mall, start.mall_enabled()), (Some(true), true));
        let start = parse(&format!("mall = false\n{MACHINE}"))?;
        assert_eq!((start.mall, start.mall_enabled()), (Some(false), false));
        assert!(parse(&format!("mall = \"off\"\n{MACHINE}")).is_err());
        Ok(())
    }

    /// Q-1824 (REF-020A `[session.start]`): the optional `mail_capacity` key, 1 – 200.
    #[test]
    fn q1824_mail_capacity_is_an_optional_capacity_of_1_to_200() -> Result<()> {
        assert_eq!(parse(MACHINE)?.mail_capacity, None);
        for capacity in [1, 10, 20, 200] {
            let start = parse(&format!("mail_capacity = {capacity}\n{MACHINE}"))?;
            assert_eq!(start.mail_capacity, Some(capacity));
        }
        for capacity in ["0", "201", "\"ten\""] {
            assert!(
                parse(&format!("mail_capacity = {capacity}\n{MACHINE}")).is_err(),
                "{capacity}"
            );
        }
        Ok(())
    }

    fn camera_of(input: &str) -> CameraPose {
        let start = parse(&MACHINE.replace(
            "{ yaw = 45, pitch = 20, distance = 4.2, yaw_notes = \"relative\" }",
            input,
        ))
        .unwrap();
        let Some(Camera::Pose(pose)) = start.camera else {
            panic!("missing camera pose in {input}")
        };
        pose
    }

    /// Q-1871 (REF-030): `view` is `behind`, `front` or `orbit` (default); `yaw` and `distance` are optional
    /// outside `orbit`; an unknown view is refused.
    #[test]
    fn q1871_camera_view_parses_with_optional_yaw_and_distance() {
        let behind = camera_of("{ view = \"behind\", pitch = 0 }");
        assert_eq!(
            (behind.view, behind.yaw, behind.pitch, behind.distance),
            (PoseView::Behind, None, 0.0, None)
        );
        let front = camera_of("{ view = \"front\", pitch = 5, distance = 4 }");
        assert_eq!(
            (front.view, front.yaw, front.pitch, front.distance),
            (PoseView::Front, None, 5.0, Some(4.0))
        );
        let orbit = camera_of("{ yaw = 45, pitch = 20, distance = 4.2 }");
        assert_eq!(
            (orbit.view, orbit.yaw, orbit.pitch, orbit.distance),
            (PoseView::Orbit, Some(45.0), 20.0, Some(4.2))
        );
        let explicit = camera_of("{ view = \"orbit\", yaw = 45, pitch = 20, distance = 4.2 }");
        assert_eq!(explicit.view, PoseView::Orbit);

        for bad in [
            "{ view = \"side\", pitch = 0 }",
            "{ view = \"first_person\", pitch = 0 }",
            "{ view = \"behind\", pitch = 91 }",
            "{ view = \"behind\", pitch = nan }",
            "{ view = \"behind\", pitch = 0, distance = 0 }",
            "{ view = \"front\", pitch = 0, distance = inf }",
            "{ view = \"front\", yaw = nan, pitch = 0 }",
            "{ view = \"orbit\", pitch = 20, distance = 4.2 }",
            "{ yaw = 45, pitch = 20 }",
        ] {
            let error = parse(&MACHINE.replace(
                "{ yaw = 45, pitch = 20, distance = 4.2, yaw_notes = \"relative\" }",
                bad,
            ))
            .err()
            .unwrap_or_else(|| panic!("{bad} was accepted"))
            .to_string();
            assert!(
                error.contains("camera") || error.contains("view"),
                "{bad}: {error}"
            );
        }
    }

    mod camera_apply {
        use cs_engine::scene::camera::Camera as SceneCamera;
        use cs_profile::{
            Profile,
            engine::{engine_tables, profile_schema},
        };
        use cs_world::movement::Vec3;

        use super::*;
        use crate::world::camera::{Anchor, FollowCamera, View};

        const HEIGHT: f32 = 1.7;

        fn applied(input: &str) -> (FollowCamera, SceneCamera, Profile) {
            let profile = Profile::defaults(&profile_schema().unwrap(), &engine_tables().unwrap());
            let mut follow = FollowCamera::new(&profile, None);
            let anchor = Anchor {
                position: Vec3::new(8.0, 0.0, -11.0),
                heading: 0.5,
                height: HEIGHT,
                sitting_root_y: None,
            };
            camera_of(input).apply(&mut follow, &profile, anchor.heading, anchor.height);
            let mut camera = SceneCamera::default();
            follow.build_view(&profile, anchor, &mut camera);
            (follow, camera, profile)
        }

        fn eye_distance(camera: &SceneCamera) -> f32 {
            (camera.target - camera.position).length()
        }

        fn fov_y(profile: &Profile) -> f32 {
            cs_render::shading::CameraSettings::from_profile(profile).fov_y
        }

        /// Q-1871: `behind` at pitch 0 with no distance starts in that view, level, at the default zoom (1).
        #[test]
        fn q1871_behind_without_distance_keeps_the_default_zoom() {
            let (follow, camera, profile) = applied("{ view = \"behind\", pitch = 0 }");
            assert_eq!(follow.view(), View::Behind);
            assert!(camera.pitch.abs() < 1e-6, "{}", camera.pitch);
            assert!((camera.yaw - 0.5).abs() < 1e-6, "{}", camera.yaw);
            let default = 2.0 * HEIGHT * 1.0 / fov_y(&profile);
            assert!(
                (eye_distance(&camera) - default).abs() < 1e-4,
                "{}",
                eye_distance(&camera)
            );
        }

        /// Q-1871: a distance puts the eye that far from the look-at point (INP-103), in `behind` and `front`; a
        /// distance past the zoom range stops at its end (INP-106).
        #[test]
        fn q1871_distance_sets_the_zoom_that_gives_it() {
            for (input, view, distance) in [
                (
                    "{ view = \"behind\", pitch = 0, distance = 3.5 }",
                    View::Behind,
                    3.5,
                ),
                ("{ view = \"front\", pitch = 5, distance = 4 }", View::Front, 4.0),
            ] {
                let (follow, camera, _) = applied(input);
                assert_eq!(follow.view(), view, "{input}");
                assert!(
                    (eye_distance(&camera) - distance).abs() < 1e-4,
                    "{input}: {}",
                    eye_distance(&camera)
                );
            }
            let (_, camera, profile) = applied("{ view = \"behind\", pitch = 0, distance = 100 }");
            let widest = 2.0 * HEIGHT * 1.6 / fov_y(&profile);
            assert!(
                (eye_distance(&camera) - widest).abs() < 1e-4,
                "{}",
                eye_distance(&camera)
            );
            let (_, camera, _) = applied("{ view = \"front\", pitch = 0, distance = 0.1 }");
            assert!(
                (eye_distance(&camera) - 2.0 * HEIGHT * 0.4).abs() < 1e-4,
                "{}",
                eye_distance(&camera)
            );
        }

        /// Q-1871: pitch is clamped to the view's INP-104 range (−50° to 70° outside `orbit`).
        #[test]
        fn q1871_pitch_is_clamped_to_the_views_range() {
            for (input, expected) in [
                ("{ view = \"behind\", pitch = -80 }", -0.8727_f32),
                ("{ view = \"front\", pitch = 85 }", 1.2217),
                ("{ yaw = 0, pitch = 0, distance = 5 }", 0.1745),
            ] {
                let (_, camera, _) = applied(input);
                assert!(
                    (-camera.pitch - expected).abs() < 1e-4,
                    "{input}: {}",
                    camera.pitch
                );
            }
        }

        /// Q-1871: the orbit form keeps its meaning: bearing relative to the heading, pitch and distance.
        #[test]
        fn q1871_orbit_pose_is_unchanged() {
            let (follow, camera, _) = applied("{ yaw = 45, pitch = 20, distance = 4.2 }");
            assert_eq!(follow.view(), View::Orbit);
            assert!(
                (camera.yaw - (0.5 + clockwise_radians(45.0))).abs() < 1e-5,
                "{}",
                camera.yaw
            );
            assert!(
                (camera.pitch + 20_f32.to_radians()).abs() < 1e-5,
                "{}",
                camera.pitch
            );
            assert!(
                (eye_distance(&camera) - 4.2).abs() < 1e-4,
                "{}",
                eye_distance(&camera)
            );
        }
    }

    /// Q-1965, Q-1966 (REF-020A): `nation_tax` and `castle_tax` at a start's root read each entry, nations by ID or
    /// name, with `nation_tax_notes` and `castle_tax_notes` kept as the start's notes (an entry's own `*_notes` key is
    /// prose); in the published `[session.start]` form too. A start without them sets no tax.
    #[test]
    fn q1965_q1966_nation_and_castle_tax_read_with_their_notes() {
        let taxes = "nation_tax = [{ nation = 'Hill', rate = 7 }, { nation = 2, rate = 5, rate_notes = 'prose' }]\n\
                     nation_tax_notes = 'frame 3 quotes a 70 purchase at 74'\n\
                     castle_tax = [{ castle = 1, town = 0, rate = 10 }]\n\
                     castle_tax_notes = 'frame 2 quotes a 70 purchase at 77'\n";
        for start in [
            parse(&format!("{taxes}{MACHINE}")).unwrap(),
            session_form(taxes, "").unwrap(),
        ] {
            let nations: Vec<_> = start
                .nation_tax
                .iter()
                .map(|entry| (entry.nation.to_string(), entry.rate))
                .collect();
            assert_eq!(nations, [("\"Hill\"".to_owned(), 7), ("2".to_owned(), 5)]);
            assert_eq!(
                start.nation_tax_note(),
                Some("frame 3 quotes a 70 purchase at 74")
            );
            let castles: Vec<_> = start
                .castle_tax
                .iter()
                .map(|entry| (entry.castle, entry.town, entry.rate))
                .collect();
            assert_eq!(castles, [(1, 0, 10)]);
            assert_eq!(
                start.castle_tax_note(),
                Some("frame 2 quotes a 70 purchase at 77")
            );
        }
        let start = parse(MACHINE).unwrap();
        assert!(start.nation_tax.is_empty() && start.castle_tax.is_empty());
        assert_eq!((start.nation_tax_note(), start.castle_tax_note()), (None, None));
        // Under the character the keys are no start keys.
        let nested = MACHINE.replace("heading = 270\n", "heading = 270\nnation_tax = []\n");
        assert!(parse(&nested).is_err());
    }

    /// Q-1965 (REF-020A): `nation_tax` needs `nation_tax_notes`, a non-empty string, and valid nations; an entry has
    /// only `nation` and a percent `rate`.
    #[test]
    fn q1965_nation_tax_needs_its_note_and_valid_nations() {
        let entry = "nation_tax = [{ nation = 1, rate = 7 }]\n";
        for (root, refused) in [
            (
                entry.to_owned(),
                "session.start.nation_tax needs nation_tax_notes, naming the frame that shows the taxed price \
                 (Q-1965)",
            ),
            (
                format!("{entry}nation_tax_notes = ' '\n"),
                "session.start.nation_tax_notes must be a non-empty string (Q-1965)",
            ),
            (
                format!("{entry}nation_tax_notes = 3\n"),
                "session.start.nation_tax_notes must be a non-empty string (Q-1965)",
            ),
            (
                "nation_tax = [{ nation = 0, rate = 7 }]\nnation_tax_notes = 'frame 3'\n".to_owned(),
                "session.start.nation_tax names nation 0, which is no valid nation ID or name (Q-1965)",
            ),
            (
                "nation_tax = [{ nation = ' - ', rate = 7 }]\nnation_tax_notes = 'frame 3'\n".to_owned(),
                "session.start.nation_tax names nation \" - \", which is no valid nation ID or name (Q-1965)",
            ),
        ] {
            assert_eq!(
                parse(&format!("{root}{MACHINE}"))
                    .err()
                    .map(|error| error.to_string())
                    .as_deref(),
                Some(refused),
                "{root}"
            );
            assert_eq!(session_form(&root, "").err().as_deref(), Some(refused), "{root}");
        }
        // A note alone is prose; an empty list needs none.
        assert!(parse(&format!("nation_tax_notes = 'frame 3'\n{MACHINE}")).is_ok());
        assert!(parse(&format!("nation_tax = []\n{MACHINE}")).is_ok());
        for entry in [
            "{ nation = 1, rate = 256 }",
            "{ nation = 1, rate = -1 }",
            "{ nation = 1 }",
            "{ rate = 7 }",
            "{ nation = 1, rate = 7, town = 0 }",
        ] {
            let root = format!("nation_tax = [{entry}]\nnation_tax_notes = 'frame 3'\n");
            assert!(parse(&format!("{root}{MACHINE}")).is_err(), "{entry}");
        }
    }

    /// Q-1966 (REF-020A): `castle_tax` needs `castle_tax_notes`, a non-empty string, and lists each castle town once;
    /// an entry has only `castle`, `town` and a percent `rate`.
    #[test]
    fn q1966_castle_tax_needs_its_note_and_distinct_towns() {
        let entry = "castle_tax = [{ castle = 1, town = 0, rate = 10 }]\n";
        for (root, refused) in [
            (
                entry.to_owned(),
                "session.start.castle_tax needs castle_tax_notes, naming the frame that shows the taxed price \
                 (Q-1966)",
            ),
            (
                format!("{entry}castle_tax_notes = ''\n"),
                "session.start.castle_tax_notes must be a non-empty string (Q-1966)",
            ),
            (
                format!("{entry}castle_tax_notes = ['frame 2']\n"),
                "session.start.castle_tax_notes must be a non-empty string (Q-1966)",
            ),
            (
                "castle_tax = [{ castle = 1, town = 0, rate = 10 }, { castle = 1, town = 0, rate = 4 }]\n\
                 castle_tax_notes = 'frame 2'\n"
                    .to_owned(),
                "session.start.castle_tax lists castle 1 town 0 twice (Q-1966)",
            ),
        ] {
            assert_eq!(
                parse(&format!("{root}{MACHINE}"))
                    .err()
                    .map(|error| error.to_string())
                    .as_deref(),
                Some(refused),
                "{root}"
            );
            assert_eq!(session_form(&root, "").err().as_deref(), Some(refused), "{root}");
        }
        // Another town of the castle, or the same town of another castle, is no repeat.
        let towns = "castle_tax = [{ castle = 1, town = 0, rate = 10 }, { castle = 1, town = 1, rate = 4 }, \
                     { castle = 2, town = 0, rate = 4 }]\ncastle_tax_notes = 'frame 2'\n";
        assert_eq!(parse(&format!("{towns}{MACHINE}")).unwrap().castle_tax.len(), 3);
        assert!(parse(&format!("castle_tax_notes = 'frame 2'\n{MACHINE}")).is_ok());
        for entry in [
            "{ castle = 1, town = 0, rate = 256 }",
            "{ castle = 1, town = -1, rate = 1 }",
            "{ castle = 1, rate = 1 }",
            "{ town = 0, rate = 1 }",
            "{ castle = 1, town = 0, rate = 1, nation = 1 }",
        ] {
            let root = format!("castle_tax = [{entry}]\ncastle_tax_notes = 'frame 2'\n");
            assert!(parse(&format!("{root}{MACHINE}")).is_err(), "{entry}");
        }
    }

    /// Q-2002 (REF-035): `quests_held` at a start's root lists quests by ID, with `quests_held_notes` kept as the
    /// start's note; in the published `[session.start]` form too. A start without it holds none.
    #[test]
    fn q2002_quests_held_reads_with_its_note() {
        let held = "quests_held = [502, 7]\nquests_held_notes = 'the recorded server keeps no quest state'\n";
        for start in [
            parse(&format!("{held}{MACHINE}")).unwrap(),
            session_form(held, "").unwrap(),
        ] {
            assert_eq!(start.quests_held, [502, 7]);
            assert_eq!(
                start.quests_held_note(),
                Some("the recorded server keeps no quest state")
            );
        }
        let start = parse(MACHINE).unwrap();
        assert!(start.quests_held.is_empty());
        assert_eq!(start.quests_held_note(), None);
        // A quest the character's quests give as `none` has no record, so it may be held.
        let none = MACHINE.replace("{ id = 501, state = \"done\" }", "{ id = 501, state = \"none\" }");
        let start = parse(&format!(
            "quests_held = [501]\nquests_held_notes = 'a note'\n{none}"
        ))
        .unwrap();
        assert_eq!(start.quests_held, [501]);
        // Under the character the key is no start key.
        let nested = MACHINE.replace("heading = 270\n", "heading = 270\nquests_held = []\n");
        assert!(parse(&nested).is_err());
    }

    /// Q-2228, Q-2229 (REF-035): a held quest's seeded record keeps the state the character's `quests` lists (none for
    /// `none`); unlisted, it is `active` unless the start is a first session.
    #[test]
    fn q2228_q2229_held_records_follow_the_listing_and_the_session() {
        use cs_storage::QuestStatus::{Active, Done};
        let held = "quests_held = [500, 501, 502]\nquests_held_notes = 'a note'\n";
        let later = parse(&format!("{held}{MACHINE}")).unwrap();
        assert_eq!(
            later.held_records(),
            BTreeMap::from([(500, Active), (501, Done), (502, Active)])
        );
        let first = parse(&format!(
            "{held}{}",
            MACHINE.replace("[character]\n", "[character]\nfirst_session = true\n")
        ))
        .unwrap();
        assert_eq!(first.character.first_session, Some(true));
        assert_eq!(first.held_records(), BTreeMap::from([(500, Active), (501, Done)]));
        let none = MACHINE.replace(
            r#"{ id = 501, state = "done" }"#,
            r#"{ id = 501, state = "none" }"#,
        );
        assert_ne!(none, MACHINE);
        let none = parse(&format!("{held}{none}")).unwrap();
        assert_eq!(
            none.held_records(),
            BTreeMap::from([(500, Active), (502, Active)])
        );
    }

    /// Q-2002 (REF-035): `quests_held` needs `quests_held_notes`, a non-empty string, and lists each quest once.
    /// Q-2228: it may hold a quest the character's `quests` gives a state, which keeps that state.
    #[test]
    fn q2002_q2228_quests_held_needs_its_note_and_distinct_quests_and_may_hold_a_listed_quest() {
        for (root, refused) in [
            (
                "quests_held = [502]\n",
                "session.start.quests_held needs quests_held_notes (Q-2002)",
            ),
            (
                "quests_held = [502]\nquests_held_notes = ' '\n",
                "session.start.quests_held_notes must be a non-empty string (Q-2002)",
            ),
            (
                "quests_held = [502]\nquests_held_notes = 3\n",
                "session.start.quests_held_notes must be a non-empty string (Q-2002)",
            ),
            (
                "quests_held = [502, 503, 502]\nquests_held_notes = 'a note'\n",
                "session.start.quests_held lists quest 502 twice (Q-2002)",
            ),
        ] {
            assert_eq!(
                parse(&format!("{root}{MACHINE}"))
                    .err()
                    .map(|error| error.to_string())
                    .as_deref(),
                Some(refused),
                "{root}"
            );
            assert_eq!(session_form(root, "").err().as_deref(), Some(refused), "{root}");
        }
        // A note alone is prose; an empty list needs none.
        assert!(parse(&format!("quests_held_notes = 'a note'\n{MACHINE}")).is_ok());
        // Q-2228: quests 501 and 500 are ones the character's `quests` gives "done" and "active".
        for root in ["quests_held = [501]\n", "quests_held = [502, 500]\n"] {
            let root = format!("{root}quests_held_notes = 'a note'\n");
            assert!(parse(&format!("{root}{MACHINE}")).is_ok(), "{root}");
            assert!(session_form(&root, "").is_ok(), "{root}");
        }
        assert!(parse(&format!("quests_held = []\n{MACHINE}")).is_ok());
        assert!(
            parse(&format!(
                "quests_held = [-1]\nquests_held_notes = 'a note'\n{MACHINE}"
            ))
            .is_err()
        );
    }
}
