use cs_script::{DefaultRule, RuleSignature, Value, View};
use cs_storage::SkillPoints;

use crate::data::skills::{Skill, SkillTables};
use crate::zone::rules::cell_value;

/// Evaluate a fresh character and skill view on every request. The rule callback
/// returns a profile override when one ran successfully.
pub fn skill_known(
    character: &Value,
    skill: Skill<'_>,
    mut rule_override: impl FnMut(&str, &[Value]) -> Option<Value>,
) -> bool {
    let row = skill.columns();
    let skill = Value::View(View::new(
        row.table()
            .schema()
            .columns()
            .iter()
            .enumerate()
            .filter_map(|(index, column)| Some((column.name.as_str(), cell_value(row.value(index)?)?))),
    ));
    if let Some(known) =
        rule_override("skill_known", &[character.clone(), skill.clone()]).and_then(|v| v.as_bool())
    {
        return known;
    }
    default_known(character, &skill, |quest| {
        rule_override("quest_done", &[character.clone(), Value::Int(quest)])
            .and_then(|v| v.as_bool())
            .unwrap_or_else(|| default_quest_done(character, quest))
    })
}

fn default_known(character: &Value, skill: &Value, mut quest_done: impl FnMut(i64) -> bool) -> bool {
    let Some(class) = int(character, "class") else {
        return false;
    };
    let Some(Value::List(classes)) = skill.field("classes") else {
        return false;
    };
    if !classes.is_empty() && !classes.contains(&Value::Int(class)) {
        return false;
    }
    let Some(page) = int(skill, "page") else {
        return false;
    };
    let attained = if page == 0 {
        int(character, "level").unwrap_or_default()
    } else {
        character
            .field("skill_pages")
            .and_then(|pages| int(&pages, &page.to_string()))
            .unwrap_or_default()
    };
    int(skill, "required").is_some_and(|required| attained >= required)
        && int(skill, "quest").is_none_or(&mut quest_done)
}

fn int(value: &Value, field: &str) -> Option<i64> {
    value.field(field)?.as_int()
}

