//! Profile rule calls for the session's independent expectations.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

use cs_formats::table::{RowRef, Value as Cell};
use cs_profile::items::condition::Value as Field;
use cs_script::{ScriptHost, Value, View};
use cs_server::content::ContentBundle;
use cs_world::items::{ItemValue, ItemView};

use super::{Item, number, rows};

#[derive(Clone)]
pub(crate) struct Rules(Rc<RefCell<ScriptHost>>);

impl Rules {
    pub(crate) fn load(content: &ContentBundle) -> Self {
        Self(Rc::new(RefCell::new(content.test_rule_host().unwrap().unwrap())))
    }

    pub(crate) fn is_scripted(&self, rule: &str) -> bool {
        self.0.borrow().is_scripted(rule)
    }

    pub(crate) fn call(&self, rule: &str, inputs: impl FnOnce() -> Vec<Value>) -> Option<Value> {
        self.is_scripted(rule).then(|| self.evaluate(rule, &inputs()))
    }

    pub(crate) fn evaluate(&self, rule: &str, inputs: &[Value]) -> Value {
        let mut host = self.0.borrow_mut();
        let result = host
            .call(rule, inputs)
            .unwrap_or_else(|error| panic!("{rule}: {error}"));
        assert_eq!(
            host.consecutive_failures(rule),
            0,
            "{rule} failed in the expectation host"
        );
        result
    }

    pub(crate) fn try_override(&self, rule: &str, inputs: &[Value]) -> Option<Value> {
        let mut host = self.0.borrow_mut();
        if !host.is_scripted(rule) {
            return None;
        }
        let result = host.call(rule, inputs).ok()?;
        (host.consecutive_failures(rule) == 0 && !host.is_disabled(rule)).then_some(result)
    }
}

pub(crate) fn unsigned(value: Value) -> u64 {
    match value {
        Value::Int(value) => value.try_into().unwrap(),
        Value::Str(value) => value.parse().unwrap(),
        other => panic!("expected an unsigned rule result, got {other:?}"),
    }
}

pub(super) fn cell(cell: Cell<'_>) -> Value {
    if let Some(fields) = cell.record_fields() {
        return Value::record(fields.map(|(key, value)| (key, self::cell(value.clone()))));
    }
    match cell {
        Cell::Null => Value::Nil,
        Cell::Bool(value) => Value::Bool(value),
        Cell::Int(value) => Value::Int(value),
        Cell::UInt(value) => int_or_string(value),
        Cell::F32(value) => Value::Real(f64::from(value)),
        Cell::F64(value) => Value::Real(value),
        Cell::Str(value) | Cell::Text(value) | Cell::Asset(value) => Value::str(value),
        Cell::Enum { name, .. } => Value::enum_name(name),
        Cell::Flags(flags) => Value::Flags(flags.names().map(str::to_owned).collect()),
        Cell::List(items) => Value::List(items.into_iter().map(self::cell).collect()),
    }
}

fn fields(row: RowRef<'_>) -> impl Iterator<Item = (String, Value)> {
    row.table()
        .schema()
        .columns()
        .iter()
        .filter_map(move |column| Some((column.name.clone(), cell(row.get(&column.name)?))))
}

pub(crate) fn row_view(row: RowRef<'_>) -> Value {
    Value::View(View::new(fields(row)))
}

fn int_or_string(value: u64) -> Value {
    i64::try_from(value).map_or_else(|_| Value::Str(value.to_string()), Value::Int)
}

pub(super) fn condition_value(value: ItemValue<'_>) -> Option<Field<'_>> {
    Some(match value {
        ItemValue::Null => Field::Null,
        ItemValue::Bool(value) => Field::Bool(value),
        ItemValue::Int(value) => Field::Int(value.into()),
        ItemValue::UInt(value) => Field::Int(value.into()),
        ItemValue::F32(value) => Field::Float(value.into()),
        ItemValue::F64(value) => Field::Float(value),
        ItemValue::Str(value)
        | ItemValue::Asset(value)
        | ItemValue::Text(value)
        | ItemValue::Enum { name: value, .. } => Field::Name(value),
        ItemValue::Flags(flags) => Field::List(flags.names().map(Field::Name).collect()),
        ItemValue::List(values) => Field::List(
            values
                .into_iter()
                .map(Field::from_column)
                .collect::<Option<_>>()?,
        ),
    })
}

fn condition_arg(value: Field<'_>) -> Value {
    match value {
        Field::Null => Value::Nil,
        Field::Bool(value) => Value::Bool(value),
        Field::Int(value) => i64::try_from(value).map_or_else(|_| Value::Str(value.to_string()), Value::Int),
        Field::Float(value) => Value::Real(value),
        Field::Name(value) => Value::str(value),
        Field::List(values) => Value::List(values.into_iter().map(condition_arg).collect()),
    }
}

pub(super) fn item_view(content: &ContentBundle, view: ItemView<'_>, item: Item) -> Value {
    let mut fields: BTreeMap<_, _> = view
        .columns()
        .filter_map(|(key, value)| Some((key.to_owned(), condition_arg(condition_value(value)?))))
        .collect();
    fields.extend([
        ("id".into(), Value::Int(view.id().into())),
        ("base".into(), Value::Int(view.base().into())),
        (
            "variant".into(),
            view.variant()
                .map_or(Value::Nil, |number| Value::Int(number.into())),
        ),
        ("count".into(), Value::Int(item.count.into())),
        ("durability".into(), Value::Int(item.durability.into())),
        ("state".into(), Value::Int(item.state.into())),
        ("props".into(), Value::map::<&str>([])),
    ]);
    let mut flags = BTreeSet::new();
    if let Some(ItemValue::Flags(set)) = view.get("flags") {
        flags.extend(set.names().map(str::to_owned));
    }
    if let Some(Cell::Flags(set)) = rows(content, "item_states")
        .find(|row| number(row.get("id")) == u32::from(item.state))
        .and_then(|row| row.get("flags"))
    {
        flags.extend(set.names().map(str::to_owned));
    }
    fields.insert("flags".into(), Value::Flags(flags));
    Value::View(View::new(fields))
}

pub(super) fn instance_view(item: Item) -> Value {
    let serial = if item.serial <= cs_script::MAX_SAFE_INTEGER as u64 {
        Value::Int(item.serial as i64)
    } else {
        Value::Str(item.serial.to_string())
    };
    Value::View(View::new([
        ("serial", serial),
        ("item", Value::Int(item.number.into())),
        ("count", Value::Int(item.count.into())),
        ("durability", Value::Int(item.durability.into())),
        ("state", Value::Int(item.state.into())),
        ("expiry", Value::Nil),
        ("props", Value::map::<&str>([])),
    ]))
}

pub(super) fn listing(row: RowRef<'_>, currency: u8) -> Value {
    Value::record(
        ["shop", "item", "page", "place", "price", "stock", "restock"]
            .into_iter()
            .map(|key| (key, cell(row.get(key).unwrap())))
            .chain([("currency", Value::Int(currency.into()))]),
    )
}

pub(super) fn shop_view(row: RowRef<'_>) -> Value {
    Value::View(View::new(
        [
            "id",
            "currency",
            "buys",
            "pages",
            "page_size",
            "grant_state",
            "grant_lifetime",
        ]
        .into_iter()
        .map(|key| (key, cell(row.get(key).unwrap()))),
    ))
}

pub(super) fn owner(character: u64, nation: u8) -> Value {
    Value::record([
        ("kind", Value::enum_name("character")),
        ("id", Value::Str(character.to_string())),
        ("representative", Value::Str(character.to_string())),
        ("nation", Value::Int(nation.into())),
    ])
}
