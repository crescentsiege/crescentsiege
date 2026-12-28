use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use cs_formats::{
    strings::player::{NameCharacters, NameFilter, NameRule, NameUse, TextLimits},
    table::{KeyRef, Value},
};
use cs_profile::{Profile, ProfileValue};
use cs_proto::SocialCode;
use cs_storage::ZoneId;

use crate::content::{ContentBundle, ContentError, ContentProblem};

const ALL_PERMISSIONS: &[&str] = &[
    "invite",
    "remove",
    "appoint",
    "notice",
    "disband",
    "transfer",
    "alliance",
    "symbol",
    "points_method",
    "clan_war",
    "donate",
];

#[derive(Debug)]
pub(super) struct Duty {
    pub(super) permissions: BTreeSet<String>,
    pub(super) chief: bool,
    pub(super) max: u16,
    pub(super) appointable: bool,
    pub(super) sort: u8,
    pub(super) external: bool,
}

#[derive(Debug)]
struct Tier {
    max: Option<u16>,
    features: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ChiefLeave {
    Transfer,
    Disband,
    Refuse,
}

#[derive(Debug)]
pub(crate) struct Settings {
    duties: BTreeMap<u8, Duty>,
    tiers: BTreeMap<u8, Tier>,
    name: NameRule,
    name_filter: NameFilter,
    character_name: NameRule,
    pub(super) ticket_timeout: Duration,
    pub(super) rename_duties: BTreeSet<u8>,
    pub(super) character_in_clan: bool,
    create_zones: BTreeSet<ZoneId>,
    action_zones: BTreeSet<ZoneId>,
    transfer_to: BTreeSet<u8>,
    grades: Vec<(u64, u8)>,
    pub(crate) chief: u8,
    pub(crate) join: u8,
    pub(crate) create_tier: u8,
    member_max: u16,
    pub(crate) notice_max: usize,
    /// CSS-050A: graphemes of a member's own note; 0 refuses notes (`not_allowed`).
    pub(crate) note_max: usize,
    pub(crate) grade_max: u8,
    pub(crate) name_hold: i64,
    pub(crate) create_npc: bool,
    pub(crate) create_level: u16,
    pub(crate) create_cost: u64,
    pub(crate) invite_timeout: Duration,
    pub(crate) chief_leave: ChiefLeave,
    pub(crate) duty_offline: bool,
    pub(crate) transfer_rows: usize,
    pub(crate) transfer_online: bool,
    pub(crate) transfer_old: u8,
    pub(crate) transfer_interval: f64,
    pub(crate) online_lines: bool,
    pub(crate) list_interval: Duration,
    pub(crate) purge_age: i64,
    pub(crate) refund_on_disband: bool,
    pub(crate) chat_zone: bool,
    pub(crate) share_cloak: bool,
    pub(super) alliance_max: usize,
    /// CSS-072A: the duties whose members `AllianceList` lists as officers, how many per clan, and
    /// the bytes of the alliance's notice (0 refuses it, `not_allowed`).
    pub(super) officer_duties: BTreeSet<u8>,
    pub(super) officers: usize,
    pub(super) alliance_notice_max: usize,
    pub(crate) blocks_max: usize,
    pub(crate) points_counter: Option<String>,
    pub(super) ranks: super::rankings::Settings,
    pub(super) points: super::points::Settings,
    pub(super) war: super::conflicts::Settings,
    pub(super) symbol: super::symbols::Settings,
}

impl Settings {
    pub(crate) fn load(content: &ContentBundle) -> Result<Self, ContentError> {
        Self::load_with_diagnostics(content, None)
    }

    pub(crate) fn validate_content(content: &ContentBundle, problems: &mut Vec<ContentProblem>) {
        let _ = Self::load_with_diagnostics(content, Some(problems));
    }

