//! Named placeholders and CLDR formatting (STR-010 to STR-013).

use std::time::Duration;

use icu_datetime::{
    FixedCalendarDateTimeFormatter,
    fieldsets::YMD,
    input::Date,
    options::YearStyle,
    provider::{Baked, semantic_skeletons::DatetimePatternsDateGregorianV1},
};
use icu_decimal::{DecimalFormatter, input::Decimal, options::GroupingStrategy};
use icu_locale_core::Locale;
use icu_plurals::{PluralCategory, PluralRules};
use icu_provider::{DataIdentifierBorrowed, DataMarker, DataMarkerAttributes, DataProvider, DataRequest};

use super::markup::{Parser, Span, UnknownTags};

const MAX_PRECISION: usize = 18;

/// Format a UTC Gregorian date in the locale's short numeric style with a full year.
/// Unsupported language tags use ISO `YYYY-MM-DD`. Invalid dates return `None`.
pub fn calendar_date(language: &str, year: i32, month: u8, day: u8) -> Option<String> {
    let date = Date::try_new_gregorian(year, month, day).ok()?;
    let formatted = date_locale(language).and_then(|locale| {
        let formatter = FixedCalendarDateTimeFormatter::try_new(
            (&locale).into(),
            YMD::short().with_year_style(YearStyle::Full),
        )
        .ok()?;
        Some(formatter.format(&date).to_string())
    });
    Some(formatted.unwrap_or_else(|| {
        let year_width = 4 + usize::from(year < 0);
        format!("{year:0year_width$}-{month:02}-{day:02}")
    }))
}

fn date_locale(language: &str) -> Option<Locale> {
    let locale: Locale = language.parse().ok()?;
    let data_locale = DatetimePatternsDateGregorianV1::INFO.make_locale((&locale).into());
    // ICU can load a root pattern for an unsupported language. Check the resolved
    // locale so the ISO fallback also applies when the tag requests other digits.
    let pattern = DataProvider::<DatetimePatternsDateGregorianV1>::load(
        &Baked,
        DataRequest {
            id: DataIdentifierBorrowed::for_marker_attributes_and_locale(
                DataMarkerAttributes::from_str_or_panic("ym0d"), // ICU's YMD skeleton
                &data_locale,
            ),
            ..Default::default()
        },
    )
    .ok()?;
    let resolved_locale = pattern.metadata.locale.unwrap_or(data_locale);
    (!resolved_locale.language.is_unknown()).then_some(locale)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Value<'a> {
    /// Inserted literally, including when markup is enabled.
    Text(&'a str),
    /// An optional argument with no displayed value, even in a typed slot.
    Blank,
    Int(i64),
    UInt(u64),
    /// An unsigned result of arithmetic wider than a single stored value.
    WideUInt(u128),
    /// A number with the text an untyped slot shows, such as an amount grouped by a profile separator; typed
    /// slots format `number` (STR-010).
    Shown {
        text: &'a str,
        number: u64,
    },
    Float(f64),
    Time(Duration),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("malformed placeholder or undoubled brace at byte {offset}")]
pub struct SyntaxError {
    pub offset: usize,
}

enum Token<'a> {
    Text(&'a str),
    Brace(&'a str),
    Slot(&'a str, Slot<'a>),
    Invalid(&'a str),
}

struct Slot<'a> {
    name: &'a str,
    spec: Spec<'a>,
}

enum Spec<'a> {
    Default,
    Int,
    Grouped,
    /// `int:0N`: at least N digits, zero-padded (Q-1570).
    Padded(i16),
    /// `float:N`, `.N` or `W.N`: N decimals, padded with spaces on the left to at least W characters (Q-2019).
    Float(usize, usize),
    Time,
    Plural(Branches<'a>),
}

type Branches<'a> = [Option<&'a str>; 6];

/// Check a template before publishing it. The runtime also accepts malformed input as literal text.
pub fn validate(template: &str) -> Result<(), SyntaxError> {
    let mut remaining = template;
    while !remaining.is_empty() {
        let offset = template.len() - remaining.len();
        let (token, rest) = next(remaining);
        if matches!(token, Token::Invalid(_)) {
            return Err(SyntaxError { offset });
        }
        remaining = rest;
    }
    Ok(())
}

/// The rule for a placeholder's name: it starts with an ASCII letter or `_`, and its dot-separated segments are
/// nonempty runs of ASCII letters, digits and `_`. STR-005A argument declarations use the same rule.
pub fn is_placeholder_name(name: &str) -> bool {
    name.bytes()
        .next()
        .is_some_and(|byte| byte.is_ascii_alphabetic() || byte == b'_')
        && name.split('.').all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        })
}

/// The names of a template's well-formed placeholders, in order of appearance and with repeats. Malformed
/// fragments, which render as text, name nothing.
pub fn placeholders(template: &str) -> impl Iterator<Item = &str> {
    let mut remaining = template;
    std::iter::from_fn(move || {
        while !remaining.is_empty() {
            let (token, rest) = next(remaining);
            remaining = rest;
            if let Token::Slot(_, slot) = token {
                return Some(slot.name);
            }
        }
        None
    })
}

