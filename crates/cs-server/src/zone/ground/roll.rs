use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use cs_profile::engine::item_server::{DROP_ENTRIES, DROP_TABLES, PRODUCTION};
use cs_script::{DefaultRule, Rng, RuleSignature, ScriptTable, TableSource, Value};

#[derive(Debug, Default)]
pub(crate) struct DropTables {
    tables: BTreeMap<u32, DropTable>,
    production: BTreeMap<u16, Vec<Production>>,
    unresolved: Mutex<BTreeSet<u32>>,
}

#[derive(Debug)]
struct DropTable {
    one_of: bool,
    rolls: u8,
    weight: u64,
    entries: Vec<Entry>,
}

#[derive(Debug)]
struct Entry {
    index: u8,
    kind: Kind,
    value: u32,
    min: u32,
    max: u32,
    chance: u32,
}

#[derive(Debug)]
enum Kind {
    Item,
    Table,
    Produce,
}

#[derive(Debug)]
struct Production {
    index: u16,
    item: u32,
    weight: u32,
    min: u16,
    max: u16,
    nation: u8,
}

#[derive(Clone, Copy)]
pub(in crate::zone) struct GrantContext<'a> {
    pub(in crate::zone) level: u16,
    pub(in crate::zone) nation: u8,
    pub(in crate::zone) scripted_products: Option<&'a [u32]>,
}

struct Row<'a>(&'a dyn ScriptTable, usize);

impl Row<'_> {
    fn cell(&self, key: &str) -> Option<Value> {
        self.0.cell(self.1, key).ok().flatten()
    }

    fn number<T: TryFrom<i64>>(&self, key: &str) -> Option<T> {
        self.cell(key)?.as_int()?.try_into().ok()
    }
}

impl DropTables {
    pub(super) fn warn_unresolved(&self, number: u32) {
        if self
            .unresolved
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(number)
        {
            tracing::warn!(item = number, "unresolved drop item");
        }
    }

    pub(crate) fn load(source: &dyn TableSource) -> Self {
        let mut data = Self::default();
        if let Some(table) = source.table(DROP_TABLES) {
            for index in 0..table.len() {
                let row = Row(table.as_ref(), index);
                if let (Some(id), Some(rolls), Some(mode)) =
                    (row.number("id"), row.number("rolls"), row.cell("mode"))
                {
                    data.tables.insert(
                        id,
                        DropTable {
                            one_of: mode.as_str() == Some("one_of"),
                            rolls,
                            weight: 0,
                            entries: Vec::new(),
                        },
                    );
                }
            }
        }
        if let Some(table) = source.table(DROP_ENTRIES) {
            for index in 0..table.len() {
                let row = Row(table.as_ref(), index);
                if let Some((id, entry)) = Entry::read(row)
                    && let Some(table) = data.tables.get_mut(&id)
                {
                    table.weight += u64::from(entry.chance);
                    table.entries.push(entry);
                }
            }
            for table in data.tables.values_mut() {
                table.entries.sort_by_key(|entry| entry.index);
            }
        }
        if let Some(table) = source.table(PRODUCTION) {
            for index in 0..table.len() {
                let row = Row(table.as_ref(), index);
                if let Some((code, production)) = Production::read(row) {
                    data.production.entry(code).or_default().push(production);
                }
            }
            for rows in data.production.values_mut() {
                rows.sort_by_key(|row| row.index);
            }
        }
        data
    }

    pub(in crate::zone) fn roll(
        &self,
        id: u32,
        rate: f64,
        rng: &Rng,
        mut produce: impl FnMut(u16) -> Option<u32>,
        mut emit: impl FnMut(u32, u32),
    ) {
        let mut output = Roll {
            tables: self,
            rate,
            rng,
            produce: &mut produce,
            emit: &mut emit,
            work_left: usize::MAX,
        };
        output.table(id, 0);
    }

    pub(super) fn contains(&self, table: u32) -> bool {
        self.tables.contains_key(&table)
    }

