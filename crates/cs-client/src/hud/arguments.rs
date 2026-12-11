//! STR-012 with the `Args` of specs/32 (Q-1721): a message's positional values take the argument names its string's
//! key declares, in declared order, never the order the placeholders appear in the text, so a translation may
//! reorder them. STR-005A: the engine declares its own keys and the war profile's notices; any other key takes the
//! declaration its package's strings carry (Q-1722), which belongs to the key, in the default language (Q-1723).

use cs_formats::strings::Catalog;
use cs_profile::{Profile, ProfileValue};

/// A key's declared argument names, in the order the sender fills them.
type Names = &'static [&'static str];

/// OPS-030A: the server notice strings every package set defines (SRV-003's countdown, GM-011's report).
const ENGINE_KEYS: [(&str, Names); 2] = [
    ("server.shutdown_countdown", &["seconds"]),
    ("report.new", &["name", "reporter"]),
];

/// WAR-110's announcements, with WAR-030's `no_commanders`, WAR-102's siege `{clan}` on `capture` and BLS-034's
/// additions. Every announcement gets `{war}` first.
const WAR_ANNOUNCEMENTS: [(&str, Names); 20] = [
    ("opened", &["war"]),
    ("victory", &["war", "winner", "killed", "lost"]),
    ("won", &["war", "nation", "other", "killed", "lost"]),
    ("lost", &["war", "nation", "other", "killed", "lost"]),
    ("no_winner", &["war"]),
    ("closing", &["war"]),
    ("banish", &["war"]),
    ("commanders", &["war", "nation", "list"]),
    ("no_commanders", &["war"]),
    ("commander_killed", &["war", "nation", "clan", "name"]),
    ("capture", &["war", "nation", "objective", "count", "clan"]),
    ("objective_own", &["war", "objective"]),
    ("objective_other", &["war", "objective"]),
    ("prize", &["war", "nation", "name", "amount"]),
    ("ruler_elected", &["war", "nation", "name"]),
    ("royal_order", &["war", "nation"]),
    ("waves", &["war"]),
    ("stage", &["war", "stage"]),
    ("cleared", &["war"]),
    ("upcoming", &["war", "minutes", "start", "min_level", "max_level"]),
];

/// A war notice that only an `announce` or `announce_zone` step sends: `{war}` alone.
const WAR_ONLY: Names = &["war"];

/// The engine's word on a key's arguments (STR-005A).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Engine {
    /// OPS-030A's keys and the war profile's notices: the sender fills the values in this order.
    Declared(Names),
    /// A string that two war announcements with different arguments share: it has no declaration.
    Shared,
}

/// STR-005A: the argument names `id` declares, in the order the sender fills them. The engine's declaration (its
/// own keys and the war profile's notices) is the order the server sends, so it stands even when the package's
/// strings declare the key otherwise, and a war string with no single declaration keeps none. Any other key takes
/// the package's declaration, which is the key's in every language: the default language's ([`Catalog::args`],
/// Q-1723). `None`: the values bind by first appearance.
pub(crate) fn declared<'c>(profile: &Profile, catalog: &'c Catalog, id: &str) -> Option<Vec<&'c str>> {
    match engine(profile, id) {
        Some(Engine::Declared(names)) => Some(names.to_vec()),
        Some(Engine::Shared) => None,
        None => catalog.args(id),
    }
}

/// The argument names the engine fixes for `id`, from its own keys or the profile's wars.
fn engine(profile: &Profile, id: &str) -> Option<Engine> {
    if let Some((_, names)) = ENGINE_KEYS.iter().find(|(key, _)| *key == id) {
        return Some(Engine::Declared(names));
    }
    let mut found = None;
    let mut agree = true;
    let mut note = |names: Names| match found {
        None => found = Some(names),
        Some(previous) => agree &= previous == names,
    };
    for war in profile.list("war.definitions").unwrap_or_default() {
        let ProfileValue::Record(war) = war else { continue };
        let notices = match war.get("notices") {
            Some(ProfileValue::Record(notices)) => Some(notices),
            _ => None,
        };
        for (announcement, notice) in notices.into_iter().flatten() {
            if notice_text(notice) == Some(id) {
                note(
                    WAR_ANNOUNCEMENTS
                        .iter()
                        .find(|(name, _)| name == announcement)
                        .map_or(WAR_ONLY, |(_, names)| names),
                );
            }
        }
        // An `announce` step's text names a notice, else is the string ID itself; `announce_zone`'s is always one.
        for step in ["closing", "steps"]
            .into_iter()
            .filter_map(|steps| match war.get(steps) {
                Some(ProfileValue::List(steps)) => Some(steps),
                _ => None,
            })
            .flatten()
        {
            let ProfileValue::Record(step) = step else {
                continue;
            };
            let (Some(ProfileValue::Str(action)), Some(ProfileValue::Str(text))) =
                (step.get("action"), step.get("text"))
            else {
                continue;
            };
            let names_notice = notices.is_some_and(|notices| notices.contains_key(text));
            if text == id && (action == "announce_zone" || action == "announce" && !names_notice) {
                note(WAR_ONLY);
            }
        }
    }
    found.map(|names| {
        if agree {
            Engine::Declared(names)
        } else {
            Engine::Shared
        }
    })
}