/// Each well-formed placeholder of a template with its format, the text after the name's colon (`None` for a plain
/// `{name}`), in order of appearance and with repeats. STR-005A's kinds (Q-2628) are checked against these.
pub fn placeholder_formats(template: &str) -> impl Iterator<Item = (&str, Option<&str>)> {
    let mut remaining = template;
    std::iter::from_fn(move || {
        while !remaining.is_empty() {
            let (token, rest) = next(remaining);
            remaining = rest;
            if let Token::Slot(raw, slot) = token {
                let tail = raw.get(1 + slot.name.len()..raw.len() - 1).unwrap_or_default();
                return Some((slot.name, tail.strip_prefix(':')));
            }
        }
        None
    })
}

fn next(input: &str) -> (Token<'_>, &str) {
    if let Some(rest) = input.strip_prefix("{{") {
        return (Token::Brace("{"), rest);
    }
    if let Some(rest) = input.strip_prefix("}}") {
        return (Token::Brace("}"), rest);
    }
    if let Some(inner) = input.strip_prefix('{') {
        let end = slot_end(inner);
        let (raw, rest) = input.split_at(end + 1);
        if let Some(slot) = raw
            .strip_suffix('}')
            .and_then(|s| s.get(1..))
            .and_then(parse_slot)
        {
            return (Token::Slot(raw, slot), rest);
        }
        return (Token::Invalid(raw), rest);
    }
    if let Some(rest) = input.strip_prefix('}') {
        return (Token::Invalid("}"), rest);
    }
    let (plain, rest) = input.split_at(input.find(['{', '}']).unwrap_or(input.len()));
    (Token::Text(plain), rest)
}

// Find the closing brace, stopping before an unexpected opening brace to allow recovery.
// In plural branches a doubled brace is content, even when the next brace closes the slot.
fn slot_end(inner: &str) -> usize {
    let prefix_end = inner.find([':', '{', '}']).unwrap_or(inner.len());
    let tail = inner.get(prefix_end..).unwrap_or("");
    let plural = tail.starts_with(":plural:");
    let mut braces = tail.match_indices(['{', '}']).peekable();
    while let Some((i, brace)) = braces.next() {
        if plural && braces.next_if(|next| *next == (i + 1, brace)).is_some() {
            continue;
        }
        return prefix_end + i + usize::from(brace == "}");
    }
    inner.len()
}

fn parse_slot(inner: &str) -> Option<Slot<'_>> {
    let (name, format) = inner
        .split_once(':')
        .map_or((inner, None), |(name, format)| (name, Some(format)));
    if !is_placeholder_name(name) {
        return None;
    }
    let spec = match format {
        None => Spec::Default,
        Some("int") => Spec::Int,
        Some("int:grouped") => Spec::Grouped,
        Some("time") => Spec::Time,
        Some(format) => {
            if let Some(width) = format.strip_prefix("int:0") {
                // N is one digit, 1 to 9; anything else is malformed.
                match width.as_bytes() {
                    [digit @ b'1'..=b'9'] => Spec::Padded(i16::from(digit - b'0')),
                    _ => return None,
                }
            } else if let Some(digits) = format.strip_prefix("float:") {
                Spec::Float(precision(digits)?, 0)
            } else if let Some((width, digits)) = format.split_once('.')
                && let Some(width) = match width.as_bytes() {
                    [] => Some(0),
                    // W is one digit, 1 to 9 (Q-2019).
                    [digit @ b'1'..=b'9'] => Some(usize::from(digit - b'0')),
                    _ => None,
                }
            {
                Spec::Float(precision(digits)?, width)
            } else {
                Spec::Plural(parse_branches(format.strip_prefix("plural:")?)?)
            }
        }
    };
    Some(Slot { name, spec })
}

/// A `float:N`, `.N` or `W.N` precision: one or more ASCII digits, at most [`MAX_PRECISION`].
fn precision(digits: &str) -> Option<usize> {
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits
        .parse()
        .ok()
        .filter(|&precision| precision <= MAX_PRECISION)
}

fn parse_branches(input: &str) -> Option<Branches<'_>> {
    let mut branches = [None; 6];
    for branch in input.split('|') {
        let (category, text) = branch.split_once('=')?;
        let category = PluralCategory::get_for_cldr_string(category)?;
        if branches
            .get_mut(category_index(category))?
            .replace(text)
            .is_some()
        {
            return None;
        }
    }
    branches.get(category_index(PluralCategory::Other))?.as_ref()?;
    Some(branches)
}

fn category_index(category: PluralCategory) -> usize {
    match category {
        PluralCategory::Zero => 0,
        PluralCategory::One => 1,
        PluralCategory::Two => 2,
        PluralCategory::Few => 3,
        PluralCategory::Many => 4,
        PluralCategory::Other => 5,
    }
}

