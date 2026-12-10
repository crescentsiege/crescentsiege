//! The status socket's protocol (SRV-031): the client writes one JSON object on one line, the
//! server answers with one JSON object on one line and closes the connection.
//!
//! Requests are tagged by `command`, named like the command line: `status`, `shutdown`,
//! `notice`, `reload-notices`, `war open|close|list`, `world status`,
//! `account create|set-password|ban|unban|set-gm`, `character rename|move|restore` and the
//! moderation commands of GM-012, among others.
//! Passwords travel only in the request body of `account create` and
//! `account set-password`; they are zeroed when dropped and never logged (ARCH-123).
//!
//! No copy of a password outlives its use unzeroized (ARCH-123):
//! - On the wire a password is lowercase hex, so its JSON string never has escapes and the
//!   server's parser hands it over borrowed from the request buffer, which is itself zeroizing.
//!   It is decoded straight into zeroizing memory. A password string that the parser would
//!   have to copy (one with escapes) is refused.
//! - The server parses each command's fields directly into their types, with no intermediate
//!   `serde_json::Value` or buffered map that would hold a copy.
//! - The client encodes into one preallocated zeroizing buffer that is never reallocated.

use std::borrow::Cow;
use std::fmt;
use std::io;

use serde::de::{self, IgnoredAny, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use zeroize::Zeroizing;

use super::status::StatusReport;

/// Largest request line the server reads, newline excluded; the client's encoded line, newline
/// included, fits in it too.
pub const MAX_REQUEST_BYTES: usize = 64 * 1024;
/// Largest response line the client reads, newline included.
pub const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// A password in a request. Its memory is zeroed on drop and it never prints. It travels as
/// lowercase hex (see the module docs).
pub struct Password(Zeroizing<String>);

impl Password {
    #[must_use]
    pub const fn new(password: Zeroizing<String>) -> Self {
        Self(password)
    }

    #[must_use]
    pub fn into_inner(self) -> Zeroizing<String> {
        self.0
    }
}

impl fmt::Debug for Password {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Password(<redacted>)")
    }
}

impl Serialize for Password {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut hex = Zeroizing::new(String::with_capacity(self.0.len() * 2));
        for byte in self.0.bytes() {
            for nibble in [byte >> 4, byte & 0x0f] {
                hex.push(char::from_digit(u32::from(nibble), 16).unwrap_or('0'));
            }
        }
        serializer.serialize_str(&hex)
    }
}

fn hex_value(digit: u8) -> Option<u8> {
    match digit {
        b'0'..=b'9' => Some(digit - b'0'),
        b'a'..=b'f' => Some(digit - b'a' + 10),
        _ => None,
    }
}

/// Decodes lowercase hex into a zeroizing string, never reallocating.
fn decode_password(hex: &str) -> Option<Zeroizing<String>> {
    let digits = hex.as_bytes();
    let (pairs, rest) = digits.as_chunks::<2>();
    if !rest.is_empty() {
        return None;
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(pairs.len()));
    for [high, low] in pairs {
        bytes.push((hex_value(*high)? << 4) | hex_value(*low)?);
    }
    // Moves the buffer into the string without copying it.
    match String::from_utf8(std::mem::take(&mut *bytes)) {
        Ok(password) => Some(Zeroizing::new(password)),
        Err(error) => {
            drop(Zeroizing::new(error.into_bytes()));
            None
        }
    }
}

struct PasswordVisitor;

impl<'de> Visitor<'de> for PasswordVisitor {
    type Value = Password;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a password as a lowercase hex string")
    }

    fn visit_borrowed_str<E: de::Error>(self, hex: &'de str) -> Result<Password, E> {
        decode_password(hex)
            .map(Password)
            .ok_or_else(|| E::custom("the password is not lowercase hex of UTF-8"))
    }

    // Any other string would be a copy the parser made (an escaped string): refused, and never
    // quoted in the error.
    fn visit_str<E: de::Error>(self, _: &str) -> Result<Password, E> {
        Err(E::custom("the password is not lowercase hex"))
    }
}

impl<'de> Deserialize<'de> for Password {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_str(PasswordVisitor)
    }
}

