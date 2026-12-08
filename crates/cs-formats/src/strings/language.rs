use std::collections::BTreeSet;

pub const DEFAULT_LANGUAGE: &str = "en";

/// The same language-tag length limit as the interface settings (SET-010).
pub const MAX_LANGUAGE_BYTES: usize = 35;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid BCP 47 language tag {0:?} (maximum {MAX_LANGUAGE_BYTES} bytes)")]
pub struct LanguageError(pub String);

/// Validate BCP 47 syntax and return the case-insensitive asset-ID spelling.
/// Registry membership and preferred-value aliases are left to the content author.
pub fn language_key(tag: &str) -> Result<String, LanguageError> {
    if tag.len() <= MAX_LANGUAGE_BYTES {
        let key = tag.to_ascii_lowercase();
        if well_formed(&key) {
            return Ok(key);
        }
    }
    Err(LanguageError(tag.to_owned()))
}

fn well_formed(tag: &str) -> bool {
    // RFC 5646 includes these irregular tags outside the normal subtag grammar.
    if matches!(
        tag,
        "en-gb-oed"
            | "i-ami"
            | "i-bnn"
            | "i-default"
            | "i-enochian"
            | "i-hak"
            | "i-klingon"
            | "i-lux"
            | "i-mingo"
            | "i-navajo"
            | "i-pwn"
            | "i-tao"
            | "i-tay"
            | "i-tsu"
            | "sgn-be-fr"
            | "sgn-be-nl"
            | "sgn-ch-de"
    ) {
        return true;
    }

    let mut parts = tag.split('-').peekable();
    let alpha = |part: &str| part.bytes().all(|byte| byte.is_ascii_lowercase());
    let numeric = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
    let alnum = |part: &str| part.bytes().all(|byte| byte.is_ascii_alphanumeric());
    let Some(primary) = parts.next() else {
        return false;
    };
    if primary == "x" {
        return parts.peek().is_some() && parts.all(|p| (1..=8).contains(&p.len()) && alnum(p));
    }
    if !(2..=8).contains(&primary.len()) || !alpha(primary) {
        return false;
    }
    if primary.len() <= 3 {
        for _ in 0..3 {
            if parts.next_if(|p| p.len() == 3 && alpha(p)).is_none() {
                break;
            }
        }
    }
    parts.next_if(|p| p.len() == 4 && alpha(p));
    parts.next_if(|p| (p.len() == 2 && alpha(p)) || (p.len() == 3 && numeric(p)));

    let variant = |p: &str| {
        ((5..=8).contains(&p.len()) || (p.len() == 4 && p.as_bytes().first().is_some_and(u8::is_ascii_digit)))
            && alnum(p)
    };
    let mut variants = BTreeSet::new();
    while let Some(part) = parts.next_if(|p| variant(p)) {
        if !variants.insert(part) {
            return false;
        }
    }
    let mut extensions = BTreeSet::new();
    while let Some(singleton) = parts.next_if(|p| p.len() == 1 && alnum(p) && *p != "x") {
        let payload = |p: &&str| (2..=8).contains(&p.len()) && alnum(p);
        if !extensions.insert(singleton) || parts.next_if(payload).is_none() {
            return false;
        }
        while parts.next_if(payload).is_some() {}
    }
    if parts.next_if_eq(&"x").is_some() {
        return parts.peek().is_some() && parts.all(|p| (1..=8).contains(&p.len()) && alnum(p));
    }
    parts.next().is_none()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_str_01_bcp_47_keys() {
        for tag in [
            "pt-BR",
            "zh-Hant-419",
            "es-u-nu-latn",
            "x-test",
            "en-GB-oed",
            "zh-cmn",
        ] {
            assert_eq!(language_key(tag).unwrap(), tag.to_ascii_lowercase());
        }
        for tag in [
            "",
            "en_US",
            "en-",
            "en--GB",
            "x",
            "en-u-x-test",
            "en-u-nu-u-ca",
            "de-1901-1901",
        ] {
            assert!(language_key(tag).is_err(), "{tag}");
        }
    }
}
