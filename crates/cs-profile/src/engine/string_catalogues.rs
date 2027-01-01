//! The engine's string catalogues (STR-005A, Q-2628): every fixed string ID the client formats with named arguments
//! from its own code or the server's notices, with the names it declares and the kinds of value each name carries.
//! The kinds are for tools and tests; neither a `.csstr` table nor a content source carries them.

use std::{collections::HashMap, sync::LazyLock};

use cs_formats::strings::ArgKind;

use super::{
    familiar_profile::FAMILIAR_STRINGS,
    hud::{HudString, StringDescriptor},
    items_ui::{ItemExtraString, ItemString, MerchantString},
    skills_ui::SkillString,
};

/// OPS-030A: the server notice strings every package set defines. The server sends their values as text (specs/32
/// `Args`) in the declared order: SRV-003's seconds left, a non-negative integer, and GM-011's reported name and
/// reporter (Q-1676, Q-1701, Q-1721).
pub const SERVER_NOTICES: &[StringDescriptor] = &[
    StringDescriptor {
        id: "server.shutdown_countdown",
        placeholders: &["seconds"],
        kinds: &[&[ArgKind::Time]],
        optional: false,
    },
    StringDescriptor {
        id: "report.new",
        placeholders: &["name", "reporter"],
        kinds: &[&[ArgKind::Text], &[ArgKind::Text]],
        optional: false,
    },
];

/// One of the engine's string catalogues: the requirement that lists its strings, and the strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Catalogue {
    pub requirement: &'static str,
    pub strings: Vec<StringDescriptor>,
}

/// Every engine string catalogue, in a fixed order: HUD-199, IWN-100, MCH-080, IXC-080, SKC-090, FAM-132's built-in
/// strings and OPS-030A's server notices. No string ID is in two of them.
#[must_use]
pub fn catalogues() -> Vec<Catalogue> {
    let catalogue = |requirement, strings: Vec<StringDescriptor>| Catalogue { requirement, strings };
    vec![
        catalogue(
            "HUD-199",
            HudString::ALL.iter().map(|id| id.descriptor()).collect(),
        ),
        catalogue(
            "IWN-100",
            ItemString::ALL.iter().map(|id| id.descriptor()).collect(),
        ),
        catalogue(
            "MCH-080",
            MerchantString::ALL.iter().map(|id| id.descriptor()).collect(),
        ),
        catalogue(
            "IXC-080",
            ItemExtraString::ALL.iter().map(|id| id.descriptor()).collect(),
        ),
        catalogue(
            "SKC-090",
            SkillString::ALL.iter().map(|id| id.descriptor()).collect(),
        ),
        catalogue(
            "FAM-132",
            FAMILIAR_STRINGS.iter().map(|string| string.descriptor).collect(),
        ),
        catalogue("OPS-030A", SERVER_NOTICES.to_vec()),
    ]
}

static BY_ID: LazyLock<HashMap<&'static str, StringDescriptor>> = LazyLock::new(|| {
    catalogues()
        .into_iter()
        .flat_map(|catalogue| catalogue.strings)
        .map(|string| (string.id, string))
        .collect()
});

/// The engine catalogue entry for the string ID `id`, if it is one of [`catalogues`].
#[must_use]
pub fn engine_string(id: &str) -> Option<StringDescriptor> {
    BY_ID.get(id).copied()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use cs_formats::strings::ArgKind::{self, Int, Number, Text, Time};

    use super::{SERVER_NOTICES, catalogues, engine_string};

    // STR-005A (Q-2628): every declared name of every engine catalogue has one or more kinds, none twice, and no
    // string ID is in two catalogues, so `engine_string` finds each entry as its catalogue declares it.
    #[test]
    fn str_005a_q2628_every_declared_name_has_kinds() {
        let mut ids = BTreeSet::new();
        for catalogue in catalogues() {
            for string in &catalogue.strings {
                assert!(ids.insert(string.id), "{} is in two catalogues", string.id);
                assert_eq!(engine_string(string.id), Some(*string), "{}", string.id);
                assert_eq!(
                    string.kinds.len(),
                    string.placeholders.len(),
                    "{} ({})",
                    string.id,
                    catalogue.requirement
                );
                for (name, kinds) in string.placeholders.iter().zip(string.kinds) {
                    let distinct: BTreeSet<_> = kinds.iter().collect();
                    assert!(
                        !kinds.is_empty() && distinct.len() == kinds.len(),
                        "{} {{{name}}}: {kinds:?}",
                        string.id
                    );
                    assert_eq!(string.kinds_of(name), Some(*kinds));
                }
                assert_eq!(string.kinds_of("undeclared"), None);
            }
        }
        assert_eq!(engine_string("notice.free"), None);
    }

    // STR-005A (Q-2628), OPS-030A: the server notices take the seconds left as a whole number of seconds and the
    // report's names as text; a few client-filled names keep the kinds the client gives them (a float percentage,
    // grouped money shown with its number, a familiar's feed gain already formatted as text).
    #[test]
    fn str_005a_q2628_catalogue_kinds_follow_what_is_given() {
        let kinds = |id: &str, name: &str| -> &'static [ArgKind] {
            engine_string(id)
                .and_then(|string| string.kinds_of(name))
                .unwrap_or_else(|| panic!("{id} {{{name}}}"))
        };
        assert_eq!(
            SERVER_NOTICES.iter().map(|notice| notice.id).collect::<Vec<_>>(),
            ["server.shutdown_countdown", "report.new"]
        );
        assert_eq!(kinds("server.shutdown_countdown", "seconds"), [Time]);
        assert_eq!(kinds("report.new", "name"), [Text]);
        assert_eq!(kinds("report.new", "reporter"), [Text]);
        assert_eq!(kinds("hud.exp.value", "percent"), [Number]);
        assert_eq!(kinds("hud.vitals.value", "cur"), [Int]);
        assert_eq!(kinds("ixc.seal.money", "money"), [Int]);
        assert_eq!(kinds("fam.lines.fed", "value"), [Text]);
        assert_eq!(kinds("fam.lines.hit", "value"), [Int]);
        assert_eq!(kinds("skills.messages.cooldown", "name"), [Text]);
    }
}
