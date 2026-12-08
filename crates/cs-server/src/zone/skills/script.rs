use std::collections::BTreeSet;

use cs_script::{DefaultRule, RuleSignature, TableSource, Value, ValueType as T};

pub(crate) fn effect_rule_names(tables: &dyn TableSource) -> BTreeSet<String> {
    let Some(effects) = tables.table("skill_effects") else {
        return BTreeSet::new();
    };
    (0..effects.len())
        .filter(|&row| {
            effects
                .cell(row, "kind")
                .ok()
                .flatten()
                .as_ref()
                .and_then(Value::as_str)
                == Some("script")
        })
        .filter_map(|row| Some(effects.cell(row, "rule").ok()??.as_str()?.to_owned()))
        .collect()
}

pub(crate) fn install(signatures: &mut Vec<RuleSignature>, tables: &dyn TableSource) {
    let Some(inputs) = signatures
        .iter()
        .find(|rule| rule.name == "skill_hit")
        .map(|rule| rule.inputs.clone())
    else {
        return;
    };
    let Some(values) = signatures.iter().find(|rule| rule.name == "status_values") else {
        return;
    };
    let (Some((_, duration)), Some((_, mods))) = (values.outputs.first(), values.outputs.get(1)) else {
        return;
    };

    let names = ["hit", "miss", "critical", "immune", "refused", "resisted"];
    let change = T::Int {
        min: i32::MIN.into(),
        max: i32::MAX.into(),
    };
    let entry = T::record(&[
        (
            "status",
            T::Int {
                min: 0,
                max: u16::MAX.into(),
            },
        ),
        ("duration", duration.clone()),
        ("mods", mods.clone()),
    ]);
    let template = RuleSignature::new(
        "skill_script",
        &[],
        T::Bool,
        DefaultRule::constant(Value::record([
            ("hp", Value::Int(0)),
            ("mp", Value::Int(0)),
            ("statuses", Value::List(Vec::new())),
            ("result", Value::enum_name("hit")),
        ])),
    )
    .with_outputs(&[
        ("hp", change.clone()),
        ("mp", change),
        ("statuses", T::list_max(entry, 8)),
        ("result", T::Enum(names.into_iter().map(str::to_owned).collect())),
    ]);
    for name in effect_rule_names(tables) {
        if !signatures.iter().any(|rule| rule.name == name) {
            signatures.push(RuleSignature {
                name,
                inputs: inputs.clone(),
                ..template.clone()
            });
        }
    }
}