    fn load_with_diagnostics(
        content: &ContentBundle,
        mut problems: Option<&mut Vec<ContentProblem>>,
    ) -> Result<Self, ContentError> {
        let mut check = |message: &str| {
            let error = ContentError::Profile(message.to_owned());
            if let Some(problems) = problems.as_deref_mut() {
                problems.push(ContentProblem::release(error.to_string()));
                Ok(())
            } else {
                Err(error)
            }
        };
        let p = &content.profile;
        let int = |key, fallback| p.int(key).unwrap_or(fallback);
        let boolean = |key, fallback| p.bool(key).unwrap_or(fallback);
        let float = |key, fallback| p.float(key).unwrap_or(fallback);
        let chief = int("clans.chief_duty", 1) as u8;
        let join = int("clans.join_duty", 2) as u8;
        let create_tier = int("clans.create_tier", 1) as u8;
        let transfer_old = int("clans.transfer_old_duty", i64::from(join)) as u8;
        let duties = content
            .tables
            .get("clan_duties")
            .map_or_else(default_duties, |table| {
                table
                    .rows()
                    .filter_map(|row| {
                        let KeyRef::U32(id) = row.key() else { return None };
                        let flags = match row.get("permissions") {
                            Some(Value::Flags(flags)) => flags.names().map(str::to_owned).collect(),
                            _ => BTreeSet::new(),
                        };
                        Some((
                            u8::try_from(id).ok()?,
                            Duty {
                                permissions: flags,
                                chief: row.get("chief") == Some(Value::Bool(true)),
                                max: unsigned(row.get("max")).unwrap_or(0),
                                appointable: row.get("appointable") == Some(Value::Bool(true)),
                                sort: unsigned(row.get("sort")).unwrap_or(100),
                                external: row.get("external") == Some(Value::Bool(true)),
                            },
                        ))
                    })
                    .collect()
            });
        let tiers: BTreeMap<u8, Tier> = content.tables.get("clan_tiers").map_or_else(
            || {
                [(
                    1,
                    Tier {
                        max: None,
                        features: [
                            "donate",
                            "points_method",
                            "alliance",
                            "symbol",
                            "clan_war",
                            "clan_battle",
                        ]
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                    },
                )]
                .into()
            },
            |table| {
                table
                    .rows()
                    .filter_map(|row| {
                        let KeyRef::U32(id) = row.key() else { return None };
                        Some((
                            u8::try_from(id).ok()?,
                            Tier {
                                max: unsigned(row.get("member_max")),
                                features: match row.get("features") {
                                    Some(Value::Flags(flags)) => flags.names().map(str::to_owned).collect(),
                                    _ => BTreeSet::new(),
                                },
                            },
                        ))
                    })
                    .collect()
            },
        );
        if chief == join
            || chief == transfer_old
            || !tiers.contains_key(&create_tier)
            || [chief, join, transfer_old]
                .iter()
                .any(|id| duties.get(id).is_none_or(|duty| duty.external))
        {
            check("invalid clan chief, join or former-chief duty, or initial tier")?;
        }
        let mut name = content.name_rule();
        let chars = p.str("clans.name.chars");
        match chars {
            Some("name_rule") => {}
            Some("ascii_alnum") => name.characters = NameCharacters::AsciiAlnum,
            _ => name.characters = NameCharacters::SingleScript,
        }
        if chars != Some("name_rule") {
            name.forbidden.clear();
        }
        name.min_bytes = int("clans.name.min_bytes", 2) as usize;
        name.max_bytes = int("clans.name.max_bytes", 24) as usize;
        name.min_graphemes = int("clans.name.min_graphemes", 2) as usize;
        name.max_graphemes = int("clans.name.max_graphemes", 16) as usize;
        if name.min_bytes > name.max_bytes || name.min_graphemes > name.max_graphemes {
            check("clan name minimum exceeds maximum")?;
        }
        let grade_max = int("clans.grade_max", 5) as u8;
        let grades: Vec<_> = p
            .list("clans.grades")
            .into_iter()
            .flatten()
            .filter_map(|value| {
                let ProfileValue::Record(fields) = value else {
                    return None;
                };
                let (ProfileValue::Int(points), ProfileValue::Int(grade)) =
                    (fields.get("points")?, fields.get("grade")?)
                else {
                    return None;
                };
                Some((u64::try_from(*points).ok()?, u8::try_from(*grade).ok()?))
            })
            .collect();
        if grades.iter().any(|&(_, grade)| grade > grade_max)
            || grades
                .windows(2)
                .any(|pair| matches!(pair, [higher, lower] if higher.0 < lower.0))
        {
            check("clan grade thresholds must descend and grades must fit grade_max")?;
        }
        let ranks = super::rankings::Settings::load(content);
        let (ranks, points) = if let Some(problems) = problems {
            let points = super::points::Settings::load(content);
            for error in [ranks.as_ref().err(), points.as_ref().err()]
                .into_iter()
                .flatten()
            {
                problems.push(ContentProblem::release(error.to_string()));
            }
            (ranks?, points?)
        } else {
            (ranks?, super::points::Settings::load(content)?)
        };
        Ok(Self {
            ranks,
            points,
            war: super::conflicts::Settings::load(p),
            symbol: super::symbols::Settings::load(p),
            duties,
            tiers,
            name,
            name_filter: content.name_filter(),
            character_name: content.name_rule(),
            ticket_timeout: Duration::from_secs_f64(float("names.ticket_timeout", 300.0)),
            rename_duties: match p.origin("names.clan_duties") {
                Some(cs_profile::Origin::File(_)) => list(p, "names.clan_duties"),
                _ => BTreeSet::from([chief]),
            },
            character_in_clan: boolean("names.character_in_clan", true),
            chief,
            join,
            create_tier,
            create_zones: list(p, "clans.create_zones"),
            action_zones: list(p, "clans.action_zones"),
            transfer_to: list(p, "clans.transfer_to"),
            grades,
            grade_max,
            member_max: int("clans.member_max", 50) as u16,
            notice_max: int("clans.notice_max", 256) as usize,
            note_max: int("clans.note_max", 0) as usize,
            name_hold: int("clans.name_hold_days", 7) * 86_400,
            create_npc: boolean("clans.create_npc", false),
            create_level: int("clans.create_level", 1) as u16,
            create_cost: int("clans.create_cost", 0) as u64,
            invite_timeout: Duration::from_secs_f64(float("clans.invite_timeout", 30.0)),
            chief_leave: match p.str("clans.chief_leave") {
                Some("disband") => ChiefLeave::Disband,
                Some("refuse") => ChiefLeave::Refuse,
                _ => ChiefLeave::Transfer,
            },
            duty_offline: boolean("clans.duty_offline", true),
            transfer_rows: int("clans.transfer_rows", 3) as usize,
            transfer_online: boolean("clans.transfer_online", true),
            transfer_old,
            transfer_interval: float("clans.transfer_interval", 3_600.0),
            online_lines: boolean("clans.online_lines", true),
            list_interval: Duration::from_secs_f64(float("clans.list_interval", 2.0)),
            purge_age: int("clans.purge_days", 30) * 86_400,
            refund_on_disband: boolean("clans.refund_on_disband", false),
            chat_zone: p.str("clans.chat_scope") == Some("zone"),
            share_cloak: boolean("alliances.share_cloak", true),
            alliance_max: int("alliances.max_clans", 4) as usize,
            officer_duties: list(p, "alliances.officer_duties"),
            officers: int("alliances.officers", 4) as usize,
            alliance_notice_max: int("alliances.notice_max", 0) as usize,
            blocks_max: int("blocks.max", 50) as usize,
            points_counter: p.str("clans.points_counter").map(str::to_owned),
        })
    }