/// One status socket request.
#[derive(Debug, Serialize)]
#[serde(tag = "command")]
pub enum Request {
    /// A struct variant so that unknown fields are refused here too.
    #[serde(rename = "status")]
    Status {},
    #[serde(rename = "reload")]
    Reload {},
    /// `cs-server shutdown [--countdown <duration>]` (SRV-002): starts SRV-003's shutdown with
    /// this countdown in whole seconds, or the configured one; during a running shutdown, skips
    /// the rest of its countdown.
    #[serde(rename = "shutdown")]
    Shutdown { countdown_secs: Option<u64> },
    #[serde(rename = "reload-notices")]
    ReloadNotices {},
    #[serde(rename = "notice")]
    Notice { text: String },
    #[serde(rename = "war open")]
    WarOpen {
        war: u16,
        minutes: Option<u32>,
        world: Option<u16>,
    },
    #[serde(rename = "war close")]
    WarClose { war: u16, world: Option<u16> },
    #[serde(rename = "war list")]
    WarList { world: Option<u16> },
    /// `cs-server world status <id> open | locked | maintenance` (SRV-031, Q-1695): sets the
    /// world's status live, until the next restart.
    #[serde(rename = "world status")]
    WorldStatus {
        world: u16,
        status: crate::config::WorldStatus,
    },
    #[serde(rename = "mall")]
    Mall {
        account: String,
        adjustment: Option<cs_storage::mall::Adjustment>,
        reason: Option<String>,
    },
    #[serde(rename = "account create")]
    AccountCreate { name: String, password: Password },
    #[serde(rename = "account set-password")]
    AccountSetPassword { name: String, password: Password },
    #[serde(rename = "account ban")]
    AccountBan {
        name: String,
        #[serde(default)]
        until: Option<String>,
        #[serde(default)]
        reason: Option<String>,
    },
    #[serde(rename = "account unban")]
    AccountUnban { name: String },
    #[serde(rename = "account set-gm")]
    AccountSetGm { name: String, level: u8 },
    #[serde(rename = "character rename")]
    CharacterRename {
        character: String,
        new_name: String,
        #[serde(default)]
        world: Option<u16>,
        #[serde(default)]
        by_id: bool,
    },
    #[serde(rename = "character move")]
    CharacterMove {
        character: String,
        zone: u16,
        position: [f32; 3],
        #[serde(default)]
        heading: Option<f32>,
        #[serde(default)]
        world: Option<u16>,
        #[serde(default)]
        by_id: bool,
    },
    #[serde(rename = "character restore")]
    CharacterRestore {
        character: String,
        #[serde(default)]
        slot: Option<u8>,
        #[serde(default)]
        world: Option<u16>,
        #[serde(default)]
        by_id: bool,
    },
    #[serde(rename = "clan")]
    Clan {
        action: crate::admin::social::ClanCommand,
        world: u16,
    },
    #[serde(rename = "mail purge")]
    MailPurge { world: u16 },
    /// GM-012 (Q-1700): `report list|close`, `moderation list` and `character
    /// mute|release|history`, each tagged by its own `command`.
    #[serde(untagged)]
    Moderation(crate::admin::moderation::Request),
}

/// Why a request line was refused before it ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// The line is not a JSON object with a string `command`.
    Malformed,
    /// The command is not one this server knows.
    Unknown(String),
    /// A known command with missing, extra or mistyped fields.
    Invalid { command: String },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed => f.write_str("malformed request: expected one JSON object with a \"command\""),
            Self::Unknown(command) => write!(f, "unknown command {command:?}"),
            // The serde message can quote field values, a password among them: never echo it.
            Self::Invalid { command } => write!(f, "invalid arguments for {command:?}"),
        }
    }
}

impl std::error::Error for ParseError {}

impl ParseError {
    /// The command name to log, without any argument.
    #[must_use]
    pub fn command(&self) -> &str {
        match self {
            Self::Malformed => "?",
            Self::Unknown(command) | Self::Invalid { command } => command,
        }
    }
}

/// Longest command name echoed back or logged for an unknown command.
const MAX_COMMAND_ECHO: usize = 64;

