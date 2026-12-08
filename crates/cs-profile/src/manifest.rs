//! The profile manifest `profile/profile.toml` (02-architecture §5.1).

use crate::api::{ApiVersion, PROFILE_API};
use crate::error::{Problem, ProblemKind};
use crate::schema::{RESERVED_GROUPS, is_valid_segment};
use crate::value::toml_kind;
use cs_formats::table::ids;

/// Asset ID of the manifest.
pub const MANIFEST_ID: &str = "profile/profile.toml";
/// Longest profile name, in bytes.
pub const MAX_PROFILE_NAME_LEN: usize = 64;

const TOP_KEYS: &[&str] = &["name", "version", "profile_api", "parts"];
const PART_KEYS: &[&str] = &["values", "tables", "rules"];

/// A parsed, checked profile manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// The profile's name, `[a-z0-9][a-z0-9_-]*`. For logs and display only: engine code MUST NOT branch on
    /// it (ARCH-042).
    pub name: String,
    /// The profile's version (semver).
    pub version: semver::Version,
    /// The profile API version the profile targets (ARCH-043).
    pub profile_api: ApiVersion,
    /// Which optional parts the profile has.
    pub parts: Parts,
}

/// The optional parts a profile declares in `[parts]`. Each list is sorted and unique.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parts {
    /// Value-file groups. The `quests_party` group covers both `profile/quests_party.toml` and
    /// `profile/world/quests_party.toml`. Each supplies its own keys and can be omitted to use their defaults.
    pub values: Vec<String>,
    /// Table schema files `profile/tables/<name>.schema.toml`, by table name.
    pub tables: Vec<String>,
    /// Declared rule names (ARCH-051). Bindings come from the scripts' exports (ARCH-055).
    pub rules: Vec<String>,
}

/// Whether `name` is a valid profile name: `[a-z0-9][a-z0-9_-]*`, at most 64 bytes.
#[must_use]
pub fn is_valid_profile_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    matches!(bytes.next(), Some(b'a'..=b'z' | b'0'..=b'9'))
        && name.len() <= MAX_PROFILE_NAME_LEN
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

fn is_value_group(name: &str) -> bool {
    is_valid_segment(name) && !RESERVED_GROUPS.contains(&name)
}

/// Whether `name` is a valid rule name: `[a-z_][a-z0-9_]*`, at most 64 bytes.
#[must_use]
pub fn is_valid_rule_name(name: &str) -> bool {
    ids::is_valid_column_name(name)
}

