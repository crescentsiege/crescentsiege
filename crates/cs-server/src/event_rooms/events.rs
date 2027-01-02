//! The event definitions of `profile/room_events.toml` (specs/4H ROM-010, Q-2653), read with ROM-010's defaults.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use cs_profile::engine::room_events::EVENTS;
use cs_profile::{Profile, ProfileValue};
use cs_storage::ZoneId;

/// ROM-010 `style`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Style {
    /// Two nations against each other.
    Teams,
    /// One group against the zone.
    Squad,
}

/// One `[[room_event]]` row (ROM-010).
// PartialEq only in tests: a derived comparison reads every field, which would hide a field that is parsed
// and never used from the dead-code lint (the lint is the check that every ROM-010 field is applied).
#[derive(Debug, Clone)]
#[cfg_attr(test, derive(PartialEq))]
pub(crate) struct Definition {
    pub(crate) id: u16,
    pub(crate) name: String,
    pub(crate) zone: ZoneId,
    pub(crate) style: Style,
    pub(crate) nations: Vec<u8>,
    /// `[min_level, max_level]` each.
    pub(crate) brackets: Vec<(u16, u16)>,
    pub(crate) team_min: u16,
    pub(crate) team_max: u16,
    pub(crate) rooms: u16,
    pub(crate) sign_up: Duration,
    pub(crate) play: Duration,
    pub(crate) result: Duration,
    pub(crate) party: bool,
    pub(crate) hostility: Option<u8>,
    pub(crate) respawn: Duration,
    pub(crate) rejoin: bool,
    pub(crate) only_rooms: bool,
    pub(crate) decide: Vec<String>,
    pub(crate) boss: Vec<u32>,
    pub(crate) kill_score: u16,
    pub(crate) npc_score: Vec<(u32, u16)>,
    /// ROM-031: experience taken at the result, as percent of the level's requirement, when won and otherwise.
    pub(crate) cost_percent: (u8, u8),
    /// ROM-024: the room's stages, in order.
    pub(crate) stages: Vec<Stage>,
    pub(crate) notices: BTreeMap<String, String>,
    /// Q-2653.
    pub(crate) party_only: bool,
    pub(crate) min_points: i64,
    /// `squad`: a full group (or a `party_only` party) moves in at once; the sign-up goes on while rooms are free.
    pub(crate) sign_up_ends_when_full: bool,
    /// `squad`: the sign-up is open all the time; a group below `team_max` moves in `sign_up_seconds` after its first
    /// player joined.
    pub(crate) always_open: bool,
}

/// ROM-024 (Q-2672): one stage of a room. The first of `after`, `cleared` and `team_kills` that holds makes it due; it
/// then opens or closes `object`, makes the spawn rows whose `marks.stage` is `spawn` appear, sets the `open` bit of the
/// living NPCs whose row's `marks.stage` is `opens`, and replaces a team's respawn point.
#[derive(Debug, Clone, Default)]
#[cfg_attr(test, derive(PartialEq))]
pub(crate) struct Stage {
    pub(crate) after: Option<Duration>,
    pub(crate) cleared: Vec<u32>,
    /// `team_kills`: the nation whose players' NPC kills count, and how many.
    pub(crate) team_kills: Option<(u8, u32)>,
    pub(crate) object: Option<u32>,
    /// Whether `object` is opened (the default) or closed.
    pub(crate) open: bool,
    pub(crate) spawn: Option<i32>,
    pub(crate) opens: Option<i32>,
    pub(crate) respawn: Option<StageRespawn>,
}

/// ROM-024 `respawn`: a team's respawn point from the stage on (ROM-022).
#[derive(Debug, Clone, Copy, Default)]
#[cfg_attr(test, derive(PartialEq))]
pub(crate) struct StageRespawn {
    pub(crate) nation: u8,
    pub(crate) position: [f32; 3],
    pub(crate) spread: f32,
}

fn stage(fields: &BTreeMap<String, ProfileValue>) -> Stage {
    let float = |value: &ProfileValue| match value {
        ProfileValue::Float(value) => Some(*value as f32),
        ProfileValue::Int(value) => Some(*value as f32),
        _ => None,
    };
    Stage {
        after: int(fields, "after")
            .and_then(|value| u64::try_from(value).ok())
            .map(Duration::from_secs),
        cleared: list(fields, "cleared").iter().filter_map(number).collect(),
        team_kills: match fields.get("team_kills") {
            Some(ProfileValue::Record(kills)) => Some((small(kills, "nation", 0), small(kills, "count", 0))),
            _ => None,
        },
        object: int(fields, "object").and_then(|value| u32::try_from(value).ok()),
        open: flag(fields, "open", true),
        spawn: int(fields, "spawn").and_then(|value| i32::try_from(value).ok()),
        opens: int(fields, "opens").and_then(|value| i32::try_from(value).ok()),
        respawn: match fields.get("respawn") {
            Some(ProfileValue::Record(respawn)) => {
                let position: Vec<f32> = list(respawn, "position").iter().filter_map(float).collect();
                match position.as_slice() {
                    [x, y, z] => Some(StageRespawn {
                        nation: small(respawn, "nation", 0),
                        position: [*x, *y, *z],
                        spread: respawn.get("spread").and_then(float).unwrap_or(0.0),
                    }),
                    _ => None,
                }
            }
            _ => None,
        },
    }
}

