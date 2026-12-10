//! GM-010 moderation commands (Q-1700): `mutes`, `detained`, `reports [page]` and
//! `report close <id> [reason]`, all at level 2; the target lookup that lets `mute` and
//! `itemlog` name an offline character; and the level-3 `ban` and `unban`, kept in the same ban
//! history as the operator's (GM-012) with the GM as author.

use cs_storage::moderation::{self as stored, Action, Response, Stamp};
use cs_storage::world::{WorldRequest, WorldResponse};
use cs_storage::{Account, AccountId, CharId, Character};
use tracing::info;

use super::{Failure, higher_target, reply_report};
use crate::admin::format_unix_utc;
use crate::login::{BanEvent, now};
use crate::war::moderation::Refusal;
use crate::world::WorldContext;
use crate::zone::ZoneSession;

/// The level of every command here (GM-010).
const LEVEL: u8 = 2;

/// The names `help` lists, at level 2 and up.
const HELP: &[&str] = &["mutes", "detained", "reports", "report close"];

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Command<'a> {
    Mutes,
    Detained,
    Reports(u16),
    Close(u32, Option<&'a str>),
}

pub(super) fn help(level: u8) -> impl Iterator<Item = &'static str> {
    HELP.iter().copied().filter(move |_| level >= LEVEL)
}

/// Parses a moderation command line; `None` for any other line, or for a caller below the
/// commands' level, so that they answer "unknown command" (GM-001).
pub(super) fn parse(line: &str, level: u8) -> Option<Result<Command<'_>, &'static str>> {
    if line.len() > super::line::MAX_LINE_BYTES {
        return None;
    }
    let line = line.trim();
    let line = line.strip_prefix('/').unwrap_or(line).trim_start();
    let (name, args) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let name = name.to_ascii_lowercase();
    if !matches!(name.as_str(), "mutes" | "detained" | "reports" | "report") || level < LEVEL {
        return None;
    }
    let args = args.trim();
    Some(match (name.as_str(), args) {
        ("mutes", "") => Ok(Command::Mutes),
        ("detained", "") => Ok(Command::Detained),
        ("reports", "") => Ok(Command::Reports(1)),
        ("reports", page) => match page.parse::<u16>() {
            Ok(page @ 1..=1000) => Ok(Command::Reports(page)),
            _ => Err("usage: reports [page]"),
        },
        ("report", args) => {
            let (op, rest) = args.split_once(char::is_whitespace).unwrap_or((args, ""));
            let (id, reason) = rest
                .trim()
                .split_once(char::is_whitespace)
                .unwrap_or((rest.trim(), ""));
            if !op.eq_ignore_ascii_case("close") {
                return Some(Err("usage: report close <id> [reason]"));
            }
            match (id.parse::<u32>(), reason_text(reason)) {
                (Ok(id @ 1..), Ok(reason)) => Ok(Command::Close(id, reason)),
                (_, Err(error)) => Err(error),
                _ => Err("usage: report close <id> [reason]"),
            }
        }
        _ => Err("invalid command arguments"),
    })
}

/// A free-text reason: the rest of the line, or one double-quoted argument; none when empty.
fn reason_text(text: &str) -> Result<Option<&str>, &'static str> {
    let text = text.trim();
    let text = match text.strip_prefix('"') {
        Some(quoted) => quoted
            .strip_suffix('"')
            .filter(|inner| !inner.contains('"'))
            .ok_or("unterminated quoted argument")?,
        None => text,
    };
    Ok((!text.is_empty()).then_some(text))
}

fn war_context<'a>(ctx: &'a WorldContext<'_>) -> crate::war::Context<'a> {
    crate::war::Context {
        world: ctx.world.config.id,
        storage: ctx.storage,
        simulation: &ctx.data.simulation,
        maps: &ctx.data.maps,
    }
}

fn refused(refusal: Refusal, not_found: &'static str) -> Failure {
    match refusal {
        Refusal::NotFound => not_found.into(),
        Refusal::Failed => "storage failed".into(),
    }
}

