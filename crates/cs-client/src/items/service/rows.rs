//! ISV-080 projection from the effective service table.

use cs_formats::table::{RowRef, Value};
use cs_profile::{engine::companion_tables::ITEM_SERVICES, items::condition::Condition};

use crate::items::core::Data;

#[derive(Debug)]
pub(super) struct Row {
    pub key: String,
    pub window: String,
    pub inputs: Vec<Input>,
    pub outcomes: Vec<Outcome>,
    pub preview: bool,
    pub unseal_state: Option<u8>,
    pub text: Text,
    pub confirm: Option<String>,
    pub currency: u8,
    pub help: Option<u32>,
}

#[derive(Debug)]
pub(super) struct Input {
    pub role: u8,
    pub slots: u8,
    pub required: u8,
    pub accept: Condition,
    pub one_per_place: bool,
    pub count: u32,
    pub limit: Option<(Condition, u8)>,
    pub same: Option<(u32, u32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Text {
    None,
    Optional,
    Required,
    Secret,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Animation {
    None,
    Success,
    Failure,
}

#[derive(Debug)]
pub(super) struct Outcome {
    pub id: u8,
    pub text: Option<String>,
    pub colour: u32,
    pub animation: Animation,
    pub sound: Option<u32>,
}

impl Row {
    pub fn read(data: &Data<'_>, id: u16) -> Option<Self> {
        let row = data.tables.get(ITEM_SERVICES)?.get(u32::from(id))?;
        Some(Self {
            key: name(row.get("key")?)?.into(),
            window: name(row.get("window")?)?.into(),
            inputs: inputs(data, row)?,
            outcomes: outcomes(row)?,
            preview: row.get("preview") == Some(Value::Bool(true)),
            unseal_state: row.get("unseal_state").and_then(uint),
            text: match name(row.get("text")?)? {
                "none" => Text::None,
                "optional" => Text::Optional,
                "required" => Text::Required,
                "secret" => Text::Secret,
                _ => return None,
            },
            confirm: row.get("confirm").and_then(name).map(str::to_owned),
            currency: uint(row.get("currency")?)?,
            help: row.get("help").and_then(uint),
        })
    }
}

fn inputs(data: &Data<'_>, row: RowRef<'_>) -> Option<Vec<Input>> {
    let Value::List(inputs) = row.get("inputs")? else {
        return None;
    };
    let compile = |text| data.profile.item_conditions().get(text).cloned();
    inputs
        .iter()
        .map(|record| {
            let field = |key| record_field(record, key);
            let one_per_place = field("one_per_place")? == Value::Bool(true);
            let limit = match field("limit_when").and_then(name) {
                Some(expression) => Some((compile(expression)?, uint(field("limit_max")?)?)),
                None => None,
            };
            let same = match field("same_divisor").and_then(uint) {
                Some(divisor) => Some((divisor, uint(field("same_modulus")?)?)),
                None => None,
            };
            Some(Input {
                role: uint(field("role")?)?,
                slots: uint(field("slots")?)?,
                required: uint(field("required")?)?,
                accept: compile(name(field("accept")?)?)?,
                one_per_place,
                count: if one_per_place { 1 } else { uint(field("count")?)? },
                limit,
                same,
            })
        })
        .collect()
}

pub(super) fn outcomes(row: RowRef<'_>) -> Option<Vec<Outcome>> {
    let Value::List(outcomes) = row.get("outcomes")? else {
        return None;
    };
    outcomes
        .iter()
        .map(|record| {
            let field = |key| record_field(record, key);
            Some(Outcome {
                id: uint(field("id")?)?,
                text: field("text").and_then(name).map(str::to_owned),
                colour: uint(field("colour")?)?,
                animation: match name(field("animation")?)? {
                    "none" => Animation::None,
                    "success" => Animation::Success,
                    "failure" => Animation::Failure,
                    _ => return None,
                },
                sound: field("sound").and_then(uint),
            })
        })
        .collect()
}

fn record_field<'a>(record: &Value<'a>, key: &str) -> Option<Value<'a>> {
    record
        .record_fields()?
        .find_map(|(name, value)| (name == key).then(|| value.clone()))
}

pub(super) fn name(value: Value<'_>) -> Option<&str> {
    match value {
        Value::Str(s) | Value::Text(s) | Value::Enum { name: s, .. } => Some(s),
        _ => None,
    }
}

pub(super) fn uint<T: TryFrom<u64>>(value: Value<'_>) -> Option<T> {
    match value {
        Value::UInt(n) => T::try_from(n).ok(),
        Value::Int(n) => T::try_from(u64::try_from(n).ok()?).ok(),
        _ => None,
    }
}