impl Definition {
    /// The bracket (index) a player of `level` is in, if any (ROM-012 `level`).
    pub(crate) fn bracket(&self, level: u16) -> Option<usize> {
        self.brackets
            .iter()
            .position(|&(min, max)| (min..=max).contains(&level))
    }
}

fn int(fields: &BTreeMap<String, ProfileValue>, name: &str) -> Option<i64> {
    match fields.get(name) {
        Some(ProfileValue::Int(value)) => Some(*value),
        _ => None,
    }
}

fn flag(fields: &BTreeMap<String, ProfileValue>, name: &str, default: bool) -> bool {
    match fields.get(name) {
        Some(ProfileValue::Bool(value)) => *value,
        _ => default,
    }
}

fn text(value: &ProfileValue) -> Option<String> {
    match value {
        ProfileValue::Str(text) => Some(text.clone()),
        _ => None,
    }
}

fn list<'a>(fields: &'a BTreeMap<String, ProfileValue>, name: &str) -> &'a [ProfileValue] {
    match fields.get(name) {
        Some(ProfileValue::List(values)) => values,
        _ => &[],
    }
}

fn number<T: TryFrom<i64>>(value: &ProfileValue) -> Option<T> {
    match value {
        ProfileValue::Int(value) => T::try_from(*value).ok(),
        _ => None,
    }
}

fn seconds(fields: &BTreeMap<String, ProfileValue>, name: &str, default: u64) -> Duration {
    Duration::from_secs(
        int(fields, name)
            .and_then(|value| u64::try_from(value).ok())
            .unwrap_or(default),
    )
}

fn small<T: TryFrom<i64>>(fields: &BTreeMap<String, ProfileValue>, name: &str, default: T) -> T {
    int(fields, name)
        .and_then(|value| T::try_from(value).ok())
        .unwrap_or(default)
}

fn definition(fields: &BTreeMap<String, ProfileValue>) -> Option<Definition> {
    let style = match fields.get("style").and_then(text)?.as_str() {
        "teams" => Style::Teams,
        "squad" => Style::Squad,
        _ => return None,
    };
    let play_minutes: u64 = small(fields, "minutes", 30);
    Some(Definition {
        id: u16::try_from(int(fields, "id")?).ok()?,
        name: fields.get("name").and_then(text)?,
        zone: ZoneId::try_from(int(fields, "zone")?).ok()?,
        style,
        nations: list(fields, "nations").iter().filter_map(number).collect(),
        brackets: list(fields, "brackets")
            .iter()
            .filter_map(|pair| match pair {
                ProfileValue::List(pair) => Some((number(pair.first()?)?, number(pair.get(1)?)?)),
                _ => None,
            })
            .collect(),
        team_min: small(fields, "team_min", 1),
        team_max: small(fields, "team_max", 8),
        rooms: small(fields, "rooms", 20),
        sign_up: seconds(fields, "sign_up_seconds", 300),
        play: Duration::from_secs(play_minutes.saturating_mul(60)),
        result: seconds(fields, "result_seconds", 20),
        party: flag(fields, "party", true),
        hostility: int(fields, "hostility").and_then(|value| u8::try_from(value).ok()),
        respawn: seconds(fields, "respawn_seconds", 10),
        rejoin: flag(fields, "rejoin", true),
        only_rooms: flag(fields, "only_rooms", true),
        decide: list(fields, "decide").iter().filter_map(text).collect(),
        boss: list(fields, "boss").iter().filter_map(number).collect(),
        kill_score: small(fields, "kill_score", 1),
        npc_score: list(fields, "npc_score")
            .iter()
            .filter_map(|row| match row {
                ProfileValue::Record(row) => Some((
                    u32::try_from(int(row, "template")?).ok()?,
                    u16::try_from(int(row, "score")?).ok()?,
                )),
                _ => None,
            })
            .collect(),
        cost_percent: match fields.get("cost_percent") {
            Some(ProfileValue::Record(cost)) => (small(cost, "won", 0), small(cost, "lost", 0)),
            _ => (0, 0),
        },
        stages: list(fields, "stages")
            .iter()
            .filter_map(|row| match row {
                ProfileValue::Record(row) => Some(stage(row)),
                _ => None,
            })
            .collect(),
        notices: match fields.get("notices") {
            Some(ProfileValue::Record(notices)) => notices
                .iter()
                .filter_map(|(name, value)| Some((name.clone(), text(value)?)))
                .collect(),
            _ => BTreeMap::new(),
        },
        party_only: flag(fields, "party_only", false),
        min_points: int(fields, "min_points").unwrap_or(0),
        sign_up_ends_when_full: flag(fields, "sign_up_ends_when_full", false),
        always_open: flag(fields, "always_open", false),
    })
}

