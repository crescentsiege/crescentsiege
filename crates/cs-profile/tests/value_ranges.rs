//! Range checks of every value type (ARCH-040), property-based and table-driven. Values go through the same
//! path as value files: written as TOML, parsed, checked against the type.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::time::Duration;

use cs_formats::table::ids::is_valid_asset_id;
use cs_profile::{ProfileValue, RecordField, ValueProblem, ValueType, format_duration, parse_duration};
use proptest::prelude::*;

/// Checks `value` (written in TOML syntax) against `ty`, as a value file would.
fn check_toml(ty: &ValueType, value: &str) -> Result<ProfileValue, ValueProblem> {
    let doc: toml::Table = toml::from_str(&format!("x = {value}")).unwrap();
    ty.from_toml(&doc["x"])
}

fn check(ty: &ValueType, value: &ProfileValue) -> Result<ProfileValue, ValueProblem> {
    check_toml(ty, &value.to_string())
}

fn is_range(r: &Result<ProfileValue, ValueProblem>) -> bool {
    matches!(r, Err(ValueProblem::OutOfRange { .. }))
}

proptest! {
    #[test]
    fn int_range(a in any::<i64>(), b in any::<i64>(), v in any::<i64>()) {
        let (min, max) = (a.min(b), a.max(b));
        let ty = ValueType::int(min, max);
        let r = check(&ty, &ProfileValue::Int(v));
        if (min..=max).contains(&v) {
            prop_assert_eq!(r, Ok(ProfileValue::Int(v)));
        } else {
            prop_assert!(is_range(&r));
        }
        // Edges are inclusive.
        prop_assert!(check(&ty, &ProfileValue::Int(min)).is_ok());
        prop_assert!(check(&ty, &ProfileValue::Int(max)).is_ok());
    }

    #[test]
    fn float_range(a in -1e12f64..1e12, b in -1e12f64..1e12, v in prop::num::f64::ANY) {
        let (min, max) = (a.min(b), a.max(b));
        let ty = ValueType::float(min, max);
        let r = check(&ty, &ProfileValue::Float(v));
        if !v.is_finite() {
            prop_assert!(matches!(r, Err(ValueProblem::NotFinite(_))));
        } else if v >= min && v <= max {
            prop_assert_eq!(r, Ok(ProfileValue::Float(if v == 0.0 { 0.0 } else { v })));
        } else {
            prop_assert!(is_range(&r));
        }
        prop_assert!(check(&ty, &ProfileValue::Float(min)).is_ok());
        prop_assert!(check(&ty, &ProfileValue::Float(max)).is_ok());
    }

    #[test]
    fn float_accepts_exact_integers(v in -(1i64 << 53)..(1i64 << 53)) {
        #[allow(clippy::cast_precision_loss)]
        let f = v as f64;
        let ty = ValueType::float(-1e300, 1e300);
        prop_assert_eq!(check(&ty, &ProfileValue::Int(v)), Ok(ProfileValue::Float(f)));
    }

    #[test]
    fn string_length(max_len in 1u32..64, s in ".{0,80}") {
        let ty = ValueType::string(max_len);
        let r = check(&ty, &ProfileValue::Str(s.clone()));
        if s.len() <= max_len as usize {
            prop_assert_eq!(r, Ok(ProfileValue::Str(s)));
        } else {
            let too_long = matches!(r, Err(ValueProblem::TooLong { .. }));
            prop_assert!(too_long);
        }
    }

    #[test]
    fn enum_membership(v in "[a-z_]{1,3}") {
        let ty = ValueType::enumeration(&["a", "b", "c_d", "zz"]);
        let r = check(&ty, &ProfileValue::Str(v.clone()));
        if ["a", "b", "c_d", "zz"].contains(&v.as_str()) {
            prop_assert_eq!(r, Ok(ProfileValue::Str(v)));
        } else {
            let unknown = matches!(r, Err(ValueProblem::UnknownName { .. }));
            prop_assert!(unknown);
        }
    }

    #[test]
    fn asset_id_syntax(v in "[a-zA-Z0-9_./-]{0,12}") {
        let r = check(&ValueType::asset_id(), &ProfileValue::Str(v.clone()));
        prop_assert_eq!(r.is_ok(), is_valid_asset_id(&v));
    }

    #[test]
    fn duration_range(a in 0u64..10_000_000, b in 0u64..10_000_000, v in 0u64..20_000_000) {
        let (min, max) = (Duration::from_micros(a.min(b)), Duration::from_micros(a.max(b)));
        let v = Duration::from_micros(v);
        let ty = ValueType::duration(min, max);
        let r = check(&ty, &ProfileValue::Duration(v));
        if v >= min && v <= max {
            prop_assert_eq!(r, Ok(ProfileValue::Duration(v)));
        } else {
            prop_assert!(is_range(&r));
        }
    }

    #[test]
    fn duration_text_round_trips(n in any::<u64>()) {
        let d = Duration::from_nanos(n);
        prop_assert_eq!(parse_duration(&format_duration(d)), Some(d));
    }

    #[test]
    fn list_counts_and_items(
        min_items in 0u32..4,
        extra in 0u32..4,
        items in prop::collection::vec(-5i64..15, 0..10),
    ) {
        let max_items = (min_items + extra).max(1);
        let ty = ValueType::list(ValueType::int(0, 9), min_items, max_items);
        let value = ProfileValue::List(items.iter().map(|i| ProfileValue::Int(*i)).collect());
        let r = check(&ty, &value);
        let count_ok = (min_items as usize..=max_items as usize).contains(&items.len());
        let items_ok = items.iter().all(|i| (0..=9).contains(i));
        if count_ok && items_ok {
            prop_assert_eq!(r, Ok(value));
        } else if !count_ok {
            let count = matches!(r, Err(ValueProblem::ItemCount { .. }));
            prop_assert!(count);
        } else {
            let bad = items.iter().position(|i| !(0..=9).contains(i)).unwrap();
            let item = matches!(r, Err(ValueProblem::Item { index, .. }) if index == bad);
            prop_assert!(item);
        }
    }
}