pub(super) async fn run(
    ctx: &WorldContext<'_>,
    caller: &ZoneSession,
    line: &str,
    command: Command<'_>,
) -> bool {
    match execute(ctx, caller, command).await {
        Ok(lines) => reply_report(ctx, caller, line, lines).await,
        Err(failure) => {
            let result = cs_proto::GmResult {
                ok: false,
                text: failure.text,
            };
            super::audit(caller, line, &result, None, failure.reason.as_deref());
            ctx.send(cs_proto::ServerMessage::GmResult(result))
        }
    }
}

async fn execute(
    ctx: &WorldContext<'_>,
    caller: &ZoneSession,
    command: Command<'_>,
) -> Result<Vec<String>, Failure> {
    let wars = &ctx.data.simulation.wars;
    let war = war_context(ctx);
    Ok(match command {
        Command::Mutes => {
            let rows = wars
                .mute_list(&war)
                .await
                .map_err(|refusal| refused(refusal, "storage failed"))?;
            let mut lines = vec![if rows.is_empty() {
                "no active mutes".to_owned()
            } else {
                format!("active mutes ({})", rows.len())
            }];
            lines.extend(rows.iter().map(|row| {
                let mut text = format!(
                    "{} until {} by {}",
                    row.name,
                    format_unix_utc(row.until),
                    row.author
                );
                if let Some(reason) = &row.reason {
                    text.push_str(": ");
                    text.push_str(reason);
                }
                text
            }));
            lines
        }
        Command::Detained => {
            let rows = wars
                .detained_list(&war)
                .await
                .map_err(|refusal| refused(refusal, "storage failed"))?;
            let mut lines = vec![if rows.is_empty() {
                "no detained characters".to_owned()
            } else {
                format!("detained characters ({})", rows.len())
            }];
            lines.extend(rows.iter().map(|row| {
                format!(
                    "{} since {} by {}",
                    row.name,
                    row.since.map_or_else(|| "unknown".to_owned(), format_unix_utc),
                    row.author.as_deref().unwrap_or("unknown")
                )
            }));
            lines
        }
        Command::Reports(page) => {
            let (pages, rows) = wars
                .open_reports(&war, page)
                .await
                .map_err(|refusal| refused(refusal, "storage failed"))?;
            let mut lines = vec![if rows.is_empty() {
                format!("no open reports on page {page} of {pages}")
            } else {
                format!("open reports, page {page} of {pages}")
            }];
            lines.extend(rows.iter().map(report_row));
            lines
        }
        Command::Close(id, reason) => {
            let row = wars
                .close_report(&war, id, caller.name(), reason.map(str::to_owned))
                .await
                .map_err(|refusal| refused(refusal, "no such open report"))?;
            vec![format!("closed report #{} against {}", row.id, row.target)]
        }
    })
}

/// One report as `reports` and `cs-server report list` print it.
pub(crate) fn report_row(row: &cs_storage::moderation::ReportRow) -> String {
    format!(
        "#{} {} by {} at {}: {} (consents {}, objections {})",
        row.id,
        row.target,
        row.reporter,
        format_unix_utc(row.filed),
        row.charge,
        row.consents,
        row.objections
    )
}

/// The character `name` of the caller's world, online or not (GM-010: `mute` and `itemlog`
/// may name an offline character). A character whose GM level is above the caller's answers
/// as one nobody has (GM-002).
pub(super) async fn target(
    ctx: &WorldContext<'_>,
    level: u8,
    name: &str,
) -> Result<(CharId, String), Failure> {
    let world = ctx.world.config.id;
    if let Some(online) = ctx.data.simulation.session_by_name(world, name) {
        let target_level = online.gm_level().as_u8();
        if target_level > level {
            return Err(higher_target(level, target_level));
        }
        return Ok((online.char_id, online.name()));
    }
    let failed = |_| Failure::from("storage failed");
    let stored: Option<Character> = ctx
        .storage
        .get_character_by_name(world, name)
        .map_err(|_| Failure::from("storage is busy"))?
        .await
        .map_err(failed)?;
    let character = stored.ok_or("no such player")?;
    if let Some(account) = character.account_id {
        let account = ctx
            .storage
            .get_account_by_id(account)
            .map_err(|_| Failure::from("storage is busy"))?
            .await
            .map_err(failed)?;
        let target_level = account.map_or(0, |account| account.gm_level.as_u8());
        if target_level > level {
            return Err(higher_target(level, target_level));
        }
    }
    Ok((character.id, character.name))
}