/// Every `[[room_event]]` of the profile, by ID (ROM-010). Rows `cs-pack build` would refuse are read as given.
pub(crate) fn load(profile: &Profile) -> BTreeMap<u16, Definition> {
    let Some(ProfileValue::List(rows)) = profile.get(EVENTS) else {
        return BTreeMap::new();
    };
    rows.iter()
        .filter_map(|row| match row {
            ProfileValue::Record(fields) => definition(fields),
            _ => None,
        })
        .map(|definition| (definition.id, definition))
        .collect()
}

/// One `room_events.schedule` entry (ROM-011: WAR-113's form without `end`): the event's sign-up opens at `start`
/// (minutes after realm midnight) on each of `weekdays` (0 Sunday), with `upcoming` notices `warn` minutes before.
#[derive(Debug, Clone)]
#[cfg_attr(test, derive(PartialEq, Eq))]
pub(crate) struct ScheduleRow {
    pub(crate) event: u16,
    pub(crate) weekdays: Vec<u8>,
    pub(crate) start: i64,
    pub(crate) warn: Vec<u16>,
}

const MINUTE: i64 = 60;
const DAY: i64 = 86_400;

impl ScheduleRow {
    /// The sign-up starts (UTC seconds) of this row on the realm day of `utc` and the day before.
    pub(crate) fn starts(&self, utc: i64, offset_minutes: i16) -> impl Iterator<Item = i64> + '_ {
        let offset = i64::from(offset_minutes) * MINUTE;
        let today = (utc + offset).div_euclid(DAY);
        [today - 1, today, today + 1].into_iter().filter_map(move |date| {
            // 1970-01-01 was a Thursday.
            let weekday = u8::try_from((date + 4).rem_euclid(7)).ok()?;
            self.weekdays
                .contains(&weekday)
                .then(|| date * DAY - offset + self.start * MINUTE)
        })
    }
}

/// ROM-011: the schedule rows of the profile; an unreadable start (not `HH:MM`) leaves its row out.
pub(crate) fn load_schedule(profile: &Profile) -> Vec<ScheduleRow> {
    let Some(ProfileValue::List(rows)) = profile.get(cs_profile::engine::room_events::SCHEDULE) else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| {
            let ProfileValue::Record(fields) = row else {
                return None;
            };
            let start = fields.get("start").and_then(text)?;
            let (hours, minutes) = start.split_once(':')?;
            let (hours, minutes): (i64, i64) = (hours.parse().ok()?, minutes.parse().ok()?);
            if !(0..24).contains(&hours) || !(0..60).contains(&minutes) {
                return None;
            }
            Some(ScheduleRow {
                event: u16::try_from(int(fields, "event")?).ok()?,
                weekdays: list(fields, "weekdays").iter().filter_map(number).collect(),
                start: hours * 60 + minutes,
                warn: list(fields, "warn").iter().filter_map(number).collect(),
            })
        })
        .collect()
}

/// ROM-004: the zones whose room 0 refuses ordinary entry: those of events with `only_rooms`.
pub(crate) fn only_rooms_zones(definitions: &BTreeMap<u16, Definition>) -> BTreeSet<ZoneId> {
    definitions
        .values()
        .filter(|definition| definition.only_rooms)
        .map(|definition| definition.zone)
        .collect()
}

