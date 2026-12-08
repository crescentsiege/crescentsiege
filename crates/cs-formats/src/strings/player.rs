//! NFC, input limits and name filtering for player text (STR-030 to STR-032).

use std::ops::RangeInclusive;

use icu_casemap::CaseMapper;
use icu_normalizer::ComposingNormalizer;
use icu_properties::{
    CodePointMapData, CodePointSetData,
    props::{DefaultIgnorableCodePoint, GeneralCategory, GeneralCategoryGroup},
};
use unicode_script::{ScriptExtension, UnicodeScript};
use unicode_segmentation::UnicodeSegmentation;

pub use unicode_script::Script;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextLimits {
    pub max_bytes: usize,
    pub max_graphemes: usize,
    pub allow_line_breaks: bool,
}

impl TextLimits {
    /// Strip controls, normalize to NFC, and retain the longest prefix fitting both limits.
    /// The cut is always at an extended grapheme boundary.
    pub fn sanitize(self, raw: &str) -> String {
        let mut input = raw.chars().peekable();
        let filtered = std::iter::from_fn(|| {
            loop {
                let ch = input.next()?;
                if is_line_break(ch) {
                    if ch == '\r' && input.peek() == Some(&'\n') {
                        input.next();
                    }
                    if self.allow_line_breaks {
                        return Some('\n');
                    }
                } else if !ch.is_control() {
                    return Some(ch);
                }
            }
        });
        let mut text: String = ComposingNormalizer::new_nfc().normalize_iter(filtered).collect();
        let end = text
            .grapheme_indices(true)
            .take(self.max_graphemes)
            .map(|(start, cluster)| start + cluster.len())
            .take_while(|&end| end <= self.max_bytes)
            .last()
            .unwrap_or(0);
        text.truncate(end);
        text
    }
}

fn is_line_break(ch: char) -> bool {
    matches!(ch, '\r' | '\n' | '\u{0085}' | '\u{2028}' | '\u{2029}')
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameCharacters {
    AsciiAlnum,
    /// A single script chosen by the name, with decimal digits allowed.
    SingleScript,
    Scripts {
        allowed: Vec<Script>,
        ascii_digits: bool,
    },
}

/// Character-creation and rename policy. The caller supplies profile limits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameRule {
    pub min_bytes: usize,
    pub max_bytes: usize,
    pub min_graphemes: usize,
    pub max_graphemes: usize,
    pub characters: NameCharacters,
    pub forbidden: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("name is empty")]
    Empty,
    #[error("name is outside its byte or grapheme limits")]
    Length,
    #[error("name contains characters outside the allowed set")]
    Charset,
    #[error("name contains a forbidden character")]
    Forbidden,
}

impl Default for NameRule {
    fn default() -> Self {
        Self::new(1..=20, 1..=20, NameCharacters::AsciiAlnum, String::new())
    }
}

impl NameRule {
    pub fn new(
        bytes: RangeInclusive<usize>,
        graphemes: RangeInclusive<usize>,
        characters: NameCharacters,
        forbidden: String,
    ) -> Self {
        Self {
            min_bytes: *bytes.start(),
            max_bytes: *bytes.end(),
            min_graphemes: *graphemes.start(),
            max_graphemes: *graphemes.end(),
            characters,
            forbidden,
        }
    }

    /// Canonical name spelling, without truncating or silently dropping invalid characters.
    pub fn normalize(raw: &str) -> String {
        ComposingNormalizer::new_nfc().normalize(raw).into_owned()
    }

    /// Whether the already normalized name meets both length limits.
    pub fn length_ok(&self, text: &str) -> bool {
        let graphemes = text
            .graphemes(true)
            .take(self.max_graphemes.saturating_add(1))
            .count();
        (self.min_bytes..=self.max_bytes).contains(&text.len())
            && (self.min_graphemes..=self.max_graphemes).contains(&graphemes)
    }

    /// Whether the normalized name uses the configured character set.
    pub fn charset_ok(&self, text: &str) -> bool {
        match &self.characters {
            NameCharacters::SingleScript => name_script_ok(text, None, true),
            NameCharacters::AsciiAlnum => text.bytes().all(|byte| byte.is_ascii_alphanumeric()),
            NameCharacters::Scripts {
                allowed,
                ascii_digits,
            } => name_script_ok(text, Some(allowed), *ascii_digits),
        }
    }

    pub fn is_forbidden(&self, text: &str) -> bool {
        text.chars().any(|ch| self.forbidden.contains(ch))
    }

    /// Validate the name field in GST-121 order. The profile word filter is a separate check.
    pub fn check(&self, raw: &str) -> Result<String, NameError> {
        let text = Self::normalize(raw);
        if text.is_empty() {
            Err(NameError::Empty)
        } else if !self.length_ok(&text) {
            Err(NameError::Length)
        } else if !self.charset_ok(&text) {
            Err(NameError::Charset)
        } else if self.is_forbidden(&text) {
            Err(NameError::Forbidden)
        } else {
            Ok(text)
        }
    }
}

/// The four name rules that can opt into STR-032.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameUse {
    Character,
    Clan,
    Room,
    Familiar,
}