impl Manifest {
    /// Parses and checks a manifest. The profile API version is checked first: a profile this engine does
    /// not load gets that one problem only, since the rest of its manifest may follow another API.
    ///
    /// # Errors
    /// Every problem found, each naming `profile/profile.toml` and the key.
    pub fn parse(bytes: &[u8]) -> Result<Manifest, Vec<Problem>> {
        let f = MANIFEST_ID;
        let text = std::str::from_utf8(bytes)
            .map_err(|e| vec![Problem::file(f, ProblemKind::Syntax(format!("not UTF-8: {e}")))])?;
        let doc: toml::Table =
            toml::from_str(text).map_err(|e| vec![Problem::file(f, ProblemKind::Syntax(e.to_string()))])?;
        let mut problems = Vec::new();

        let profile_api = match doc.get("profile_api") {
            None => {
                problems.push(Problem::key(f, "profile_api", ProblemKind::MissingKey));
                None
            }
            Some(toml::Value::String(s)) => match ApiVersion::parse(s) {
                Ok(v) => {
                    if let Err(e) = PROFILE_API.check_profile(v) {
                        return Err(vec![Problem::key(f, "profile_api", ProblemKind::ApiVersion(e))]);
                    }
                    Some(v)
                }
                Err(e) => {
                    problems.push(Problem::key(f, "profile_api", ProblemKind::ApiVersion(e)));
                    None
                }
            },
            Some(other) => {
                problems.push(Problem::key(
                    f,
                    "profile_api",
                    ProblemKind::Invalid(format!(
                        "wrong type: expected a string \"major.minor\" such as \"{PROFILE_API}\", found {}",
                        toml_kind(other)
                    )),
                ));
                None
            }
        };

        for k in doc.keys().filter(|k| !TOP_KEYS.contains(&k.as_str())) {
            problems.push(Problem::key(
                f,
                k,
                ProblemKind::UnknownKey(
                    "the manifest's keys are `name`, `version`, `profile_api` and `[parts]`".to_owned(),
                ),
            ));
        }

        let name = string_key(&doc, "name", &mut problems).and_then(|s| {
            if is_valid_profile_name(s) {
                Some(s.to_owned())
            } else {
                problems.push(Problem::key(
                    f,
                    "name",
                    ProblemKind::Invalid(format!(
                        "\"{s}\" is not a valid profile name: use `[a-z0-9][a-z0-9_-]*`, at most \
                         {MAX_PROFILE_NAME_LEN} bytes"
                    )),
                ));
                None
            }
        });
        let version = string_key(&doc, "version", &mut problems).and_then(|s| {
            semver::Version::parse(s)
                .map_err(|e| {
                    problems.push(Problem::key(
                        f,
                        "version",
                        ProblemKind::Invalid(format!("\"{s}\" is not a semantic version: {e}")),
                    ));
                })
                .ok()
        });

        let mut parts = Parts::default();
        match doc.get("parts") {
            None => {}
            Some(toml::Value::Table(t)) => {
                for k in t.keys().filter(|k| !PART_KEYS.contains(&k.as_str())) {
                    problems.push(Problem::key(
                        f,
                        &format!("parts.{k}"),
                        ProblemKind::UnknownKey("the parts are `values`, `tables` and `rules`".to_owned()),
                    ));
                }
                parts.values = name_list(t, "values", is_value_group, "a value-file group", &mut problems);
                parts.tables = name_list(
                    t,
                    "tables",
                    ids::is_valid_table_name,
                    "a table name",
                    &mut problems,
                );
                parts.rules = name_list(t, "rules", is_valid_rule_name, "a rule name", &mut problems);
            }
            Some(other) => problems.push(Problem::key(
                f,
                "parts",
                ProblemKind::Invalid(format!(
                    "wrong type: expected a table, found {}",
                    toml_kind(other)
                )),
            )),
        }

        match (name, version, profile_api) {
            (Some(name), Some(version), Some(profile_api)) if problems.is_empty() => Ok(Manifest {
                name,
                version,
                profile_api,
                parts,
            }),
            _ => Err(problems),
        }
    }
}

fn string_key<'a>(doc: &'a toml::Table, key: &str, problems: &mut Vec<Problem>) -> Option<&'a str> {
    match doc.get(key) {
        None => {
            problems.push(Problem::key(MANIFEST_ID, key, ProblemKind::MissingKey));
            None
        }
        Some(toml::Value::String(s)) => Some(s),
        Some(other) => {
            problems.push(Problem::key(
                MANIFEST_ID,
                key,
                ProblemKind::Invalid(format!(
                    "wrong type: expected a string, found {}",
                    toml_kind(other)
                )),
            ));
            None
        }
    }
}

fn name_list(
    t: &toml::Table,
    key: &str,
    valid: fn(&str) -> bool,
    what: &str,
    problems: &mut Vec<Problem>,
) -> Vec<String> {
    let at = format!("parts.{key}");
    let Some(v) = t.get(key) else {
        return Vec::new();
    };
    let Some(items) = v.as_array() else {
        problems.push(Problem::key(
            MANIFEST_ID,
            &at,
            ProblemKind::Invalid(format!(
                "wrong type: expected an array of strings, found {}",
                toml_kind(v)
            )),
        ));
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let problem = match item.as_str() {
            None => format!(
                "item {i}: wrong type: expected a string, found {}",
                toml_kind(item)
            ),
            Some(s) if !valid(s) => format!("item {i}: \"{s}\" is not {what}"),
            Some(s) if out.iter().any(|o| o == s) => format!("item {i}: \"{s}\" is listed twice"),
            Some(s) => {
                out.push(s.to_owned());
                continue;
            }
        };
        problems.push(Problem::key(MANIFEST_ID, &at, ProblemKind::Invalid(problem)));
    }
    out.sort();
    out
}
