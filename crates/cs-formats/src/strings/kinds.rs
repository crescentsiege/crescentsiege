//! STR-005A kinds (Q-2628): the kinds of value an engine declaration's argument name can carry, and the STR-010
//! formats each kind can fill. They are for tools and tests: neither `.csstr` nor a content source carries them.

use std::fmt;

use super::format::{Value, is_decimal_text, is_integer_text, placeholder_formats};

/// A kind of value the client gives an argument name (STR-005A).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ArgKind {
    /// Text: takes no numeric or `time` format.
    Text,
    /// An integer: takes any format but `time`.
    Int,
    /// A number with a fraction: takes `float:N`, `.N`, `W.N` and `plural`.
    Number,
    /// A duration in whole seconds: takes `time` and what `int` takes.
    Time,
}

/// The classes of STR-010 format, as the kinds tell them apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FormatClass {
    /// `{name}`, no format.
    Plain,
    /// `int`, `int:grouped` and `int:0N`.
    Integer,
    /// `float:N`, `.N` and `W.N`.
    Decimal,
    Plural,
    Time,
}

impl FormatClass {
    /// The class of a well-formed slot's format ([`placeholder_formats`]).
    fn of(format: Option<&str>) -> Self {
        match format {
            None => Self::Plain,
            Some(format) if format.starts_with("plural:") => Self::Plural,
            Some("time") => Self::Time,
            Some(format) if format == "int" || format.starts_with("int:") => Self::Integer,
            Some(_) => Self::Decimal,
        }
    }
}

impl ArgKind {
    pub const ALL: [Self; 4] = [Self::Text, Self::Int, Self::Number, Self::Time];

    /// The kind's name as STR-005A writes it: `text`, `int`, `number` or `time`.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Int => "int",
            Self::Number => "number",
            Self::Time => "time",
        }
    }

    /// The kind [`name`](Self::name) gives.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// Whether every value of this kind fills a slot with `format`, the text after the name's colon (`None` for a
    /// plain `{name}`, which every kind fills).
    pub fn takes(self, format: Option<&str>) -> bool {
        let class = FormatClass::of(format);
        match self {
            Self::Text => class == FormatClass::Plain,
            Self::Int => class != FormatClass::Time,
            Self::Number => matches!(
                class,
                FormatClass::Plain | FormatClass::Decimal | FormatClass::Plural
            ),
            Self::Time => true,
        }
    }

    /// Whether `value` is of this kind. A typed value is of its type's kind: an integer (`Int`, `UInt`, `WideUInt`,
    /// `Shown`) of `int`, a finite `Float` of `number`, a `Time` of `time`. Text is of `text`, and also of each kind
    /// STR-013 lets it fill: a plain ASCII integer of `int`, a plain decimal of `number`, and a non-negative integer
    /// of `time`. A `Blank` shows nothing, so it is of every kind.
    pub fn holds(self, value: Value<'_>) -> bool {
        match (self, value) {
            (_, Value::Blank)
            | (Self::Text, Value::Text(_))
            | (Self::Int, Value::Int(_) | Value::UInt(_) | Value::WideUInt(_) | Value::Shown { .. })
            | (Self::Time, Value::Time(_)) => true,
            (Self::Number, Value::Float(value)) => value.is_finite(),
            (Self::Int, Value::Text(text)) => is_integer_text(text),
            (Self::Number, Value::Text(text)) => is_decimal_text(text),
            (Self::Time, Value::Text(text)) => is_integer_text(text) && !text.starts_with('-'),
            _ => false,
        }
    }
}

impl fmt::Display for ArgKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A placeholder whose format one of its name's kinds can't fill (STR-005A).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnfilledFormat<'a> {
    pub name: &'a str,
    pub format: &'a str,
    pub kind: ArgKind,
}

