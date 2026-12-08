//! ARCH-121 / T-ARCH-09 for rule scripts: loading any chunk and converting anything a rule returns never
//! panics.
//!
//! The first byte picks the mode: even loads the rest as a whole chunk; odd splices the rest into every
//! rule as `return (<text>)`, so arbitrary values reach the result conversion of each output type. Every
//! bound rule is then called with fixed inputs.

#![no_main]

use std::sync::Arc;

use cs_script::{
    DefaultRule, HostOptions, NoTables, Rng, RuleSignature, ScriptConfig, ScriptHost, Value, ValueType, View,
};
use libfuzzer_sys::fuzz_target;

fn signatures() -> Vec<RuleSignature> {
    let view = ValueType::view(&[("hp", ValueType::int()), ("name", ValueType::string())]);
    let decimal = ValueType::DecimalId {
        min: "0".into(),
        max: u64::MAX.to_string(),
    };
    let tagged =
        |kind| ValueType::record(&[("kind", ValueType::enumeration(&[kind])), ("id", decimal.clone())]);
    let outputs = [
        ("r_int", ValueType::int_range(-100, 100)),
        ("r_real", ValueType::real()),
        ("r_bool", ValueType::Bool),
        ("r_string", ValueType::string_max(64)),
        ("r_string_id", ValueType::StringId),
        ("r_enum", ValueType::enumeration(&["a", "b"])),
        ("r_optional", ValueType::optional(ValueType::int())),
        (
            "r_list",
            ValueType::list_max(ValueType::list(ValueType::int()), 16),
        ),
        (
            "r_record",
            ValueType::record(&[
                ("a", ValueType::int()),
                ("b", ValueType::optional(ValueType::Bool)),
            ]),
        ),
        ("r_flags", ValueType::flags(&["x", "y"])),
        ("r_view", view.clone()),
        ("r_row", ValueType::row("items")),
        ("r_map", ValueType::map(ValueType::real_range(-1.0, 1.0), 8)),
        ("r_array", ValueType::array(ValueType::int_range(0, 255), 4)),
        (
            "r_open_view",
            ValueType::OpenView(vec![("hp".to_owned(), ValueType::int())]),
        ),
        (
            "r_one_of",
            ValueType::OneOf(vec![tagged("character"), tagged("party")]),
        ),
        ("r_decimal_id", decimal.clone()),
        (
            "r_keyed_map",
            ValueType::KeyedMap {
                key: Box::new(decimal),
                value: Box::new(ValueType::int()),
                max_items: 8,
            },
        ),
        (
            "r_named_map",
            ValueType::NamedMap {
                fields: vec![("hp".into(), ValueType::int())],
                value: Box::new(ValueType::string_max(64)),
                max_items: 8,
            },
        ),
    ];
    let mut sigs: Vec<RuleSignature> = outputs
        .iter()
        .map(|(name, ty)| {
            RuleSignature::new(
                name,
                &[
                    ("rng", ValueType::Rng),
                    ("v", view.clone()),
                    ("n", ValueType::int()),
                ],
                ty.clone(),
                DefaultRule::constant(Value::Nil),
            )
        })
        .collect();
    sigs.push(
        RuleSignature::new("r_multi", &[], ValueType::Bool, DefaultRule::constant(Value::Nil))
            .with_outputs(&[("p", ValueType::int()), ("q", ValueType::real())]),
    );
    // The engine's registry rules (derive_stats: maps, records, ranges; weapon_visuals: item views, RGBA8),
    // with their data-driven defaults.
    sigs.extend(
        cs_script::profile::engine_signatures()
            .unwrap_or_default()
            .into_iter()
            .filter(|sig| registry_input(&sig.name).is_some()),
    );
    sigs
}

/// A `derive_stats` character, or a `weapon_visuals` item.
fn registry_input(name: &str) -> Option<Vec<Value>> {
    let item = Value::View(View::new([
        ("id", Value::Int(7)),
        ("glow_effect", Value::Int(2)),
        ("name", Value::str("x")),
    ]));
    match name {
        "derive_stats" => Some(vec![Value::record([
            ("race", Value::Int(1)),
            ("class", Value::Int(2)),
            ("level", Value::Int(3)),
            ("stats", Value::map([("str", Value::Real(1.5))])),
            ("equipment", Value::map([("right", item)])),
            ("zone", Value::Int(1)),
            ("skill_pages", Value::map([("15", Value::Int(5))])),
            (
                "base_stats",
                Value::View(View::new([
                    ("free_stat_points", Value::Int(0)),
                    ("free_skill_points", Value::Int(0)),
                    ("strength", Value::Int(5)),
                ])),
            ),
        ])]),
        "weapon_visuals" => Some(vec![item]),
        _ => None,
    }
}

fn inputs(name: &str) -> Vec<Value> {
    if name == "r_multi" {
        return Vec::new();
    }
    if let Some(inputs) = registry_input(name) {
        return inputs;
    }
    vec![
        Value::Rng(Rng::seeded(1)),
        Value::View(View::new([("hp", Value::Int(5)), ("name", Value::str("x"))])),
        Value::Int(3),
    ]
}

fuzz_target!(|data: &[u8]| {
    let Some((mode, rest)) = data.split_first() else {
        return;
    };
    let text = String::from_utf8_lossy(rest);
    let sigs = signatures();
    let source = if mode % 2 == 0 {
        text.into_owned()
    } else {
        let body: Vec<String> = sigs
            .iter()
            .map(|s| format!("{} = function(rng, v, n)\nreturn ({text}\n)\nend", s.name))
            .collect();
        format!("return {{\n{}\n}}", body.join(",\n"))
    };
    let names: Vec<String> = sigs.iter().map(|s| s.name.clone()).collect();
    let options = HostOptions {
        config: ScriptConfig {
            budget: 20_000,
            memory_mb: 8,
            disable_after: 3,
            max_result_bytes: 64 * 1024,
            time_limit_ms: 1_000,
            max_retained_bytes: 64 * 1024,
        },
        tables: Arc::new(NoTables),
        ..HostOptions::default()
    };
    let Ok(mut host) = ScriptHost::load(&[("profile/rules/fuzz.luau", source.as_str())], sigs, options)
    else {
        return;
    };
    for name in &names {
        // Script failures fall back to the default; only caller mistakes are errors, and these inputs match.
        assert!(host.call(name, &inputs(name)).is_ok());
    }
});
