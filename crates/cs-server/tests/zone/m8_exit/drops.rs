use std::collections::BTreeMap;

use cs_bot::proto::LootEntry;
use cs_formats::zone_server::{SpawnArea, SpawnHeading};
use cs_script::{Rng, Value};
use cs_server::{content::ContentBundle, data::NpcDefinition, server::Server};
use cs_world::items::ItemCatalog;

use super::{Command, Reply, WORLD, column, name, number, rows, rules::Rules};

const MILLION: u32 = 1_000_000;

#[derive(Clone, Copy)]
struct Entry {
    index: u32,
    kind: &'static str,
    value: u32,
    min: u32,
    max: u32,
    chance: u32,
}

#[derive(Default)]
struct Table {
    rolls: u32,
    weighted: bool,
    entries: Vec<Entry>,
}

#[derive(Clone, Copy)]
struct Product {
    index: u32,
    item: u32,
    weight: u32,
    min: u32,
    max: u32,
    nation: u32,
}

pub(crate) struct DropTables {
    tables: BTreeMap<u32, Table>,
    products: BTreeMap<u32, Vec<Product>>,
}

impl DropTables {
    pub(crate) fn read(content: &ContentBundle) -> Self {
        let mut tables: BTreeMap<_, _> = rows(content, "drop_tables")
            .map(|row| {
                (
                    number(row.get("id")),
                    Table {
                        rolls: number(row.get("rolls")),
                        weighted: name(row.get("mode")) == "one_of",
                        ..Table::default()
                    },
                )
            })
            .collect();
        for row in rows(content, "drop_entries") {
            tables
                .get_mut(&number(row.get("table")))
                .unwrap()
                .entries
                .push(Entry {
                    index: number(row.get("index")),
                    kind: match name(row.get("kind")) {
                        "item" => "item",
                        "table" => "table",
                        "produce" => "produce",
                        value => panic!("unknown drop entry kind {value}"),
                    },
                    value: number(row.get("value")),
                    min: number(row.get("count_min")),
                    max: number(row.get("count_max")),
                    chance: number(row.get("chance")),
                });
        }
        for table in tables.values_mut() {
            table.entries.sort_by_key(|entry| entry.index);
        }
        let mut products: BTreeMap<u32, Vec<Product>> = BTreeMap::new();
        for row in rows(content, "production") {
            products
                .entry(number(row.get("code")))
                .or_default()
                .push(Product {
                    index: number(row.get("index")),
                    item: number(row.get("item")),
                    weight: number(row.get("weight")),
                    min: number(row.get("level_min")),
                    max: number(row.get("level_max")),
                    nation: number(row.get("nation")),
                });
        }
        for products in products.values_mut() {
            products.sort_by_key(|row| row.index);
        }
        Self { tables, products }
    }

    pub(super) fn roll(&self, roller: &mut Draws<'_>, table: u32) -> Vec<(u32, u32)> {
        let mut items = Vec::new();
        self.visit(roller, table, 0, &mut items);
        items
    }

    // ISV-100: the chosen entry acts immediately, before the next sibling's draw.
    fn visit(&self, draws: &mut Draws<'_>, id: u32, depth: u8, items: &mut Vec<(u32, u32)>) {
        let table = &self.tables[&id];
        for _ in 0..table.rolls {
            if table.weighted {
                if let Some(entry) = choose(draws.rng, table.entries.iter().copied(), |entry| entry.chance) {
                    self.emit(draws, entry, depth, items);
                }
                continue;
            }
            for &entry in &table.entries {
                let threshold = threshold(entry.chance, draws.rate);
                let pass = draw(draws.rng, 1, MILLION.into()) <= u64::from(threshold);
                if depth == 0 {
                    let totals = draws.observed.entry(entry.index).or_default();
                    totals.0 += 1;
                    totals.1 += usize::from(pass);
                }
                if pass {
                    self.emit(draws, entry, depth, items);
                }
            }
        }
    }