    pub(super) fn roll_gm(
        &self,
        id: u32,
        rolls: u32,
        rng: &Rng,
        mut produce: impl FnMut(u16) -> Option<u32>,
        mut emit: impl FnMut(u32, u32),
    ) -> bool {
        let mut output = Roll {
            tables: self,
            rate: 1.0,
            rng,
            produce: &mut produce,
            emit: &mut emit,
            work_left: 100_000,
        };
        (0..rolls).all(|_| output.table(id, 0))
    }

    fn produce(&self, code: u16, level: u16, nation: u8, rng: &Rng) -> Option<u32> {
        let choices = || self.production_choices(code, level, nation);
        let total = choices().map(|row| u64::from(row.weight)).sum();
        let draw = draw_weight(rng, total)?;
        weighted(choices(), draw, |row| row.weight).map(|row| row.item)
    }

    fn production_choices(&self, code: u16, level: u16, nation: u8) -> impl Iterator<Item = &Production> {
        self.production
            .get(&code)
            .into_iter()
            .flatten()
            .filter(move |row| {
                row.weight > 0
                    && (row.min == 0 || level >= row.min)
                    && (row.max == 0 || level <= row.max)
                    && (row.nation == 0 || row.nation == nation)
            })
    }

    /// Visit upper-bound grant plans without consuming the caller's random stream.
    /// Each weighted alternative must fit, including those with a different stack size.
    pub(in crate::zone) fn plan_grants<P: Clone, E>(
        &self,
        id: u32,
        owner: GrantContext<'_>,
        plan: P,
        emit: E,
    ) -> crate::inventory::ItemOutcome<Vec<P>>
    where
        E: Fn(&mut P, u32, u32) -> crate::inventory::ItemOutcome<()>,
    {
        let mut budget = 2_048;
        let mut plans = vec![plan];
        self.plan_table(id, 0, owner, &mut plans, &emit, &mut budget)?;
        Ok(plans)
    }

    fn plan_table<P: Clone, E>(
        &self,
        id: u32,
        depth: u8,
        owner: GrantContext<'_>,
        plans: &mut Vec<P>,
        emit: &E,
        budget: &mut usize,
    ) -> crate::inventory::ItemOutcome<()>
    where
        E: Fn(&mut P, u32, u32) -> crate::inventory::ItemOutcome<()>,
    {
        let Some(table) = self.tables.get(&id) else {
            return Ok(());
        };
        for _ in 0..table.rolls {
            if table.one_of && table.weight > 0 {
                let mut alternatives = Vec::new();
                for entry in table.entries.iter().filter(|entry| entry.chance > 0) {
                    let mut choices = plans.clone();
                    self.plan_entry(entry, depth, owner, &mut choices, emit, budget)?;
                    alternatives.extend(choices);
                }
                *plans = alternatives;
            } else if !table.one_of {
                for entry in table.entries.iter().filter(|entry| entry.chance > 0) {
                    self.plan_entry(entry, depth, owner, plans, emit, budget)?;
                }
            }
        }
        Ok(())
    }

    fn plan_entry<P: Clone, E>(
        &self,
        entry: &Entry,
        depth: u8,
        owner: GrantContext<'_>,
        plans: &mut Vec<P>,
        emit: &E,
        budget: &mut usize,
    ) -> crate::inventory::ItemOutcome<()>
    where
        E: Fn(&mut P, u32, u32) -> crate::inventory::ItemOutcome<()>,
    {
        use crate::inventory::ItemError;

        // Bound the work and live copies for nested weighted tables.
        *budget = budget.checked_sub(plans.len()).ok_or(ItemError::Space)?;
        let count = entry.min.max(entry.max);
        match entry.kind {
            Kind::Table if depth < 4 => self.plan_table(entry.value, depth + 1, owner, plans, emit, budget),
            Kind::Table => Ok(()),
            Kind::Item => {
                for plan in plans {
                    emit(plan, entry.value, count)?;
                }
                Ok(())
            }
            Kind::Produce => {
                let Ok(code) = u16::try_from(entry.value) else {
                    return Ok(());
                };
                let mut alternatives = Vec::new();
                let default_products = || {
                    self.production_choices(code, owner.level, owner.nation)
                        .map(|row| row.item)
                };
                let numbers = match owner.scripted_products {
                    Some(numbers) => Box::new(numbers.iter().copied()) as Box<dyn Iterator<Item = u32>>,
                    None => Box::new(default_products()),
                };
                for number in numbers {
                    *budget = budget.checked_sub(plans.len()).ok_or(ItemError::Space)?;
                    for plan in plans.iter() {
                        let mut plan = plan.clone();
                        emit(&mut plan, number, count)?;
                        alternatives.push(plan);
                    }
                }
                if !alternatives.is_empty() {
                    if owner.scripted_products.is_some() {
                        // A custom producer can also decline to produce anything.
                        alternatives.append(plans);
                    }
                    *plans = alternatives;
                }
                Ok(())
            }
        }
    }

