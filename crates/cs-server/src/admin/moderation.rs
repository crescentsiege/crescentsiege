//! The operator's moderation commands (GM-012, Q-1700), through SRV-031's socket when the
//! server runs and on the database otherwise, each audited:
//!
//! - `cs-server report list | close <id> [reason]`: the open reports (WAR-086), and their close;
//! - `cs-server moderation list [--history]`: running mutes, detentions and bans, and with
//!   `--history` every ban and unban with its time, author and reason;
//! - `cs-server character mute <name> <minutes> [reason] | release <name>`: a stored mute
//!   (0 minutes ends it) of an online or offline character, and the end of a detention;
//! - `cs-server character history <name> [--since] [--until] [--kind <kind>...] [--json]`: the
//!   character's `item_log` item and money rows (ISV-110), for disputes.
//!
//! The same [`run`] serves both paths: offline on an [`AdminContext`] over the database, live
//! on one over the running server's storage queue, with [`Live`] telling the running worlds of
//! a mute or a release.

use std::io::Write;
use std::path::Path;

use cs_storage::moderation::{self, Action, Response, Stamp};
use cs_storage::world::{WorldRequest, WorldResponse};
use cs_storage::{AccountId, CharId, Character, StorageError, WorldId};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use tracing::info;

use super::{AdminContext, AdminError, format_unix_utc};
use crate::gm::item_log::{self, HistoryFilter, HistoryRow};

/// Who an operator's moderation records name as their author.
pub const OPERATOR: &str = "operator";

/// Most rows of the ban history `moderation list --history` prints.
const HISTORY_ROWS: u32 = 10_000;

/// One operator moderation request, as the status socket carries it (tagged by `command`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "command", deny_unknown_fields)]
pub enum Request {
    #[serde(rename = "report list")]
    ReportList {
        #[serde(default)]
        world: Option<WorldId>,
    },
    #[serde(rename = "report close")]
    ReportClose {
        id: u32,
        #[serde(default)]
        reason: Option<String>,
        #[serde(default)]
        world: Option<WorldId>,
    },
    #[serde(rename = "moderation list")]
    ModerationList {
        #[serde(default)]
        history: bool,
        #[serde(default)]
        world: Option<WorldId>,
    },
    #[serde(rename = "character mute")]
    CharacterMute {
        character: String,
        minutes: u32,
        #[serde(default)]
        reason: Option<String>,
        #[serde(default)]
        world: Option<WorldId>,
    },
    #[serde(rename = "character release")]
    CharacterRelease {
        character: String,
        #[serde(default)]
        world: Option<WorldId>,
    },
    #[serde(rename = "character history")]
    CharacterHistory {
        character: String,
        #[serde(default)]
        since: Option<String>,
        #[serde(default)]
        until: Option<String>,
        #[serde(default)]
        kinds: Vec<String>,
        #[serde(default)]
        json: bool,
        #[serde(default)]
        world: Option<WorldId>,
    },
}

/// The `command` values of [`Request`].
const COMMANDS: &[&str] = &[
    "report list",
    "report close",
    "moderation list",
    "character mute",
    "character release",
    "character history",
];

impl Request {
    /// Parses a status socket line whose `command` is `command`: `None` when the command is not
    /// one of these, `Some(Err(()))` for missing, extra or mistyped fields.
    pub fn parse(line: &[u8], command: &str) -> Option<Result<Self, ()>> {
        COMMANDS
            .contains(&command)
            .then(|| serde_json::from_slice(line).map_err(|_| ()))
    }

    /// The command and its arguments, for the audit log.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::ReportList { world } => format!("report list world={world:?}"),
            Self::ReportClose { id, reason, world } => {
                format!("report close {id} reason={reason:?} world={world:?}")
            }
            Self::ModerationList { history, world } => {
                format!("moderation list history={history} world={world:?}")
            }
            Self::CharacterMute {
                character,
                minutes,
                reason,
                world,
            } => format!("character mute {character:?} {minutes} reason={reason:?} world={world:?}"),
            Self::CharacterRelease { character, world } => {
                format!("character release {character:?} world={world:?}")
            }
            Self::CharacterHistory {
                character,
                since,
                until,
                kinds,
                json,
                world,
            } => format!(
                "character history {character:?} since={since:?} until={until:?} kinds={kinds:?} json={json} world={world:?}"
            ),
        }
    }
}