fn notice_text(notice: &ProfileValue) -> Option<&str> {
    match notice {
        ProfileValue::Str(text) => Some(text),
        ProfileValue::Record(notice) => match notice.get("text")? {
            ProfileValue::Str(text) => Some(text),
            _ => None,
        },
        _ => None,
    }
}

/// A message's positional values bound to placeholder names. With a declaration the i-th value fills the i-th
/// declared name: a placeholder the key does not declare, or one past the values sent, has no value (STR-013), and
/// values past the declaration are unused. A key with no declaration keeps the order of first appearance: each
/// distinct placeholder of the text takes the next value.
pub(crate) struct Positional<'a> {
    values: &'a [String],
    declared: Option<Vec<&'a str>>,
    seen: Vec<String>,
}

impl<'a> Positional<'a> {
    /// `id`'s values, bound by its [`declared`] names, the same in every language.
    pub(crate) fn new(profile: &Profile, catalog: &'a Catalog, id: &str, values: &'a [String]) -> Self {
        Self {
            values,
            declared: declared(profile, catalog, id),
            seen: Vec::new(),
        }
    }

    /// The raw value of placeholder `name`, before STR-012's `@` resolution.
    pub(crate) fn get(&mut self, name: &str) -> Option<&'a str> {
        let index = match &self.declared {
            Some(names) => names.iter().position(|declared| *declared == name)?,
            None => self.seen.iter().position(|seen| seen == name).unwrap_or_else(|| {
                self.seen.push(name.to_owned());
                self.seen.len() - 1
            }),
        };
        self.values.get(index).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use cs_formats::strings::{self, Catalog, StringId};
    use cs_profile::{
        MemorySource, Profile,
        engine::{engine_tables, profile_schema},
    };

    use super::super::Text;

    fn profile(war: &str) -> Profile {
        let source = MemorySource::new()
            .with(
                "profile/profile.toml",
                "name='fixture'\nversion='1.0.0'\nprofile_api='1.0'\n[parts]\nvalues=['war']",
            )
            .with("profile/war.toml", war);
        Profile::load(&source, &profile_schema().unwrap(), &engine_tables().unwrap()).unwrap()
    }

    fn catalog(languages: &[(&str, &str)]) -> Catalog {
        let mut catalog = Catalog::new("en").unwrap();
        for (language, source) in languages {
            let table = strings::parse_source(language, "notice", source.as_bytes()).unwrap();
            catalog
                .insert(
                    &format!("strings/{language}/notice.csstr"),
                    strings::write(&table).unwrap(),
                )
                .unwrap();
        }
        catalog
    }

    fn report_catalog(english: &str) -> Catalog {
        let table =
            strings::parse_source("en", "report", format!("report.new = '{english}'").as_bytes()).unwrap();
        let mut catalog = catalog(&[]);
        catalog
            .insert("strings/en/report.csstr", strings::write(&table).unwrap())
            .unwrap();
        catalog
    }