/// Every type against every TOML kind it does not take.
#[test]
fn wrong_types_are_refused() {
    let secs = Duration::from_secs;
    let types = [
        (ValueType::Bool, "true"),
        (ValueType::int(0, 10), "1"),
        (ValueType::float(0.0, 10.0), "1.5"),
        (ValueType::string(10), "\"s\""),
        (ValueType::enumeration(&["a"]), "\"a\""),
        (ValueType::asset_id(), "\"a/b\""),
        (ValueType::duration(secs(0), secs(10)), "\"1s\""),
        (ValueType::list(ValueType::Bool, 0, 2), "[true]"),
    ];
    let kinds = [
        "true",
        "1",
        "1.5",
        "\"s\"",
        "[true]",
        "{ a = 1 }",
        "1979-05-27T07:32:00Z",
    ];
    for (ty, good) in &types {
        assert!(check_toml(ty, good).is_ok(), "{ty}: {good}");
        for kind in kinds {
            let accepted_spelling = kind == *good
                || (matches!(ty, ValueType::Float { .. }) && kind == "1")
                || (matches!(ty, ValueType::String { .. } | ValueType::AssetId) && kind == "\"s\"");
            if accepted_spelling {
                continue;
            }
            let r = check_toml(ty, kind);
            let refused = matches!(
                r,
                Err(ValueProblem::WrongType { .. }
                    | ValueProblem::UnknownName { .. }
                    | ValueProblem::InvalidAssetId(_)
                    | ValueProblem::InvalidDuration(_))
            );
            assert!(refused, "{ty} accepted {kind}: {r:?}");
        }
    }
}