/// What a running server does after an operator's change, so its worlds follow the stored one.
pub trait Live {
    /// `character` of `world` is muted until `until`, or no longer (`None`).
    fn muted(&self, world: WorldId, character: CharId, until: Option<i64>);
    /// `character` of `world` was released from detention.
    fn released(&self, world: WorldId, character: CharId);
}

/// Parses a time: an RFC 3339 UTC time, Unix seconds, or a duration ago (`90s`, `30m`, `12h`,
/// `7d`) from `now`.
pub fn parse_time(text: &str, now: i64) -> Result<i64, String> {
    let text = text.trim();
    let digits = text.bytes().take_while(u8::is_ascii_digit).count();
    if let Some((count, unit)) = text
        .split_at_checked(digits)
        .filter(|(count, _)| !count.is_empty())
    {
        let unit = match unit {
            "s" => Some(Some(1)),
            "m" => Some(Some(60)),
            "h" => Some(Some(3_600)),
            "d" => Some(Some(86_400)),
            "" => Some(None),
            // An RFC 3339 time starts with digits too.
            _ => None,
        };
        if let Some(unit) = unit {
            let value: i64 = count
                .parse()
                .map_err(|_| format!("time {text:?} is out of range"))?;
            return match unit {
                None => Ok(value),
                Some(unit) => value
                    .checked_mul(unit)
                    .and_then(|ago| now.checked_sub(ago))
                    .ok_or_else(|| format!("time {text:?} is out of range")),
            };
        }
    }
    OffsetDateTime::parse(text, &Rfc3339)
        .map(OffsetDateTime::unix_timestamp)
        .map_err(|_| {
            format!("invalid time {text:?}: expected an RFC 3339 time, Unix seconds, or a duration ago (e.g. 2h, 7d)")
        })
}

fn moderation(ctx: &AdminContext, world: WorldId, action: Action) -> Result<Response, AdminError> {
    match ctx
        .storage
        .world_request(&WorldRequest::Moderation(moderation::Request { world, action }))?
    {
        WorldResponse::Moderation(response) => Ok(response),
        other => Err(unexpected(&other)),
    }
}

fn unexpected(response: &impl std::fmt::Debug) -> AdminError {
    AdminError::Storage(StorageError::non_retryable(format!(
        "unexpected moderation reply {response:?}"
    )))
}

/// Bans (`Some((until, reason))`) or unbans an account, keeping the change in the ban history
/// with the operator as its author (ACC-006, GM-012).
pub(super) fn ban(
    ctx: &AdminContext,
    account: AccountId,
    ban: Option<(Option<i64>, Option<&str>)>,
) -> Result<(), AdminError> {
    let stamp = stamp(ctx);
    let action = match ban {
        Some((until, reason)) => Action::Ban {
            account,
            stamp,
            until,
            reason: reason.map(str::to_owned),
        },
        None => Action::Unban { account, stamp },
    };
    match moderation(ctx, ctx.resolve_world(None), action)? {
        Response::Ok => Ok(()),
        other => Err(unexpected(&other)),
    }
}

fn character(ctx: &AdminContext, world: WorldId, name: &str) -> Result<Character, AdminError> {
    ctx.storage
        .get_character_by_name(world, name)?
        .ok_or_else(|| AdminError::InvalidArgument(format!("no character named {name:?} in world {world}")))
}

fn stamp(ctx: &AdminContext) -> Stamp {
    Stamp {
        since: ctx.clock.now_unix_secs(),
        author: OPERATOR.to_owned(),
    }
}

