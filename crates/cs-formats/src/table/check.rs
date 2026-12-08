//! Checking and normalising input values against column types (TBL-002, TBL-003).

use super::error::{ValueError, ValueErrorKind};
use super::ids;
use super::schema::{ColumnType, FloatType, IntType, KeyType, ScalarType};
use super::value::{Cell, InputValue, Scalar, bit};

fn wrong_type(expected: impl Into<String>, found: &InputValue) -> ValueErrorKind {
    ValueErrorKind::WrongType {
        expected: expected.into(),
        found: found.kind_name(),
    }
}

fn range_text(lo: impl std::fmt::Display, hi: impl std::fmt::Display) -> String {
    format!("{lo} to {hi}")
}

fn list_names(values: &[String]) -> String {
    let mut s = String::new();
    for (i, v) in values.iter().enumerate() {
        if i > 0 {
            s.push_str(", ");
        }
        s.push_str(v);
    }
    s
}

fn check_int(v: i128, ty: IntType, min: Option<i128>, max: Option<i128>) -> Result<i128, ValueErrorKind> {
    let lo = min.unwrap_or(ty.min_value()).max(ty.min_value());
    let hi = max.unwrap_or(ty.max_value()).min(ty.max_value());
    if v < lo || v > hi {
        return Err(ValueErrorKind::OutOfRange {
            value: v.to_string(),
            range: range_text(lo, hi),
        });
    }
    Ok(v)
}

fn int_scalar(v: i128, signed: bool) -> Scalar {
    if signed {
        Scalar::I(i64::try_from(v).unwrap_or_default())
    } else {
        Scalar::U(u64::try_from(v).unwrap_or_default())
    }
}

/// Checks one scalar value.
pub(crate) fn normalize_scalar(ty: &ScalarType, v: &InputValue) -> Result<Scalar, ValueErrorKind> {
    match ty {
        ScalarType::Record(fields) => {
            let Some(values) = v.record_fields() else {
                return Err(wrong_type("record", v));
            };
            let mut cells = vec![None; fields.len()];
            for (name, value) in values {
                let Some(index) = fields.iter().position(|field| field.name == name) else {
                    return Err(ValueErrorKind::RecordField(format!("unknown field `{name}`")));
                };
                if cells
                    .get_mut(index)
                    .and_then(|cell| cell.replace(value))
                    .is_some()
                {
                    return Err(ValueErrorKind::RecordField(format!("duplicate field `{name}`")));
                }
            }
            fields
                .iter()
                .zip(cells)
                .map(|(field, value)| {
                    let value = value.or(field.default.as_ref()).unwrap_or(&InputValue::Null);
                    normalize_cell(&field.ty, field.nullable, value).map_err(|error| {
                        ValueErrorKind::RecordField(format!("field `{}`: {error}", field.name))
                    })
                })
                .collect::<Result<_, _>>()
                .map(Scalar::Record)
        }
        ScalarType::Bool => match v {
            InputValue::Bool(b) => Ok(Scalar::Bool(*b)),
            _ => Err(wrong_type("bool", v)),
        },
        ScalarType::Int { ty, min, max } => match v {
            InputValue::Int(i) => Ok(int_scalar(check_int(*i, *ty, *min, *max)?, ty.signed())),
            _ => Err(wrong_type(format!("integer ({})", ty.name()), v)),
        },
        ScalarType::Float { ty, min, max } => {
            let f = match v {
                InputValue::Float(f) => *f,
                #[allow(clippy::cast_precision_loss)]
                InputValue::Int(i) => *i as f64,
                _ => return Err(wrong_type(format!("number ({})", ty.name()), v)),
            };
            if !f.is_finite() {
                return Err(ValueErrorKind::NotFinite(f.to_string()));
            }
            #[allow(clippy::cast_possible_truncation)]
            let f = match ty {
                FloatType::F32 => {
                    let g = f as f32;
                    if !g.is_finite() {
                        return Err(ValueErrorKind::OutOfRange {
                            value: f.to_string(),
                            range: range_text(f32::MIN, f32::MAX),
                        });
                    }
                    f64::from(g)
                }
                FloatType::F64 => f,
            };
            if min.is_some_and(|lo| f < lo) || max.is_some_and(|hi| f > hi) {
                return Err(ValueErrorKind::OutOfRange {
                    value: f.to_string(),
                    range: range_text(
                        min.map_or_else(|| "-inf".to_owned(), |x| x.to_string()),
                        max.map_or_else(|| "inf".to_owned(), |x| x.to_string()),
                    ),
                });
            }
            Ok(Scalar::F(f))
        }
        ScalarType::String { max_len } => match v {
            InputValue::Str(s) => {
                if u32::try_from(s.len()).map_or(true, |l| l > *max_len) {
                    return Err(ValueErrorKind::StringTooLong {
                        len: s.len(),
                        max_len: *max_len,
                    });
                }
                Ok(Scalar::Str(s.as_str().into()))
            }
            _ => Err(wrong_type("string", v)),
        },
        ScalarType::Text => match v {
            InputValue::Str(s) if ids::is_valid_string_id(s) => Ok(Scalar::Str(s.as_str().into())),
            InputValue::Str(s) => Err(ValueErrorKind::InvalidTextId(s.clone())),
            _ => Err(wrong_type("string ID", v)),
        },
        ScalarType::Asset { .. } => match v {
            InputValue::Str(s) if ids::is_valid_asset_id(s) => Ok(Scalar::Str(s.as_str().into())),
            InputValue::Str(s) => Err(ValueErrorKind::InvalidAssetId(s.clone())),
            _ => Err(wrong_type("asset ID", v)),
        },
        ScalarType::Ref { key_type, .. } => match (key_type, v) {
            (KeyType::String, InputValue::Str(s)) => Ok(Scalar::Str(s.as_str().into())),
            (KeyType::String, _) => Err(wrong_type("string key", v)),
            (KeyType::U32, InputValue::Int(i)) => {
                Ok(int_scalar(check_int(*i, IntType::U32, None, None)?, false))
            }
            (KeyType::I32, InputValue::Int(i)) => {
                Ok(int_scalar(check_int(*i, IntType::I32, None, None)?, true))
            }
            (KeyType::U64, InputValue::Int(i)) => {
                Ok(int_scalar(check_int(*i, IntType::U64, None, None)?, false))
            }
            (k, _) => Err(wrong_type(format!("integer key ({})", k.name()), v)),
        },
        ScalarType::Enum { values } => match v {
            InputValue::Str(s) => values
                .iter()
                .position(|n| n == s)
                .and_then(|i| u16::try_from(i).ok())
                .map(Scalar::Enum)
                .ok_or_else(|| ValueErrorKind::UnknownEnumValue {
                    value: s.clone(),
                    allowed: list_names(values),
                }),
            _ => Err(wrong_type("enum name", v)),
        },
        ScalarType::Flags { values } => {
            match v {
                InputValue::List(items) => {
                    let mut bits = 0u64;
                    for item in items {
                        let InputValue::Str(s) = item else {
                            return Err(wrong_type("flag name", item));
                        };
                        let i = values.iter().position(|n| n == s).ok_or_else(|| {
                            ValueErrorKind::UnknownFlag {
                                value: s.clone(),
                                allowed: list_names(values),
                            }
                        })?;
                        let mask = bit(i);
                        if bits & mask != 0 {
                            return Err(ValueErrorKind::DuplicateFlag(s.clone()));
                        }
                        bits |= mask;
                    }
                    Ok(Scalar::Flags(bits))
                }
                _ => Err(wrong_type("list of flag names", v)),
            }
        }
    }
}