/// The request bodies as the server parses them: each command's fields, read straight into
/// their types, plus the `command` tag (already known, ignored here). Unknown fields are
/// refused.
mod body {
    use super::{Deserialize, IgnoredAny, Password};

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct Notice {
        #[serde(rename = "command")]
        pub(super) _command: IgnoredAny,
        pub(super) text: String,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct Shutdown {
        #[serde(rename = "command")]
        pub(super) _command: IgnoredAny,
        #[serde(default)]
        pub(super) countdown_secs: Option<u64>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct WarOpen {
        #[serde(rename = "command")]
        pub(super) _command: IgnoredAny,
        pub(super) war: u16,
        pub(super) minutes: Option<u32>,
        pub(super) world: Option<u16>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct WarClose {
        #[serde(rename = "command")]
        pub(super) _command: IgnoredAny,
        pub(super) war: u16,
        pub(super) world: Option<u16>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct WarList {
        #[serde(rename = "command")]
        pub(super) _command: IgnoredAny,
        pub(super) world: Option<u16>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct WorldStatus {
        #[serde(rename = "command")]
        pub(super) _command: IgnoredAny,
        pub(super) world: u16,
        pub(super) status: crate::config::WorldStatus,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct Mall {
        #[serde(rename = "command")]
        pub(super) _command: IgnoredAny,
        pub(super) account: String,
        pub(super) adjustment: Option<cs_storage::mall::Adjustment>,
        pub(super) reason: Option<String>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct Clan {
        #[serde(rename = "command")]
        pub(super) _command: IgnoredAny,
        pub(super) world: u16,
        pub(super) action: crate::admin::social::ClanCommand,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct MailPurge {
        #[serde(rename = "command")]
        pub(super) _command: IgnoredAny,
        pub(super) world: u16,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct NoArguments {
        #[serde(rename = "command")]
        pub(super) _command: IgnoredAny,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct WithPassword {
        #[serde(rename = "command")]
        pub(super) _command: IgnoredAny,
        pub(super) name: String,
        pub(super) password: Password,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct Ban {
        #[serde(rename = "command")]
        pub(super) _command: IgnoredAny,
        pub(super) name: String,
        #[serde(default)]
        pub(super) until: Option<String>,
        #[serde(default)]
        pub(super) reason: Option<String>,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct Name {
        #[serde(rename = "command")]
        pub(super) _command: IgnoredAny,
        pub(super) name: String,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct SetGm {
        #[serde(rename = "command")]
        pub(super) _command: IgnoredAny,
        pub(super) name: String,
        pub(super) level: u8,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct Rename {
        #[serde(rename = "command")]
        pub(super) _command: IgnoredAny,
        pub(super) character: String,
        pub(super) new_name: String,
        #[serde(default)]
        pub(super) world: Option<u16>,
        #[serde(default)]
        pub(super) by_id: bool,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct Move {
        #[serde(rename = "command")]
        pub(super) _command: IgnoredAny,
        pub(super) character: String,
        pub(super) zone: u16,
        pub(super) position: [f32; 3],
        #[serde(default)]
        pub(super) heading: Option<f32>,
        #[serde(default)]
        pub(super) world: Option<u16>,
        #[serde(default)]
        pub(super) by_id: bool,
    }

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct Restore {
        #[serde(rename = "command")]
        pub(super) _command: IgnoredAny,
        pub(super) character: String,
        #[serde(default)]
        pub(super) slot: Option<u8>,
        #[serde(default)]
        pub(super) world: Option<u16>,
        #[serde(default)]
        pub(super) by_id: bool,
    }
}

/// Only the `command` tag; every other field is skipped without being copied.
#[derive(Deserialize)]
struct Probe<'a> {
    #[serde(borrow)]
    command: Cow<'a, str>,
}

/// A writer into a preallocated buffer that refuses to grow it, so the buffer is never
/// reallocated (which would leave an unzeroized copy behind).
struct Bounded<'a>(&'a mut Vec<u8>);

impl io::Write for Bounded<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > self.0.capacity() - self.0.len() {
            return Err(io::Error::other(format!(
                "the request exceeds {MAX_REQUEST_BYTES} bytes"
            )));
        }
        self.0.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Request {
    /// Parses one request line, without its newline (the reader bounds the line).
    pub fn parse(line: &[u8]) -> Result<Self, ParseError> {
        fn body<'de, T: Deserialize<'de>>(line: &'de [u8], command: &str) -> Result<T, ParseError> {
            serde_json::from_slice(line).map_err(|_| ParseError::Invalid {
                command: command.to_owned(),
            })
        }
        let probe: Probe<'_> = serde_json::from_slice(line).map_err(|_| ParseError::Malformed)?;
        let command = probe.command.as_ref();
        Ok(match command {
            "status" => {
                let body::NoArguments { .. } = body(line, command)?;
                Self::Status {}
            }
            "mall" => {
                let body::Mall {
                    account,
                    adjustment,
                    reason,
                    ..
                } = body(line, command)?;
                Self::Mall {
                    account,
                    adjustment,
                    reason,
                }
            }
            "reload" => {
                let body::NoArguments { .. } = body(line, command)?;
                Self::Reload {}
            }
            "shutdown" => {
                let body::Shutdown { countdown_secs, .. } = body(line, command)?;
                Self::Shutdown { countdown_secs }
            }
            "reload-notices" => {
                let body::NoArguments { .. } = body(line, command)?;
                Self::ReloadNotices {}
            }
            "notice" => {
                let body::Notice { text, .. } = body(line, command)?;
                Self::Notice { text }
            }
            "war open" => {
                let body::WarOpen {
                    war, minutes, world, ..
                } = body(line, command)?;
                Self::WarOpen { war, minutes, world }
            }
            "war close" => {
                let body::WarClose { war, world, .. } = body(line, command)?;
                Self::WarClose { war, world }
            }
            "war list" => {
                let body::WarList { world, .. } = body(line, command)?;
                Self::WarList { world }
            }
            "world status" => {
                let body::WorldStatus { world, status, .. } = body(line, command)?;
                Self::WorldStatus { world, status }
            }
            "account create" => {
                let body::WithPassword { name, password, .. } = body(line, command)?;
                Self::AccountCreate { name, password }
            }
            "account set-password" => {
                let body::WithPassword { name, password, .. } = body(line, command)?;
                Self::AccountSetPassword { name, password }
            }
            "account ban" => {
                let body::Ban {
                    name, until, reason, ..
                } = body(line, command)?;
                Self::AccountBan { name, until, reason }
            }
            "account unban" => {
                let body::Name { name, .. } = body(line, command)?;
                Self::AccountUnban { name }
            }
            "account set-gm" => {
                let body::SetGm { name, level, .. } = body(line, command)?;
                Self::AccountSetGm { name, level }
            }
            "character rename" => {
                let body::Rename {
                    character,
                    new_name,
                    world,
                    by_id,
                    ..
                } = body(line, command)?;
                Self::CharacterRename {
                    character,
                    new_name,
                    world,
                    by_id,
                }
            }
            "character move" => {
                let body::Move {
                    character,
                    zone,
                    position,
                    heading,
                    world,
                    by_id,
                    ..
                } = body(line, command)?;
                Self::CharacterMove {
                    character,
                    zone,
                    position,
                    heading,
                    world,
                    by_id,
                }
            }
            "character restore" => {
                let body::Restore {
                    character,
                    slot,
                    world,
                    by_id,
                    ..
                } = body(line, command)?;
                Self::CharacterRestore {
                    character,
                    slot,
                    world,
                    by_id,
                }
            }
            "clan" => {
                let body::Clan { action, world, .. } = body(line, command)?;
                Self::Clan { action, world }
            }
            "mail purge" => {
                let body::MailPurge { world, .. } = body(line, command)?;
                Self::MailPurge { world }
            }
            unknown => {
                if let Some(parsed) = crate::admin::moderation::Request::parse(line, unknown) {
                    return parsed.map(Self::Moderation).map_err(|()| ParseError::Invalid {
                        command: unknown.to_owned(),
                    });
                }
                let shown: String = unknown
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(MAX_COMMAND_ECHO)
                    .collect();
                return Err(ParseError::Unknown(shown));
            }
        })
    }

    /// Encodes the request as one line, newline included, into a zeroizing buffer allocated
    /// once for [`MAX_REQUEST_BYTES`]; a longer request is refused.
    pub fn encode(&self) -> Result<Zeroizing<Vec<u8>>, serde_json::Error> {
        use io::Write as _;
        let mut line = Zeroizing::new(Vec::with_capacity(MAX_REQUEST_BYTES));
        let mut writer = Bounded(&mut line);
        serde_json::to_writer(&mut writer, self)?;
        writer.write_all(b"\n").map_err(serde_json::Error::io)?;
        Ok(line)
    }

    /// The command and its target, for the audit log; never a password.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Status {} => "status".to_owned(),
            Self::Reload {} => "reload".to_owned(),
            Self::Shutdown { countdown_secs } => format!("shutdown countdown_secs={countdown_secs:?}"),
            Self::ReloadNotices {} => "reload-notices".to_owned(),
            Self::Notice { .. } => "notice".to_owned(),
            Self::WarOpen { war, minutes, world } => {
                format!("war open {war} minutes={minutes:?} world={world:?}")
            }
            Self::WarClose { war, world } => format!("war close {war} world={world:?}"),
            Self::WarList { world } => format!("war list world={world:?}"),
            Self::WorldStatus { world, status } => format!("world status {world} {}", status.as_str()),
            Self::Mall {
                account, adjustment, ..
            } => format!("mall {account:?} {adjustment:?}"),
            Self::Clan { action, world } => format!("clan {action:?} world={world}"),
            Self::MailPurge { world } => format!("mail purge world={world}"),
            Self::Moderation(request) => request.describe(),
            Self::AccountCreate { name, .. } => format!("account create {name:?}"),
            Self::AccountSetPassword { name, .. } => format!("account set-password {name:?}"),
            Self::AccountBan { name, until, reason } => {
                format!("account ban {name:?} until={until:?} reason={reason:?}")
            }
            Self::AccountUnban { name } => format!("account unban {name:?}"),
            Self::AccountSetGm { name, level } => format!("account set-gm {name:?} {level}"),
            Self::CharacterRename {
                character,
                new_name,
                world,
                by_id,
            } => format!("character rename {character:?} {new_name:?} world={world:?} by_id={by_id}"),
            Self::CharacterMove {
                character,
                zone,
                position,
                heading,
                world,
                by_id,
            } => format!(
                "character move {character:?} zone={zone} position={position:?} heading={heading:?} world={world:?} by_id={by_id}"
            ),
            Self::CharacterRestore {
                character,
                slot,
                world,
                by_id,
            } => format!("character restore {character:?} slot={slot:?} world={world:?} by_id={by_id}"),
        }
    }
}

/// The answer to one request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Response {
    pub ok: bool,
    /// What the command printed (the same text the offline command prints).
    #[serde(default)]
    pub output: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<StatusReport>,
}

impl Response {
    #[must_use]
    pub fn output(output: String) -> Self {
        Self {
            ok: true,
            output,
            error: None,
            status: None,
        }
    }

    #[must_use]
    pub fn status(report: StatusReport) -> Self {
        Self {
            ok: true,
            output: format!("{report}\n"),
            error: None,
            status: Some(report),
        }
    }

    #[must_use]
    pub fn error(error: impl fmt::Display) -> Self {
        Self {
            ok: false,
            output: String::new(),
            error: Some(error.to_string()),
            status: None,
        }
    }

    /// Encodes the response as one line, newline included.
    pub fn encode(&self) -> Vec<u8> {
        let mut line = serde_json::to_vec(self).unwrap_or_else(|_| {
            br#"{"ok":false,"error":"the server could not encode its response"}"#.to_vec()
        });
        line.push(b'\n');
        line
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_round_trip_and_unknown_or_later_commands_are_refused() {
        let request = Request::AccountSetPassword {
            name: "alice".into(),
            password: Password::new(Zeroizing::new("Sentinel password 1".into())),
        };
        let line = request.encode().unwrap();
        assert_eq!(line.last(), Some(&b'\n'));
        // The password travels as hex, never as plain text.
        assert!(!String::from_utf8_lossy(&line).contains("Sentinel"));
        assert_eq!(line.capacity(), MAX_REQUEST_BYTES, "encoded without reallocating");
        let parsed = Request::parse(line.strip_suffix(b"\n").unwrap()).unwrap();
        assert!(matches!(&parsed, Request::AccountSetPassword { name, password }
            if name == "alice" && password.0.as_str() == "Sentinel password 1"));
        assert!(!format!("{parsed:?}").contains("Sentinel"));
        assert!(!parsed.describe().contains("Sentinel"));

        for command in ["mall grant", "account list"] {
            let line = format!(r#"{{"command":{command:?}}}"#);
            assert_eq!(
                Request::parse(line.as_bytes()).unwrap_err(),
                ParseError::Unknown(command.to_owned())
            );
        }
        assert_eq!(Request::parse(b"not json").unwrap_err(), ParseError::Malformed);
        assert_eq!(Request::parse(b"[1,2]").unwrap_err(), ParseError::Malformed);
        let invalid = Request::parse(br#"{"command":"account create","name":"a","password":["Sentinel"]}"#)
            .unwrap_err();
        assert!(!invalid.to_string().contains("Sentinel"), "{invalid}");
        // A plain-text, escaped (which the parser would copy), odd-length or non-UTF-8 password
        // is refused.
        for password in [r#""Sentinel""#, r#""AB""#, r#""616""#, r#""ff""#, r#""4A""#] {
            let line = format!(r#"{{"command":"account create","name":"a","password":{password}}}"#);
            assert_eq!(
                Request::parse(line.as_bytes()).unwrap_err(),
                ParseError::Invalid {
                    command: "account create".into()
                },
                "{password}"
            );
        }
        assert!(matches!(
            Request::parse(br#"{"name":"a","password":"6869","command":"account set-password"}"#),
            Ok(Request::AccountSetPassword { password, .. }) if password.0.as_str() == "hi"
        ));
        let huge = Request::AccountCreate {
            name: "a".into(),
            password: Password::new(Zeroizing::new("x".repeat(MAX_REQUEST_BYTES))),
        };
        assert!(
            huge.encode().is_err(),
            "an oversized request is refused, not grown"
        );
        assert!(
            Request::parse(br#"{"command":"status","extra":1}"#).is_err(),
            "unknown fields are refused"
        );
        let reload = Request::Reload {}.encode().unwrap();
        assert!(matches!(Request::parse(&reload), Ok(Request::Reload {})));
        assert!(matches!(
            Request::parse(br#"{"command":"reload","extra":1}"#),
            Err(ParseError::Invalid { .. })
        ));
        assert!(Request::parse(br#"{"command":"reload""#).is_err());
        assert!(matches!(
            Request::parse(br#"{"command":"character move","character":"A","zone":1,"position":[1,2,3]}"#),
            Ok(Request::CharacterMove {
                zone: 1,
                by_id: false,
                ..
            })
        ));
    }

    /// SRV-031: the status socket's protocol carries `status`, `notice`, `reload-notices`,
    /// `war open | close | list` and `mall grant | take | set`, each as one line that parses back
    /// to the same request; `status` is answered with the report and the line the command prints.
    #[test]
    fn srv_031_status_socket_requests_cover_status_notice_war_and_mall_and_status_answers_the_numbers() {
        use cs_storage::mall::Adjustment;

        use crate::ops::status::{QueueReport, StorageReport, TickReport};

        let mall = |adjustment| Request::Mall {
            account: "alice".into(),
            adjustment: Some(adjustment),
            reason: Some("event prize".into()),
        };
        let requests = [
            (Request::Status {}, "status"),
            (
                Request::Notice {
                    text: "Repairs at noon".into(),
                },
                "notice",
            ),
            (Request::ReloadNotices {}, "reload-notices"),
            (Request::Shutdown { countdown_secs: None }, "shutdown"),
            (
                Request::Shutdown {
                    countdown_secs: Some(30),
                },
                "shutdown",
            ),
            (
                Request::WarOpen {
                    war: 3,
                    minutes: None,
                    world: Some(1),
                },
                "war open",
            ),
            (Request::WarClose { war: 3, world: None }, "war close"),
            (Request::WarList { world: Some(1) }, "war list"),
            (mall(Adjustment::Grant(500)), "mall"),
            (mall(Adjustment::Take(20)), "mall"),
            (mall(Adjustment::Set(0)), "mall"),
        ];
        // The `command` tag a request line carries on the wire.
        let tag = |line: &[u8]| {
            let value: serde_json::Value = serde_json::from_slice(line).unwrap();
            value["command"].as_str().unwrap().to_owned()
        };
        let mut lines = Vec::new();
        for (request, command) in requests {
            let line = request.encode().unwrap();
            // One request is one line.
            assert_eq!(line.iter().filter(|&&byte| byte == b'\n').count(), 1);
            assert_eq!(line.last(), Some(&b'\n'));
            assert_eq!(tag(&line), command);
            assert!(request.describe().starts_with(command));
            let parsed = Request::parse(line.strip_suffix(b"\n").unwrap()).unwrap();
            assert!(parsed.describe().starts_with(command));
            assert_eq!(parsed.encode().unwrap(), line);
            lines.push(line);
        }
        // The three mall adjustments, and the two shutdowns, are different requests.
        lines.dedup();
        assert_eq!(lines.len(), 11);
        assert!(matches!(
            Request::parse(br#"{"command":"shutdown"}"#),
            Ok(Request::Shutdown { countdown_secs: None })
        ));
        for line in [
            &br#"{"command":"shutdown","countdown_secs":-1}"#[..],
            br#"{"command":"shutdown","countdown_secs":"30s"}"#,
            br#"{"command":"shutdown","now":true}"#,
        ] {
            assert!(
                matches!(Request::parse(line), Err(ParseError::Invalid { .. })),
                "{}",
                String::from_utf8_lossy(line)
            );
        }

        let report = StatusReport {
            uptime_secs: 5,
            shutting_down: false,
            connections: 2,
            by_state: Vec::new(),
            worlds: Vec::new(),
            tick: TickReport {
                mean_ms: Some(0.5),
                worst_ms: Some(2.0),
            },
            queues: QueueReport {
                outbound_total: 1,
                outbound_max: 1,
                zone_commands: None,
            },
            storage: StorageReport {
                queued: 0,
                capacity: 1024,
                retries: 0,
            },
            log_dropped_lines: 0,
        };
        let response = Response::status(report.clone());
        assert!(response.ok);
        // `cs-server status` prints the same numbers the periodic log line carries (SRV-030).
        assert_eq!(response.output, format!("{report}\n"));
        let line = response.encode();
        assert_eq!(line.last(), Some(&b'\n'));
        let decoded: Response = serde_json::from_slice(&line).unwrap();
        assert_eq!(decoded.status, Some(report));
        let refused: Response = serde_json::from_slice(&Response::error("no such war").encode()).unwrap();
        assert_eq!(
            (refused.ok, refused.error.as_deref()),
            (false, Some("no such war"))
        );
    }

    /// SRV-031 (Q-1695): `world status` carries a world ID and one of `open`, `locked` and
    /// `maintenance`, round trips as one line, and describes itself for the audit line; another
    /// status, a world ID out of range or a missing or extra field is refused.
    #[test]
    fn srv_031_world_status_requests_carry_a_world_and_one_of_three_statuses() {
        use crate::config::WorldStatus;

        for (status, name) in [
            (WorldStatus::Open, "open"),
            (WorldStatus::Locked, "locked"),
            (WorldStatus::Maintenance, "maintenance"),
        ] {
            let request = Request::WorldStatus { world: 1, status };
            let line = request.encode().unwrap();
            assert_eq!(
                String::from_utf8_lossy(&line),
                format!("{{\"command\":\"world status\",\"world\":1,\"status\":\"{name}\"}}\n")
            );
            let parsed = Request::parse(line.strip_suffix(b"\n").unwrap()).unwrap();
            assert!(matches!(parsed, Request::WorldStatus { world: 1, status: parsed } if parsed == status));
            assert_eq!(parsed.describe(), format!("world status 1 {name}"));
        }
        for line in [
            r#"{"command":"world status","world":1,"status":"closed"}"#,
            r#"{"command":"world status","world":1,"status":"Maintenance"}"#,
            r#"{"command":"world status","world":65536,"status":"open"}"#,
            r#"{"command":"world status","world":-1,"status":"open"}"#,
            r#"{"command":"world status","status":"open"}"#,
            r#"{"command":"world status","world":1}"#,
            r#"{"command":"world status","world":1,"status":"open","reason":"x"}"#,
        ] {
            assert_eq!(
                Request::parse(line.as_bytes()).unwrap_err(),
                ParseError::Invalid {
                    command: "world status".into()
                },
                "{line}"
            );
        }
    }

    #[test]
    fn world_requests_use_strict_fields() {
        let requests = [
            Request::Notice {
                text: "Repairs begin at noon".into(),
            },
            Request::ReloadNotices {},
            Request::WarOpen {
                war: 7,
                minutes: Some(12),
                world: None,
            },
            Request::WarClose {
                war: 7,
                world: Some(2),
            },
            Request::WarList { world: None },
        ];
        for request in requests {
            let encoded = request.encode().unwrap();
            let parsed = Request::parse(&encoded).unwrap();
            assert_eq!(parsed.encode().unwrap(), encoded);
        }
        for (line, command) in [
            (r#"{"command":"notice"}"#, "notice"),
            (
                r#"{"command":"reload-notices","path":"elsewhere"}"#,
                "reload-notices",
            ),
            (r#"{"command":"war open","war":65536}"#, "war open"),
            (r#"{"command":"war close","war":7,"minutes":1}"#, "war close"),
            (r#"{"command":"war list","world":"all"}"#, "war list"),
        ] {
            assert_eq!(
                Request::parse(line.as_bytes()).unwrap_err(),
                ParseError::Invalid {
                    command: command.into()
                }
            );
        }
    }
}
