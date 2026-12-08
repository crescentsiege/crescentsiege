//! Embedded launcher UI strings (LCH-041, STR-002).

use std::collections::BTreeMap;
use std::sync::OnceLock;

type Catalog = BTreeMap<String, String>;

struct Language {
    tag: &'static str,
    source: &'static str,
    catalog: OnceLock<Catalog>,
}

static LANGUAGES: [Language; 1] = [Language {
    tag: "en",
    source: include_str!("../strings/en.toml"),
    catalog: OnceLock::new(),
}];

pub fn supported_tag(tag: &str) -> Option<&'static str> {
    language(tag).map(|language| language.tag)
}

pub fn get(tag: &str, key: &str) -> Option<&'static str> {
    lookup(catalog(tag), catalog("en"), key)
}

fn language(tag: &str) -> Option<&'static Language> {
    LANGUAGES
        .iter()
        .find(|language| language.tag.eq_ignore_ascii_case(tag))
}

fn catalog(tag: &str) -> Option<&'static Catalog> {
    let language = language(tag)?;
    Some(
        language
            .catalog
            .get_or_init(|| toml::from_str(language.source).unwrap_or_default()),
    )
}

fn lookup<'a>(preferred: Option<&'a Catalog>, english: Option<&'a Catalog>, key: &str) -> Option<&'a str> {
    preferred
        .and_then(|catalog| catalog.get(key))
        .or_else(|| english.and_then(|catalog| catalog.get(key)))
        .map(String::as_str)
}

/// Localized templates with named arguments. Values are inserted verbatim.
pub fn message(tag: &str, key: &str, arguments: &[(&str, &str)]) -> String {
    let Some(mut remaining) = get(tag, key) else {
        return format!("[{key}]");
    };
    let mut message = String::new();
    while let Some((before, after)) = remaining.split_once('{') {
        message.push_str(before);
        let Some((name, rest)) = after.split_once('}') else {
            message.push('{');
            remaining = after;
            break;
        };
        if let Some((_, value)) = arguments.iter().find(|(argument, _)| *argument == name) {
            message.push_str(value);
        } else {
            message.push('{');
            message.push_str(name);
            message.push('}');
        }
        remaining = rest;
    }
    message.push_str(remaining);
    message
}

pub fn tags() -> impl Iterator<Item = &'static str> {
    LANGUAGES.iter().map(|language| language.tag)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn fallback_uses_english_for_missing_tags_and_keys() {
        let english = catalog("en").unwrap();
        assert!(!english.is_empty());
        assert!(english.keys().all(|key| {
            key.len() <= 128
                && key.contains('.')
                && key
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._".contains(&b))
        }));
        let key = "launcher.realm.add";
        assert_eq!(get("EN", key), get("en", key));
        assert_eq!(get("pt-br", key), Some("Add realm"));
        assert_eq!(get("pt-br", "launcher.missing"), None);
        let partial = Catalog::from([("launcher.realm.remove".into(), "Realm entfernen".into())]);
        assert_eq!(lookup(Some(&partial), Some(english), key), Some("Add realm"));
        assert_eq!(
            lookup(Some(&partial), Some(english), "launcher.realm.remove"),
            Some("Realm entfernen")
        );
    }
}
