//! Font roles, localization and player-text defaults (STR-004, STR-020, STR-030, STR-031).

pub use cs_formats::font::roles::{self, FontRoles};
use cs_formats::{
    strings::{
        self,
        player::{NameCharacters, NameFilterCase, NameRule, Script, TextLimits},
    },
    table::{ColumnDef, ScalarType, Schema, Table, Value},
};

use crate::{
    DeclareError, EngineTables, Entry, LoadError, Problem, ProblemKind, Profile, ProfileSchema,
    ProfileSource, ProfileValue, RegisterError, SourceError, ValueType,
};

pub const DEFAULT_LANGUAGE: &str = "strings.default_language";
pub use cs_formats::strings::player::{NameFilter, NameUse};

pub const NAME_FILTER: &str = "name_filter";
pub const CHAT_FILTER: &str = "chat_filter";
const NAME_USES: [NameUse; 4] = [
    NameUse::Character,
    NameUse::Clan,
    NameUse::Room,
    NameUse::Familiar,
];
const STRINGS_FILE: &str = "profile/strings.toml";
const MAX_LIMIT: i64 = 65_536;
const NAME_PREFIX: &str = "strings.name";
const NAME_SCRIPTS: &str = "strings.name.scripts";
const NAME_CHARACTERS: &str = "strings.name.chars";

#[derive(Debug, Clone, Copy)]
pub enum TextField {
    Chat,
    Notes,
}

impl TextField {
    fn settings(self) -> (&'static str, i64, bool) {
        match self {
            Self::Chat => ("strings.chat", 512, false),
            Self::Notes => ("strings.notes", 4096, true),
        }
    }

    pub fn limits(self, profile: &Profile) -> TextLimits {
        let (prefix, max, line_breaks) = self.settings();
        TextLimits {
            max_bytes: limit(profile, prefix, "max_bytes", max),
            max_graphemes: limit(profile, prefix, "max_graphemes", max),
            allow_line_breaks: profile
                .bool(&format!("{prefix}.allow_line_breaks"))
                .unwrap_or(line_breaks),
        }
    }
}

fn limit(profile: &Profile, prefix: &str, key: &str, default: i64) -> usize {
    profile
        .int(&format!("{prefix}.{key}"))
        .and_then(|value| usize::try_from(value).ok())
        .unwrap_or(default as usize)
}

/// Registers this module's profile entries (ARCH-040).
pub fn register_profile(schema: &mut ProfileSchema) -> Result<(), RegisterError> {
    schema.register(Entry::constant(
        DEFAULT_LANGUAGE,
        ValueType::string(strings::MAX_LANGUAGE_BYTES as u32),
        strings::DEFAULT_LANGUAGE,
        "Release default BCP 47 language.",
    ))?;
    for (field, default) in [
        ("min_bytes", 1),
        ("max_bytes", 20),
        ("min_graphemes", 1),
        ("max_graphemes", 20),
    ] {
        schema.register(Entry::constant(
            &format!("{NAME_PREFIX}.{field}"),
            ValueType::int(1, MAX_LIMIT),
            default,
            "Character name length limit.",
        ))?;
    }
    for field in [TextField::Chat, TextField::Notes] {
        let (prefix, max, breaks) = field.settings();
        for key in ["max_bytes", "max_graphemes"] {
            schema.register(Entry::constant(
                &format!("{prefix}.{key}"),
                ValueType::int(0, MAX_LIMIT),
                max,
                "Player text length limit.",
            ))?;
        }
        schema.register(Entry::switch(
            &format!("{prefix}.allow_line_breaks"),
            ValueType::Bool,
            breaks,
            "Allow line breaks in this field.",
        ))?;
    }
    let uses = NAME_USES.map(NameUse::as_str);
    for entry in [
        Entry::switch(
            "strings.name_filter.chat",
            ValueType::Bool,
            true,
            "Include chat filter words in the name filter.",
        ),
        Entry::switch(
            "strings.name_filter.case",
            ValueType::enumeration(&["fold", "exact"]),
            "fold",
            "Use full Unicode case folding or exact code points for blocked words.",
        ),
        Entry::constant(
            "strings.name_filter.uses",
            ValueType::list(ValueType::enumeration(&uses), 0, uses.len() as u32),
            uses.to_vec(),
            "Name uses that check for blocked words.",
        ),
        Entry::switch(
            NAME_CHARACTERS,
            ValueType::enumeration(&["ascii_alnum", "scripts"]),
            "ascii_alnum",
            "Use ASCII alphanumeric names or allow letters from configured scripts.",
        ),
        Entry::constant(
            NAME_SCRIPTS,
            ValueType::list(ValueType::string(40), 0, 64),
            Vec::<String>::new(),
            "Allowed Unicode script names or ISO 15924 codes.",
        ),
        Entry::switch(
            "strings.name.ascii_digits",
            ValueType::Bool,
            true,
            "Allow ASCII digits in script-based names.",
        ),
        Entry::constant(
            "strings.name.forbidden",
            ValueType::string(1024),
            "",
            "Individual forbidden name characters.",
        ),
    ] {
        schema.register(entry)?;
    }
    Ok(())
}

