//! TOML sources (TBL-020): `tables/<name>.toml`, one `[[row]]` table per row, keys are column names.
//! Spans from the `toml` parser give every value (and every row header) a line and column.

use toml::de::{DeTable, DeValue};

use super::pos::LineIndex;
use super::{Diag, ParsedRow, RowMeta};
use crate::table::builder::RowInput;
use crate::table::value::InputValue;

/// Converts a TOML value to a source value.
fn convert(v: &DeValue<'_>) -> Result<InputValue, String> {
    Ok(match v {
        DeValue::String(s) => InputValue::Str(s.to_string()),
        DeValue::Integer(i) => {
            let shown = i.to_string();
            InputValue::Int(
                i128::from_str_radix(i.as_str(), i.radix())
                    .map_err(|_| format!("integer {shown} is out of range"))?,
            )
        }
        DeValue::Float(f) => InputValue::Float(
            f.as_str()
                .parse::<f64>()
                .map_err(|_| format!("invalid float `{}`", f.as_str()))?,
        ),
        DeValue::Boolean(b) => InputValue::Bool(*b),
        DeValue::Datetime(_) => return Err("dates and times are not supported in tables".to_owned()),
        DeValue::Array(a) => {
            InputValue::List(a.iter().map(|x| convert(x.get_ref())).collect::<Result<_, _>>()?)
        }
        DeValue::Table(t) => InputValue::record(
            t.iter()
                .map(|(key, value)| Ok((key.get_ref().to_string(), convert(value.get_ref())?)))
                .collect::<Result<_, String>>()?,
        ),
    })
}

/// Reads rows from validated UTF-8 text.
pub(crate) fn read_rows(text: &str, idx: &LineIndex<'_>) -> (Vec<ParsedRow>, Vec<Diag>) {
    let mut diags = Vec::new();
    let mut rows = Vec::new();
    let doc = match DeTable::parse(text) {
        Ok(d) => d,
        Err(e) => {
            let at = e.span().map_or(0, |s| s.start);
            diags.push(Diag::at(
                idx.loc(at),
                None,
                format!("invalid TOML: {}", e.message()),
            ));
            return (rows, diags);
        }
    };
    for (key, value) in doc.get_ref() {
        if key.get_ref() != "row" {
            diags.push(Diag::at(
                idx.loc(key.span().start),
                None,
                format!(
                    "unknown top-level key `{}`: rows are written as [[row]] tables",
                    key.get_ref()
                ),
            ));
            continue;
        }
        let DeValue::Array(items) = value.get_ref() else {
            diags.push(Diag::at(
                idx.loc(value.span().start),
                None,
                "`row` must be an array of tables, written as [[row]]".to_owned(),
            ));
            continue;
        };
        for item in items.iter() {
            let DeValue::Table(table) = item.get_ref() else {
                diags.push(Diag::at(
                    idx.loc(item.span().start),
                    None,
                    "a row must be a table".to_owned(),
                ));
                continue;
            };
            let mut input = RowInput::new(idx.loc(item.span().start));
            let mut meta = RowMeta::default();
            for (k, v) in table {
                let name = k.get_ref().as_ref();
                meta.cells.insert(name.to_owned(), idx.loc(k.span().start));
                let loc = idx.loc(v.span().start);
                match convert(v.get_ref()) {
                    Ok(value) => input.push(name, value, Some(loc)),
                    Err(message) => {
                        diags.push(Diag::at(loc, Some(name), message));
                        meta.failed.insert(name.to_owned());
                    }
                }
            }
            rows.push(ParsedRow { input, meta });
        }
    }
    (rows, diags)
}