/// Edge values, table-driven.
#[test]
fn edges() {
    let ms = Duration::from_millis;
    let cases: &[(ValueType, &str, bool)] = &[
        (ValueType::int(-3, 3), "-3", true),
        (ValueType::int(-3, 3), "-4", false),
        (ValueType::int(-3, 3), "3", true),
        (ValueType::int(-3, 3), "4", false),
        (ValueType::int(i64::MIN, i64::MAX), "-9223372036854775808", true),
        (ValueType::float(0.0, 1.0), "0", true),
        (ValueType::float(0.0, 1.0), "-0.0", true),
        (ValueType::float(0.0, 1.0), "1.0000000000000002", false),
        (ValueType::float(0.0, 1.0), "inf", false),
        (ValueType::float(0.0, 1.0), "nan", false),
        (ValueType::float(-1e300, 1e300), "9007199254740993", false),
        (ValueType::string(3), "\"abc\"", true),
        (ValueType::string(3), "\"abcd\"", false),
        (ValueType::string(3), "\"é€\"", false),
        (ValueType::enumeration(&["on", "off"]), "\"ON\"", false),
        (ValueType::asset_id(), "\"a/../b\"", false),
        (ValueType::asset_id(), "\"/a\"", false),
        (ValueType::asset_id(), "\"a/b.c-d_e\"", true),
        (ValueType::duration(ms(100), ms(1000)), "\"100ms\"", true),
        (ValueType::duration(ms(100), ms(1000)), "\"99ms\"", false),
        (ValueType::duration(ms(100), ms(1000)), "\"1s\"", true),
        (ValueType::duration(ms(100), ms(1000)), "\"1.001s\"", false),
        (ValueType::duration(ms(100), ms(1000)), "\"0.1s\"", true),
        (ValueType::list(ValueType::Bool, 1, 2), "[]", false),
        (ValueType::list(ValueType::Bool, 1, 2), "[true, false]", true),
        (
            ValueType::list(ValueType::Bool, 1, 2),
            "[true, false, true]",
            false,
        ),
        (ValueType::list(ValueType::Bool, 1, 2), "[[true]]", false),
    ];
    for (ty, text, ok) in cases {
        assert_eq!(check_toml(ty, text).is_ok(), *ok, "{ty}: {text}");
    }
}

/// Type definitions are checked at their inclusive limits (ARCH-040).
#[test]
fn arch_040_definition_limits_are_inclusive() {
    let ns = Duration::from_nanos;
    let names = |n: usize| (0..n).map(|i| format!("n{i}")).collect::<Vec<_>>();
    let enumeration = |values: Vec<String>| ValueType::Enum { values };
    assert!(enumeration(names(1024)).check_definition().is_ok());
    assert!(enumeration(names(1025)).check_definition().is_err());
    // Dotted names must be whole string IDs.
    assert!(ValueType::enumeration(&["a.b", "c"]).check_definition().is_ok());
    assert!(ValueType::enumeration(&["a..b"]).check_definition().is_err());
    // A single-value duration range is valid; the longest duration is 2^64 - 1 ns.
    assert!(ValueType::duration(ns(5), ns(5)).check_definition().is_ok());
    assert!(
        ValueType::duration(ns(0), ns(u64::MAX))
            .check_definition()
            .is_ok()
    );
    let too_long = Duration::from_nanos(u64::MAX) + ns(1);
    assert!(ValueType::duration(ns(0), too_long).check_definition().is_err());
    // List size limits.
    assert!(ValueType::list(ValueType::Bool, 0, 0).check_definition().is_err());
    assert!(
        ValueType::list(ValueType::Bool, 0, 65_536)
            .check_definition()
            .is_ok()
    );
    assert!(
        ValueType::list(ValueType::Bool, 0, 65_537)
            .check_definition()
            .is_err()
    );
}