/// Each placeholder of `template` with a format that a kind of its name can't fill, once per name, format and kind,
/// in order of appearance. `kinds` gives a name's declared kinds; a name it gives none for is not checked.
pub fn unfilled_formats<'t, 'k>(
    template: &'t str,
    kinds: impl Fn(&str) -> Option<&'k [ArgKind]>,
) -> Vec<UnfilledFormat<'t>> {
    let mut found = Vec::new();
    for (name, format) in placeholder_formats(template) {
        let (Some(format), Some(declared)) = (format, kinds(name)) else {
            continue;
        };
        for &kind in declared.iter().filter(|kind| !kind.takes(Some(format))) {
            let unfilled = UnfilledFormat { name, format, kind };
            if !found.contains(&unfilled) {
                found.push(unfilled);
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::strings::format::Formatter;

    const FORMATS: [&str; 10] = [
        "int",
        "int:grouped",
        "int:03",
        "float:2",
        ".1",
        "3.0",
        "plural:one=# item|other=# items",
        "plural:one=1.5|other=#.5",
        "time",
        "",
    ];

    fn takes(kind: ArgKind) -> Vec<&'static str> {
        FORMATS
            .into_iter()
            .filter(|format| kind.takes((!format.is_empty()).then_some(*format)))
            .collect()
    }

    // STR-005A (Q-2628): `text` takes no numeric or `time` format, `int` takes any but `time`, `number` takes
    // `float:N`, `.N`, `W.N` and `plural`, and `time` takes `time` and what `int` takes; every kind fills a plain
    // `{name}`. A plural branch with a dot is still a plural format.
    #[test]
    fn str_005a_q2628_kinds_take_their_formats() {
        assert_eq!(takes(ArgKind::Text), [""]);
        assert_eq!(
            takes(ArgKind::Int),
            [
                "int",
                "int:grouped",
                "int:03",
                "float:2",
                ".1",
                "3.0",
                "plural:one=# item|other=# items",
                "plural:one=1.5|other=#.5",
                ""
            ]
        );
        assert_eq!(
            takes(ArgKind::Number),
            [
                "float:2",
                ".1",
                "3.0",
                "plural:one=# item|other=# items",
                "plural:one=1.5|other=#.5",
                ""
            ]
        );
        assert_eq!(takes(ArgKind::Time), FORMATS);
        for kind in ArgKind::ALL {
            assert_eq!(ArgKind::from_name(kind.name()), Some(kind));
        }
        assert_eq!(ArgKind::from_name("float"), None);
    }

    // STR-005A (Q-2628): typed values are of their type's kind; text is of `text` and of each numeric kind STR-013
    // lets it fill; a blank is of every kind; a non-finite float is of none.
    #[test]
    fn str_005a_q2628_values_are_of_their_kinds() {
        let kinds = |value: Value<'_>| -> Vec<ArgKind> {
            ArgKind::ALL
                .into_iter()
                .filter(|kind| kind.holds(value))
                .collect()
        };
        use ArgKind::{Int, Number, Text, Time};
        assert_eq!(kinds(Value::Text("Reed")), [Text]);
        assert_eq!(kinds(Value::Text("1,234")), [Text]);
        assert_eq!(kinds(Value::Text("12")), [Text, Int, Number, Time]);
        assert_eq!(kinds(Value::Text("-12")), [Text, Int, Number]);
        assert_eq!(kinds(Value::Text("1.5")), [Text, Number]);
        assert_eq!(kinds(Value::Int(-3)), [Int]);
        assert_eq!(kinds(Value::UInt(3)), [Int]);
        assert_eq!(kinds(Value::WideUInt(3)), [Int]);
        assert_eq!(
            kinds(Value::Shown {
                text: "1,000",
                number: 1000
            }),
            [Int]
        );
        assert_eq!(kinds(Value::Float(0.5)), [Number]);
        assert_eq!(kinds(Value::Float(f64::NAN)), Vec::<ArgKind>::new());
        assert_eq!(kinds(Value::Time(Duration::from_secs(5))), [Time]);
        assert_eq!(kinds(Value::Blank), ArgKind::ALL);
    }

    // STR-005A (Q-2628): a value of a kind fills every format that kind takes, so a text whose formats its names'
    // kinds all take never shows a placeholder as text (STR-013). A `time` value fills the `int` formats as whole
    // seconds.
    #[test]
    fn str_005a_q2628_values_fill_every_format_their_kind_takes() {
        let values = [
            Value::Text("Reed"),
            Value::Text("12"),
            Value::Text("-12"),
            Value::Text("1.5"),
            Value::Int(-3),
            Value::UInt(3),
            Value::WideUInt(3),
            Value::Shown {
                text: "1,000",
                number: 1000,
            },
            Value::Float(0.5),
            Value::Time(Duration::from_secs(90)),
        ];
        let formatter = Formatter::new("en");
        for value in values {
            for kind in ArgKind::ALL.into_iter().filter(|kind| kind.holds(value)) {
                for format in FORMATS {
                    let slot = if format.is_empty() {
                        "{x}".to_owned()
                    } else {
                        format!("{{x:{format}}}")
                    };
                    if kind.takes((!format.is_empty()).then_some(format)) {
                        let shown = formatter.format(&slot, |_| Some(value));
                        assert_ne!(shown, slot, "{value:?} as {kind} in {slot}");
                    }
                }
            }
        }
        assert_eq!(
            formatter.format("{t:int} {t:.1}", |_| Some(Value::Time(Duration::from_secs(90)))),
            "90 90.0"
        );
    }

    // STR-005A (Q-2628): the placeholders whose format a declared kind can't fill, once each; names without kinds and
    // plain placeholders are not checked.
    #[test]
    fn str_005a_q2628_unfilled_formats_name_the_placeholder_and_kind() {
        let declared = |name: &str| -> Option<&'static [ArgKind]> {
            match name {
                "who" => Some(&[ArgKind::Text]),
                "count" => Some(&[ArgKind::Int]),
                "share" => Some(&[ArgKind::Number, ArgKind::Int]),
                "left" => Some(&[ArgKind::Time]),
                _ => None,
            }
        };
        let found = unfilled_formats(
            "{who} {who:int} {count:time} {count:float:1} {share:int} {share:.2} {left:time} {free:time} {who:int}",
            declared,
        );
        assert_eq!(
            found,
            [
                UnfilledFormat {
                    name: "who",
                    format: "int",
                    kind: ArgKind::Text
                },
                UnfilledFormat {
                    name: "count",
                    format: "time",
                    kind: ArgKind::Int
                },
                UnfilledFormat {
                    name: "share",
                    format: "int",
                    kind: ArgKind::Number
                },
            ]
        );
        assert_eq!(
            unfilled_formats("{who} {count:int:grouped}", declared),
            Vec::new()
        );
    }
}