    pub(in crate::zone) fn uses_production(&self, id: u32) -> bool {
        let mut tables = BTreeSet::from([id]);
        for _ in 0..=4 {
            let mut children = BTreeSet::new();
            for entry in tables
                .iter()
                .filter_map(|id| self.tables.get(id))
                .flat_map(|table| table.entries.iter())
                .filter(|entry| entry.chance > 0)
            {
                match entry.kind {
                    Kind::Produce => return true,
                    Kind::Table => {
                        children.insert(entry.value);
                    }
                    Kind::Item => {}
                }
            }
            if children.is_empty() {
                break;
            }
            tables = children;
        }
        false
    }

    pub(crate) fn install_defaults(self: &Arc<Self>, signatures: &mut [RuleSignature]) {
        for signature in signatures {
            signature.default = match signature.name.as_str() {
                "loot_owner" => DefaultRule::new(super::party::default_owner),
                "drop_money" => DefaultRule::new(|args| {
                    let [npc, _, Value::Rng(rng)] = args else {
                        return Value::Int(0);
                    };
                    let template = npc.field("template");
                    let number = |key| {
                        template
                            .as_ref()
                            .and_then(|row| row.field(key))
                            .and_then(|value| value.as_int())
                            .unwrap_or_default()
                    };
                    Value::Int(
                        rng.int_in(number("money_min"), number("money_max"))
                            .unwrap_or_default(),
                    )
                }),
                "produce_item" => {
                    let tables = self.clone();
                    DefaultRule::new(move |args| {
                        let [Value::Int(code), npc, owner, Value::Rng(rng)] = args else {
                            return Value::Nil;
                        };
                        let number = |view: &Value, key| {
                            view.field(key)
                                .and_then(|value| value.as_int())
                                .unwrap_or_default()
                        };
                        tables
                            .produce(
                                *code as u16,
                                number(npc, "level") as u16,
                                number(owner, "nation") as u8,
                                rng,
                            )
                            .map_or(Value::Nil, |item| Value::Int(item.into()))
                    })
                }
                _ => continue,
            };
        }
    }
}

impl Entry {
    fn read(row: Row<'_>) -> Option<(u32, Self)> {
        let kind = match row.cell("kind")?.as_str()? {
            "item" => Kind::Item,
            "table" => Kind::Table,
            "produce" => Kind::Produce,
            _ => return None,
        };
        Some((
            row.number("table")?,
            Self {
                index: row.number("index")?,
                kind,
                value: row.number("value")?,
                min: row.number("count_min")?,
                max: row.number("count_max")?,
                chance: row.number("chance")?,
            },
        ))
    }
}

impl Production {
    fn read(row: Row<'_>) -> Option<(u16, Self)> {
        Some((
            row.number("code")?,
            Self {
                index: row.number("index")?,
                item: row.number("item")?,
                weight: row.number("weight")?,
                min: row.number("level_min")?,
                max: row.number("level_max")?,
                nation: row.number("nation")?,
            },
        ))
    }
}

fn draw_weight(rng: &Rng, total: u64) -> Option<u64> {
    rng.int_in(1, i64::try_from(total).ok()?).map(|draw| draw as u64)
}

fn weighted<T>(rows: impl Iterator<Item = T>, mut draw: u64, weight: impl Fn(&T) -> u32) -> Option<T> {
    for row in rows {
        let weight = u64::from(weight(&row));
        if draw <= weight {
            return Some(row);
        }
        draw -= weight;
    }
    None
}