/// Runs one operator moderation request and prints its answer. `database` is the realm's
/// database file, which `character history` reads.
pub fn run(
    ctx: &AdminContext,
    database: &Path,
    request: &Request,
    live: Option<&dyn Live>,
    out: &mut impl Write,
) -> Result<(), AdminError> {
    match request {
        Request::ReportList { world } => report_list(ctx, ctx.resolve_world(*world), out),
        Request::ReportClose { id, reason, world } => {
            let world = ctx.resolve_world(*world);
            let action = Action::Close {
                report: *id,
                stamp: stamp(ctx),
                reason: reason.clone(),
                newer_than: i64::MIN,
            };
            let response = moderation(ctx, world, action)?;
            let closed = match &response {
                Response::Closed(row) => Some(row),
                _ => None,
            };
            // The same `report_close` audit line as a GM's (GM-011), naming the operator's path.
            info!(
                event = "report_close",
                world,
                report = *id,
                by = OPERATOR,
                target = closed.map(|row| row.target.as_str()),
                reporter = closed.map(|row| row.reporter.as_str()),
                audit_reason = reason.as_deref(),
                ok = closed.is_some(),
                time = %format_unix_utc(ctx.clock.now_unix_secs()),
                uid = ctx.path.uid(),
                pid = ctx.path.pid(),
                "closed report via {}",
                ctx.path
            );
            match response {
                Response::Closed(row) => {
                    writeln!(out, "closed report #{} against {}", row.id, row.target)?;
                    Ok(())
                }
                Response::NotFound => Err(AdminError::InvalidArgument(format!(
                    "no open report #{id} in world {world}"
                ))),
                other => Err(unexpected(&other)),
            }
        }
        Request::ModerationList { history, world } => {
            moderation_list(ctx, ctx.resolve_world(*world), *history, out)
        }
        Request::CharacterMute {
            character: name,
            minutes,
            reason,
            world,
        } => {
            let world = ctx.resolve_world(*world);
            let target = character(ctx, world, name)?;
            let stamp = stamp(ctx);
            let now = stamp.since;
            let (action, until) = if *minutes == 0 {
                (Action::Unmute(target.id), None)
            } else {
                let until = now.saturating_add(i64::from(*minutes) * 60);
                let action = Action::Mute {
                    character: target.id,
                    stamp,
                    until,
                    reason: reason.clone(),
                };
                (action, Some(until))
            };
            match moderation(ctx, world, action)? {
                Response::Ok => {}
                // An unmute of a character without a mute is still an unmute.
                Response::NotFound if until.is_none() => {}
                other => return Err(unexpected(&other)),
            }
            if let Some(live) = live {
                live.muted(world, target.id, until);
            }
            info!(
                event = "character_mute",
                char_id = %target.id,
                world,
                name = %target.name,
                minutes,
                until = %until.map_or_else(|| "none".to_owned(), format_unix_utc),
                reason = reason.as_deref().unwrap_or(""),
                by = OPERATOR,
                time = %format_unix_utc(now),
                uid = ctx.path.uid(),
                pid = ctx.path.pid(),
                "muted character via {}",
                ctx.path
            );
            if until.is_some() {
                writeln!(out, "muted {} for {minutes} minutes", target.name)?;
            } else {
                writeln!(out, "unmuted {}", target.name)?;
            }
            Ok(())
        }
        Request::CharacterRelease {
            character: name,
            world,
        } => {
            let world = ctx.resolve_world(*world);
            let target = character(ctx, world, name)?;
            match moderation(ctx, world, Action::Release(target.id))? {
                Response::Ok => {}
                Response::NotFound => {
                    return Err(AdminError::InvalidArgument(format!(
                        "{} is not detained",
                        target.name
                    )));
                }
                other => return Err(unexpected(&other)),
            }
            if let Some(live) = live {
                live.released(world, target.id);
            }
            info!(
                event = "character_release",
                char_id = %target.id,
                world,
                name = %target.name,
                by = OPERATOR,
                time = %format_unix_utc(ctx.clock.now_unix_secs()),
                uid = ctx.path.uid(),
                pid = ctx.path.pid(),
                "released character via {}",
                ctx.path
            );
            writeln!(out, "released {}", target.name)?;
            Ok(())
        }
        Request::CharacterHistory {
            character: name,
            since,
            until,
            kinds,
            json,
            world,
        } => {
            let world = ctx.resolve_world(*world);
            let now = ctx.clock.now_unix_secs();
            let time = |text: &Option<String>| {
                text.as_deref()
                    .map(|text| parse_time(text, now))
                    .transpose()
                    .map_err(AdminError::InvalidArgument)
            };
            if kinds.len() > item_log::HISTORY_MAX_KINDS {
                return Err(AdminError::InvalidArgument(format!(
                    "at most {} kinds",
                    item_log::HISTORY_MAX_KINDS
                )));
            }
            if let Some(kind) = kinds.iter().find(|kind| !item_log::valid_kind(kind)) {
                return Err(AdminError::InvalidArgument(format!("invalid kind {kind:?}")));
            }
            let filter = HistoryFilter {
                since: time(since)?,
                until: time(until)?,
                kinds: kinds.clone(),
            };
            let target = character(ctx, world, name)?;
            let (rows, more) = item_log::history(database, target.id, &filter)
                .map_err(|error| AdminError::Storage(StorageError::non_retryable(error.to_string())))?;
            print_history(&target, world, &rows, more, *json, out)
        }
    }
}