/// SVD-010: the zones some event names.
pub(crate) fn event_zones(definitions: &BTreeMap<u16, Definition>) -> BTreeSet<ZoneId> {
    definitions.values().map(|definition| definition.zone).collect()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in crate::event_rooms) fn profile(events: &str) -> Profile {
        let source = cs_profile::MemorySource::new()
            .with(
                cs_profile::MANIFEST_ID,
                "name='test'\nversion='1.0.0'\nprofile_api='3.0'\n[parts]\nvalues=['room_events']",
            )
            .with("profile/room_events.toml", events);
        Profile::load(
            &source,
            &cs_profile::engine::profile_schema().unwrap(),
            &cs_profile::engine::engine_tables().unwrap(),
        )
        .unwrap()
    }

    /// ROM-011: a schedule row's starts on the realm day around a time: its weekdays (0 Sunday), its start in realm
    /// time, the realm offset.
    #[test]
    fn rom_011_schedule_starts_follow_weekdays_and_the_realm_offset() {
        // 2023-11-14 22:13:20 UTC was a Tuesday.
        let utc = 1_700_000_000;
        let row = |weekdays: Vec<u8>| ScheduleRow {
            event: 4,
            weekdays,
            start: 22 * 60,
            warn: vec![10],
        };
        assert_eq!(row(vec![2]).starts(utc, 0).collect::<Vec<_>>(), [1_699_999_200]);
        assert_eq!(row(vec![3]).starts(utc, 0).collect::<Vec<_>>(), [1_700_085_600]);
        assert_eq!(row(vec![2]).starts(utc, 60).collect::<Vec<_>>(), [1_699_995_600]);
        assert!(row(vec![5]).starts(utc, 0).next().is_none());
        let profile = profile(
            "schedule = [{ event = 4, weekdays = [2], start = '22:00', warn = [10] }, \
             { event = 5, weekdays = [1], start = '25:00' }]\n",
        );
        assert_eq!(load_schedule(&profile), [row(vec![2])]);
    }

    /// ROM-010 (Q-2653): a row with only its required fields takes ROM-010's defaults; the events' zones give
    /// ROM-004's `only_rooms` set (an event with `only_rooms = false` adds none) and SVD-010's event zones.
    #[test]
    fn rom_010_events_load_with_their_defaults() {
        let events = load(&profile(
            "[[room_event]]\nid = 4\nname = 'event.border'\nzone = 30\nstyle = 'teams'\nnations = [1, 2]\n\
             brackets = [[35, 59], [60, 83]]\ndecide = ['score']\n\n\
             [[room_event]]\nid = 5\nname = 'event.squad'\nzone = 31\nstyle = 'squad'\nnations = [1]\n\
             brackets = [[1, 83]]\ndecide = ['cleared']\nonly_rooms = false\nteam_min = 4\nparty_only = true\n\
             min_points = 100\nrooms = 7\ncost_percent = { won = 2, lost = 5 }\n\
             stages = [{ after = 30, object = 12, open = false, spawn = 5 }, { cleared = [7, 8], opens = 3 }, \
             { team_kills = { nation = 1, count = 4 }, respawn = { nation = 1, position = [1.0, 2.0, 3.0], spread = 2.5 } }]\n",
        ));
        let border = &events[&4];
        assert_eq!((border.zone, border.style), (30, Style::Teams));
        assert_eq!(border.brackets, [(35, 59), (60, 83)]);
        assert_eq!((border.team_min, border.team_max, border.rooms), (1, 8, 20));
        assert_eq!(
            (border.sign_up, border.play, border.result, border.respawn),
            (
                Duration::from_secs(300),
                Duration::from_secs(1_800),
                Duration::from_secs(20),
                Duration::from_secs(10)
            )
        );
        assert!(border.party && border.rejoin && border.only_rooms && !border.party_only);
        assert_eq!((border.kill_score, border.min_points), (1, 0));
        assert_eq!(border.cost_percent, (0, 0));
        assert_eq!(border.bracket(59), Some(0));
        assert_eq!(border.bracket(60), Some(1));
        assert_eq!(border.bracket(34), None);
        let squad = &events[&5];
        assert_eq!((squad.style, squad.team_min, squad.rooms), (Style::Squad, 4, 7));
        assert!(squad.party_only && !squad.only_rooms);
        assert_eq!(squad.min_points, 100);
        assert_eq!(squad.cost_percent, (2, 5));
        // ROM-024: stages in order, `open` true unless given.
        assert!(border.stages.is_empty());
        assert_eq!(
            squad.stages,
            [
                Stage {
                    after: Some(Duration::from_secs(30)),
                    object: Some(12),
                    open: false,
                    spawn: Some(5),
                    ..Stage::default()
                },
                Stage {
                    cleared: vec![7, 8],
                    opens: Some(3),
                    open: true,
                    ..Stage::default()
                },
                Stage {
                    team_kills: Some((1, 4)),
                    open: true,
                    respawn: Some(StageRespawn {
                        nation: 1,
                        position: [1.0, 2.0, 3.0],
                        spread: 2.5,
                    }),
                    ..Stage::default()
                },
            ]
        );
        assert_eq!(only_rooms_zones(&events), BTreeSet::from([30]));
        assert_eq!(event_zones(&events), BTreeSet::from([30, 31]));
        assert!(load(&profile("")).is_empty());
    }
}
