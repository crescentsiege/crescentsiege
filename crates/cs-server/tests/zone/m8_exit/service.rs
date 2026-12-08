//! Select a recipe and the level at which the staged inputs qualify.

use cs_formats::table::RowRef;
use cs_profile::items::condition::{Condition, Context, FieldKind, Value as Field};
use cs_world::items::ItemView;

use super::{Item, Place, Session, column, field, name, number, records, rows};

pub(super) struct Plan<'a> {
    pub level: u16,
    pub service: RowRef<'a>,
    pub recipe: RowRef<'a>,
}

struct Input<'a> {
    role: u8,
    item: Item,
    view: ItemView<'a>,
    nation: u8,
    race: u16,
    class: u16,
    stat_values: &'a std::collections::BTreeMap<String, i32>,
    level: u16,
}

impl Context for Input<'_> {
    fn value(&self, key: &str) -> Option<Field<'_>> {
        let value = match key {
            "number" => self.item.number.into(),
            "base" => self.view.base().into(),
            "variant" => self.view.variant().unwrap_or_default().into(),
            "count" => self.item.count.into(),
            "durability" => self.item.durability.into(),
            "state" => self.item.state.into(),
            "player.level" => self.level.into(),
            "player.nation" => self.nation.into(),
            "player.race" => self.race.into(),
            "player.class" => self.class.into(),
            "player.rank" | "player.title" => 0,
            "player.form" => return Some(Field::Null),
            _ if key.starts_with("player.mark.") => return Some(Field::Bool(false)),
            _ if key.starts_with("prop.") || key.starts_with("check.") => return Some(Field::Null),
            _ if key.starts_with("player.") => {
                return self
                    .stat_values
                    .get(&key[7..])
                    .map(|&value| Field::Int(value.into()));
            }
            _ => return super::rules::condition_value(self.view.get(key)?),
        };
        Some(Field::Int(value))
    }
}

impl<'a> Plan<'a> {
    pub(super) fn select(session: &Session<'a>, target: Place, materials: &[(u8, Place, u32)]) -> Self {
        let scenario = session.scenario;
        let service = rows(session.content, "item_services")
            .min_by_key(|row| number(row.get("id")))
            .expect("the profile needs an item service");
        let id = number(service.get("id"));
        let stat_values = session.a.named_stats(session.content);
        let mut inputs: Vec<_> = std::iter::once((0, target, 1))
            .chain(materials.iter().copied())
            .map(|(role, place, count)| {
                let item = Item {
                    count,
                    ..session.a_balance.carried[&place]
                };
                Input {
                    role,
                    item,
                    view: session.catalog.resolve(item.number).unwrap(),
                    nation: scenario.nation,
                    race: session.a.state.race,
                    class: session.a.state.class,
                    stat_values: &stat_values,
                    level: session.a.level,
                }
            })
            .collect();
        let mut staged = std::collections::BTreeMap::new();
        for input in inputs.iter().filter(|input| input.role != 0) {
            *staged.entry(input.item.number).or_insert(0) += input.item.count;
        }

        let parse = |text: &str| {
            Condition::parse(text, |key| match key {
                "flags" => Some(FieldKind::Flags),
                _ if key.starts_with("player.mark.") => Some(FieldKind::Bool),
                _ if key.starts_with("player.") => Some(FieldKind::Value),
                _ => inputs.iter().find_map(|input| {
                    input.value(key).map(|field| match field {
                        Field::Bool(_) => FieldKind::Bool,
                        Field::Int(_) | Field::Float(_) => FieldKind::Number,
                        Field::Name(_) => FieldKind::Name,
                        Field::List(_) => FieldKind::List,
                        Field::Null => FieldKind::Value,
                    })
                }),
            })
            .unwrap()
        };
        let accepts: Vec<_> = records(service.get("inputs"))
            .iter()
            .map(|role| (number(field(role, "role")), parse(name(field(role, "accept")))))
            .collect();
        let mut recipes: Vec<_> = rows(session.content, "service_recipes")
            .filter(|recipe| number(recipe.get("service")) == id)
            .filter(|recipe| {
                let mut needs = std::collections::BTreeMap::new();
                for need in records(recipe.get("materials")) {
                    *needs.entry(number(field(&need, "item"))).or_insert(0) += number(field(&need, "count"));
                }
                needs == staged
            })
            .map(|recipe| {
                let conditions: Vec<_> = records(recipe.get("match"))
                    .iter()
                    .map(|entry| {
                        (
                            number(field(entry, "role")),
                            parse(name(field(entry, "condition"))),
                        )
                    })
                    .collect();
                (recipe, conditions)
            })
            .collect();
        recipes.sort_by_key(|(recipe, _)| number(recipe.get("id")));

        let mut minimum = session.a.level;
        let mut maximum = minimum;
        if session.external {
            let single = session.catalog.resolve(scenario.single).unwrap();
            assert_eq!(
                column(single, "stack_max"),
                1,
                "select a non-stackable shop single"
            );
            let monster = session.content.server_data.npc(scenario.monster).unwrap();
            minimum = minimum
                .max(u16::try_from(column(single, "level_min")).unwrap())
                .max(monster.template.level)
                .max(scenario.level.unwrap_or_default());
            maximum = u16::try_from(session.config("level.max", 0)).unwrap();
            if maximum == 0 {
                maximum = rows(session.content, "levels")
                    .filter_map(|row| super::uint(row.get("level")))
                    .max()
                    .map_or(1, |level| u16::try_from(level + 1).unwrap());
            }
        }
        for level in minimum..=maximum {
            for input in &mut inputs {
                input.level = level;
            }
            if !matches(&inputs, &accepts) {
                continue;
            }
            if let Some((recipe, _)) = recipes
                .iter()
                .find(|(_, conditions)| matches(&inputs, conditions))
                && scenario.recipe.is_none_or(|id| number(recipe.get("id")) == id)
            {
                return Self {
                    level,
                    service,
                    recipe: *recipe,
                };
            }
        }
        panic!("no matching recipe for service {id} at levels {minimum}–{maximum} with the staged inputs");
    }
}

fn matches(inputs: &[Input<'_>], conditions: &[(u32, Condition)]) -> bool {
    inputs.iter().all(|input| {
        conditions
            .iter()
            .find(|(role, _)| *role == u32::from(input.role))
            .is_none_or(|(_, condition)| condition.evaluate(input))
    })
}