struct Roll<'a, P, E> {
    tables: &'a DropTables,
    rate: f64,
    rng: &'a Rng,
    produce: &'a mut P,
    emit: &'a mut E,
    work_left: usize,
}

impl<P: FnMut(u16) -> Option<u32>, E: FnMut(u32, u32)> Roll<'_, P, E> {
    fn table(&mut self, id: u32, depth: u8) -> bool {
        if !self.spend_work() {
            return false;
        }
        let Some(table) = self.tables.tables.get(&id) else {
            return true;
        };
        for _ in 0..table.rolls {
            if table.one_of {
                if !self.spend_work() {
                    return false;
                }
                if let Some(draw) = draw_weight(self.rng, table.weight)
                    && let Some(entry) = weighted(table.entries.iter(), draw, |entry| entry.chance)
                    && !self.entry(entry, depth)
                {
                    return false;
                }
            } else {
                for entry in &table.entries {
                    if !self.spend_work() {
                        return false;
                    }
                    let threshold = (f64::from(entry.chance) * self.rate).floor().min(1_000_000.0);
                    if self
                        .rng
                        .int_in(1, 1_000_000)
                        .is_some_and(|draw| draw as f64 <= threshold)
                        && !self.entry(entry, depth)
                    {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn spend_work(&mut self) -> bool {
        let Some(left) = self.work_left.checked_sub(1) else {
            return false;
        };
        self.work_left = left;
        true
    }

    fn entry(&mut self, entry: &Entry, depth: u8) -> bool {
        let item = match entry.kind {
            Kind::Table => return depth >= 4 || self.table(entry.value, depth + 1),
            Kind::Item => (entry.value != 0).then_some(entry.value),
            Kind::Produce => u16::try_from(entry.value).ok().and_then(&mut self.produce),
        };
        if let Some(item) = item {
            let count = if entry.max > entry.min {
                self.rng
                    .int_in(entry.min.into(), entry.max.into())
                    .unwrap_or(entry.min.into()) as u32
            } else {
                entry.min
            };
            (self.emit)(item, count);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(kind: Kind, value: u32, chance: u32) -> Entry {
        Entry {
            index: 0,
            kind,
            value,
            min: 1,
            max: 1,
            chance,
        }
    }

    fn table(one_of: bool, rolls: u8, entries: Vec<Entry>) -> DropTable {
        DropTable {
            one_of,
            rolls,
            weight: entries.iter().map(|entry| u64::from(entry.chance)).sum(),
            entries,
        }
    }

    #[test]
    fn t_isv_12_tables_roll_depth_first_at_configured_rates() {
        let data = DropTables {
            tables: BTreeMap::from([
                (
                    1,
                    table(true, 2, vec![entry(Kind::Item, 18, 0), entry(Kind::Table, 2, 25)]),
                ),
                (
                    2,
                    table(
                        false,
                        1,
                        vec![
                            entry(Kind::Produce, 3, 500_000),
                            entry(Kind::Table, 3, 1_000_000),
                            entry(Kind::Item, 0, 1_000_000),
                            entry(Kind::Item, 4, 500_000),
                        ],
                    ),
                ),
                (3, table(false, 1, vec![entry(Kind::Table, 4, 1_000_000)])),
                (4, table(false, 1, vec![entry(Kind::Table, 5, 1_000_000)])),
                (
                    5,
                    table(
                        false,
                        1,
                        vec![entry(Kind::Item, 5, 1_000_000), entry(Kind::Table, 6, 1_000_000)],
                    ),
                ),
                (6, table(false, 1, vec![entry(Kind::Item, 6, 1_000_000)])),
            ]),
            ..Default::default()
        };
        let rng = Rng::seeded(39);
        let mut items = Vec::new();
        data.roll(
            1,
            2.0,
            &rng,
            |code| {
                assert_eq!(code, 3);
                Some(30)
            },
            |id, count| items.push((id, count)),
        );
        assert_eq!(items, [(30, 1), (5, 1), (4, 1), (30, 1), (5, 1), (4, 1)]);
        items.clear();
        data.roll(
            1,
            0.0,
            &rng,
            |_| unreachable!(),
            |id, count| items.push((id, count)),
        );
        assert!(items.is_empty());
    }

    #[test]
    fn t_isv_12_one_hundred_thousand_rolls_match_each_and_weighted_chances() {
        let data = DropTables {
            tables: BTreeMap::from([
                (
                    1,
                    table(
                        false,
                        1,
                        vec![Entry {
                            min: 2,
                            max: 4,
                            ..entry(Kind::Item, 1, 250_000)
                        }],
                    ),
                ),
                (
                    2,
                    table(true, 1, vec![entry(Kind::Item, 0, 3), entry(Kind::Item, 2, 1)]),
                ),
                (3, table(true, 16, vec![entry(Kind::Item, 1, 0)])),
            ]),
            ..Default::default()
        };
        let rng = Rng::seeded(90210);
        let mut count = [0_f64; 2];
        let mut min = u32::MAX;
        let mut max = 0;
        for _ in 0..100_000 {
            data.roll(
                1,
                2.0,
                &rng,
                |_| unreachable!(),
                |_, amount| {
                    count[0] += 1.0;
                    min = min.min(amount);
                    max = max.max(amount);
                },
            );
            data.roll(2, 0.0, &rng, |_| unreachable!(), |_, _| count[1] += 1.0);
            data.roll(3, 100.0, &rng, |_| unreachable!(), |_, _| unreachable!());
        }
        assert_eq!((min, max), (2, 4));
        for (measured, expected) in count.into_iter().zip([50_000.0, 25_000.0]) {
            assert!(
                (measured / expected - 1.0).abs() < 0.01,
                "{measured} vs {expected}"
            );
        }
    }

    #[test]
    fn t_isv_12_production_filters_level_and_nation_before_weighting() {
        let data = DropTables {
            production: BTreeMap::from([(
                9,
                vec![
                    Production {
                        index: 0,
                        item: 111,
                        weight: 500,
                        min: 11,
                        max: 20,
                        nation: 1,
                    },
                    Production {
                        index: 1,
                        item: 222,
                        weight: 500,
                        min: 2,
                        max: 10,
                        nation: 2,
                    },
                    Production {
                        index: 2,
                        item: 333,
                        weight: 1,
                        min: 21,
                        max: 0,
                        nation: 0,
                    },
                    Production {
                        index: 3,
                        item: 444,
                        weight: 0,
                        min: 0,
                        max: 0,
                        nation: 0,
                    },
                ],
            )]),
            ..Default::default()
        };
        let rng = Rng::seeded(21);
        assert_eq!(data.produce(9, 11, 1, &rng), Some(111));
        assert_eq!(data.produce(9, 10, 2, &rng), Some(222));
        assert_eq!(data.produce(9, 21, 1, &rng), Some(333));
        assert_eq!(data.produce(9, 11, 2, &rng), None);
        assert_eq!(data.produce(8, 11, 1, &rng), None);

        // The grant plans take the same choices: a weight-0 row is never an alternative.
        let data = DropTables {
            tables: BTreeMap::from([(1, table(false, 1, vec![entry(Kind::Produce, 9, 1)]))]),
            ..data
        };
        let planned = |level, nation| {
            let owner = GrantContext {
                level,
                nation,
                scripted_products: None,
            };
            data.plan_grants(1, owner, Vec::new(), |plan: &mut Vec<u32>, item, _| {
                plan.push(item);
                Ok(())
            })
            .unwrap()
        };
        assert_eq!(planned(11, 1), [vec![111]]);
        assert_eq!(planned(11, 2), [Vec::<u32>::new()]);
    }

    /// ISV-083 with ISV-100: a grant table's plans cover every roll it can make. An `all` table
    /// adds each entry whose chance is above 0 to one plan; a `one_of` table makes one plan per
    /// such entry, and none when all its chances are 0; nested tables are followed to depth 4.
    #[test]
    fn isv_083_100_grant_plans_cover_every_possible_roll_to_depth_four() {
        let item = |number, chance| entry(Kind::Item, number, chance);
        let nested = |next| entry(Kind::Table, next, 1);
        let data = DropTables {
            tables: BTreeMap::from([
                (1, table(false, 1, vec![item(11, 5), item(12, 0), item(13, 1)])),
                (2, table(true, 1, vec![item(21, 5), item(22, 0), item(23, 1)])),
                (3, table(true, 1, vec![item(31, 0)])),
                (4, table(false, 1, vec![item(41, 1), nested(5)])),
                (5, table(false, 1, vec![item(51, 1), nested(6)])),
                (6, table(false, 1, vec![item(61, 1), nested(7)])),
                (7, table(false, 1, vec![item(71, 1), nested(8)])),
                (8, table(false, 1, vec![item(81, 1), nested(9)])),
                (9, table(false, 1, vec![item(91, 1)])),
            ]),
            ..Default::default()
        };
        let planned = |id| {
            let owner = GrantContext {
                level: 1,
                nation: 1,
                scripted_products: None,
            };
            data.plan_grants(id, owner, vec![0], |plan: &mut Vec<u32>, item, _| {
                plan.push(item);
                Ok(())
            })
            .unwrap()
        };
        assert_eq!(planned(1), [vec![0, 11, 13]]);
        assert_eq!(planned(2), [vec![0, 21], vec![0, 23]]);
        assert_eq!(planned(3), [vec![0]]);
        // Tables 4 to 8 are depths 0 to 4; table 9 would be depth 5.
        assert_eq!(planned(4), [vec![0, 41, 51, 61, 71, 81]]);
    }

    /// ISV-083 with ISV-100: a grant table uses production when a `produce` entry with a chance
    /// above 0 can be reached through nested tables to depth 4; the plans of a scripted producer
    /// take each listed product or nothing.
    #[test]
    fn isv_083_100_production_use_follows_reachable_entries_to_depth_four() {
        let nested = |next| entry(Kind::Table, next, 1);
        let data = DropTables {
            tables: BTreeMap::from([
                (1, table(false, 1, vec![entry(Kind::Item, 11, 1)])),
                (2, table(false, 1, vec![entry(Kind::Produce, 9, 0)])),
                (3, table(false, 1, vec![entry(Kind::Produce, 9, 1)])),
                (4, table(false, 1, vec![nested(5)])),
                (5, table(false, 1, vec![nested(6)])),
                (6, table(false, 1, vec![nested(7)])),
                (7, table(false, 1, vec![nested(3)])),
                (8, table(false, 1, vec![nested(4)])),
            ]),
            ..Default::default()
        };
        assert!(!data.uses_production(1));
        assert!(!data.uses_production(2));
        assert!(data.uses_production(3));
        // From table 4, table 3 is the fifth level (depth 4); from table 8 it would be the sixth.
        assert!(data.uses_production(4));
        assert!(!data.uses_production(8));

        let owner = GrantContext {
            level: 1,
            nation: 1,
            scripted_products: Some(&[5, 6]),
        };
        let plans = data
            .plan_grants(3, owner, Vec::new(), |plan: &mut Vec<u32>, item, _| {
                plan.push(item);
                Ok(())
            })
            .unwrap();
        assert_eq!(plans, [vec![5], vec![6], vec![]]);
    }

    /// ISV-130: a GM roll stops, reported incomplete, once it has spent its work budget of
    /// 100,000 table and entry visits (a guard the spec leaves open), so `droptest` with a huge
    /// count is refused rather than stalling the zone.
    #[test]
    fn isv_130_a_gm_roll_past_its_work_budget_is_incomplete() {
        let data = DropTables {
            tables: BTreeMap::from([(1, table(false, 1, vec![entry(Kind::Item, 11, 1_000_000)]))]),
            ..Default::default()
        };
        let rng = Rng::seeded(5);
        // Each roll visits the table and its one entry: 2 units.
        for (rolls, complete) in [(50_000, true), (50_001, false)] {
            let mut made = 0;
            assert_eq!(
                data.roll_gm(1, rolls, &rng, |_| None, |_, count| made += count),
                complete
            );
            assert_eq!(made, rolls.min(50_000));
        }
    }
}