pub fn register_tables(tables: &mut EngineTables) -> Result<(), DeclareError> {
    for table in [NAME_FILTER, CHAT_FILTER] {
        let schema = Schema::new(vec![
            ColumnDef::scalar("word", ScalarType::String { max_len: 64 }).key(),
        ])
        .map_err(|error| DeclareError::Schema {
            table: table.into(),
            error,
        })?;
        tables.declare(table, schema)?;
    }
    Ok(())
}

pub fn default_language(profile: &Profile) -> &str {
    profile.str(DEFAULT_LANGUAGE).unwrap_or(strings::DEFAULT_LANGUAGE)
}

fn scripts(profile: &Profile) -> impl Iterator<Item = Result<Script, &str>> {
    profile
        .list(NAME_SCRIPTS)
        .into_iter()
        .flatten()
        .filter_map(|value| {
            let ProfileValue::Str(name) = value else {
                return None;
            };
            Some(
                Script::from_short_name(name)
                    .or_else(|| Script::from_full_name(name))
                    .filter(|script| !matches!(script, Script::Common | Script::Inherited | Script::Unknown))
                    .ok_or(name.as_str()),
            )
        })
}

/// Build the character name rule from a loaded profile.
pub fn name_rule(profile: &Profile) -> NameRule {
    let characters = if profile.str(NAME_CHARACTERS) == Some("scripts") {
        NameCharacters::Scripts {
            allowed: scripts(profile).filter_map(Result::ok).collect(),
            ascii_digits: profile.bool("strings.name.ascii_digits").unwrap_or(true),
        }
    } else {
        NameCharacters::AsciiAlnum
    };
    NameRule::new(
        limit(profile, NAME_PREFIX, "min_bytes", 1)..=limit(profile, NAME_PREFIX, "max_bytes", 20),
        limit(profile, NAME_PREFIX, "min_graphemes", 1)..=limit(profile, NAME_PREFIX, "max_graphemes", 20),
        characters,
        profile.str("strings.name.forbidden").unwrap_or("").to_owned(),
    )
}

/// Prepare the word filter from the effective tables. Absent tables contribute no words.
pub fn name_filter(profile: &Profile, names: Option<&Table>, chat: Option<&Table>) -> NameFilter {
    let chat = chat.filter(|_| profile.bool("strings.name_filter.chat").unwrap_or(true));
    let words = names
        .into_iter()
        .chain(chat)
        .flat_map(Table::rows)
        .filter_map(|row| match row.get("word") {
            Some(Value::Str(word)) => Some(word),
            _ => None,
        });
    let case = match profile.str("strings.name_filter.case") {
        Some("exact") => NameFilterCase::Exact,
        _ => NameFilterCase::Fold,
    };
    let uses = NAME_USES
        .into_iter()
        .filter(|usage| {
            profile.list("strings.name_filter.uses").is_none_or(|values| {
                values
                    .iter()
                    .any(|value| matches!(value, ProfileValue::Str(name) if name == usage.as_str()))
            })
        })
        .collect();
    NameFilter::new(case, uses, words)
}

