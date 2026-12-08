//! Text-to-value parsing for CSV cells (TBL-021). The parsed values then go through the same checks as
//! every other source (`TableBuilder`), so ranges, lengths and names are checked in one place.

use crate::table::schema::{ColumnType, KeyType, ScalarType};
use crate::table::value::InputValue;

/// Separator of `array` and `list` items in a CSV cell.
pub const ITEM_SEPARATOR: char = ';';
/// Separator of `flags` names in a CSV cell.
pub const FLAG_SEPARATOR: char = '|';
/// Escape character inside `array` and `list` cells: `\;` is a literal `;`, `\\` a literal `\`.
pub const ITEM_ESCAPE: char = '\\';

/// Why a cell's text could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CellError {
    pub(crate) item: Option<usize>,
    pub(crate) message: String,
}

impl CellError {
    fn new(message: String) -> Self {
        CellError { item: None, message }
    }
}

fn is_decimal_integer(s: &str) -> bool {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

fn parse_int(s: &str, what: &str) -> Result<InputValue, String> {
    if !is_decimal_integer(s) {
        return Err(format!("expected an integer ({what}), found `{s}`"));
    }
    s.parse::<i128>()
        .map(InputValue::Int)
        .map_err(|_| format!("{s} is out of range for {what}"))
}

fn parse_float(s: &str, what: &str) -> Result<InputValue, String> {
    // Rust's float syntax plus `inf` and `nan`, which the builder then rejects as not finite. No spaces.
    if s.is_empty() || s.contains(char::is_whitespace) {
        return Err(format!("expected a number ({what}), found `{s}`"));
    }
    s.parse::<f64>()
        .map(InputValue::Float)
        .map_err(|_| format!("expected a number ({what}), found `{s}`"))
}

fn parse_flags(s: &str) -> InputValue {
    if s.is_empty() {
        return InputValue::List(Vec::new());
    }
    InputValue::List(
        s.split(FLAG_SEPARATOR)
            .map(|n| InputValue::Str(n.to_owned()))
            .collect(),
    )
}

/// Parses one scalar from its text.
pub(crate) fn parse_scalar(ty: &ScalarType, s: &str) -> Result<InputValue, String> {
    match ty {
        ScalarType::Record(_) => Err("record values need individual field headers".to_owned()),
        ScalarType::Bool => match s {
            "true" => Ok(InputValue::Bool(true)),
            "false" => Ok(InputValue::Bool(false)),
            _ => Err(format!("expected true or false, found `{s}`")),
        },
        ScalarType::Int { ty, .. } => parse_int(s, ty.name()),
        ScalarType::Float { ty, .. } => parse_float(s, ty.name()),
        ScalarType::String { .. }
        | ScalarType::Text
        | ScalarType::Asset { .. }
        | ScalarType::Enum { .. }
        | ScalarType::Ref {
            key_type: KeyType::String,
            ..
        } => Ok(InputValue::Str(s.to_owned())),
        ScalarType::Ref { key_type, .. } => parse_int(s, key_type.name()),
        ScalarType::Flags { .. } => Ok(parse_flags(s)),
    }
}

/// Splits an `array`/`list` cell into items at unescaped `;`, resolving `\;` and `\\`.
pub(crate) fn split_items(s: &str) -> Result<Vec<String>, String> {
    let mut items = Vec::new();
    let mut cur = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            ITEM_ESCAPE => match chars.next() {
                Some(e @ (ITEM_SEPARATOR | ITEM_ESCAPE)) => cur.push(e),
                Some(e) => {
                    return Err(format!(
                        "invalid escape `\\{e}`: only `\\;` and `\\\\` are allowed"
                    ));
                }
                None => return Err("`\\` at the end of the cell: write `\\\\` for a backslash".to_owned()),
            },
            ITEM_SEPARATOR => items.push(std::mem::take(&mut cur)),
            c => cur.push(c),
        }
    }
    items.push(cur);
    Ok(items)
}

fn takes_empty_text(ty: &ScalarType) -> bool {
    matches!(
        ty,
        ScalarType::String { .. }
            | ScalarType::Text
            | ScalarType::Asset { .. }
            | ScalarType::Enum { .. }
            | ScalarType::Flags { .. }
            | ScalarType::Ref {
                key_type: KeyType::String,
                ..
            }
    )
}

/// Parses a CSV cell for a column. `Ok(None)` means "omitted": an unquoted empty cell, which takes the
/// column's default (or null when nullable). A quoted empty cell (`""`) is an explicit empty value: the
/// empty string, an empty list or an empty flag set.
pub(crate) fn parse_cell(ty: &ColumnType, raw: &str, quoted: bool) -> Result<Option<InputValue>, CellError> {
    if raw.is_empty() && !quoted {
        return Ok(None);
    }
    match ty {
        ColumnType::Scalar(t) => {
            if raw.is_empty() && !takes_empty_text(t) {
                return Err(CellError::new(format!(
                    "empty value for a {} column: leave the cell unquoted and empty to use the default",
                    t.type_name()
                )));
            }
            parse_scalar(t, raw).map(Some).map_err(CellError::new)
        }
        ColumnType::Array { item, .. } | ColumnType::List { item, .. } => {
            if raw.is_empty() {
                return Ok(Some(InputValue::List(Vec::new())));
            }
            let items = split_items(raw).map_err(CellError::new)?;
            let mut out = Vec::with_capacity(items.len());
            for (i, s) in items.iter().enumerate() {
                out.push(parse_scalar(item, s).map_err(|message| CellError {
                    item: Some(i),
                    message,
                })?);
            }
            Ok(Some(InputValue::List(out)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table::schema::IntType;

    #[test]
    fn items_and_escapes() {
        assert_eq!(split_items("a;b").unwrap(), vec!["a", "b"]);
        assert_eq!(split_items("a\\;b;c\\\\").unwrap(), vec!["a;b", "c\\"]);
        assert_eq!(split_items(";").unwrap(), vec!["", ""]);
        assert!(split_items("a\\b").is_err());
        assert!(split_items("a\\").is_err());
    }

    #[test]
    fn numbers() {
        let u8t = ScalarType::int(IntType::U8);
        assert_eq!(parse_scalar(&u8t, "+7"), Ok(InputValue::Int(7)));
        assert_eq!(parse_scalar(&u8t, "-7"), Ok(InputValue::Int(-7)));
        assert!(
            parse_scalar(&u8t, " 7")
                .unwrap_err()
                .contains("expected an integer")
        );
        assert!(parse_scalar(&u8t, "0x7").is_err());
        assert!(
            parse_scalar(&u8t, &"9".repeat(60))
                .unwrap_err()
                .contains("out of range")
        );
        let f = ScalarType::float(crate::table::schema::FloatType::F64);
        assert_eq!(parse_scalar(&f, "1e3"), Ok(InputValue::Float(1000.0)));
        assert!(parse_scalar(&f, "").is_err());
        assert!(parse_scalar(&f, "1 ").is_err());
    }
}