fn report_list(ctx: &AdminContext, world: WorldId, out: &mut impl Write) -> Result<(), AdminError> {
    let mut rows = Vec::new();
    let mut page = 1;
    loop {
        let action = Action::List {
            page,
            newer_than: i64::MIN,
        };
        let Response::Reports { pages, rows: found } = moderation(ctx, world, action)? else {
            return Err(AdminError::Storage(StorageError::non_retryable(
                "unexpected report list reply",
            )));
        };
        rows.extend(found);
        if page >= pages {
            break;
        }
        page += 1;
    }
    if rows.is_empty() {
        writeln!(out, "no open reports in world {world}")?;
    } else {
        writeln!(
            out,
            "open reports in world {world} ({}), newest first",
            rows.len()
        )?;
        for row in &rows {
            writeln!(out, "{}", crate::gm::moderation_report_row(row))?;
        }
    }
    Ok(())
}

fn moderation_list(
    ctx: &AdminContext,
    world: WorldId,
    history: bool,
    out: &mut impl Write,
) -> Result<(), AdminError> {
    let now = ctx.clock.now_unix_secs();
    let Response::Mutes(mutes) = moderation(ctx, world, Action::Mutes { now })? else {
        return Err(AdminError::Storage(StorageError::non_retryable(
            "unexpected mute list reply",
        )));
    };
    writeln!(out, "mutes in world {world} ({})", mutes.len())?;
    for row in &mutes {
        write!(
            out,
            "  {} until {} by {}",
            row.name,
            format_unix_utc(row.until),
            row.author
        )?;
        match &row.reason {
            Some(reason) => writeln!(out, ": {reason}")?,
            None => writeln!(out)?,
        }
    }
    let Response::Detained(detained) = moderation(ctx, world, Action::Detained)? else {
        return Err(AdminError::Storage(StorageError::non_retryable(
            "unexpected detention list reply",
        )));
    };
    writeln!(out, "detentions in world {world} ({})", detained.len())?;
    for row in &detained {
        writeln!(
            out,
            "  {} since {} by {}",
            row.name,
            row.since.map_or_else(|| "unknown".to_owned(), format_unix_utc),
            row.author.as_deref().unwrap_or("unknown")
        )?;
    }
    let bans: Vec<_> = ctx
        .storage
        .list_accounts()?
        .into_iter()
        .filter_map(|account| {
            let ban = account.ban.filter(|ban| ban.is_active_at(now))?;
            Some((account.name, ban))
        })
        .collect();
    writeln!(out, "bans ({})", bans.len())?;
    for (name, ban) in &bans {
        let until = ban.until.map_or_else(|| "permanent".to_owned(), format_unix_utc);
        match &ban.reason {
            Some(reason) => writeln!(out, "  {name} until {until}: {reason}")?,
            None => writeln!(out, "  {name} until {until}")?,
        }
    }
    if history {
        let Response::BanHistory(records) =
            moderation(ctx, world, Action::BanHistory { limit: HISTORY_ROWS })?
        else {
            return Err(AdminError::Storage(StorageError::non_retryable(
                "unexpected ban history reply",
            )));
        };
        writeln!(out, "ban history ({}), newest first", records.len())?;
        for record in &records {
            let time = record.time.map_or_else(|| "unknown".to_owned(), format_unix_utc);
            let author = record.author.as_deref().unwrap_or("unknown");
            if record.banned {
                let until = record
                    .until
                    .map_or_else(|| "permanent".to_owned(), format_unix_utc);
                write!(out, "  {time} ban {} until {until} by {author}", record.name)?;
            } else {
                write!(out, "  {time} unban {} by {author}", record.name)?;
            }
            match &record.reason {
                Some(reason) => writeln!(out, ": {reason}")?,
                None => writeln!(out)?,
            }
        }
    }
    Ok(())
}

