use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use cs_formats::table::{RowRef, Table, Value as Cell};
use cs_profile::engine::{companion_tables::ITEM_SERVICES, item_server::SERVICE_RECIPES};
use cs_profile::items::condition::Condition;
use cs_script::{Value, View};

use super::profile::parse_condition;

#[derive(Debug, Default)]
pub(crate) struct Services {
    pub(crate) entries: BTreeMap<u16, Service>,
    pub(crate) recipes: BTreeMap<u16, BTreeMap<u32, Recipe>>,
    pub(crate) scripted_products: Option<Vec<u32>>,
}

#[derive(Debug)]
pub(crate) struct Service {
    pub(crate) key: String,
    pub(crate) roles: BTreeMap<u8, InputRole>,
    pub(crate) preview: bool,
    pub(crate) unseal_state: Option<u8>,
    pub(crate) text: TextInput,
    pub(crate) currency: u8,
    pub(crate) view: Value,
    /// ISV-080 outcome `npc_effect` by outcome id (Q-1615). Blocked on its declaration in the
    /// `item_services` schema: until `outcomes.npc_effect` exists there, no row carries one.
    pub(crate) npc_effects: BTreeMap<u8, u32>,
}

impl Services {
    /// ISV-083 (Q-1615): the effect a performed service's outcome plays on the service NPC, if
    /// the outcome has an `npc_effect`.
    pub(crate) fn npc_effect(&self, service: u16, outcome: u8) -> Option<u32> {
        self.entries.get(&service)?.npc_effects.get(&outcome).copied()
    }
}