    fn emit(&self, draws: &mut Draws<'_>, entry: Entry, depth: u8, items: &mut Vec<(u32, u32)>) {
        let item = match entry.kind {
            "table" => {
                if depth < 4 {
                    self.visit(draws, entry.value, depth + 1, items);
                }
                return;
            }
            "produce" => {
                // ISV-102: filter before accumulating weights. A passing entry can yield nothing.
                let eligible = self
                    .products
                    .get(&entry.value)
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|row| {
                        (row.min == 0 || draws.level >= row.min)
                            && (row.max == 0 || draws.level <= row.max)
                            && (row.nation == 0 || row.nation == draws.nation)
                    });
                let scripted = draws.rules.call("produce_item", || {
                    let (npc, owner) = draws.source.as_ref().unwrap();
                    vec![
                        Value::Int(entry.value.into()),
                        npc.clone(),
                        owner.clone(),
                        Value::Rng(draws.rng.clone()),
                    ]
                });
                match scripted {
                    Some(item) => item.as_int().and_then(|item| u32::try_from(item).ok()),
                    None => choose(draws.rng, eligible, |row| row.weight).map(|row| row.item),
                }
            }
            _ => (entry.value != 0).then_some(entry.value),
        };
        if let Some(item) = item {
            let count = if entry.max > entry.min {
                u32::try_from(draw(draws.rng, entry.min.into(), entry.max.into())).unwrap()
            } else {
                entry.min
            };
            items.push((item, count));
        }
    }

    pub(super) fn check_trials(&self, table: u32, draws: &Draws<'_>, deaths: usize) {
        let table = &self.tables[&table];
        assert!(
            table.entries.iter().any(|entry| entry.chance >= 500_000),
            "selected monster needs a top-level entry with chance or weight >= 500,000"
        );
        if table.weighted {
            return;
        }
        // Check every qualifying independent entry, including one that yields no items.
        for entry in table.entries.iter().filter(|entry| entry.chance >= 500_000) {
            let (trials, passing) = draws.observed[&entry.index];
            assert_eq!(trials, deaths * table.rolls as usize);
            let cutoff = threshold(entry.chance, draws.rate);
            let p = f64::from(cutoff) / f64::from(MILLION);
            let (low, high) = binomial_interval(trials, p);
            assert!(
                (low..=high).contains(&passing),
                "drop entry {}: {passing}/{trials} passes outside 99.9% interval [{low}, {high}] at p={p}",
                entry.index
            );

            let rng = Rng::seeded(90_210);
            let passes = (0..100_000)
                .filter(|_| draw(&rng, 1, MILLION.into()) <= u64::from(cutoff))
                .count();
            assert!(
                (passes as f64 / 100_000.0 - p).abs() <= 0.01,
                "T-ISV-12 entry {}: {passes}/100000 at p={p}",
                entry.index
            );
        }
    }
}

pub(crate) struct Draws<'a> {
    rng: &'a Rng,
    rules: &'a Rules,
    pub(crate) source: Option<(Value, Value)>,
    rate: f64,
    scripted_rate: Option<f64>,
    level: u32,
    nation: u32,
    observed: BTreeMap<u32, (usize, usize)>,
}

impl<'a> Draws<'a> {
    pub(crate) fn new(rng: &'a Rng, rate: f64, level: u16, nation: u8, rules: &'a Rules) -> Self {
        Self {
            rng,
            rules,
            source: None,
            rate,
            scripted_rate: None,
            level: level.into(),
            nation: nation.into(),
            observed: BTreeMap::new(),
        }
    }

    pub(super) fn death(
        &mut self,
        tables: &DropTables,
        npc: NpcDefinition<'_>,
        catalog: &ItemCatalog,
        bundle_max: usize,
    ) -> (u64, Vec<LootEntry>) {
        let (money, rolled) = self.roll_death(tables, npc);
        let mut entries = Vec::new();
        for (item, mut count) in rolled {
            if let Some(view) = catalog.resolve(item) {
                let max = column(view, "stack_max").max(1);
                while count > 0 && entries.len() < bundle_max {
                    let take = count.min(max);
                    entries.push(LootEntry {
                        index: u8::try_from(entries.len()).unwrap(),
                        item,
                        count: take,
                    });
                    count -= take;
                }
            }
        }
        (money, entries)
    }

    pub(crate) fn roll_death(
        &mut self,
        tables: &DropTables,
        npc: NpcDefinition<'_>,
    ) -> (u64, Vec<(u32, u32)>) {
        let money = self
            .rules
            .call("drop_money", || {
                let (npc, owner) = self.source.as_ref().unwrap();
                vec![npc.clone(), owner.clone(), Value::Rng(self.rng.clone())]
            })
            .map_or_else(
                || draw(self.rng, npc.combat.money_min, npc.combat.money_max),
                |value| {
                    value
                        .as_int()
                        .and_then(|value| u64::try_from(value).ok())
                        .unwrap_or_default()
                },
            );
        if let Some(table) = npc.combat.drop_table {
            if let Some(rate) = self.rules.call("drop_rate", || {
                let (npc, owner) = self.source.as_ref().unwrap();
                vec![npc.clone(), owner.clone()]
            }) {
                let rate = f64::from(rate.as_real().unwrap() as f32);
                assert_eq!(
                    *self.scripted_rate.get_or_insert(rate),
                    rate,
                    "select a constant drop rate for the binomial check"
                );
                self.rate = rate;
            }
            (money, tables.roll(self, table))
        } else {
            (money, Vec::new())
        }
    }
}