/// Reuse the formatter for strings in the same language. For a fallback, use the template's language.
#[derive(Debug)]
pub struct Formatter {
    plain: Option<DecimalFormatter>,
    grouped: Option<DecimalFormatter>,
    plurals: Option<PluralRules>,
    duration_style: DurationStyle,
    default_float_precision: Option<usize>,
    unknown_tags: UnknownTags,
}

impl Formatter {
    pub fn new(language: &str) -> Self {
        let locale: Locale = language.parse().unwrap_or(Locale::UNKNOWN);
        Self {
            plain: DecimalFormatter::try_new((&locale).into(), GroupingStrategy::Never.into()).ok(),
            grouped: DecimalFormatter::try_new((&locale).into(), GroupingStrategy::Always.into()).ok(),
            plurals: PluralRules::try_new_cardinal((&locale).into()).ok(),
            duration_style: DurationStyle::for_locale(&locale),
            default_float_precision: None,
            unknown_tags: UnknownTags::default(),
        }
    }

    /// Give unqualified floating-point placeholders a fixed precision.
    pub fn with_default_float_precision(mut self, places: usize) -> Self {
        self.default_float_precision = Some(places.min(MAX_PRECISION));
        self
    }

    pub fn with_unknown_tags(mut self, unknown: UnknownTags) -> Self {
        self.unknown_tags = unknown;
        self
    }

