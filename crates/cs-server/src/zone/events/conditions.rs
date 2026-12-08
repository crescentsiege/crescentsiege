use cs_formats::{strings::player::fold_case, table::Value as Cell};
use toml::{Table, Value};

use super::{Answer, Flow, Run, boolean, integer, text, values};
use crate::inventory::{AreaKind, check_weight};

pub(super) fn range(value: impl Into<i128>, op: &Table, low: &str, high: &str) -> bool {
    let value = value.into();
    integer::<i64>(op, low).is_none_or(|low| value >= i128::from(low))
        && integer::<i64>(op, high).is_none_or(|high| value <= i128::from(high))
}

impl Run<'_> {
    pub(super) fn condition(&mut self, op: &Table) -> Result<bool, Flow> {
        self.step()?;
        let state = &self.character.state;
        let profile = &self.zone.simulation.inventory;
        let listed = |id: i64| values(op, "in").any(|entry| entry.as_integer() == Some(id));
        let matches = match text(op, "op").unwrap_or_default() {
            "always" => true,
            "never" => false,
            "any" => {
                let mut matched = false;
                for condition in values(op, "any").filter_map(Value::as_table) {
                    if self.condition(condition)? {
                        matched = true;
                        break;
                    }
                }
                matched
            }
            "level" => range(state.level, op, "min", "max"),
            "class" => {
                let class = self.character.class;
                listed(class.into())
                    || self
                        .zone
                        .simulation
                        .data
                        .classes
                        .as_ref()
                        .and_then(|table| table.get(u32::from(class)))
                        .and_then(|row| match row.get("line") {
                            Some(Cell::UInt(line)) => i64::try_from(line).ok(),
                            _ => None,
                        })
                        .is_some_and(listed)
            }
            "race" => listed(self.character.race.into()),
            "nation" => listed(self.character.nation.into()),
            "gm" => range(self.player.gm_level.as_u8(), op, "min", "max"),
            "item" => {
                let items = self
                    .carried(op, "carried")
                    .map(|(_, item)| u64::from(item.count))
                    .sum::<u64>();
                (op.contains_key("min") || items > 0) && range(items, op, "min", "max")
            }
            "money" => range(state.money, op, "min", "max"),
            "fits" => self
                .plan_item(op)
                .is_ok_and(|plan| check_weight(profile.weight(&plan.places, false), self.capacity()).is_ok()),
            "weight" => {
                let free = u64::from(self.capacity()).saturating_sub(profile.weight(&self.places, false));
                range(free, op, "free_min", "free_max")
            }
            "stat" => text(op, "stat")
                .and_then(|stat| self.rule_stats.base.get(stat))
                .and_then(cs_script::Value::as_int)
                .is_some_and(|stat| range(stat, op, "min", "max")),
            "skill_points" => {
                let page = integer(op, "page").unwrap_or_default();
                let points = state.skill_points.get(&page).copied().unwrap_or_default();
                range(points, op, "min", "max")
            }
            "var" | "world_var" => {
                let vars = if text(op, "op") == Some("var") {
                    &state.events.vars
                } else {
                    &self.world_vars
                };
                variable_condition(op, vars)
            }
            "random" => random_condition(op, &self.zone.npcs.rng),
            "zone" => listed(state.zone.into()),
            "area" => {
                let [x, _, z] = state.position;
                self.zone
                    .map
                    .areas()
                    .codes([x, z])
                    .any(|code| Some(code) == integer(op, "code"))
            }
            "time" => time_condition(op, crate::login::now(), self.zone.time.game_hour()),
            "npc" => self
                .invocation
                .npc
                .and_then(|id| self.zone.npcs.entities.get(&id))
                .is_some_and(|npc| listed(npc.template.into())),
            "answer" => {
                let inverted = op.contains_key("not_in");
                let equal = |left: &str, right: &str| {
                    if text(op, "case") == Some("ignore") {
                        fold_case(left) == fold_case(right)
                    } else {
                        left == right
                    }
                };
                let contains = if let Answer::Text(answer) = &self.invocation.answer {
                    values(op, if inverted { "not_in" } else { "in" })
                        .filter_map(Value::as_str)
                        .any(|entry| equal(entry, answer))
                } else {
                    false
                };
                contains != inverted
            }
            "number" => {
                matches!(self.invocation.answer, Answer::Number(number) if range(number, op, "min", "max"))
            }
            "rule" => self.scripted(op) == Some(cs_script::Value::Bool(true)),
            name => super::extensions::condition(name, self, op),
        };
        Ok(matches != boolean(op, "not"))
    }

    pub(super) fn carried<'a>(
        &'a self,
        op: &'a Table,
        default: &'static str,
    ) -> impl DoubleEndedIterator<Item = (cs_storage::ItemPlace, &'a cs_storage::ItemInstance)> {
        let item = integer::<u32>(op, "item").unwrap_or_default();
        let area = text(op, "areas").unwrap_or(default);
        let profile = &self.zone.simulation.inventory;
        let places = &self.places;
        places.iter().filter_map(move |(&place, entry)| {
            let kind = profile.areas.get(&place.area)?.kind;
            let allowed = match area {
                "bag" => kind == AreaKind::Bag,
                "worn" => kind == AreaKind::Worn,
                _ => kind.carried(),
            };
            (allowed && entry.item == item && profile.exists(place, places, false)).then_some((place, entry))
        })
    }

    pub(super) fn capacity(&self) -> u32 {
        let profile = &self.zone.simulation.inventory;
        super::super::inventory::capacity(
            profile,
            &self.zone.rules,
            profile.custom_capacity.then(|| self.character_view()).as_ref(),
        )
    }
}

pub(super) fn variable_condition(op: &Table, vars: &std::collections::BTreeMap<String, i64>) -> bool {
    let value = text(op, "name")
        .and_then(|name| vars.get(name))
        .copied()
        .unwrap_or_default();
    range(value, op, "min", "max")
}

pub(super) fn random_condition(op: &Table, rng: &cs_script::Rng) -> bool {
    let from = integer(op, "from").unwrap_or_default();
    let to = integer(op, "to").unwrap_or_default();
    let lt: i64 = integer(op, "lt").unwrap_or_default();
    rng.int_in(from, to).is_some_and(|random| random < lt)
}

pub(super) fn time_condition(op: &Table, now: i64, hour: u8) -> bool {
    let hours = values(op, "hours")
        .filter_map(Value::as_integer)
        .collect::<Vec<_>>();
    let dates = values(op, "dates")
        .filter_map(Value::as_integer)
        .collect::<Vec<_>>();
    if let [from, until] = dates.as_slice()
        && !(*from..=*until).contains(&now)
    {
        return false;
    }
    if let [from, to] = hours.as_slice() {
        let current = i64::from(hour);
        let in_range = if from <= to {
            (*from..=*to).contains(&current)
        } else {
            current >= *from || current <= *to
        };
        if !in_range {
            return false;
        }
    }
    let weekday = (now.div_euclid(86_400) + 4).rem_euclid(7);
    !op.contains_key("weekdays") || values(op, "weekdays").any(|entry| entry.as_integer() == Some(weekday))
}