    fn values(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn id(value: &str) -> StringId {
        value.parse().unwrap()
    }

    // GM-011, OPS-030A, Q-1721: `report.new` declares `{ name, reporter }`, so its values fill those names in that
    // order whatever order the text writes them in.
    #[test]
    fn gm_011_q1721_report_new_values_take_declared_names() {
        let profile = profile("");
        let catalog = report_catalog("{reporter} reported {name}.");
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        assert_eq!(
            text.positional(&id("report.new"), &values(&["A", "B"])),
            "B reported A."
        );
        assert_eq!(
            text.with_literal(&id("report.new"), &values(&["A", "B"]), "note"),
            "B reported A.\nnote"
        );
    }

    // STR-012, Q-1721: a translation may reorder the placeholders; the values keep their declared names. A war
    // notice's names come from WAR-110's announcement for it, `{war}` first.
    #[test]
    fn str_012_q1721_translations_may_reorder_placeholders() {
        let profile = profile(
            "[[war]]\nid=1\nname='notice.war'\nzones=[10]\n\
             notices={ victory='notice.victory', commanders={ text='notice.commanders', kind='war' } }",
        );
        let catalog = catalog(&[
            (
                "en",
                "'notice.victory'='{winner} wins {war}: {killed} slain, {lost} lost'\n\
                 'notice.commanders'='{nation} is led by {list}'",
            ),
            (
                "xx",
                "'notice.victory'='{lost} lost and {killed} slain: {war} goes to {winner}'\n\
                 'notice.commanders'='{list} lead {nation}'",
            ),
        ]);
        let victory = values(&["Exercise", "North", "12", "3"]);
        let commanders = values(&["Exercise", "North", "Reed, Flint"]);
        let render = |language| {
            let text = Text {
                profile: &profile,
                catalog: &catalog,
                language,
            };
            (
                text.positional(&id("notice.victory"), &victory),
                text.positional(&id("notice.commanders"), &commanders),
            )
        };
        assert_eq!(
            render("en"),
            (
                "North wins Exercise: 12 slain, 3 lost".to_owned(),
                "North is led by Reed, Flint".to_owned()
            )
        );
        assert_eq!(
            render("xx"),
            (
                "3 lost and 12 slain: Exercise goes to North".to_owned(),
                "Reed, Flint lead North".to_owned()
            )
        );
    }

    // STR-013, Q-1721: with a declaration, a placeholder the key does not declare and a declared name past the
    // values sent show as placeholder text; values past the declaration are unused. The `{text}` literal of HUD-131
    // is not a positional value.
    #[test]
    fn str_013_q1721_declared_names_missing_extra_and_undeclared() {
        let profile = profile("");
        let catalog = report_catalog("{reporter} reported {name} in {zone}: {text}");
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        let report = id("report.new");
        assert_eq!(
            text.positional(&report, &values(&["A"])),
            "{reporter} reported A in {zone}: {text}"
        );
        assert_eq!(
            text.positional(&report, &values(&["A", "B", "C"])),
            "B reported A in {zone}: {text}"
        );
        assert_eq!(
            text.with_literal(&report, &values(&["A", "B", "C"]), "spam"),
            "B reported A in {zone}: spam"
        );
    }

    // Q-1721: a key with no declaration keeps the order of first appearance, a repeated placeholder reusing its
    // value; a string two announcements with different arguments share has no declaration, one two announcements
    // with the same arguments share keeps it; an `announce` step's own string ID declares `{war}` alone.
    #[test]
    fn q1721_undeclared_and_shared_keys_keep_first_appearance() {
        let profile = profile(
            "[[war]]\nid=1\nname='notice.war'\nzones=[10]\n\
             notices={ victory='notice.shared', no_winner='notice.shared', won='notice.result', \
             lost='notice.result' }\n\
             closing=[{ at=0, action='announce', text='notice.closing' }, { at=1, action='end' }]",
        );
        let catalog = catalog(&[(
            "en",
            "'notice.free'='{b} then {a}, {b} again'\n'notice.shared'='{lost} of {winner}'\n\
             'notice.result'='{other} beat by {nation} in {war}'\n'notice.closing'='{zone} {war} closes'",
        )]);
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        assert_eq!(
            text.positional(&id("notice.free"), &values(&["X", "Y"])),
            "X then Y, X again"
        );
        assert_eq!(
            text.positional(&id("notice.shared"), &values(&["X", "Y"])),
            "X of Y"
        );
        assert_eq!(
            text.positional(&id("notice.result"), &values(&["Exercise", "North", "South"])),
            "South beat by North in Exercise"
        );
        assert_eq!(
            text.positional(&id("notice.closing"), &values(&["Exercise"])),
            "{zone} Exercise closes"
        );
    }

    // STR-005A, Q-1722: a package key that declares `[b, a]` gives its first value to `{b}` and its second to `{a}`,
    // whatever order the text writes them in, through both of the HUD's positional paths.
    #[test]
    fn str_005a_q1722_package_declaration_binds_positional_values() {
        let profile = profile("");
        let catalog = catalog(&[(
            "en",
            "notice.pair = { text = '{a} after {b}: {text}', args = ['b', 'a'] }",
        )]);
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        let pair = id("notice.pair");
        assert_eq!(text.positional(&pair, &values(&["X", "Y"])), "Y after X: {text}");
        assert_eq!(
            text.with_literal(&pair, &values(&["X", "Y"]), "note"),
            "Y after X: note"
        );
    }

    // STR-005A, Q-1723: a declaration belongs to the key, made in the default language. A translation that repeats
    // it and one without any both bind by the default language's order, `[b, a]`, not by their own placeholder order.
    // A translation table's differing declaration, or one for a key the default language leaves undeclared (both
    // refused by `cs-pack`), is not consulted: the latter key binds by first appearance.
    #[test]
    fn str_005a_q1723_translations_bind_by_the_default_language_declaration() {
        let profile = profile("");
        let english = "notice.pair = { text = '{a} after {b}', args = ['b', 'a'] }";
        let render_key = |catalog: &Catalog, language, key| {
            Text {
                profile: &profile,
                catalog,
                language,
            }
            .positional(&id(key), &values(&["X", "Y"]))
        };
        let render = |catalog: &Catalog, language| render_key(catalog, language, "notice.pair");
        let agreeing = catalog(&[
            ("en", english),
            ("de", "notice.pair = { text = '{b} nach {a}', args = ['b', 'a'] }"),
            ("fr", "notice.pair = '{a} puis {b}'"),
        ]);
        assert_eq!(render(&agreeing, "en"), "Y after X");
        assert_eq!(render(&agreeing, "de"), "X nach Y");
        assert_eq!(render(&agreeing, "fr"), "Y puis X");

        let english = format!("{english}\nnotice.solo = '{{a}} or {{b}}'");
        let differing = catalog(&[
            ("en", english.as_str()),
            (
                "de",
                "notice.pair = { text = '{b} nach {a}', args = ['a', 'b'] }\n\
                 notice.solo = { text = '{b} oder {a}', args = ['a', 'b'] }",
            ),
        ]);
        assert_eq!(render(&differing, "de"), "X nach Y");
        assert_eq!(render_key(&differing, "de", "notice.solo"), "X oder Y");
    }

    // STR-005A, Q-1722: the engine's declarations are the order the server sends, so they stand over a package
    // declaration of the same key: OPS-030A's `report.new` and a war notice's WAR-110 names. A war string two
    // announcements with different arguments share has no declaration, so the package's does not apply either.
    #[test]
    fn str_005a_q1722_engine_declarations_stand_over_package_ones() {
        let profile = profile(
            "[[war]]\nid=1\nname='notice.war'\nzones=[10]\n\
             notices={ opened='notice.opened', victory='notice.shared', no_winner='notice.shared' }",
        );
        let catalog = catalog(&[(
            "en",
            "notice.opened = { text = '{zone} opens {war}', args = ['zone', 'war'] }\n\
             notice.shared = { text = '{lost} of {winner}', args = ['winner', 'lost'] }",
        )]);
        let report = strings::parse_source(
            "en",
            "report",
            b"report.new = { text = '{reporter} reported {name}.', args = ['reporter', 'name'] }",
        )
        .unwrap();
        let mut catalog = catalog;
        catalog
            .insert("strings/en/report.csstr", strings::write(&report).unwrap())
            .unwrap();
        let text = Text {
            profile: &profile,
            catalog: &catalog,
            language: "en",
        };
        assert_eq!(
            text.positional(&id("report.new"), &values(&["A", "B"])),
            "B reported A."
        );
        assert_eq!(
            text.positional(&id("notice.opened"), &values(&["Exercise", "Vale"])),
            "{zone} opens Exercise"
        );
        assert_eq!(
            text.positional(&id("notice.shared"), &values(&["X", "Y"])),
            "X of Y"
        );
    }

    // STR-005A, Q-1722: a key that no language and not the engine declares keeps the order of first appearance,
    // even beside a declared key of the same table.
    #[test]
    fn str_005a_q1722_no_declaration_anywhere_keeps_first_appearance() {
        let profile = profile("");
        let catalog = catalog(&[
            (
                "en",
                "notice.free = '{b} then {a}, {b} again'\n\
                 notice.pair = { text = '{a} after {b}', args = ['b', 'a'] }",
            ),
            ("de", "notice.free = '{a} vor {b}'"),
        ]);
        let render = |language| {
            Text {
                profile: &profile,
                catalog: &catalog,
                language,
            }
            .positional(&id("notice.free"), &values(&["X", "Y"]))
        };
        assert_eq!(render("en"), "X then Y, X again");
        assert_eq!(render("de"), "X vor Y");
    }
}