#[derive(Debug)]
pub(crate) struct InputRole {
    pub(crate) slots: u8,
    pub(crate) required: u8,
    pub(crate) accept: Condition,
    pub(crate) one_per_place: bool,
    pub(crate) count: u32,
    pub(crate) limit: Option<(Condition, u8)>,
    pub(crate) same: Option<(u32, u32)>,
    /// ISV-080 (Q-2608): the role's inputs count as materials (ISV-082); unset, every role but 0.
    pub(crate) material: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum TextInput {
    None,
    Optional,
    Required,
    Secret,
}

#[derive(Debug)]
pub(crate) struct Recipe {
    pub(crate) needs_text: bool,
    pub(crate) conditions: BTreeMap<u8, Condition>,
    pub(crate) materials: BTreeMap<u32, u64>,
    pub(crate) cost: u64,
    pub(crate) success: Branch,
    pub(crate) failure: Branch,
    pub(crate) view: Value,
}

#[derive(Debug)]
pub(crate) struct Branch {
    pub(crate) outcome: u8,
    pub(crate) target: Target,
    pub(crate) set_state: Option<u8>,
    pub(crate) full_durability: bool,
    pub(crate) consume: BTreeSet<u8>,
    pub(crate) grant_table: Option<u32>,
    pub(crate) familiar: FamiliarAction,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum FamiliarAction {
    None,
    Hatch,
    Rename,
    Transform,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Keep,
    Remove,
    ChangeTo(u32),
    ChangeBy(i32),
}

impl Services {
    pub(super) fn load(
        catalog: &cs_world::items::ItemCatalog,
        tables: &BTreeMap<String, Arc<Table>>,
        props: &BTreeMap<u16, String>,
        states: &BTreeMap<u8, BTreeSet<String>>,
        currencies: &BTreeMap<u8, u16>,
    ) -> Result<Self, String> {
        let profile = catalog.profile().profile();
        let mut data = Self::default();
        let mut outcomes = BTreeMap::new();
        let mut keys = BTreeSet::new();
        let rows = |table| tables.get(table).into_iter().flat_map(|table| table.rows());
        for row in rows(ITEM_SERVICES) {
            let error = |field| diagnostic(ITEM_SERVICES, &row, field);
            let condition = |field, source| {
                parse_condition(source, profile, props, tables.get("stats").map(AsRef::as_ref))
                    .map_err(|err| format!("{}: {err}", error(field)))
            };
            let id = uint(row.get("id")).ok_or_else(|| error("id"))?;
            let key = name(row.get("key")).ok_or_else(|| error("key"))?;
            if !keys.insert(key) || data.entries.len() >= 256 {
                return Err(error("key"));
            }
            let currency = uint(row.get("currency")).ok_or_else(|| error("currency"))?;
            if currency != 0 && !currencies.contains_key(&currency) {
                return Err(error("currency"));
            }
            let unseal_state = uint(row.get("unseal_state"));
            if unseal_state.is_some_and(|state| !states.contains_key(&state)) {
                return Err(error("unseal_state"));
            }
            let text = match name(row.get("text")) {
                Some("none") => TextInput::None,
                Some("optional") => TextInput::Optional,
                Some("required") => TextInput::Required,
                Some("secret") => TextInput::Secret,
                _ => return Err(error("text")),
            };
            let mut roles = BTreeMap::new();
            for cell in list(row.get("inputs")).ok_or_else(|| error("inputs"))? {
                let input = Record::new(&cell).ok_or_else(|| error("inputs"))?;
                let role = input.uint("role").ok_or_else(|| error("inputs.role"))?;
                let slots = input.uint("slots").ok_or_else(|| error("inputs.slots"))?;
                let required = input.uint("required").ok_or_else(|| error("inputs.required"))?;
                let count = input.uint("count").ok_or_else(|| error("inputs.count"))?;
                let one_per_place = input.get("one_per_place") == Some(Cell::Bool(true));
                let same = input.uint("same_divisor").zip(input.uint("same_modulus"));
                if required > slots
                    || (!one_per_place && count == 0)
                    || same.is_some_and(|(divisor, modulus)| divisor == 0 || modulus == 0)
                    || roles.contains_key(&role)
                {
                    return Err(error("inputs"));
                }
                roles.insert(
                    role,
                    InputRole {
                        slots,
                        required,
                        accept: condition("inputs.accept", input.name("accept").unwrap_or_default())?,
                        one_per_place,
                        count,
                        limit: input
                            .name("limit_when")
                            .map(|source| {
                                condition("inputs.limit_when", source)
                                    .map(|condition| (condition, input.uint("limit_max").unwrap_or_default()))
                            })
                            .transpose()?,
                        same,
                        material: match input.get("material") {
                            Some(Cell::Bool(material)) => material,
                            _ => role != 0,
                        },
                    },
                );
            }
            let mut ids = BTreeSet::new();
            let mut npc_effects = BTreeMap::new();
            for cell in list(row.get("outcomes")).ok_or_else(|| error("outcomes"))? {
                let record = Record::new(&cell).ok_or_else(|| error("outcomes.id"))?;
                let outcome = record
                    .uint::<u8>("id")
                    .filter(|id| *id != 0)
                    .ok_or_else(|| error("outcomes.id"))?;
                if !ids.insert(outcome) {
                    return Err(error("outcomes.id"));
                }
                // Q-1615: the field is read by name, so it takes effect once the outcomes record
                // declares `npc_effect` (ref `effects`, nullable).
                if let Some(effect) = record.uint::<u32>("npc_effect") {
                    npc_effects.insert(outcome, effect);
                }
            }
            outcomes.insert(id, ids);
            data.entries.insert(
                id,
                Service {
                    key: key.to_owned(),
                    roles,
                    preview: row.get("preview") == Some(Cell::Bool(true)),
                    unseal_state,
                    text,
                    currency,
                    view: rule_view(&row),
                    npc_effects,
                },
            );
        }
        for row in rows(SERVICE_RECIPES) {
            let error = |field: &str| diagnostic(SERVICE_RECIPES, &row, field);
            let service_id = uint(row.get("service")).ok_or_else(|| error("service"))?;
            let service = data.entries.get(&service_id).ok_or_else(|| error("service"))?;
            let id = uint(row.get("id")).ok_or_else(|| error("id"))?;
            let mut conditions = BTreeMap::new();
            for cell in list(row.get("match")).ok_or_else(|| error("match"))? {
                let entry = Record::new(&cell).ok_or_else(|| error("match"))?;
                let role = entry.uint("role").ok_or_else(|| error("match.role"))?;
                if !service.roles.contains_key(&role) || conditions.contains_key(&role) {
                    return Err(error("match.role"));
                }
                let text = entry.name("condition").ok_or_else(|| error("match.condition"))?;
                let condition = parse_condition(text, profile, props, tables.get("stats").map(AsRef::as_ref))
                    .map_err(|err| format!("{}: {err}", error("match.condition")))?;
                conditions.insert(role, condition);
            }
            if service
                .roles
                .iter()
                .any(|(id, role)| role.required > 0 && !conditions.contains_key(id))
            {
                return Err(error("match"));
            }
            let mut materials = BTreeMap::new();
            for cell in list(row.get("materials")).ok_or_else(|| error("materials"))? {
                let entry = Record::new(&cell).ok_or_else(|| error("materials"))?;
                let item = entry.uint("item").ok_or_else(|| error("materials.item"))?;
                let count: u32 = entry
                    .uint("count")
                    .filter(|count| *count > 0)
                    .ok_or_else(|| error("materials.count"))?;
                *materials.entry(item).or_default() += u64::from(count);
            }
            // Each refusal names the branch field that failed, so a profile author can find it.
            let branch = |field: &str| {
                let at = |part: &str| error(&format!("{field}.{part}"));
                let cell = row.get(field).ok_or_else(|| error(field))?;
                let branch = Branch::read(&cell).ok_or_else(|| error(field))?;
                if !outcomes
                    .get(&service_id)
                    .is_some_and(|ids| ids.contains(&branch.outcome))
                {
                    return Err(at("outcome (not an outcome of this service)"));
                }
                if branch
                    .set_state
                    .is_some_and(|state| state != 0 && !states.contains_key(&state))
                {
                    return Err(at("set_state (not an item_states row)"));
                }
                if branch
                    .consume
                    .iter()
                    .any(|role| !service.roles.contains_key(role))
                {
                    return Err(at("consume (a role this service does not define)"));
                }
                if branch
                    .grant_table
                    .is_some_and(|id| tables.get("drop_tables").and_then(|t| t.get(id)).is_none())
                {
                    return Err(at("grant_table (not a drop_tables row)"));
                }
                Ok(branch)
            };
            data.recipes.entry(service_id).or_default().insert(
                id,
                Recipe {
                    needs_text: name(row.get("text")) == Some("required"),
                    conditions,
                    materials,
                    cost: uint(row.get("cost")).ok_or_else(|| error("cost"))?,
                    success: branch("success")?,
                    failure: branch("failure")?,
                    view: rule_view(&row),
                },
            );
        }
        if !data.recipes.is_empty() && profile.rule_bindings().contains_key("produce_item") {
            data.scripted_products = possible_products(catalog, tables);
        }
        Ok(data)
    }
}

// The scripted rule may return any resolvable item number. Keep that domain bounded
// so a large catalogue does not turn a request into an unbounded preflight.
fn possible_products(
    catalog: &cs_world::items::ItemCatalog,
    tables: &BTreeMap<String, Arc<Table>>,
) -> Option<Vec<u32>> {
    use cs_profile::engine::items::{ITEM_VARIANTS, ITEMS};
    let profile = catalog.profile();
    let divisor = profile.variant_divisor();
    let keys = |table| tables.get(table).into_iter().flat_map(|table| table.rows());
    let mut variants = BTreeMap::<u32, Vec<u32>>::new();
    if divisor > 0 && !profile.missing_variant_uses_base() {
        for row in keys(ITEM_VARIANTS) {
            if let cs_formats::table::KeyRef::U32(key) = row.key() {
                variants.entry(key / divisor).or_default().push(key % divisor);
            }
        }
    }
    let mut products = Vec::new();
    for row in keys(ITEMS) {
        let Some(base) = uint::<u32>(row.get("id")) else {
            continue;
        };
        let set = uint::<u32>(row.get("variant_set")).filter(|_| divisor != 0);
        let numbers: Box<dyn Iterator<Item = u32>> = match set {
            None => Box::new(std::iter::once(0)),
            Some(_) if profile.missing_variant_uses_base() => Box::new(0..divisor),
            Some(set) => Box::new(variants.get(&set).into_iter().flatten().copied()),
        };
        for offset in numbers {
            if let Some(number) = base.checked_add(offset)
                && catalog.resolve(number).is_some()
            {
                if products.len() == 512 {
                    return None;
                }
                products.push(number);
            }
        }
    }
    Some(products)
}

impl Branch {
    fn read(cell: &Cell<'_>) -> Option<Self> {
        let record = Record::new(cell)?;
        let target = match record.name("target")? {
            "keep" => Target::Keep,
            "remove" => Target::Remove,
            "change" => {
                if let Some(number) = record.uint("change_to") {
                    Target::ChangeTo(number)
                } else if let Some(Cell::Int(delta)) = record.get("change_delta") {
                    Target::ChangeBy(i32::try_from(delta).ok()?)
                } else {
                    return None;
                }
            }
            _ => return None,
        };
        Some(Self {
            outcome: record.uint("outcome")?,
            target,
            set_state: record.uint("set_state"),
            full_durability: record.get("full_durability") == Some(Cell::Bool(true)),
            consume: list(record.get("consume"))?
                .into_iter()
                .map(|cell| uint(Some(cell)))
                .collect::<Option<_>>()?,
            grant_table: record.uint("grant_table"),
            familiar: match record.name("familiar")? {
                "none" => FamiliarAction::None,
                "hatch" => FamiliarAction::Hatch,
                "rename" => FamiliarAction::Rename,
                "transform" => FamiliarAction::Transform,
                _ => return None,
            },
        })
    }
}

fn diagnostic(table: &str, row: &RowRef<'_>, field: &str) -> String {
    format!("tables/{table}.cstbl row {} column {field}", row.key())
}

struct Record<'a, 'b>(BTreeMap<&'a str, &'b Cell<'a>>);

impl<'a, 'b> Record<'a, 'b> {
    fn new(cell: &'b Cell<'a>) -> Option<Self> {
        Some(Self(cell.record_fields()?.collect()))
    }

    fn get(&self, field: &str) -> Option<Cell<'a>> {
        self.0.get(field).map(|value| (*value).clone())
    }

    fn uint<T: TryFrom<u64>>(&self, field: &str) -> Option<T> {
        uint(self.get(field))
    }

    fn name(&self, field: &str) -> Option<&'a str> {
        name(self.get(field))
    }
}

fn list(cell: Option<Cell<'_>>) -> Option<Vec<Cell<'_>>> {
    let Cell::List(cells) = cell? else { return None };
    Some(cells)
}

fn uint<T: TryFrom<u64>>(cell: Option<Cell<'_>>) -> Option<T> {
    let number = match cell? {
        Cell::UInt(number) => number,
        Cell::Int(number) => u64::try_from(number).ok()?,
        _ => return None,
    };
    T::try_from(number).ok()
}

fn name(cell: Option<Cell<'_>>) -> Option<&str> {
    match cell? {
        Cell::Enum { name, .. } | Cell::Str(name) => Some(name),
        _ => None,
    }
}

fn rule_view(row: &RowRef<'_>) -> Value {
    Value::View(View::new(row.table().schema().columns().iter().filter_map(
        |column| {
            Some((
                column.name.clone(),
                crate::zone::rules::cell_value(row.get(&column.name)?)?,
            ))
        },
    )))
}
