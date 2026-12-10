//! The OS user an administrative command runs as (GM-003, Q-1700): an offline command's audit
//! lines name it, as a status socket command's line names the caller's uid and process.

/// The user running this process: its uid (Unix) and its name, where the system tells them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsUser {
    pub uid: Option<u32>,
    pub name: Option<String>,
}

impl OsUser {
    /// This process's user. The name is the password database's entry for the uid, else the
    /// login name the environment gives (`USER`, `LOGNAME`, or `USERNAME` on Windows).
    #[must_use]
    pub fn current() -> Self {
        #[cfg(unix)]
        let uid = Some(rustix::process::getuid().as_raw());
        #[cfg(not(unix))]
        let uid = None;
        let listed = uid.and_then(|uid| {
            std::fs::read_to_string("/etc/passwd")
                .ok()
                .and_then(|passwd| passwd_name(&passwd, uid))
        });
        let name = listed.or_else(|| {
            ["USER", "LOGNAME", "USERNAME"]
                .into_iter()
                .find_map(|key| std::env::var(key).ok().filter(|name| !name.is_empty()))
        });
        Self { uid, name }
    }

    /// The fields an audit line ends with: `uid=<uid> user="<name>"`, either left out when
    /// unknown.
    #[must_use]
    pub fn audit_fields(&self) -> String {
        let uid = self.uid.map(|uid| format!("uid={uid}"));
        let name = self.name.as_ref().map(|name| format!("user={name:?}"));
        uid.into_iter().chain(name).collect::<Vec<_>>().join(" ")
    }
}

/// The name of `uid` in a password database in the `/etc/passwd` format
/// (`name:password:uid:...`).
fn passwd_name(passwd: &str, uid: u32) -> Option<String> {
    passwd.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        let listed = fields.nth(1)?.parse::<u32>().ok()?;
        (listed == uid && !name.is_empty() && !line.starts_with('#')).then(|| name.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GM-003 (Q-1700): the user's name is the password database's entry for its uid; the
    /// audit fields give the uid and the quoted name, and leave out what is unknown.
    #[test]
    fn gm_003_q_1700_the_operator_is_named_by_uid_and_name() {
        let passwd = "# comment:x:1001:\nroot:x:0:0:root:/root:/bin/sh\nops:x:1001:1001::/home/ops:/bin/sh\n";
        assert_eq!(passwd_name(passwd, 1001).as_deref(), Some("ops"));
        assert_eq!(passwd_name(passwd, 0).as_deref(), Some("root"));
        assert_eq!(passwd_name(passwd, 7), None);
        let user = OsUser {
            uid: Some(1001),
            name: Some("ops".into()),
        };
        assert_eq!(user.audit_fields(), "uid=1001 user=\"ops\"");
        let unnamed = OsUser {
            uid: Some(1001),
            name: None,
        };
        assert_eq!(unnamed.audit_fields(), "uid=1001");
        let windows = OsUser {
            uid: None,
            name: Some("Ops".into()),
        };
        assert_eq!(windows.audit_fields(), "user=\"Ops\"");
        #[cfg(unix)]
        assert_eq!(OsUser::current().uid, Some(rustix::process::getuid().as_raw()));
    }
}
