//! MCS-063 operator commands for stopped and running realms.

use clap::Subcommand;
use cs_storage::mall::{Adjustment, Balance, Change, Request, Response};
use cs_storage::{Account, Storage};

use crate::admin::{AdminContext, AdminError};
use crate::config::ServerConfig;

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Show the account's mall points.
    Show { account: String },
    /// Add points up to the realm's balance limit.
    Grant {
        account: String,
        points: u64,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Deduct points down to zero.
    Take {
        account: String,
        points: u64,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Set the balance, up to the realm's balance limit.
    Set {
        account: String,
        points: u64,
        #[arg(long)]
        reason: Option<String>,
    },
}

impl Command {
    pub fn request(self) -> crate::ops::protocol::Request {
        let (account, adjustment, reason) = match self {
            Self::Show { account } => (account, None, None),
            Self::Grant {
                account,
                points,
                reason,
            } => (account, Some(Adjustment::Grant(points)), reason),
            Self::Take {
                account,
                points,
                reason,
            } => (account, Some(Adjustment::Take(points)), reason),
            Self::Set {
                account,
                points,
                reason,
            } => (account, Some(Adjustment::Set(points)), reason),
        };
        crate::ops::protocol::Request::Mall {
            account,
            adjustment,
            reason,
        }
    }
}

pub fn stopped(
    ctx: &AdminContext,
    config: Option<&ServerConfig>,
    account: &str,
    adjustment: Option<Adjustment>,
    reason: Option<String>,
) -> Result<String, AdminError> {
    let maximum = match config.filter(|_| adjustment.is_some()) {
        Some(config) => {
            let content = crate::content::open_release(&config.content)
                .and_then(|release| release.load_profile(&config.content))
                .map_err(AdminError::CharacterContent)?;
            super::Settings::load(&content).maximum
        }
        None => 1_000_000_000_000,
    };
    let (account, balance) = apply(ctx.storage.as_ref(), account, adjustment, reason, maximum)?;
    Ok(render(&account, balance))
}

pub(crate) fn render(account: &Account, balance: Balance) -> String {
    format!("{} has {} mall points\n", account.name, balance.points)
}

pub(crate) fn apply(
    storage: &dyn Storage,
    account: &str,
    adjustment: Option<Adjustment>,
    reason: Option<String>,
    maximum: u64,
) -> Result<(Account, Balance), AdminError> {
    let account = storage
        .get_account_by_name(account)?
        .ok_or_else(|| AdminError::InvalidArgument(format!("no such account {account:?}")))?;
    let request = match adjustment {
        None => Request::Snapshot(account.id),
        Some(adjustment) => Request::Change(Change {
            account: account.id,
            character: None,
            adjustment,
            maximum,
            by: "operator".to_owned(),
            reason: reason.unwrap_or_default(),
        }),
    };
    let balance = match storage.mall_request(&request)? {
        Response::Snapshot(snapshot) => snapshot.balance,
        Response::Changed(balance) => balance,
        _ => {
            return Err(AdminError::InvalidArgument(
                "unexpected mall storage reply".to_owned(),
            ));
        }
    };
    Ok((account, balance))
}

#[cfg(test)]
mod tests {
    use cs_storage::password::{self, PasswordHashConfig};
    use cs_storage::{SqliteStorage, Storage};

    use super::*;

    /// MCS-063: the operator's `show`, `grant`, `take` and `set` on an account: a grant and a
    /// set stop at the realm's balance limit, a take never goes below 0, `show` changes nothing,
    /// and each answer renders the account's new balance. An unknown account is refused.
    #[test]
    fn mcs_063_operator_grant_take_set_and_show_stay_within_zero_and_the_limit() {
        let storage = SqliteStorage::open_in_memory_default().unwrap();
        let hash = password::hash(
            "operator test password",
            &PasswordHashConfig {
                memory_kib: 64,
                iterations: 1,
                ..PasswordHashConfig::default()
            },
        )
        .unwrap();
        storage.create_account("customer", &hash).unwrap();
        let run = |adjustment, reason: &str| {
            let (account, balance) =
                apply(&storage, "customer", adjustment, Some(reason.to_owned()), 100).unwrap();
            render(&account, balance)
        };
        for (adjustment, expected) in [
            (Some(Adjustment::Grant(17)), 17),
            (Some(Adjustment::Take(990)), 0),
            (Some(Adjustment::Set(135)), 100),
            (None, 100),
            (Some(Adjustment::Take(999)), 0),
            (Some(Adjustment::Grant(9)), 9),
            (Some(Adjustment::Set(14)), 14),
            (Some(Adjustment::Grant(500)), 100),
        ] {
            assert_eq!(
                run(adjustment, "fixture"),
                format!("customer has {expected} mall points\n"),
                "{adjustment:?}"
            );
        }
        assert!(matches!(
            apply(&storage, "nobody", None, None, 100),
            Err(AdminError::InvalidArgument(_))
        ));
    }
}
