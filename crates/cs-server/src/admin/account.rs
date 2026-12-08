//! Administrative account commands: `create`, `list`, `set-password`, `ban`, `unban`, `set-gm`
//! (SRV-002, ACC-001, ACC-006, ACC-007, ACC-008, ARCH-123).

use std::io::{BufRead, Write};
use std::num::IntErrorKind;
use std::path::Path;

use cs_storage::{Account, GmLevel, StorageError, password};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tracing::info;
use zeroize::Zeroizing;

use super::{AdminContext, AdminError, format_unix_utc, read_password};

/// Creates a new account reading its password from `password_file` or `stdin`, never argv (SRV-002).
pub fn create(
    ctx: &AdminContext,
    name: &str,
    password_file: Option<&Path>,
    stdin: &mut impl BufRead,
    out: &mut impl Write,
) -> Result<Account, AdminError> {
    ctx.account_rules.validate_name(name)?;
    let secret_pw = read_password(password_file, stdin)?;
    create_with_password(ctx, name, secret_pw, out)
}

/// Creates a new account from a password already read by the caller (SRV-002, SRV-031).
pub fn create_with_password(
    ctx: &AdminContext,
    name: &str,
    secret_pw: Zeroizing<String>,
    out: &mut impl Write,
) -> Result<Account, AdminError> {
    ctx.account_rules.validate_name(name)?;
    ctx.account_rules.validate_password(&secret_pw)?;
    let hash = password::hash(&secret_pw, &ctx.password_hash)?;
    drop(secret_pw);

    let account = ctx.storage.create_account(name, &hash)?;
    info!(
        event = "account_create",
        account_id = account.id.as_u64(),
        account = %account.name,
        time = %ctx.now_rfc3339(),
        "created account via admin CLI"
    );
    writeln!(out, "created account id={} name={}", account.id, account.name)?;
    Ok(account)
}

/// Lists all accounts ordered by ID (SRV-002, ARCH-123: never prints password hashes).
pub fn list(ctx: &AdminContext, out: &mut impl Write) -> Result<Vec<Account>, AdminError> {
    let accounts = ctx.storage.list_accounts()?;
    let now = ctx.clock.now_unix_secs();
    writeln!(out, "id\tname\tgm_level\tbanned\tcreated_at\tlast_login_at")?;
    for acc in &accounts {
        let ban_col = match &acc.ban {
            Some(ban) if ban.is_active_at(now) => {
                let until = ban.until.map_or_else(|| "permanent".to_owned(), format_unix_utc);
                match &ban.reason {
                    Some(reason) => format!("yes ({until}: {reason})"),
                    None => format!("yes ({until})"),
                }
            }
            _ => "no".to_owned(),
        };
        let created = format_unix_utc(acc.created_at);
        let last_login = acc.last_login_at.map_or_else(|| "-".to_owned(), format_unix_utc);
        writeln!(
            out,
            "{}\t{}\t{}\t{}\t{}\t{}",
            acc.id,
            acc.name,
            acc.gm_level.as_u8(),
            ban_col,
            created,
            last_login
        )?;
    }
    Ok(accounts)
}

/// The address an account last logged in from, for the audit lines of changes made to it by an
/// operator, who has no client address of their own (ACC-008); `none` before its first login.
fn last_ip(account: &Account) -> String {
    account
        .last_login_ip
        .map_or_else(|| "none".to_owned(), |ip| ip.to_string())
}

/// Replaces an account's password reading the new password from `password_file` or `stdin` (SRV-002).
pub fn set_password(
    ctx: &AdminContext,
    name: &str,
    password_file: Option<&Path>,
    stdin: &mut impl BufRead,
    out: &mut impl Write,
) -> Result<(), AdminError> {
    find_account(ctx, name)?;
    let secret_pw = read_password(password_file, stdin)?;
    set_password_to(ctx, name, secret_pw, out)
}

/// Replaces an account's password with one already read by the caller (SRV-002, SRV-031).
pub fn set_password_to(
    ctx: &AdminContext,
    name: &str,
    secret_pw: Zeroizing<String>,
    out: &mut impl Write,
) -> Result<(), AdminError> {
    let account = find_account(ctx, name)?;
    ctx.account_rules.validate_password(&secret_pw)?;
    let hash = password::hash(&secret_pw, &ctx.password_hash)?;
    drop(secret_pw);

    ctx.storage.set_password_hash(account.id, &hash)?;
    info!(
        event = "account_set_password",
        account_id = account.id.as_u64(),
        account = %account.name,
        time = %ctx.now_rfc3339(),
        "updated account password via admin CLI"
    );
    writeln!(
        out,
        "updated password for account id={} name={}",
        account.id, account.name
    )?;
    Ok(())
}