    pub(super) fn character_name(&self, raw: &str) -> Result<String, SocialCode> {
        use cs_formats::strings::player::NameError;
        let normalized = NameRule::normalize(raw);
        let name = self
            .character_name
            .check(&normalized)
            .map_err(|error| match error {
                NameError::Length
                    if normalized.len() > self.character_name.max_bytes
                        || clean_prefix(&normalized, self.character_name.max_graphemes) != normalized =>
                {
                    SocialCode::NameTooLong
                }
                _ => SocialCode::NameInvalid,
            })?;
        if self.name_filter.is_blocked(NameUse::Character, &name) {
            return Err(SocialCode::NameInvalid);
        }
        Ok(name)
    }

    /// CSS-050A: a member's note as stored: cleaned as a notice is (STR-030) but with its line
    /// breaks removed, as every field without them has its control characters removed; at most
    /// `clans.note_max` graphemes (`too_long`), and notes are refused `not_allowed` while it is 0.
    pub(super) fn note(&self, raw: &str) -> Result<String, SocialCode> {
        if self.note_max == 0 {
            return Err(SocialCode::NotAllowed);
        }
        let text = clean(raw, false);
        if clean_prefix(&text, self.note_max) != text {
            return Err(SocialCode::TooLong);
        }
        wire_note(&text).ok_or(SocialCode::TooLong)
    }