pub(crate) fn validate_values(profile: &Profile, problems: &mut Vec<Problem>) {
    let mut invalid =
        |key: &str, message| problems.push(Problem::key(STRINGS_FILE, key, ProblemKind::Invalid(message)));
    if let Err(error) = strings::language_key(default_language(profile)) {
        invalid("default_language", error.to_string());
    }
    if profile.str(NAME_CHARACTERS) == Some("scripts")
        && profile.list(NAME_SCRIPTS).is_none_or(<[_]>::is_empty)
    {
        invalid(
            "name.scripts",
            "scripts mode needs at least one script".to_owned(),
        );
    }
    if let Some(name) = scripts(profile).find_map(Result::err) {
        invalid("name.scripts", format!("invalid Unicode script {name:?}"));
    }
    if let Some(uses) = profile.list("strings.name_filter.uses") {
        let mut seen = std::collections::BTreeSet::new();
        for (i, value) in uses.iter().enumerate() {
            if let ProfileValue::Str(usage) = value
                && !seen.insert(usage)
            {
                invalid(
                    &format!("name_filter.uses.{i}"),
                    format!("duplicate name use {usage:?}"),
                );
            }
        }
    }
    for (min, max) in [("min_bytes", "max_bytes"), ("min_graphemes", "max_graphemes")] {
        if let (Some(minimum), Some(maximum)) = (
            profile.int(&format!("{NAME_PREFIX}.{min}")),
            profile.int(&format!("{NAME_PREFIX}.{max}")),
        ) && minimum > maximum
        {
            invalid(&format!("name.{min}"), format!("{min} exceeds {max}"));
        }
    }
}

fn read_roles(source: &dyn ProfileSource, optional: bool) -> Result<FontRoles, LoadError> {
    let error = |kind| LoadError {
        problems: vec![Problem::file(roles::ASSET_ID, kind)],
    };
    let bytes = match source.read(roles::ASSET_ID, roles::MAX_BYTES) {
        Ok(bytes) => bytes,
        Err(SourceError::NotFound(_)) if optional => return Ok(FontRoles::default()),
        Err(source) => return Err(error(ProblemKind::Source(source))),
    };
    roles::read(&bytes).map_err(|problem| {
        error(match problem {
            roles::RoleError::Toml(toml) => ProblemKind::Syntax(toml.to_string()),
            other => ProblemKind::Invalid(other.to_string()),
        })
    })
}

/// Load the optional font role file from a folder package or a resolved release.
pub fn load_roles(source: &dyn ProfileSource) -> Result<FontRoles, LoadError> {
    read_roles(source, true)
}