/// Bans an account with an optional end time and reason, logging the change (ACC-006, ACC-008).
///
/// Returns the account and the ban's end so that a running server can disconnect its session.
pub fn ban(
    ctx: &AdminContext,
    name: &str,
    until_spec: Option<&str>,
    reason: Option<&str>,
    out: &mut impl Write,
) -> Result<(Account, Option<i64>), AdminError> {
    let account = find_account(ctx, name)?;
    let now = ctx.clock.now_unix_secs();
    let until = match until_spec {
        Some(spec) => Some(parse_ban_until(spec, now)?),
        None => None,
    };

    ctx.storage.ban_account(account.id, until, reason)?;
    let until_display = until.map_or_else(|| "permanent".to_owned(), format_unix_utc);
    info!(
        event = "account_ban",
        account_id = account.id.as_u64(),
        account = %account.name,
        ip = %last_ip(&account),
        until = %until_display,
        reason = reason.unwrap_or(""),
        time = %format_unix_utc(now),
        "banned account via admin CLI"
    );
    writeln!(
        out,
        "banned account id={} name={} until={}",
        account.id, account.name, until_display
    )?;
    Ok((account, until))
}

/// Clears any ban on an account and logs the change (ACC-006, ACC-008).
pub fn unban(ctx: &AdminContext, name: &str, out: &mut impl Write) -> Result<(), AdminError> {
    let account = find_account(ctx, name)?;
    let now = ctx.clock.now_unix_secs();
    ctx.storage.unban_account(account.id)?;
    info!(
        event = "account_unban",
        account_id = account.id.as_u64(),
        account = %account.name,
        ip = %last_ip(&account),
        time = %format_unix_utc(now),
        "unbanned account via admin CLI"
    );
    writeln!(out, "unbanned account id={} name={}", account.id, account.name)?;
    Ok(())
}

/// Sets an account's GM level (0..=3) and logs the change (ACC-007, ACC-008, T-ACC-03).
pub fn set_gm(ctx: &AdminContext, name: &str, level: u8, out: &mut impl Write) -> Result<(), AdminError> {
    let gm_level = GmLevel::try_from(level)?;
    let account = find_account(ctx, name)?;
    let old_level = account.gm_level.as_u8();
    let now = ctx.clock.now_unix_secs();

    ctx.storage.set_gm_level(account.id, gm_level)?;
    info!(
        event = "account_set_gm",
        account_id = account.id.as_u64(),
        account = %account.name,
        ip = %last_ip(&account),
        old_level,
        new_level = gm_level.as_u8(),
        time = %format_unix_utc(now),
        "changed account GM level via admin CLI"
    );
    writeln!(
        out,
        "set gm_level={} for account id={} name={} (was {})",
        gm_level.as_u8(),
        account.id,
        account.name,
        old_level
    )?;
    Ok(())
}

fn find_account(ctx: &AdminContext, name: &str) -> Result<Account, AdminError> {
    ctx.storage
        .get_account_by_name(name)?
        .ok_or(AdminError::Storage(StorageError::AccountNotFound))
}

/// Parses a ban `--until` argument as an RFC 3339 timestamp, Unix seconds, or relative duration
/// (e.g. `30m`, `24h`, `7d`).
pub fn parse_ban_until(spec: &str, now_unix_secs: i64) -> Result<i64, AdminError> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(AdminError::InvalidArgument(
            "ban end time must not be empty".to_owned(),
        ));
    }

    // Try relative duration `<digits><s|m|h|d>`.
    if let Some(secs) = parse_relative_duration_secs(trimmed)? {
        let target = now_unix_secs.checked_add(secs).ok_or_else(|| {
            AdminError::InvalidArgument(format!("ban duration {trimmed:?} overflows timestamp"))
        })?;
        if target <= now_unix_secs {
            return Err(AdminError::InvalidArgument(
                "ban end time must be in the future".to_owned(),
            ));
        }
        return Ok(target);
    }

    // Try RFC 3339 timestamp.
    if let Ok(dt) = OffsetDateTime::parse(trimmed, &Rfc3339) {
        let ts = dt.unix_timestamp();
        if ts <= now_unix_secs {
            return Err(AdminError::InvalidArgument(format!(
                "ban end time {trimmed:?} must be in the future"
            )));
        }
        return Ok(ts);
    }

    // Try integer Unix epoch seconds.
    match trimmed.parse::<i64>() {
        Ok(ts) => {
            if ts <= now_unix_secs {
                return Err(AdminError::InvalidArgument(format!(
                    "ban end time {trimmed:?} must be in the future"
                )));
            }
            return Ok(ts);
        }
        Err(err) if matches!(err.kind(), IntErrorKind::PosOverflow | IntErrorKind::NegOverflow) => {
            return Err(AdminError::InvalidArgument(format!(
                "ban end time {trimmed:?} overflows timestamp"
            )));
        }
        Err(_) => {}
    }

    Err(AdminError::InvalidArgument(format!(
        "invalid ban end time {trimmed:?}: expected RFC 3339 UTC timestamp, Unix seconds, or duration (e.g. 24h, 7d)"
    )))
}

fn parse_relative_duration_secs(text: &str) -> Result<Option<i64>, AdminError> {
    let digit_count = text.bytes().take_while(u8::is_ascii_digit).count();
    let Some((digits, unit)) = text
        .split_at_checked(digit_count)
        .filter(|(digits, _)| !digits.is_empty())
    else {
        return Ok(None);
    };
    let mult: i64 = match unit {
        "s" => 1,
        "m" => 60,
        "h" => 3_600,
        "d" => 86_400,
        _ => return Ok(None),
    };
    digits
        .parse::<i64>()
        .ok()
        .and_then(|count| count.checked_mul(mult))
        .map(Some)
        .ok_or_else(|| AdminError::InvalidArgument(format!("ban duration {text:?} overflows timestamp")))
}