/// Record fields must be valid key segments and declared once (ARCH-040).
#[test]
fn arch_040_record_fields_are_valid_and_unique() {
    let field = |name: &str| RecordField {
        name: name.to_owned(),
        ty: ValueType::Bool,
        optional: false,
    };
    assert!(
        ValueType::Record(vec![field("a"), field("b")])
            .check_definition()
            .is_ok()
    );
    assert!(
        ValueType::Record(vec![field("a"), field("a")])
            .check_definition()
            .is_err()
    );
    assert!(
        ValueType::Record(vec![field("Not Valid")])
            .check_definition()
            .is_err()
    );
}

/// An optional entry unsets only on an empty string; other values go to the inner type (ARCH-040).
#[test]
fn arch_040_optional_accepts_inner_values_and_empty_unsets() {
    let ty = ValueType::Optional(Box::new(ValueType::string(8)));
    assert_eq!(ty.accept(ProfileValue::from("")), Ok(ProfileValue::Unset));
    assert_eq!(ty.accept(ProfileValue::Unset), Ok(ProfileValue::Unset));
    assert_eq!(
        ty.accept(ProfileValue::from("abc")),
        Ok(ProfileValue::from("abc"))
    );
    assert!(matches!(
        ty.accept(ProfileValue::from("abcdefghi")),
        Err(ValueProblem::TooLong { .. })
    ));
}

/// Wrong-type messages name what the entry takes and what was found (ARCH-040).
#[test]
fn arch_040_wrong_type_messages_name_expected_and_found() {
    let wrong = |expected: &str, found: &'static str| {
        Err(ValueProblem::WrongType {
            expected: expected.to_owned(),
            found,
        })
    };
    assert_eq!(
        check_toml(&ValueType::Bool, "[true]"),
        wrong("a boolean", "an array")
    );
    assert_eq!(
        check_toml(&ValueType::Bool, "{ a = 1 }"),
        wrong("a boolean", "a table")
    );
    let ints = ValueType::list(ValueType::int(0, 9), 0, 4);
    assert_eq!(
        check_toml(&ints, "1"),
        wrong("an array of integers", "an integer")
    );
    assert_eq!(
        check_toml(&ints, "\"s\""),
        wrong("an array of integers", "a string")
    );
}

/// Type names, as the schema reference prints them (ARCH-040).
#[test]
fn arch_040_type_names_separate_alternatives_and_fields() {
    let union = ValueType::OneOf(vec![ValueType::int(0, 1), ValueType::Bool]);
    assert_eq!(union.to_string(), "int 0..=1 or bool");
    let record = ValueType::Record(vec![
        RecordField {
            name: "a".to_owned(),
            ty: ValueType::Bool,
            optional: false,
        },
        RecordField {
            name: "b".to_owned(),
            ty: ValueType::int(0, 1),
            optional: true,
        },
    ]);
    assert_eq!(record.to_string(), "{a: bool, b?: int 0..=1}");
}

/// Infinite floats print with their sign, in TOML syntax (ARCH-040).
#[test]
fn arch_040_infinite_floats_print_as_toml() {
    assert_eq!(ProfileValue::Float(f64::INFINITY).to_string(), "inf");
    assert_eq!(ProfileValue::Float(f64::NEG_INFINITY).to_string(), "-inf");
    assert_eq!(ProfileValue::Float(f64::NAN).to_string(), "nan");
}

/// Duration text takes at most 20 whole and 18 fractional digits, leading and trailing zeros included (ARCH-040).
#[test]
fn arch_040_duration_digit_limits() {
    let secs = Duration::from_secs;
    let zeros = |n: usize| "0".repeat(n);
    assert_eq!(parse_duration(&format!("{}1s", zeros(19))), Some(secs(1)));
    assert_eq!(parse_duration(&format!("{}1s", zeros(20))), None);
    assert_eq!(parse_duration(&format!("1.{}s", zeros(18))), Some(secs(1)));
    assert_eq!(parse_duration(&format!("1.{}s", zeros(19))), None);
    assert_eq!(parse_duration(&format!("{}1.0s", zeros(20))), None);
}