/// The JSON `character history --json` prints.
#[derive(Debug, Serialize)]
struct HistoryJson<'a> {
    character: HistoryCharacter<'a>,
    rows: &'a [HistoryRow],
    /// More rows matched than were printed: narrow the range.
    more: bool,
}

#[derive(Debug, Serialize)]
struct HistoryCharacter<'a> {
    id: u64,
    name: &'a str,
    world: WorldId,
}

fn print_history(
    target: &Character,
    world: WorldId,
    rows: &[HistoryRow],
    more: bool,
    json: bool,
    out: &mut impl Write,
) -> Result<(), AdminError> {
    if json {
        let document = HistoryJson {
            character: HistoryCharacter {
                id: target.id.0,
                name: &target.name,
                world,
            },
            rows,
            more,
        };
        let text = serde_json::to_string(&document)
            .map_err(|error| AdminError::InvalidArgument(error.to_string()))?;
        writeln!(out, "{text}")?;
        return Ok(());
    }
    writeln!(
        out,
        "item log of {} (#{}) in world {world}: {} rows, oldest first",
        target.name,
        target.id,
        rows.len()
    )?;
    for row in rows {
        writeln!(out, "{}", row.line())?;
    }
    if more {
        writeln!(
            out,
            "more than {} rows: narrow the range with --since and --until",
            item_log::HISTORY_MAX_ROWS
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GM-010, GM-012: times are RFC 3339, Unix seconds, or a duration ago.
    #[test]
    fn gm_012_times_are_rfc_3339_unix_seconds_or_a_duration_ago() {
        let now = 1_800_000_000;
        assert_eq!(parse_time("2026-12-01T00:00:00Z", now), Ok(1_796_083_200));
        assert_eq!(parse_time("1700000000", now), Ok(1_700_000_000));
        assert_eq!(parse_time("90s", now), Ok(now - 90));
        assert_eq!(parse_time("30m", now), Ok(now - 1_800));
        assert_eq!(parse_time("2h", now), Ok(now - 7_200));
        assert_eq!(parse_time("7d", now), Ok(now - 604_800));
        for bad in [
            "",
            "2w",
            "soon",
            "h",
            "-5",
            "99999999999999999999d",
            "2026-13-01T00:00:00Z",
        ] {
            assert!(parse_time(bad, now).is_err(), "{bad}");
        }
    }

    /// GM-012: each request travels as one JSON object tagged by its command, refusing unknown
    /// and missing fields, and other commands are not these.
    #[test]
    fn gm_012_requests_round_trip_and_refuse_unknown_fields() {
        let requests = [
            Request::ReportList { world: None },
            Request::ReportClose {
                id: 3,
                reason: Some("warned".into()),
                world: Some(1),
            },
            Request::ModerationList {
                history: true,
                world: None,
            },
            Request::CharacterMute {
                character: "Brawler".into(),
                minutes: 10,
                reason: None,
                world: None,
            },
            Request::CharacterRelease {
                character: "Brawler".into(),
                world: None,
            },
            Request::CharacterHistory {
                character: "Brawler".into(),
                since: Some("2h".into()),
                until: None,
                kinds: vec!["trade_in".into()],
                json: true,
                world: None,
            },
        ];
        for request in requests {
            let line = serde_json::to_vec(&request).unwrap();
            let value: serde_json::Value = serde_json::from_slice(&line).unwrap();
            let command = value["command"].as_str().unwrap().to_owned();
            assert_eq!(Request::parse(&line, &command), Some(Ok(request.clone())));
            assert!(request.describe().starts_with(&command), "{}", request.describe());
        }
        assert_eq!(
            Request::parse(br#"{"command":"report list"}"#, "report list"),
            Some(Ok(Request::ReportList { world: None }))
        );
        assert_eq!(
            Request::parse(br#"{"command":"report list","page":2}"#, "report list"),
            Some(Err(()))
        );
        assert_eq!(
            Request::parse(
                br#"{"command":"character mute","character":"A"}"#,
                "character mute"
            ),
            Some(Err(()))
        );
        assert_eq!(Request::parse(br#"{"command":"status"}"#, "status"), None);
    }
}