pub(super) fn draw(rng: &Rng, min: u64, max: u64) -> u64 {
    u64::try_from(
        rng.int_in(min.try_into().unwrap(), max.try_into().unwrap())
            .unwrap(),
    )
    .unwrap()
}

fn threshold(chance: u32, rate: f64) -> u32 {
    (f64::from(chance) * rate).floor().clamp(0.0, f64::from(MILLION)) as u32
}

fn choose<T>(rng: &Rng, rows: impl Iterator<Item = T> + Clone, weight: impl Fn(&T) -> u32) -> Option<T> {
    let total: u64 = rows.clone().map(|row| u64::from(weight(&row))).sum();
    if total == 0 {
        return None;
    }
    let pick = draw(rng, 1, total);
    let mut prefix = 0;
    rows.into_iter().find(|row| {
        prefix += u64::from(weight(row));
        prefix >= pick
    })
}

fn binomial_interval(trials: usize, p: f64) -> (usize, usize) {
    if p == 0.0 {
        return (0, 0);
    }
    if p == 1.0 {
        return (trials, trials);
    }
    // Scale the modal mass to 1 so that either endpoint can safely underflow.
    let mode = (((trials + 1) as f64 * p).floor() as usize).min(trials);
    let mut masses = vec![0.0; trials + 1];
    masses[mode] = 1.0;
    for k in (1..=mode).rev() {
        masses[k - 1] = masses[k] * k as f64 / (trials - k + 1) as f64 * (1.0 - p) / p;
    }
    for k in mode..trials {
        masses[k + 1] = masses[k] * (trials - k) as f64 / (k + 1) as f64 * p / (1.0 - p);
    }
    let tail = 0.0005 * masses.iter().sum::<f64>();
    fn quantile<'a>(mut values: impl Iterator<Item = &'a f64>, tail: f64) -> usize {
        let mut cumulative = 0.0;
        values
            .position(|mass| {
                cumulative += mass;
                cumulative >= tail
            })
            .unwrap()
    }
    (
        quantile(masses.iter(), tail),
        trials - quantile(masses.iter().rev(), tail),
    )
}

// Establish the initial NPC stream position from the active release's permanent spawn rows.
// The terrain query only determines placement validity and does not expose the server RNG.
pub(crate) async fn initial_placement(server: &Server, zone: u16, rng: &Rng) {
    let content = server.content();
    let span = content.profile.float("spawn.min_span").unwrap_or(0.0);
    let tries = content.profile.int("spawn.placement_tries").unwrap_or(16);
    let whole = content.profile.bool("spawn.whole_metres").unwrap_or(false);
    for resolved in content.server_data.spawns(zone) {
        let spawn = resolved.spawn;
        for _ in 0..spawn.count {
            if spawn.position.is_none()
                && let Some(area) = spawn.area
            {
                for _ in 0..tries {
                    let point = match area {
                        SpawnArea::Circle {
                            circle: [x, z, radius],
                        } => {
                            let distance = f64::from(radius) * rng.real().sqrt();
                            let angle = rng.real() * std::f64::consts::TAU;
                            [
                                (f64::from(x) + distance * angle.cos()) as f32,
                                (f64::from(z) + distance * angle.sin()) as f32,
                            ]
                        }
                        SpawnArea::Rect {
                            rect: [x0, z0, x1, z1],
                        } => {
                            let axis = |a: f32, b: f32| {
                                let (min, max) = (f64::from(a.min(b)), f64::from(a.max(b)));
                                if max - min < span {
                                    Some(a)
                                } else if whole && min.ceil() <= max.floor() {
                                    // With no whole metre in the span the axis draws as without
                                    // `whole_metres` (WLD-092, Q-1552).
                                    rng.int_in(min.ceil() as i64, max.floor() as i64)
                                        .map(|point| point as f32)
                                } else {
                                    Some((min + (max - min) * rng.real()) as f32)
                                }
                            };
                            let Some(x) = axis(x0, x1) else { break };
                            let Some(z) = axis(z0, z1) else { break };
                            [x, z]
                        }
                    };
                    let [x, z] = point;
                    if spawn
                        .confine
                        .is_none_or(|[a, b, c, d]| (a..=c).contains(&x) && (b..=d).contains(&z))
                        && content.server_data.is_npc_walkable(zone, point)
                        && matches!(
                            server
                                .test_combat(WORLD, zone, Command::GroundPoint([x, 0.0, z]))
                                .await,
                            Some(Reply::GroundPoint(_))
                        )
                    {
                        break;
                    }
                }
            }
            if spawn.heading == SpawnHeading::Random {
                let _ = rng.next_u64();
            }
        }
    }
}