fn default_quest_done(character: &Value, quest: i64) -> bool {
    character
        .field("quest_events")
        .and_then(|quests| quests.field(&quest.to_string()))
        .is_some_and(|status| status.as_str() == Some("done"))
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkillPointValues {
    pub free: u16,
    pub pages: SkillPoints,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpendCode {
    Spend,
    Refused,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpendResult {
    pub code: SpendCode,
    pub points: SkillPointValues,
}

/// Check a spend and return the authoritative pool and allocations for the next save and reply.
pub fn skill_point_spend(
    character: &Value,
    points: &SkillPointValues,
    tables: &SkillTables,
    page: u8,
    n: u8,
    rule_override: impl FnOnce(&str, &[Value]) -> Option<Value>,
) -> SpendResult {
    let mut points = points.clone();
    points.pages.retain(|&id, _| tables.page(id).is_some());
    let refused = |points| SpendResult {
        code: SpendCode::Refused,
        points,
    };
    let Some(page_row) = tables.page(page) else {
        return refused(points);
    };
    let Some(class) = int(character, "class") else {
        return refused(points);
    };
    if !(1..=100).contains(&n)
        || !page_row.classes.iter().any(|id| i64::from(id) == class)
        || points.free < u16::from(n)
    {
        return refused(points);
    }
    let current = points.pages.get(&page).copied().unwrap_or_default();
    let Some(total) = current.checked_add(u16::from(n)) else {
        return refused(points);
    };
    if (page_row.max != 0 && total > page_row.max)
        || (page_row.cap_level && i64::from(total) > int(character, "level").unwrap_or_default())
    {
        return refused(points);
    }
    let args = [character.clone(), Value::Int(page.into()), Value::Int(n.into())];
    if rule_override("skill_point_spend", &args).is_some_and(|value| value.as_str() != Some("ok")) {
        return refused(points);
    }
    points.free -= u16::from(n);
    points.pages.insert(page, total);
    SpendResult {
        code: SpendCode::Spend,
        points,
    }
}

/// Install the computed defaults alongside the registry's constant spend default.
pub(crate) fn install_defaults(signatures: &mut [RuleSignature]) {
    for signature in signatures {
        // Status duration has a gap between the untimed sentinel and timed values.
        if signature.name == "status_values"
            && let Some((_, duration)) = signature.outputs.iter_mut().find(|(name, _)| name == "duration")
        {
            use cs_script::ValueType;
            *duration = ValueType::OneOf(vec![
                ValueType::real_range(-1.0, -1.0),
                ValueType::real_range(0.0, 604_800.0),
            ]);
        }
        signature.default = match signature.name.as_str() {
            "skill_known" => DefaultRule::new(|args| {
                let known = match args {
                    [character, skill] => {
                        default_known(character, skill, |quest| default_quest_done(character, quest))
                    }
                    _ => false,
                };
                Value::Bool(known)
            }),
            "quest_done" => DefaultRule::new(|args| {
                let done = match args {
                    [character, Value::Int(quest)] => default_quest_done(character, *quest),
                    _ => false,
                };
                Value::Bool(done)
            }),
            _ => continue,
        };
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use std::collections::BTreeMap;

    use super::*;
    use crate::data::skills::test_table;

    fn character(class: u16, level: u16, hp: u32, points: &[(u8, u16)]) -> Value {
        Value::View(View::new([
            ("class", Value::Int(class.into())),
            ("level", Value::Int(level.into())),
            ("hp", Value::Int(hp.into())),
            (
                "skill_pages",
                Value::map(
                    points
                        .iter()
                        .map(|(id, count)| (id.to_string(), Value::Int((*count).into()))),
                ),
            ),
        ]))
    }

    fn tables() -> SkillTables {
        let mut problems = Vec::new();
        let tables = SkillTables::load(
            &BTreeMap::from([
                (
                    "skills".to_owned(),
                    test_table(
                        "skills",
                        "
[[row]]
id=1
name='skill.level'
required=9

[[row]]
id=2
name='skill.page'
classes=[4]
page=1
required=3

[[row]]
id=3
name='skill.quest'
quest=5

[[row]]
id=4
name='skill.empty_page'
page=2
",
                    ),
                ),
                (
                    "skill_pages".to_owned(),
                    test_table(
                        "skill_pages",
                        "
[[row]]
id=1
key='level_capped'
classes=[4]
max=8

[[row]]
id=2
key='never_spend'
classes=[]

[[row]]
id=3
key='uncapped'
classes=[4]
cap_level=false

[[row]]
id=4
key='large_spend'
classes=[4]
cap_level=false
max=100
",
                    ),
                ),
            ]),
            &mut problems,
        );
        assert!(problems.is_empty(), "{problems:?}");
        tables
    }

    #[test]
    fn t_sks_02_known_evaluates_current_class_level_page_and_quest() {
        let tables = tables();
        let skills = tables.skills.unwrap();
        let known = |id, character: &Value| skill_known(character, skills.get(id).unwrap(), |_, _| None);
        assert!(!known(1, &character(9, 8, 1, &[])));
        assert!(known(1, &character(9, 9, 1, &[])));
        assert!(!known(2, &character(9, 12, 1, &[(1, 3)])));
        assert!(!known(2, &character(4, 12, 1, &[])));
        assert!(!known(2, &character(4, 12, 1, &[(1, 2)])));
        assert!(known(2, &character(4, 12, 1, &[(1, 3)])));
        assert!(known(4, &character(4, 1, 1, &[])));
        assert!(!known(3, &character(4, 1, 1, &[])));
        assert!(skill_known(
            &character(4, 1, 1, &[]),
            skills.get(3).unwrap(),
            |name, args| {
                match name {
                    "quest_done" => {
                        assert_eq!(args.get(1), Some(&Value::Int(5)));
                        Some(Value::Bool(true))
                    }
                    "skill_known" => None,
                    _ => panic!("unexpected rule {name}"),
                }
            }
        ));
        assert!(skill_known(
            &character(9, 1, 1, &[]),
            skills.get(2).unwrap(),
            |_, _| Some(Value::Bool(true))
        ));
        assert!(!skill_known(
            &character(4, 12, 1, &[(1, 3)]),
            skills.get(2).unwrap(),
            |_, _| Some(Value::Bool(false))
        ));
    }

    #[test]
    fn t_sks_02_spending_checks_return_authoritative_values() {
        let tables = tables();
        let points = SkillPointValues {
            free: 110,
            pages: [(1, 3), (2, 1), (3, u16::MAX)].into(),
        };
        let mismatch = character(5, 20, 1, &[]);
        let dead = character(4, 7, 0, &[]);
        let low = SkillPointValues {
            free: 2,
            ..points.clone()
        };
        for (character, current, page, n) in [
            (&dead, &points, 0, 1),
            (&dead, &points, 15, 1),
            (&dead, &points, 1, 0),
            (&dead, &points, 1, 101),
            (&mismatch, &points, 1, 1),
            (&dead, &points, 2, 1),
            (&dead, &low, 1, 3),
            (&dead, &points, 1, 5),
            (&dead, &points, 1, 6),
            (&dead, &points, 3, 1),
        ] {
            let result = skill_point_spend(character, current, &tables, page, n, |_, _| {
                panic!("refused spends must not run the rule");
            });
            assert_eq!(
                result,
                SpendResult {
                    code: SpendCode::Refused,
                    points: current.clone()
                }
            );
        }
        let result = skill_point_spend(&dead, &points, &tables, 1, 4, |rule, args| {
            assert_eq!(rule, "skill_point_spend");
            assert_eq!(args.get(1..), Some([Value::Int(1), Value::Int(4)].as_slice()));
            Some(Value::enum_name("refused"))
        });
        assert_eq!(
            result,
            SpendResult {
                code: SpendCode::Refused,
                points: points.clone()
            }
        );
        let result = skill_point_spend(&dead, &points, &tables, 1, 4, |_, _| None);
        assert_eq!(result.code, SpendCode::Spend);
        assert_eq!(result.points.free, 106);
        assert_eq!(result.points.pages, [(1, 7), (2, 1), (3, u16::MAX)].into());
        let result = skill_point_spend(&dead, &points, &tables, 4, 100, |_, _| {
            Some(Value::enum_name("ok"))
        });
        assert_eq!(result.code, SpendCode::Spend);
        assert_eq!(result.points.free, 10);
        assert_eq!(result.points.pages.get(&4), Some(&100));
    }
}