/// GM-002, GM-010 `mute <name> <minutes>`: a stored mute of an online or offline character
/// (0 unmutes), by the caller, with an optional reason.
pub(super) async fn mute(
    ctx: &WorldContext<'_>,
    caller: &ZoneSession,
    level: u8,
    name: &str,
    minutes: u32,
    reason: Option<&str>,
) -> Result<String, Failure> {
    let (id, name) = target(ctx, level, name).await?;
    ctx.data
        .simulation
        .wars
        .set_mute(
            &war_context(ctx),
            id,
            minutes,
            caller.name(),
            reason.map(str::to_owned),
        )
        .await
        .map_err(|refusal| refused(refusal, "no such player"))?;
    Ok(if minutes == 0 {
        format!("unmuted {name}")
    } else {
        format!("muted {name} for {minutes} minutes")
    })
}

/// GM-010 `ban <name> [duration] [reason]` (level 3): bans the account of the world's character
/// `name`, online or not, for `seconds` (none: until unbanned). Like the operator's ban
/// (ACC-006) it is stored with the ban history (GM-012), here with the GM as author, logged with
/// account, address and time (ACC-008), and the account's sessions are disconnected with
/// `banned` at once.
pub(super) async fn ban(
    ctx: &WorldContext<'_>,
    caller: &ZoneSession,
    name: &str,
    seconds: Option<u64>,
    reason: Option<&str>,
) -> Result<String, Failure> {
    let (character, account) = account_of(ctx, name).await?;
    let time = now();
    let until = seconds
        .map(|seconds| {
            i64::try_from(seconds)
                .ok()
                .and_then(|seconds| time.checked_add(seconds))
                .ok_or("invalid ban duration (use 30m, 12h or 7d)")
        })
        .transpose()?;
    let action = Action::Ban {
        account: account.id,
        stamp: stamp(caller, time),
        until,
        reason: reason.map(str::to_owned),
    };
    store_ban(ctx, action, "could not ban the account").await?;
    // ACC-006: the stored ban is committed; the account's sessions check it and disconnect.
    if let Some(bans) = &ctx.data.bans {
        let _ = bans.send(BanEvent {
            account: account.id,
            until,
        });
    }
    let until_text = until.map_or_else(|| "permanent".to_owned(), format_unix_utc);
    info!(
        event = "account_ban",
        account_id = account.id.as_u64(),
        account = %account.name,
        ip = %last_ip(&account),
        until = %until_text,
        reason = reason.unwrap_or(""),
        time = %format_unix_utc(time),
        by_character_id = %caller.char_id,
        by_character = %caller.name(),
        "banned account by GM command"
    );
    Ok(match until {
        Some(until) => format!("banned {} until {}", character.name, format_unix_utc(until)),
        None => format!("banned {} until unbanned", character.name),
    })
}

/// GM-010 `unban <name>` (level 3): lifts any ban on the account of the world's character
/// `name`, kept in the ban history with the GM as author (GM-012).
pub(super) async fn unban(
    ctx: &WorldContext<'_>,
    caller: &ZoneSession,
    name: &str,
) -> Result<String, Failure> {
    let (character, account) = account_of(ctx, name).await?;
    let time = now();
    let action = Action::Unban {
        account: account.id,
        stamp: stamp(caller, time),
    };
    store_ban(ctx, action, "could not unban the account").await?;
    info!(
        event = "account_unban",
        account_id = account.id.as_u64(),
        account = %account.name,
        ip = %last_ip(&account),
        time = %format_unix_utc(time),
        by_character_id = %caller.char_id,
        by_character = %caller.name(),
        "unbanned account by GM command"
    );
    Ok(format!("unbanned {}", character.name))
}