pub(crate) fn validate_role_file(source: &dyn ProfileSource, files: &[String], problems: &mut Vec<Problem>) {
    if files.iter().any(|file| file == roles::ASSET_ID)
        && let Err(error) = read_roles(source, false)
    {
        problems.extend(error.problems);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MemorySource, engine};

    #[test] // T-STR-01, T-STR-04, STR-020.
    fn font_roles_and_text_rules_load_with_profile() {
        let schema = engine::profile_schema().unwrap();
        let tables = engine::engine_tables().unwrap();
        let source = |text: &str, role: &str| {
            MemorySource::new()
                .with(
                    "profile/profile.toml",
                    "name = 'test'\nversion = '1.0.0'\nprofile_api = '1.0'\n[parts]\nvalues = ['strings']\n",
                )
                .with(STRINGS_FILE, text)
                .with(roles::ASSET_ID, role)
        };
        let fonts = "[roles.ui]\nregular = 'fonts/ui.ttf'";
        let input = source(
            "default_language = 'pt-BR'\n[chat]\nmax_graphemes = 2\n[name]\nchars = 'scripts'\nscripts = ['Hang']",
            fonts,
        );
        let profile = Profile::load(&input, &schema, &tables).unwrap();
        assert_eq!(default_language(&profile), "pt-BR");
        assert_eq!(TextField::Chat.limits(&profile).sanitize("한글이"), "한글");
        let rule = name_rule(&profile);
        assert!(rule.check("한글").is_ok());
        assert!(rule.check("abc").is_err());
        assert!(load_roles(&input).unwrap().roles.contains_key("ui"));
        for (text, role) in [
            ("default_language = 'en_US'", fonts),
            ("[name]\nchars = 'scripts'\nscripts = ['no-such-script']", fonts),
            ("[name]\nmin_bytes = 21", fonts),
            ("", "[roles.ui]\nregular = 'invalid/../asset'"),
        ] {
            assert!(
                Profile::load(&source(text, role), &schema, &tables).is_err(),
                "{text:?} {role:?}"
            );
        }
    }
}

#[cfg(test)]
mod name_filter_tests {
    use super::*;
    use crate::{MemorySource, engine};
    use cs_formats::table::{NoResolver, RowInput, TableBuilder};

    #[test]
    fn t_str_09_name_filter_defaults_and_profile_overrides() {
        let schema = engine::profile_schema().unwrap();
        let tables = engine::engine_tables().unwrap();
        let build = |name, words: &[&str]| {
            let mut table = TableBuilder::new(tables.get(name).unwrap());
            for &word in words {
                assert!(table.push_row(RowInput::new(()).with("word", word)));
            }
            table.finish(&NoResolver).unwrap().bytes().to_vec()
        };
        let source = MemorySource::new()
            .with(
                crate::MANIFEST_ID,
                "name='test'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['strings']",
            )
            .with(
                "tables/name_filter.cstbl",
                build(NAME_FILTER, &["gm", "Admin", "straße", "  ", "e\u{301} t"]),
            )
            .with("tables/chat_filter.cstbl", build(CHAT_FILTER, &["darn"]));
        let load = |settings| {
            let mut source = source.clone();
            source.insert(STRINGS_FILE, settings);
            let profile = Profile::load(&source, &schema, &tables)?;
            let names = profile.tables().open_from(&source, NAME_FILTER).unwrap();
            let chat = profile.tables().open_from(&source, CHAT_FILTER).unwrap();
            Ok::<_, LoadError>(name_filter(&profile, Some(&names), Some(&chat)))
        };
        let filter = load("").unwrap();
        for usage in NAME_USES {
            for blocked in ["xGMx", "Ad min", "administrator", "STRASSE", "DarnIt", "É\0t"] {
                assert!(filter.is_blocked(usage, blocked), "{usage:?} {blocked:?}");
            }
            for allowed in ["Gamma", "Amin", "", " ", "Ad\u{3000}min"] {
                assert!(!filter.is_blocked(usage, allowed), "{usage:?} {allowed:?}");
            }
        }

        let exact = load("name_filter = { chat = false, case = 'exact', uses = ['character'] }").unwrap();
        assert!(exact.is_blocked(NameUse::Character, "Admins"));
        for allowed in ["admins", "ADMIN", "darnit"] {
            assert!(!exact.is_blocked(NameUse::Character, allowed));
        }
        for usage in [NameUse::Clan, NameUse::Room, NameUse::Familiar] {
            assert!(!exact.is_blocked(usage, "Admins"));
        }
        assert!(
            load("[name_filter]\nuses = ['clan', 'clan']")
                .unwrap_err()
                .to_string()
                .contains("name_filter.uses.1")
        );

        let defaults = Profile::defaults(&schema, &tables);
        assert!(!name_filter(&defaults, None, None).is_blocked(NameUse::Character, "Admin"));
    }
}