    /// Format plain text. Use [Self::format_markup] when the control enables markup.
    pub fn format<'a>(&self, template: &str, args: impl FnMut(&str) -> Option<Value<'a>>) -> String {
        self.format_string(None, template, args)
    }

    /// As [Self::format], for the text of the string `id`: the warning for a placeholder it cannot fill names the
    /// string (STR-013).
    pub fn format_text<'a>(
        &self,
        id: &str,
        template: &str,
        args: impl FnMut(&str) -> Option<Value<'a>>,
    ) -> String {
        self.format_string(Some(id), template, args)
    }

    fn format_string<'a>(
        &self,
        id: Option<&str>,
        template: &str,
        args: impl FnMut(&str) -> Option<Value<'a>>,
    ) -> String {
        let mut output = String::with_capacity(template.len());
        self.render(id, template, args, |text, _trusted| output.push_str(text));
        output
    }

    /// Interpret content tags while keeping substitutions literal, including player-provided strings.
    pub fn format_markup<'a>(
        &self,
        template: &str,
        args: impl FnMut(&str) -> Option<Value<'a>>,
    ) -> Vec<Span> {
        self.format_markup_string(None, template, args)
    }

    /// As [Self::format_markup], for the text of the string `id`, which the warning for a placeholder it cannot fill
    /// names (STR-013).
    pub fn format_markup_text<'a>(
        &self,
        id: &str,
        template: &str,
        args: impl FnMut(&str) -> Option<Value<'a>>,
    ) -> Vec<Span> {
        self.format_markup_string(Some(id), template, args)
    }

    fn format_markup_string<'a>(
        &self,
        id: Option<&str>,
        template: &str,
        args: impl FnMut(&str) -> Option<Value<'a>>,
    ) -> Vec<Span> {
        let mut markup = Parser::new(self.unknown_tags);
        let mut content = String::new();
        self.render(id, template, args, |text, trusted| {
            if trusted {
                content.push_str(text);
            } else {
                markup.push_content(&content);
                content.clear();
                markup.push_literal(text);
            }
        });
        markup.push_content(&content);
        markup.finish()
    }

    fn render<'a>(
        &self,
        id: Option<&str>,
        template: &str,
        mut args: impl FnMut(&str) -> Option<Value<'a>>,
        mut emit: impl FnMut(&str, bool),
    ) {
        let mut input = template;
        // STR-013: the malformed placeholders, warned about once for the text.
        let mut malformed: Option<(&str, u64)> = None;
        while !input.is_empty() {
            let (token, rest) = next(input);
            input = rest;
            match token {
                Token::Text(text) | Token::Brace(text) => emit(text, true),
                Token::Invalid(raw) => {
                    malformed.get_or_insert((raw, 0)).1 += 1;
                    emit(raw, false);
                }
                Token::Slot(raw, slot) => match args(slot.name) {
                    Some(Value::Blank) => {}
                    Some(value) if self.render_slot(value, slot.spec, &mut emit) => {}
                    value => {
                        // STR-013: the text and, where the caller knows it, the string's id say which text kept its
                        // placeholder; a test run fails on this warning (TST-057).
                        tracing::warn!(
                            argument = slot.name,
                            missing = value.is_none(),
                            placeholder = raw,
                            kind = value.map_or("none", |value| value.kind()),
                            string_id = id,
                            text = template,
                            "unusable string format argument"
                        );
                        emit(raw, false);
                    }
                },
            }
        }
        if let Some((placeholder, count)) = malformed {
            // STR-013: once per text, naming its first malformed placeholder and how many it has; a test run fails on
            // this warning too (TST-057).
            tracing::warn!(
                placeholder,
                malformed = count,
                string_id = id,
                text = template,
                "malformed string format placeholder"
            );
        }
    }

    fn render_slot(&self, value: Value<'_>, spec: Spec<'_>, emit: &mut impl FnMut(&str, bool)) -> bool {
        match spec {
            Spec::Default => match value {
                Value::Text(text) | Value::Shown { text, .. } => emit(text, false),
                Value::Time(time) => emit(&self.duration(time), false),
                Value::Float(_) if let Some(precision) = self.default_float_precision => {
                    return self.render_slot(value, Spec::Float(precision, 0), emit);
                }
                number => {
                    let Some(number) = number.decimal() else {
                        return false;
                    };
                    emit(&self.number(&number, false), false);
                }
            },
            Spec::Int | Spec::Grouped | Spec::Padded(_) => {
                let Some(mut number) = value.integer() else {
                    return false;
                };
                if let Spec::Padded(width) = spec {
                    // N digits after any sign, so -5 in `int:02` is -05. Never trim the leading zeros of text such
                    // as "005", which are kept as minimum digits (STR-013), nor digits wider than N.
                    let digits = number.absolute.magnitude_range().end() + 1;
                    number.absolute.pad_start(width.max(digits));
                }
                emit(&self.number(&number, matches!(spec, Spec::Grouped)), false);
            }
            Spec::Float(precision, width) => {
                let number = match value {
                    Value::Float(value) if value.is_finite() => format!("{value:.precision$}").parse().ok(),
                    value => value.decimal().map(|mut number| {
                        number.round(-(precision as i16));
                        number.absolute.pad_end(-(precision as i16));
                        number
                    }),
                };
                let Some(number) = number else {
                    return false;
                };
                let text = self.number(&number, false);
                // `W.N` (Q-2019): spaces on the left up to W characters, as C's `%W.Nf`.
                let pad = width.saturating_sub(text.chars().count());
                emit(&format!("{:pad$}{text}", ""), false);
            }
            Spec::Time => {
                let duration = match value {
                    Value::Time(time) => Some(time),
                    Value::UInt(seconds) | Value::Shown { number: seconds, .. } => {
                        Some(Duration::from_secs(seconds))
                    }
                    Value::Int(seconds) => u64::try_from(seconds).ok().map(Duration::from_secs),
                    Value::Text(text) if is_integer_text(text) => text.parse().ok().map(Duration::from_secs),
                    _ => None,
                };
                let Some(time) = duration else {
                    return false;
                };
                emit(&self.duration(time), false);
            }
            Spec::Plural(branches) => {
                let Some(number) = value.decimal() else {
                    return false;
                };
                let category = self
                    .plurals
                    .as_ref()
                    .map_or(PluralCategory::Other, |rules| rules.category_for(&number));
                let branch = branches
                    .get(category_index(category))
                    .copied()
                    .flatten()
                    .or_else(|| {
                        branches
                            .get(category_index(PluralCategory::Other))
                            .copied()
                            .flatten()
                    });
                let Some(branch) = branch else {
                    return false;
                };
                let count = self.number(&number, true);
                for (index, part) in branch.split('#').enumerate() {
                    if index != 0 {
                        emit(&count, false);
                    }
                    let literal = part.replace("{{", "{").replace("}}", "}");
                    emit(&literal, true);
                }
            }
        }
        true
    }

    fn number(&self, number: &Decimal, grouped: bool) -> String {
        let formatter = if grouped { &self.grouped } else { &self.plain };
        formatter
            .as_ref()
            .map_or_else(|| number.to_string(), |f| f.format(number).to_string())
    }

    fn duration(&self, duration: Duration) -> String {
        let seconds = duration.as_secs();
        let part = |value, width| {
            let mut number = Decimal::from(value);
            number.absolute.pad_start(width);
            self.number(&number, false)
        };
        let has_hours = seconds >= 3600;
        let (prefix, first, second, width) = self.duration_style.pattern(has_hours);
        let tail = part(seconds % 60, 2);
        if has_hours {
            let hours = part(seconds / 3600, width);
            let minutes = part(seconds / 60 % 60, 2);
            format!("{prefix}{hours}{first}{minutes}{second}{tail}")
        } else {
            let minutes = part(seconds / 60, width);
            format!("{prefix}{minutes}{second}{tail}")
        }
    }
}

#[derive(Debug)]
enum DurationStyle {
    Standard,
    Dots,
    LowerSaxon,
    Padded,
    PaddedHours,
    Ewe,
}

impl DurationStyle {
    // CLDR 49 common/main durationUnit patterns (ms and hms). Unspecified locales inherit root.
    fn for_locale(locale: &Locale) -> Self {
        match locale.id.language.as_str() {
            "da" | "fi" | "id" | "nb" | "nn" | "no" | "si" | "sr" | "su" | "sv" => Self::Dots,
            "nds" => Self::LowerSaxon,
            "af" | "ba" | "be" | "ia" | "lt" | "scn" | "tok" => Self::Padded,
            "es" if locale.id.region.is_some_and(|region| region.as_str() == "CL") => Self::Padded,
            "mn" if locale.id.script.is_none_or(|script| script.as_str() != "Mong") => Self::PaddedHours,
            "tk" => Self::PaddedHours,
            "ee" => Self::Ewe,
            _ => Self::Standard,
        }
    }

