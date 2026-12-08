//! Client-local payload types for specs/32's Skills messages.

use serde::{Deserialize, Deserializer};

use super::messages::EntityId;

macro_rules! skill_enum {
    ($name:ident { $($variant:ident),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name {
            $($variant),+
        }
    };
}

skill_enum!(SkillCode {
    Unknown,
    NotKnown,
    Dead,
    Stunned,
    Silenced,
    State,
    Busy,
    Cooldown,
    Zone,
    Form,
    Weapon,
    NoMp,
    NoHp,
    NoItem,
    NoTarget,
    BadTarget,
    TooFar,
    Already,
    NotAllowed,
    Other,
});
skill_enum!(SkillHitResult {
    Hit,
    Miss,
    Critical,
    Immune,
    Refused,
    Resisted
});
skill_enum!(SkillInterruptedReason {
    Moved,
    Hit,
    Stunned,
    Silenced,
    TargetLost,
    Cancelled,
    Died,
    Zone,
    Failed,
});
skill_enum!(CooldownKey { Skill, Group });
skill_enum!(SkillPointsReason {
    Enter,
    Spend,
    Refused,
    Reset,
    Level,
    Class,
    Gm
});
skill_enum!(SkillResetCode {
    Ok,
    Money,
    Nothing,
    NotAllowed,
    PriceChanged
});
skill_enum!(ClassChangeOfferCode {
    Offer,
    TooLow,
    None,
    NotAllowed
});
skill_enum!(ClassChangeResultCode {
    Ok,
    Money,
    TooLow,
    NotAllowed,
    Refused
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillHit {
    pub target: EntityId,
    pub result: SkillHitResult,
    pub hp: i32,
    pub mp: i32,
    pub hp_pct: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StatusEntry {
    pub instance: u32,
    pub status: u16,
    pub skill: Option<u32>,
    pub item: Option<u32>,
    pub beneficial: bool,
    pub remaining: Option<f32>,
    pub total: Option<f32>,
    pub cancellable: bool,
    pub form: Option<u32>,
    pub extended: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CooldownEntry {
    pub key: CooldownKey,
    pub id: u32,
    pub remaining: f32,
    pub total: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntityStatus {
    pub status: u16,
    pub skill: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillPagePoints {
    pub page: u8,
    pub points: u16,
}

pub(super) fn read_skill_cancel<'de, D: Deserializer<'de>>(deserializer: D) -> Result<(), D::Error> {
    // Serde ignores extra fields on internally tagged unit variants.
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Empty {}
    Empty::deserialize(deserializer).map(|_| ())
}

pub(crate) fn validate_request(message: &super::messages::ClientMessage) -> Result<(), String> {
    use super::messages::ClientMessage::*;
    match message {
        SkillCast { point, power, .. } => {
            aim_point(*point)?;
            if let Some(power) = power {
                range("power", *power, 0, 100)?;
            }
        }
        ProjectileHit { point, .. } => aim_point(Some(*point))?,
        SkillPointSpend { page, points } => {
            range("page", *page, 1, 15)?;
            range("points", *points, 1, 100)?;
        }
        SkillReset {
            query: true, price, ..
        } => range("price", *price, 0, 0)?,
        _ => {}
    }
    Ok(())
}

pub(crate) fn validate_message(message: &super::messages::ServerMessage) -> Result<(), String> {
    use super::messages::ServerMessage::*;
    match message {
        SkillCastStart { point, cast_time, .. } => {
            aim_point(*point)?;
            range("cast_time", *cast_time, 0.05, 60.0)?;
        }
        SkillFire {
            point,
            landing,
            cooldown,
            ..
        } => {
            aim_point(*point)?;
            range("landing", *landing, 0.0, 60.0)?;
            if let Some(cooldown) = cooldown {
                range("cooldown", *cooldown, 0.0, 86_400.0)?;
            }
        }
        SkillEffect { point, entries, .. } => {
            aim_point(*point)?;
            range("entries length", entries.len(), 0, 256)?;
            for hit in entries {
                range("hp_pct", hit.hp_pct, 0, 100)?;
            }
        }
        Cooldowns { entries, .. } => {
            range("entries length", entries.len(), 0, 256)?;
            for entry in entries {
                range("remaining", entry.remaining, 0.0, 86_400.0)?;
                range("total", entry.total, 0.0, 86_400.0)?;
            }
        }
        StatusUpdate { set, removed, .. } => {
            range("set length", set.len(), 0, 64)?;
            range("removed length", removed.len(), 0, 64)?;
            for entry in set {
                if let Some(remaining) = entry.remaining {
                    range("remaining", remaining, 0.0, 604_800.0)?;
                }
                if let Some(total) = entry.total {
                    range("total", total, 0.0, f32::MAX)?;
                }
            }
        }
        EntityStatuses { statuses, .. } => range("statuses length", statuses.len(), 0, 64)?,
        SkillPoints { pages, .. } => {
            range("pages length", pages.len(), 0, 15)?;
            for page in pages {
                range("page", page.page, 1, 15)?;
            }
        }
        ClassChangeOffer { classes, .. } => range("classes length", classes.len(), 0, 8)?,
        _ => {}
    }
    Ok(())
}

fn aim_point(point: Option<[f32; 3]>) -> Result<(), String> {
    if let Some(point) = point {
        for coordinate in point {
            range("point coordinate", coordinate, -1_000_000.0, 1_000_000.0)?;
        }
    }
    Ok(())
}

fn range<T: PartialOrd + std::fmt::Display>(field: &str, value: T, min: T, max: T) -> Result<(), String> {
    if (min..=max).contains(&value) {
        Ok(())
    } else {
        Err(format!("skill message {field} is out of range: {value}"))
    }
}
