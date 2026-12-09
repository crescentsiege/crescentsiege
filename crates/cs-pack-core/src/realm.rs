//! Realm configuration, identity and transport policy for `.csrealm` TOML files.

use std::{
    collections::HashSet,
    fmt,
    fs::File,
    io,
    net::IpAddr,
    num::NonZeroU16,
    path::{Path, PathBuf},
    str::{self, FromStr},
};

use serde::{Deserialize, Deserializer, Serialize};
use url::{Host, Url};

use crate::{
    files::read_limited,
    shown,
    signing::{KeyId, SigningError, TrustedKey, decode_base64},
    text::deserialize_parsed,
};

pub const MAX_REALM_FILE_BYTES: usize = 64 * 1024;
const MAX_TLS_PINS: usize = 16;

macro_rules! identifier {
    ($(#[$doc:meta])* $name:ident, $field:literal, $min:expr, $max:expr) => {
        $(#[$doc])*
        #[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);

        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = IdentifierError;

            fn from_str(value: &str) -> Result<Self, Self::Err> {
                if !($min..=$max).contains(&value.len()) ||
                    !value.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'))
                {
                    return Err(IdentifierError { field: $field, min: $min, max: $max });
                }
                Ok(Self(value.to_owned()))
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                deserialize_parsed(deserializer, $field)
            }
        }
    };
}

identifier!(
    /// A stable realm ID of 3 through 40 lowercase ASCII letters, digits or hyphens.
    RealmId,
    "realm ID",
    3,
    40
);
identifier!(
    /// A nonempty channel name using lowercase ASCII letters, digits or hyphens.
    Channel,
    "channel name",
    1,
    usize::MAX
);

impl Default for Channel {
    fn default() -> Self {
        Self("live".into())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("invalid {field}: expected {min}..={max} lowercase ASCII letters, digits or hyphens")]
pub struct IdentifierError {
    field: &'static str,
    min: usize,
    max: usize,
}

/// The host and nonzero port of a realm's login server.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Login {
    pub host: Host<String>,
    pub port: NonZeroU16,
}

/// A client-build host and its signing keys.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BuildHost {
    url: Url,
    keys: Vec<TrustedKey>,
}

impl BuildHost {
    /// Parse a build URL and a TOML array of keys, as used by the launcher's
    /// compile-time configuration. Applies the same checks as a realm file.
    pub fn from_toml(url: &str, keys: &str, allow_insecure: bool) -> Result<Self, RealmError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct BuildKeys {
            build_keys: Vec<KeyToml>,
        }

        let raw: BuildKeys = toml::from_str(&format!("build_keys = {keys}")).map_err(Box::new)?;
        Self::from_raw(url, raw.build_keys, allow_insecure)
    }

    fn from_raw(url: &str, raw: Vec<KeyToml>, allow_insecure: bool) -> Result<Self, RealmError> {
        Ok(Self {
            url: base_url("build_url", url, allow_insecure)?,
            keys: keys("build_keys", raw)?,
        })
    }

    pub fn url(&self) -> &Url {
        &self.url
    }

    pub fn keys(&self) -> &[TrustedKey] {
        &self.keys
    }
}