    fn pattern(&self, has_hours: bool) -> (&'static str, char, char, i16) {
        match self {
            Self::Dots => ("", '.', '.', 1),
            Self::LowerSaxon => ("", '.', ':', 1),
            Self::Padded => ("", ':', ':', 2),
            Self::PaddedHours => ("", ':', ':', if has_hours { 2 } else { 1 }),
            Self::Ewe => (if has_hours { "ga " } else { "aɖabaƒoƒo " }, ':', ':', 1),
            Self::Standard => ("", ':', ':', 1),
        }
    }
}

// Message arguments are text (32-messages `Args`), so a typed slot (STR-010) also takes text written as a plain
// ASCII decimal number: an optional `-`, digits and, for `float` and `plural` only, a fraction; `time` takes a
// non-negative integer of seconds. Leading zeros are kept as minimum digits, so "05" fills `{mm:int}` as "05".
// Other text in a typed slot is unusable (STR-013).
pub(super) fn is_integer_text(text: &str) -> bool {
    let digits = text.strip_prefix('-').unwrap_or(text);
    !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
}

pub(super) fn is_decimal_text(text: &str) -> bool {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, "0"));
    is_integer_text(whole) && is_integer_text(fraction) && !fraction.starts_with('-')
}

impl Value<'_> {
    // The variant's name, for logs that must not carry the argument's text.
    fn kind(self) -> &'static str {
        match self {
            Self::Text(_) => "text",
            Self::Blank => "blank",
            Self::Int(_) => "int",
            Self::UInt(_) => "uint",
            Self::WideUInt(_) => "wide_uint",
            Self::Shown { .. } => "shown",
            Self::Float(_) => "float",
            Self::Time(_) => "time",
        }
    }

    fn integer(self) -> Option<Decimal> {
        match self {
            Self::Int(value) => Some(value.into()),
            Self::UInt(value) | Self::Shown { number: value, .. } => Some(value.into()),
            Self::WideUInt(value) => Some(value.into()),
            // STR-005A (Q-2628): a `time` value takes what `int` takes, as whole seconds.
            Self::Time(time) => Some(time.as_secs().into()),
            Self::Text(text) if is_integer_text(text) => text.parse().ok(),
            _ => None,
        }
    }

    fn decimal(self) -> Option<Decimal> {
        match self {
            Self::Float(value) if value.is_finite() => value.to_string().parse().ok(),
            Self::Text(text) if is_decimal_text(text) => text.parse().ok(),
            _ => self.integer(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // T-CSC-12 and WKC-081 use the same UTC calendar-date formatting.
    #[test]
    fn t_csc_12_calendar_date_uses_icu_locale_patterns() {
        for (language, expected) in [
            ("en-US", "2/29/2024"),
            ("fr-CA", "2024-02-29"),
            ("ko", "2024/2/29"),
        ] {
            assert_eq!(calendar_date(language, 2024, 2, 29).as_deref(), Some(expected));
        }
    }

    #[test]
    fn t_csc_12_calendar_date_falls_back_to_iso() {
        for language in ["qaa", "qaa-u-nu-arab", "invalid_tag"] {
            assert_eq!(calendar_date(language, 2024, 2, 9).as_deref(), Some("2024-02-09"));
        }
        assert_eq!(calendar_date("qaa", -1, 2, 9).as_deref(), Some("-0001-02-09"));
        assert_eq!(calendar_date("en-US", 2023, 2, 29), None);
    }

    #[test]
    fn t_str_02_numbers_times_and_braces() {
        let template = "{{{integer:int}}} {integer:int:grouped} {decimal:float:2} {duration:time} {name}";
        let args = |name: &str| match name {
            "integer" => Some(Value::Int(12345)),
            "decimal" => Some(Value::Float(12.5)),
            "duration" => Some(Value::Time(Duration::from_secs(3661))),
            "name" => Some(Value::Text("test")),
            _ => None,
        };
        assert_eq!(validate(template), Ok(()));
        assert_eq!(
            Formatter::new("en").format(template, args),
            "{12345} 12,345 12.50 1:01:01 test"
        );
        assert_eq!(
            Formatter::new("de").format(template, args),
            "{12345} 12.345 12,50 1:01:01 test"
        );
        assert_eq!(Formatter::new("ar-EG").format("{duration:time}", args), "١:٠١:٠١");
        assert_eq!(Formatter::new("fi").format("{duration:time}", args), "1.01.01");
        assert_eq!(Formatter::new("lt").format("{duration:time}", args), "01:01:01");
    }

    #[test]
    fn t_str_02_cldr_cardinal_categories() {
        let template = "{n:plural:zero=# zero|one=# one|two=# two|few=# few|many=# many|other=# other}";
        for (lang, cases) in [
            ("en", &[(1, "one"), (0, "other"), (2, "other")][..]),
            ("ko", &[(1, "other"), (2, "other")][..]),
            (
                "ru",
                &[(1, "one"), (2, "few"), (5, "many"), (21, "one"), (22, "few")][..],
            ),
            (
                "ar",
                &[
                    (0, "zero"),
                    (1, "one"),
                    (2, "two"),
                    (3, "few"),
                    (11, "many"),
                    (100, "other"),
                ][..],
            ),
        ] {
            let format = Formatter::new(lang);
            for (n, category) in cases {
                let text = format.format(template, |_| Some(Value::Int(*n)));
                assert!(text.ends_with(category), "{lang} {n}: {text}");
            }
        }
        assert_eq!(
            Formatter::new("ru").format(template, |_| Some(Value::Float(1.5))),
            "1,5 other"
        );
        assert_eq!(
            Formatter::new("en").format("{n:plural:other={{#}} items}", |_| Some(Value::Int(1))),
            "{1} items"
        );
    }

    #[test]
    fn t_str_02_missing_arguments_and_malformed_placeholders() {
        let format = Formatter::new("en");
        for malformed in [
            "{",
            "}",
            "{x:}",
            "{x:int:bad}",
            "{x:float:4000}",
            "{x:float:+2}",
            "{x:plural:one=x}",
            "{x:plural:other=x|other=y}",
            "{x:plural:other}",
            "{x:plural:other={{x",
            "{한글}",
        ] {
            assert!(validate(malformed).is_err(), "{malformed}");
            assert_eq!(format.format(malformed, |_| None), malformed);
        }
        assert_eq!(format.format("{x} {x:int}", |_| None), "{x} {x:int}");
        for (template, text) in [
            ("{x:int}", "seven"),
            ("{x:int}", "1,234"),
            ("{x:int}", "1.5"),
            ("{x:int}", ""),
            ("{x:int}", " 7"),
            ("{x:float:1}", "1."),
            ("{x:time}", "-5"),
            ("{x:plural:other=#}", "x"),
        ] {
            assert_eq!(
                format.format(template, |_| Some(Value::Text(text))),
                template,
                "{text:?}"
            );
        }
    }

    /// STR-013: the warning for a placeholder the formatter cannot fill names the argument, the placeholder, the
    /// text and, given one, the string's id: what a test run reports when it fails on it (TST-057). A malformed
    /// placeholder warns once for its text, naming the first and their count. A filled placeholder and doubled braces
    /// log nothing.
    #[test]
    fn str_013_the_unusable_argument_warning_names_the_placeholder_text_and_string() {
        use std::{
            collections::BTreeMap,
            sync::{Arc, Mutex},
        };

        use tracing::{
            Event, Level, Metadata, Subscriber,
            field::{Field, Visit},
            span,
        };

        type Fields = BTreeMap<String, String>;

        #[derive(Clone, Default)]
        struct Warnings(Arc<Mutex<Vec<Fields>>>);

        struct Record<'a>(&'a mut Fields);

        impl Visit for Record<'_> {
            fn record_str(&mut self, field: &Field, value: &str) {
                self.0.insert(field.name().to_owned(), value.to_owned());
            }

            fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
                self.0.insert(field.name().to_owned(), format!("{value:?}"));
            }
        }

        impl Subscriber for Warnings {
            fn enabled(&self, metadata: &Metadata<'_>) -> bool {
                *metadata.level() == Level::WARN
            }

            fn new_span(&self, _: &span::Attributes<'_>) -> span::Id {
                span::Id::from_u64(1)
            }

            fn record(&self, _: &span::Id, _: &span::Record<'_>) {}

            fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}

            fn event(&self, event: &Event<'_>) {
                let mut fields = Fields::new();
                event.record(&mut Record(&mut fields));
                self.0.lock().unwrap().push(fields);
            }

            fn enter(&self, _: &span::Id) {}

            fn exit(&self, _: &span::Id) {}
        }

        let warnings = Warnings::default();
        let dispatch = tracing::Dispatch::new(warnings.clone());
        // `tracing` caches whether a call site is wanted when a thread first reaches it; with a single dispatcher
        // registered it asks only that thread's own, so another test reaching the warning first would hide it from
        // this one. With two registered, it asks both.
        let _second = tracing::Dispatch::new(Warnings::default());
        let en = Formatter::new("en");
        tracing::dispatcher::with_default(&dispatch, || {
            assert_eq!(
                en.format_text("hud.synthetic.arrows", "{count:int} arrows", |_| Some(
                    Value::Text("many")
                )),
                "{count:int} arrows"
            );
            assert_eq!(en.format("left: {left}", |_| None), "left: {left}");
            let spans = en.format_markup_text("hud.synthetic.gold", "<b>{gold}</b>", |_| None);
            assert_eq!(
                spans.iter().map(|span| span.text.as_str()).collect::<String>(),
                "{gold}"
            );
            assert_eq!(
                en.format_text("hud.synthetic.arrows", "{count:int} arrows", |_| Some(
                    Value::UInt(3)
                )),
                "3 arrows"
            );
            assert_eq!(
                en.format_text("hud.synthetic.cost", "{cost:} gold} for {n}", |_| Some(
                    Value::UInt(2)
                )),
                "{cost:} gold} for 2"
            );
            assert_eq!(en.format("{{braces}} stay", |_| None), "{braces} stay");
        });
        let warning = |message: &str, pairs: &[(&str, &str)]| -> Fields {
            pairs
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                .chain([("message".to_owned(), message.to_owned())])
                .collect()
        };
        let fields = |pairs: &[(&str, &str)]| warning("unusable string format argument", pairs);
        let malformed = |pairs: &[(&str, &str)]| warning("malformed string format placeholder", pairs);
        assert_eq!(
            *warnings.0.lock().unwrap(),
            [
                fields(&[
                    ("argument", "count"),
                    ("missing", "false"),
                    ("placeholder", "{count:int}"),
                    ("kind", "text"),
                    ("string_id", "hud.synthetic.arrows"),
                    ("text", "{count:int} arrows"),
                ]),
                fields(&[
                    ("argument", "left"),
                    ("missing", "true"),
                    ("placeholder", "{left}"),
                    ("kind", "none"),
                    ("text", "left: {left}"),
                ]),
                fields(&[
                    ("argument", "gold"),
                    ("missing", "true"),
                    ("placeholder", "{gold}"),
                    ("kind", "none"),
                    ("string_id", "hud.synthetic.gold"),
                    ("text", "<b>{gold}</b>"),
                ]),
                malformed(&[
                    ("placeholder", "{cost:}"),
                    ("malformed", "2"),
                    ("string_id", "hud.synthetic.cost"),
                    ("text", "{cost:} gold} for {n}"),
                ]),
            ]
        );
    }

    // Message arguments arrive as text (32-messages `Args`): numeric text fills typed slots, keeping leading zeros.
    #[test]
    fn t_str_02_numeric_text_fills_typed_slots() {
        let en = Formatter::new("en");
        let text = |value| move |_: &str| Some(Value::Text(value));
        assert_eq!(en.format("{x:int}", text("7")), "7");
        assert_eq!(en.format("{x:int}", text("-12")), "-12");
        assert_eq!(
            en.format("{h:int}:{m:int}", |name| Some(Value::Text(if name == "h" {
                "9"
            } else {
                "05"
            }))),
            "9:05"
        );
        assert_eq!(en.format("{x:int:grouped}", text("1234567")), "1,234,567");
        assert_eq!(en.format("{x:float:2}", text("1.5")), "1.50");
        assert_eq!(en.format("{x:float:1}", text("2.25")), "2.2");
        assert_eq!(en.format("{x:float:1}", text("3")), "3.0");
        assert_eq!(en.format("{x:time}", text("3661")), "1:01:01");
        assert_eq!(
            en.format("{n:plural:one=# item|other=# items}", text("1")),
            "1 item"
        );
        assert_eq!(
            en.format("{n:plural:one=# item|other=# items}", text("2.5")),
            "2.5 items"
        );
        assert_eq!(Formatter::new("ar-EG").format("{x:int}", text("05")), "٠٥");
        assert_eq!(en.format("{x}", text("05")), "05");
    }

    // STR-010's `int:0N` (Q-1570): at least N digits, in the language's digits, never grouped.
    #[test] // STR-005A: declarations and templates share one name rule; placeholders come in order of appearance.
    fn str_005a_placeholder_names_follow_the_formatter_rule() {
        for name in ["a", "_", "Name", "war_2", "item.name", "_a.b9"] {
            assert!(is_placeholder_name(name), "{name}");
            let template = format!("{{{name}}}");
            assert_eq!(placeholders(&template).collect::<Vec<_>>(), [name]);
        }
        for name in ["", "1st", "a b", "a..b", "a.", ".a", "a-b", "é", "a:int", "{a}"] {
            assert!(!is_placeholder_name(name), "{name}");
        }
        let template = "{{x}} {b:int} {a} {b} {c:plural:one=# {{d}}|other=#} {bad {e:time} {1x} }";
        assert_eq!(
            placeholders(template).collect::<Vec<_>>(),
            ["b", "a", "b", "c", "e"]
        );
        assert_eq!(placeholders("no slots {{here}}").count(), 0);
    }

    // STR-010 (Q-2019): `.N` is `float:N`, and `W.N` pads it with spaces on the left to at least W characters (W one
    // digit, 1 to 9), as C's `%W.Nf`: `{value:2.0}` prints 0 as " 0". A wider number shows in full; anything else
    // after the colon stays malformed.
    #[test]
    fn str_010_q2019_dot_n_and_w_dot_n_number_formats() {
        let en = Formatter::new("en");
        for (template, value, expected) in [
            ("{v:.0}", Value::Float(72.6), "73"),
            ("{v:.2}", Value::Float(7.25), "7.25"),
            ("{v:.2}", Value::UInt(3), "3.00"),
            ("{v:2.0}", Value::Float(0.0), " 0"),
            ("{v:2.0}", Value::Float(7.0), " 7"),
            ("{v:2.0}", Value::Float(12.0), "12"),
            ("{v:2.0}", Value::Float(123.0), "123"),
            ("{v:6.2}", Value::Float(7.5), "  7.50"),
            ("{v:1.0}", Value::UInt(0), "0"),
            ("{v:9.0}", Value::UInt(5), "        5"),
            ("EXP : {v:2.0}", Value::Float(0.0), "EXP :  0"),
        ] {
            assert_eq!(validate(template), Ok(()), "{template}");
            assert_eq!(
                en.format(template, |_| Some(value)),
                expected,
                "{template} {value:?}"
            );
        }
        for template in [
            "{v:0.1}", "{v:10.1}", "{v:.}", "{v:2.}", "{v:a.1}", "{v:2.x}", "{v:.99}",
        ] {
            assert!(validate(template).is_err(), "{template}");
        }
    }

    #[test]
    fn t_str_02_padded_int() {
        let en = Formatter::new("en");
        for (template, value, expected) in [
            ("{m:int:02}", Value::UInt(5), "05"),
            ("{m:int:02}", Value::Int(0), "00"),
            ("{m:int:01}", Value::UInt(0), "0"),
            ("{m:int:01}", Value::UInt(7), "7"),
            ("{m:int:04}", Value::UInt(42), "0042"),
            ("{m:int:09}", Value::UInt(42), "000000042"),
            // Wider than N: every digit shows, and no group separator.
            ("{m:int:02}", Value::UInt(12345), "12345"),
            ("{m:int:02}", Value::UInt(1_234_567), "1234567"),
            (
                "{m:int:03}",
                Value::WideUInt(u128::from(u64::MAX) + 1),
                "18446744073709551616",
            ),
            // N counts digits, not the sign.
            ("{m:int:02}", Value::Int(-5), "-05"),
            ("{m:int:03}", Value::Int(-42), "-042"),
            ("{m:int:02}", Value::Int(-123), "-123"),
            // Numeric text (STR-013) pads the same and keeps its own leading zeros.
            ("{m:int:02}", Value::Text("5"), "05"),
            ("{m:int:02}", Value::Text("-5"), "-05"),
            ("{m:int:02}", Value::Text("005"), "005"),
            ("{m:int:03}", Value::Text("05"), "005"),
            ("{m:int:02}", Value::Shown { text: "5", number: 5 }, "05"),
            ("{h}:{m:int:02}", Value::UInt(9), "9:09"),
        ] {
            assert_eq!(validate(template), Ok(()), "{template}");
            assert_eq!(
                en.format(template, |_| Some(value)),
                expected,
                "{template} {value:?}"
            );
        }
        assert_eq!(
            Formatter::new("ar-EG").format("{m:int:02}", |_| Some(Value::UInt(5))),
            "٠٥"
        );
        assert_eq!(
            Formatter::new("ar-EG").format("{m:int:03}", |_| Some(Value::Text("7"))),
            "٠٠٧"
        );
        assert_eq!(
            Formatter::new("hi-IN-u-nu-deva").format("{m:int:02}", |_| Some(Value::UInt(5))),
            "०५"
        );
        for unusable in [
            Value::Float(5.0),
            Value::Text("1.5"),
            Value::Text("05:00"),
            Value::Text(""),
        ] {
            assert_eq!(
                en.format("{m:int:02}", |_| Some(unusable)),
                "{m:int:02}",
                "{unusable:?}"
            );
        }
        assert_eq!(en.format("{m:int:02}", |_| None), "{m:int:02}");
        // N outside 1 to 9, or another shape, is a malformed placeholder: the build warns and it draws as text.
        for malformed in [
            "{m:int:0}",
            "{m:int:00}",
            "{m:int:010}",
            "{m:int:002}",
            "{m:int:2}",
            "{m:int:-2}",
            "{m:int:0a}",
            "{m:int:0+2}",
            "{m:int:0 2}",
            "{m:int:02:}",
            "{m:int:02:grouped}",
            "{m:int:٠٢}",
        ] {
            assert!(validate(malformed).is_err(), "{malformed}");
            assert_eq!(en.format(malformed, |_| Some(Value::UInt(5))), malformed);
        }
    }

    #[test]
    fn t_str_02_shown_numbers_keep_their_text_in_untyped_slots() {
        let en = Formatter::new("en");
        let shown = |_: &str| {
            Some(Value::Shown {
                text: "1.234 gold",
                number: 1234,
            })
        };
        assert_eq!(en.format("{x}", shown), "1.234 gold");
        assert_eq!(
            en.format("{x:int}|{x:int:grouped}|{x:float:1}", shown),
            "1234|1,234|1234.0"
        );
        assert_eq!(
            en.format("{x:time}|{x:plural:one=#|other=# pts}", shown),
            "20:34|1,234 pts"
        );
    }
}