    pub(super) fn clan_name(&self, raw: &str) -> Result<String, SocialCode> {
        let cleaned = clean(raw, false);
        if cleaned.len() > self.name.max_bytes || clean_prefix(&cleaned, self.name.max_graphemes) != cleaned {
            return Err(SocialCode::NameTooLong);
        }
        if !self.name.length_ok(&cleaned)
            || !self.name.charset_ok(&cleaned)
            || self.name.is_forbidden(&cleaned)
            || self.name_filter.is_blocked(NameUse::Clan, &cleaned)
        {
            return Err(SocialCode::NameInvalid);
        }
        Ok(cleaned)
    }

    pub(super) fn duty(&self, id: u8) -> Option<&Duty> {
        self.duties.get(&id)
    }

    pub(super) fn permits(&self, id: u8, permission: &str) -> bool {
        self.duty(id).is_some_and(|duty| {
            let permissions = if duty.chief {
                self.duty(self.chief).unwrap_or(duty)
            } else {
                duty
            };
            permissions.permissions.contains(permission)
        })
    }

    pub(super) fn sort(&self, id: u8) -> u8 {
        self.duty(id).map_or(100, |duty| {
            if duty.chief {
                self.duty(self.chief).map_or(duty.sort, |chief| chief.sort)
            } else {
                duty.sort
            }
        })
    }

    pub(super) fn member_max(&self, tier: u8) -> u16 {
        self.tiers
            .get(&tier)
            .and_then(|tier| tier.max)
            .unwrap_or(self.member_max)
    }

    pub(super) fn tier_exists(&self, tier: u8) -> bool {
        self.tiers.contains_key(&tier)
    }

    pub(super) fn feature(&self, tier: u8, feature: &str) -> bool {
        self.tiers
            .get(&tier)
            .is_some_and(|tier| tier.features.contains(feature))
    }

    pub(super) fn grade(&self, points: u64) -> u8 {
        self.grades
            .iter()
            .find_map(|&(needed, grade)| (needed <= points).then_some(grade))
            .unwrap_or(self.grade_max)
    }

    pub(super) fn create_zone(&self, zone: ZoneId) -> bool {
        self.create_zones.is_empty() || self.create_zones.contains(&zone)
    }

    pub(super) fn action_zone(&self, zone: ZoneId) -> bool {
        self.action_zones.is_empty() || self.action_zones.contains(&zone)
    }

    pub(super) fn transfer_allowed(&self, duty: u8) -> bool {
        self.transfer_to.is_empty() || self.transfer_to.contains(&duty)
    }
}

fn clean_prefix(text: &str, max_graphemes: usize) -> String {
    TextLimits {
        max_bytes: usize::MAX,
        max_graphemes,
        allow_line_breaks: false,
    }
    .sanitize(text)
}

/// Q: `ClanMembers.note` is a `string<128>`, and 32 graphemes (the most `clans.note_max` allows)
/// can take more bytes than that, as can cleaning a 128-byte text (NFC may lengthen it). A note
/// the wire cannot carry is refused (`too_long`) when set, never cut, and a stored one longer than
/// that is sent as none.
pub(super) fn wire_note(note: &str) -> Option<String> {
    const NOTE_BYTES: usize = 128;
    (note.len() <= NOTE_BYTES).then(|| note.to_owned())
}

pub(crate) fn clean(text: &str, allow_line_breaks: bool) -> String {
    TextLimits {
        max_bytes: usize::MAX,
        max_graphemes: usize::MAX,
        allow_line_breaks,
    }
    .sanitize(text)
}

fn unsigned<T: TryFrom<u64>>(value: Option<Value<'_>>) -> Option<T> {
    let Some(Value::UInt(value)) = value else {
        return None;
    };
    T::try_from(value).ok()
}

pub(super) fn list<T: Ord + TryFrom<i64>>(profile: &Profile, key: &str) -> BTreeSet<T> {
    profile
        .list(key)
        .into_iter()
        .flatten()
        .filter_map(|value| {
            let ProfileValue::Int(value) = value else {
                return None;
            };
            T::try_from(*value).ok()
        })
        .collect()
}

fn default_duties() -> BTreeMap<u8, Duty> {
    [
        (
            1,
            Duty {
                permissions: ALL_PERMISSIONS
                    .iter()
                    .map(|permission| (*permission).to_owned())
                    .collect(),
                chief: true,
                max: 1,
                appointable: false,
                sort: 0,
                external: false,
            },
        ),
        (
            2,
            Duty {
                permissions: ["donate".to_owned()].into(),
                chief: false,
                max: 0,
                appointable: false,
                sort: 100,
                external: false,
            },
        ),
    ]
    .into()
}