/// Parsed realm configuration. Content and client-build keys have separate trust lists.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Realm {
    id: RealmId,
    name: String,
    content_url: Url,
    content_keys: Vec<TrustedKey>,
    build_host: Option<BuildHost>,
    login: Login,
    tls_pins: Vec<[u8; 32]>,
    channel: Channel,
    website: Option<Url>,
    support: Option<Url>,
    crash_url: Option<Url>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RealmToml {
    id: RealmId,
    name: String,
    content_url: String,
    content_keys: Vec<KeyToml>,
    build_url: Option<String>,
    build_keys: Option<Vec<KeyToml>>,
    login: LoginToml,
    #[serde(default)]
    tls_pins: Vec<toml::Value>,
    #[serde(default)]
    channel: Channel,
    website: Option<String>,
    support: Option<String>,
    crash_url: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct KeyToml {
    id: KeyId,
    key: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LoginToml {
    host: String,
    port: NonZeroU16,
}

impl Realm {
    /// Read at most one byte past the realm-file limit and parse the file.
    pub fn read(path: impl AsRef<Path>, allow_insecure: bool) -> Result<Self, RealmError> {
        let path = path.as_ref();
        let mut bytes = Vec::new();
        read_limited(File::open(path)?, MAX_REALM_FILE_BYTES as u64, &mut bytes)?;
        Self::parse_with_path(&bytes, allow_insecure, Some(path))
    }

    /// Parse strict UTF-8 TOML. When explicitly enabled, remote HTTP base URLs are allowed.
    /// Errors that include a filename use `<realm-id>.csrealm` when parsing bytes.
    pub fn parse(bytes: &[u8], allow_insecure: bool) -> Result<Self, RealmError> {
        Self::parse_with_path(bytes, allow_insecure, None)
    }

    fn parse_with_path(bytes: &[u8], allow_insecure: bool, path: Option<&Path>) -> Result<Self, RealmError> {
        if bytes.len() > MAX_REALM_FILE_BYTES {
            return Err(RealmError::TooLarge(bytes.len()));
        }
        let source = str::from_utf8(bytes)?;
        let raw: RealmToml = toml::from_str(source).map_err(Box::new)?;
        if raw.name.trim().is_empty() {
            return Err(RealmError::EmptyName);
        }
        let host = match raw.login.host.parse::<IpAddr>() {
            Ok(IpAddr::V4(ip)) => Host::Ipv4(ip),
            Ok(IpAddr::V6(ip)) => Host::Ipv6(ip),
            Err(_) => Host::parse(&raw.login.host).map_err(RealmError::LoginHost)?,
        };
        let tls_pins = tls_pins(&raw.tls_pins, &raw.id, path)?;
        let build_host = match (raw.build_url, raw.build_keys) {
            (Some(url), Some(keys)) => Some(BuildHost::from_raw(&url, keys, allow_insecure)?),
            (None, None) => None,
            (url, _) => {
                return Err(RealmError::MissingBuildField {
                    file: realm_file(&raw.id, path),
                    field: if url.is_some() { "build_keys" } else { "build_url" },
                });
            }
        };

        Ok(Self {
            id: raw.id,
            name: raw.name,
            content_url: base_url("content_url", &raw.content_url, allow_insecure)?,
            content_keys: keys("content_keys", raw.content_keys)?,
            build_host,
            login: Login {
                host,
                port: raw.login.port,
            },
            tls_pins,
            channel: raw.channel,
            website: raw
                .website
                .as_deref()
                .map(|value| web_url("website", value))
                .transpose()?,
            support: raw
                .support
                .as_deref()
                .map(|value| web_url("support", value))
                .transpose()?,
            crash_url: raw
                .crash_url
                .as_deref()
                .map(|value| crash_url(value, allow_insecure))
                .transpose()?,
        })
    }

    pub fn id(&self) -> &RealmId {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn content_url(&self) -> &Url {
        &self.content_url
    }

    /// The host configured by this file, if it supplies its own build pair.
    pub fn build_host(&self) -> Option<&BuildHost> {
        self.build_host.as_ref()
    }

    pub fn build_url(&self) -> Option<&Url> {
        self.build_host().map(BuildHost::url)
    }

    pub fn content_keys(&self) -> &[TrustedKey] {
        &self.content_keys
    }

    pub fn build_keys(&self) -> Option<&[TrustedKey]> {
        self.build_host().map(BuildHost::keys)
    }

    pub fn login(&self) -> &Login {
        &self.login
    }

    /// SHA-256 hashes of the DER SubjectPublicKeyInfo of accepted server leaf certificates.
    /// An empty slice indicates platform root verification.
    pub fn tls_pins(&self) -> &[[u8; 32]] {
        &self.tls_pins
    }

    pub fn channel(&self) -> &Channel {
        &self.channel
    }

    /// Select another release channel without changing the realm identity or trust keys.
    #[must_use]
    pub fn with_channel(mut self, channel: Channel) -> Self {
        self.channel = channel;
        self
    }

    pub fn website(&self) -> Option<&Url> {
        self.website.as_ref()
    }

    pub fn support(&self) -> Option<&Url> {
        self.support.as_ref()
    }

    pub fn crash_url(&self) -> Option<&Url> {
        self.crash_url.as_ref()
    }
}

fn web_url(field: &'static str, value: &str) -> Result<Url, RealmError> {
    let url = Url::parse(value).map_err(|source| RealmError::UrlParse { field, source })?;
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
        return Err(RealmError::InvalidUrl {
            field,
            reason: "expected an absolute HTTP or HTTPS URL",
        });
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(RealmError::InvalidUrl {
            field,
            reason: "credentials are forbidden",
        });
    }
    Ok(url)
}

fn base_url(field: &'static str, value: &str, allow_insecure: bool) -> Result<Url, RealmError> {
    let url = web_url(field, value)?;
    if url.query().is_some() || url.fragment().is_some() {
        return Err(RealmError::InvalidUrl {
            field,
            reason: "a base URL must have no query or fragment",
        });
    }
    if url.scheme() == "http" && !allow_insecure && !is_loopback(&url) {
        return Err(RealmError::InsecureUrl(field));
    }
    Ok(url)
}

/// PKG-002 as for the other realm URLs (Q-899): HTTPS, or plain HTTP to a loopback host in any mode, or to any
/// host under the launcher's explicit developer flag.
fn crash_url(value: &str, allow_insecure: bool) -> Result<Url, RealmError> {
    let url = web_url("crash_url", value)?;
    if url.scheme() == "https" || allow_insecure || is_loopback(&url) {
        return Ok(url);
    }
    Err(RealmError::InvalidUrl {
        field: "crash_url",
        reason: "requires HTTPS, except on a loopback host or under the developer flag",
    })
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => matches!(name, "localhost" | "localhost."),
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback() || ip.to_ipv4_mapped().is_some_and(|ip| ip.is_loopback()),
        None => false,
    }
}

fn keys(field: &'static str, raw: Vec<KeyToml>) -> Result<Vec<TrustedKey>, RealmError> {
    let mut ids = HashSet::new();
    raw.into_iter()
        .map(|entry| {
            let key = decode_base64(&entry.key)
                .and_then(TrustedKey::from_bytes)
                .map_err(|source| RealmError::PublicKey {
                    field,
                    id: entry.id.clone(),
                    source,
                })?;
            if key.id() != &entry.id {
                return Err(RealmError::KeyIdMismatch {
                    field,
                    declared: entry.id,
                    derived: key.id().clone(),
                });
            }
            if !ids.insert(entry.id.clone()) {
                return Err(RealmError::DuplicateKey { field, id: entry.id });
            }
            Ok(key)
        })
        .collect()
}

fn realm_file(id: &RealmId, path: Option<&Path>) -> PathBuf {
    path.map_or_else(|| PathBuf::from(format!("{id}.csrealm")), Path::to_path_buf)
}

fn tls_pins(raw: &[toml::Value], id: &RealmId, path: Option<&Path>) -> Result<Vec<[u8; 32]>, RealmError> {
    let file = || realm_file(id, path);
    if raw.len() > MAX_TLS_PINS {
        return Err(RealmError::TooManyTlsPins {
            file: file(),
            count: raw.len(),
        });
    }

    raw.iter()
        .enumerate()
        .map(|(index, pin)| {
            let invalid = |reason| RealmError::TlsPin {
                file: file(),
                index,
                reason,
            };
            let encoded = pin
                .as_str()
                .ok_or_else(|| invalid("expected a base64 string".into()))?;
            decode_base64(encoded).map_err(|error| invalid(error.to_string()))
        })
        .collect()
}

/// A realm file failed to load or validate.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RealmError {
    #[error("realm file is {0} bytes, exceeding 65536 bytes")]
    TooLarge(usize),
    #[error("realm file I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("realm file is not UTF-8: {0}")]
    Utf8(#[from] str::Utf8Error),
    #[error("invalid realm TOML: {0}")]
    Toml(#[from] Box<toml::de::Error>),
    #[error("realm name must not be empty")]
    EmptyName,
    #[error("invalid login.host: {0}")]
    LoginHost(#[source] url::ParseError),
    #[error("realm file {file}: missing {field}; build_url and build_keys must appear together", file = shown(.file))]
    MissingBuildField { file: PathBuf, field: &'static str },
    #[error("realm file {file}: invalid tls_pins[{index}]: {reason}", file = shown(.file))]
    TlsPin {
        file: PathBuf,
        index: usize,
        reason: String,
    },
    #[error("realm file {file}: tls_pins has {count} entries, exceeding {MAX_TLS_PINS}", file = shown(.file))]
    TooManyTlsPins { file: PathBuf, count: usize },
    #[error("invalid {field}: {source}")]
    UrlParse {
        field: &'static str,
        source: url::ParseError,
    },
    #[error("invalid {field}: {reason}")]
    InvalidUrl {
        field: &'static str,
        reason: &'static str,
    },
    #[error("{0} requires HTTPS outside localhost or loopback")]
    InsecureUrl(&'static str),
    #[error("invalid {field} public key {id}: {source}")]
    PublicKey {
        field: &'static str,
        id: KeyId,
        source: SigningError,
    },
    #[error("{field} key ID {declared} does not match the public key ID {derived}")]
    KeyIdMismatch {
        field: &'static str,
        declared: KeyId,
        derived: KeyId,
    },
    #[error("duplicate {field} key ID {id}")]
    DuplicateKey { field: &'static str, id: KeyId },
}