fn normalize_items(item: &ScalarType, items: &[InputValue]) -> Result<Vec<Scalar>, ValueError> {
    items
        .iter()
        .enumerate()
        .map(|(i, v)| normalize_scalar(item, v).map_err(|k| ValueError::new(k).at_item(i)))
        .collect()
}

/// Checks a cell value (a scalar, an array or a list) and normalises it.
pub(crate) fn normalize_cell(ty: &ColumnType, nullable: bool, v: &InputValue) -> Result<Cell, ValueError> {
    if matches!(v, InputValue::Null) {
        return if nullable {
            Ok(Cell::Null)
        } else {
            Err(ValueError::new(ValueErrorKind::NullNotAllowed))
        };
    }
    match ty {
        ColumnType::Scalar(t) => normalize_scalar(t, v).map(Cell::One).map_err(ValueError::new),
        ColumnType::Array { item, len } => {
            let InputValue::List(items) = v else {
                return Err(ValueError::new(wrong_type(format!("list of {len} items"), v)));
            };
            if usize::try_from(*len).ok() != Some(items.len()) {
                return Err(ValueError::new(ValueErrorKind::WrongItemCount {
                    expected: *len,
                    found: items.len(),
                }));
            }
            normalize_items(item, items).map(Cell::Many)
        }
        ColumnType::List { item, max_items } => {
            let InputValue::List(items) = v else {
                return Err(ValueError::new(wrong_type("list", v)));
            };
            if usize::try_from(*max_items).is_ok_and(|m| items.len() > m) {
                return Err(ValueError::new(ValueErrorKind::TooManyItems {
                    max: *max_items,
                    found: items.len(),
                }));
            }
            normalize_items(item, items).map(Cell::Many)
        }
    }
}

/// Converts a normalised scalar back to the input form (names for enums and flags).
pub(crate) fn scalar_to_input(ty: &ScalarType, s: &Scalar) -> InputValue {
    match (ty, s) {
        (ScalarType::Record(fields), Scalar::Record(cells)) => InputValue::record(
            fields
                .iter()
                .zip(cells)
                .map(|(field, cell)| (field.name.clone(), cell_to_input(&field.ty, cell)))
                .collect(),
        ),
        (_, Scalar::Record(_)) => InputValue::Null,
        (_, Scalar::Bool(b)) => InputValue::Bool(*b),
        (_, Scalar::I(i)) => InputValue::Int(i128::from(*i)),
        (_, Scalar::U(u)) => InputValue::Int(i128::from(*u)),
        (_, Scalar::F(f)) => InputValue::Float(*f),
        (_, Scalar::Str(s)) => InputValue::Str(s.to_string()),
        (ScalarType::Enum { values }, Scalar::Enum(i)) => {
            InputValue::Str(values.get(usize::from(*i)).cloned().unwrap_or_default())
        }
        (ScalarType::Flags { values }, Scalar::Flags(bits)) => InputValue::List(
            values
                .iter()
                .enumerate()
                .filter(|(i, _)| bits & bit(*i) != 0)
                .map(|(_, n)| InputValue::Str(n.clone()))
                .collect(),
        ),
        (_, Scalar::Enum(i)) => InputValue::Int(i128::from(*i)),
        (_, Scalar::Flags(b)) => InputValue::Int(i128::from(*b)),
    }
}

/// Converts a normalised cell back to the input form.
pub(crate) fn cell_to_input(ty: &ColumnType, cell: &Cell) -> InputValue {
    match cell {
        Cell::Null => InputValue::Null,
        Cell::One(s) => scalar_to_input(ty.item(), s),
        Cell::Many(items) => InputValue::List(items.iter().map(|s| scalar_to_input(ty.item(), s)).collect()),
    }
}