/// A ban history entry by the calling GM, under its character name (GM-012).
fn stamp(caller: &ZoneSession, time: i64) -> Stamp {
    Stamp {
        since: time,
        author: caller.name(),
    }
}

/// Stores a ban or unban with its ban history entry.
async fn store_ban(ctx: &WorldContext<'_>, action: Action, failed: &'static str) -> Result<(), Failure> {
    let request = stored::Request {
        world: ctx.world.config.id,
        action,
    };
    match ctx
        .storage
        .world_request(WorldRequest::Moderation(request))
        .map_err(|_| "storage is busy")?
        .await
    {
        Ok(WorldResponse::Moderation(Response::Ok)) => Ok(()),
        _ => Err(failed.into()),
    }
}

/// The stored character `name` of this world and its account.
async fn account_of(ctx: &WorldContext<'_>, name: &str) -> Result<(Character, Account), Failure> {
    let character = ctx
        .storage
        .get_character_by_name(ctx.world.config.id, name)
        .map_err(|_| "storage is busy")?
        .await
        .map_err(|_| "could not read the character")?
        .ok_or("no such character")?;
    let id: AccountId = character.account_id.ok_or("no such character")?;
    let account = ctx
        .storage
        .get_account_by_id(id)
        .map_err(|_| "storage is busy")?
        .await
        .map_err(|_| "could not read the account")?
        .ok_or("no such character")?;
    Ok((character, account))
}

/// The account's last login address, as the operator's ban line gives it (ACC-008).
fn last_ip(account: &Account) -> String {
    account
        .last_login_ip
        .map_or_else(|| "none".to_owned(), |ip| ip.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GM-010, GM-001: the moderation commands parse at level 2; below it they are unknown,
    /// whatever their arguments, and other lines are not theirs.
    #[test]
    fn gm_010_moderation_commands_parse_at_level_two_and_are_unknown_below() {
        assert_eq!(parse("mutes", 2), Some(Ok(Command::Mutes)));
        assert_eq!(parse("/detained", 3), Some(Ok(Command::Detained)));
        assert_eq!(parse("reports", 2), Some(Ok(Command::Reports(1))));
        assert_eq!(parse("REPORTS 3", 2), Some(Ok(Command::Reports(3))));
        assert_eq!(parse("report close 7", 2), Some(Ok(Command::Close(7, None))));
        assert_eq!(
            parse("report close 7 warned in game", 2),
            Some(Ok(Command::Close(7, Some("warned in game"))))
        );
        assert_eq!(
            parse("report close 7 \"warned, twice\"", 2),
            Some(Ok(Command::Close(7, Some("warned, twice"))))
        );
        for line in ["mutes", "detained", "reports", "report close 7", "report open 7"] {
            assert_eq!(parse(line, 1), None, "{line}");
        }
        for line in ["mute Brawler 1", "itemlog Brawler", "reported", "where"] {
            assert_eq!(parse(line, 3), None, "{line}");
        }
        assert_eq!(parse("mutes all", 2), Some(Err("invalid command arguments")));
        assert_eq!(parse("reports 0", 2), Some(Err("usage: reports [page]")));
        assert_eq!(parse("reports x", 2), Some(Err("usage: reports [page]")));
        for line in [
            "report close",
            "report close 0",
            "report close x",
            "report 7",
            "report",
        ] {
            assert_eq!(
                parse(line, 2),
                Some(Err("usage: report close <id> [reason]")),
                "{line}"
            );
        }
        assert_eq!(
            parse("report close 7 \"open", 2),
            Some(Err("unterminated quoted argument"))
        );
        assert_eq!(help(1).count(), 0);
        assert_eq!(help(2).collect::<Vec<_>>(), HELP);
    }
}