impl NameUse {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Character => "character",
            Self::Clan => "clan",
            Self::Room => "room",
            Self::Familiar => "familiar",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NameFilterCase {
    #[default]
    Fold,
    Exact,
}

/// A profile's prepared STR-032 word lists, shared by client and server name rules.
#[derive(Debug, Clone, Default)]
pub struct NameFilter {
    case: NameFilterCase,
    uses: Vec<NameUse>,
    words: Vec<String>,
}

impl NameFilter {
    pub fn new<'a>(
        case: NameFilterCase,
        uses: Vec<NameUse>,
        words: impl IntoIterator<Item = &'a str>,
    ) -> Self {
        let mut words: Vec<_> = words
            .into_iter()
            .map(|word| filter_key(&NameRule::normalize(word), case))
            .filter(|word| !word.is_empty())
            .collect();
        words.sort_unstable();
        words.dedup();
        Self { case, uses, words }
    }

    /// Cleans and checks the name. Each caller enforces its own field's length and character rules.
    pub fn is_blocked(&self, usage: NameUse, raw: &str) -> bool {
        if self.words.is_empty() || !self.uses.contains(&usage) {
            return false;
        }
        let clean = TextLimits {
            max_bytes: usize::MAX,
            max_graphemes: usize::MAX,
            allow_line_breaks: false,
        }
        .sanitize(raw);
        let key = filter_key(&clean, self.case);
        self.words.iter().any(|word| key.contains(word))
    }
}

fn filter_key(text: &str, case: NameFilterCase) -> String {
    let text = text.replace(' ', "");
    match case {
        NameFilterCase::Fold => fold_case(&text).into_owned(),
        NameFilterCase::Exact => text,
    }
}

/// Full Unicode case folding for case-insensitive player-facing comparisons.
pub fn fold_case(text: &str) -> std::borrow::Cow<'_, str> {
    CaseMapper::new().fold_string(text)
}

fn name_script_ok(text: &str, allowed: Option<&[Script]>, digits: bool) -> bool {
    let categories = CodePointMapData::<GeneralCategory>::new();
    let ignorable = CodePointSetData::new::<DefaultIgnorableCodePoint>();
    let mut shared = ScriptExtension::default();
    let mut follows_letter = false;
    for ch in text.chars() {
        if ch.is_control() || ignorable.contains(ch) {
            return false;
        }
        if digits && ch.is_ascii_digit() {
            follows_letter = false;
            continue;
        }
        let category = categories.get(ch);
        let scripts = ch.script_extension();
        if GeneralCategoryGroup::Letter.contains(category) {
            follows_letter = true;
            if scripts.is_common() || scripts.is_inherited() {
                return false;
            }
        } else if digits && allowed.is_none() && category == GeneralCategory::DecimalNumber {
            follows_letter = false;
            if scripts.is_common() {
                continue;
            }
        } else if !follows_letter || !GeneralCategoryGroup::Mark.contains(category) {
            return false;
        }
        shared.intersect_with(scripts);
        if !allowed.map_or_else(
            || !shared.is_empty(),
            |allowed| allowed.iter().any(|script| shared.contains_script(*script)),
        ) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_str_04_nfc_controls_and_whole_graphemes() {
        let limits = TextLimits {
            max_bytes: 7,
            max_graphemes: 2,
            allow_line_breaks: false,
        };
        assert_eq!(limits.sanitize("e\u{301}\u{7}한abc"), "é한");
        assert_eq!(limits.sanitize("ᄒ\0ᅡᆫa"), "한a");
        assert_eq!(limits.sanitize("🇰🇷xx"), "");
        assert_eq!(limits.sanitize("A\u{2028}B"), "AB");
        let multiline = TextLimits {
            max_bytes: 32,
            max_graphemes: 32,
            allow_line_breaks: true,
        };
        assert_eq!(
            multiline.sanitize("a\r\nb\rc\u{0085}d\u{2028}e\u{2029}f\t"),
            "a\nb\nc\nd\ne\nf"
        );
        assert_eq!(multiline.sanitize("👩\u{200D}🔧"), "👩\u{200D}🔧");
    }

    #[test]
    fn t_str_04_client_name_rejections() {
        let rule = NameRule {
            characters: NameCharacters::Scripts {
                allowed: vec![Script::Latin, Script::Hangul],
                ascii_digits: true,
            },
            forbidden: "B".into(),
            max_bytes: 6,
            max_graphemes: 3,
            ..NameRule::default()
        };
        assert_eq!(rule.check("e\u{301}"), Ok("é".into()));
        assert_eq!(rule.check("한글"), Ok("한글".into()));
        assert_eq!(rule.check("a한"), Err(NameError::Charset));
        assert_eq!(rule.check("a\u{200D}"), Err(NameError::Charset));
        assert_eq!(rule.check("a\u{034F}"), Err(NameError::Charset));
        assert_eq!(rule.check("a\0"), Err(NameError::Charset));
        assert_eq!(rule.check("한글이"), Err(NameError::Length));
        assert_eq!(rule.check("abcd"), Err(NameError::Length));
        assert_eq!(rule.check("Bad"), Err(NameError::Forbidden));
        assert_eq!(NameRule::default().check("한"), Err(NameError::Charset));
    }
}
