//! CSV sources (TBL-021): `tables/<name>.csv`, RFC 4180, first line the column names.
//!
//! The `csv` crate splits records and unquotes fields. Positions come from a strict RFC 4180 scan of the
//! raw record, which also rejects what RFC 4180 does not allow (a quote inside an unquoted field, text after
//! a closing quote, an unterminated quoted field, a bare carriage return).

use std::collections::HashMap;

use super::pos::{LineIndex, SourceLoc};
use super::text::parse_cell;
use super::{Diag, ParsedRow, RowMeta};
use crate::table::builder::RowInput;
use crate::table::schema::{ColumnDef, ColumnType, ScalarType, Schema};
use crate::table::value::InputValue;

#[derive(Debug, Clone, Copy)]
struct Field {
    start: usize,
    quoted: bool,
}

/// Scans one record from `start` (which may point at blank lines before it). Returns the fields' raw
/// start offsets, or the offset and description of an RFC 4180 violation.
fn scan_record(b: &[u8], start: usize) -> Result<Vec<Field>, (usize, &'static str)> {
    let mut i = start;
    loop {
        if b.get(i) == Some(&b'\n') {
            i += 1;
        } else if b.get(i) == Some(&b'\r') && b.get(i + 1) == Some(&b'\n') {
            i += 2;
        } else {
            break;
        }
    }
    let at_line_end = |i: usize| match b.get(i) {
        None | Some(b'\n') => true,
        Some(b'\r') => b.get(i + 1) == Some(&b'\n'),
        _ => false,
    };
    let mut fields = Vec::new();
    loop {
        let fstart = i;
        if b.get(i) == Some(&b'"') {
            i += 1;
            loop {
                match b.get(i) {
                    None => return Err((fstart, "unterminated quoted field")),
                    Some(b'"') if b.get(i + 1) == Some(&b'"') => i += 2,
                    Some(b'"') => {
                        i += 1;
                        break;
                    }
                    Some(_) => i += 1,
                }
            }
            fields.push(Field {
                start: fstart,
                quoted: true,
            });
            if b.get(i) == Some(&b',') {
                i += 1;
                continue;
            }
            if at_line_end(i) {
                return Ok(fields);
            }
            return Err((i, "unexpected text after a closing quote"));
        }
        loop {
            match b.get(i) {
                None | Some(b',' | b'\n') => break,
                Some(b'\r') if b.get(i + 1) == Some(&b'\n') => break,
                Some(b'\r') => return Err((i, "bare carriage return (lines end with LF or CRLF)")),
                Some(b'"') => {
                    return Err((
                        i,
                        "quote inside an unquoted field: quote the whole field and double the quote",
                    ));
                }
                Some(_) => i += 1,
            }
        }
        fields.push(Field {
            start: fstart,
            quoted: false,
        });
        if b.get(i) == Some(&b',') {
            i += 1;
        } else {
            return Ok(fields);
        }
    }
}

/// Reads rows from validated UTF-8 text.
fn csv_column<'a>(schema: &'a Schema, name: &str) -> Option<(&'a ColumnDef, Option<&'a ColumnDef>)> {
    if let Some((column, field)) = name.split_once('.') {
        let column = schema.column(column)?;
        let ColumnType::Scalar(ScalarType::Record(fields)) = &column.ty else {
            return None;
        };
        return Some((
            column,
            Some(fields.iter().find(|definition| definition.name == field)?),
        ));
    }
    let column = schema.column(name)?;
    (!matches!(column.ty.item(), ScalarType::Record(_))).then_some((column, None))
}

pub(crate) fn read_rows(schema: &Schema, text: &str, idx: &LineIndex<'_>) -> (Vec<ParsedRow>, Vec<Diag>) {
    let bytes = text.as_bytes();
    let mut diags = Vec::new();
    let mut rows = Vec::new();
    for column in schema.columns() {
        if matches!(
            column.ty,
            ColumnType::List {
                item: ScalarType::Record(_),
                ..
            }
        ) {
            diags.push(Diag::at(
                SourceLoc::new(1, 1),
                Some(&column.name),
                "list<record> columns require TOML".to_owned(),
            ));
        }
    }
    if !diags.is_empty() {
        return (rows, diags);
    }

    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .from_reader(bytes);
    let mut record = csv::ByteRecord::new();
    // Header: column names, mapped to schema columns (None: unknown or duplicate, already reported).
    let mut header: Option<Vec<Option<String>>> = None;
    // After a malformed record, records the `csv` crate finds before the end of that line are its
    // fragments, already reported.
    let mut resume_at = 0usize;

    loop {
        match reader.read_byte_record(&mut record) {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) => {
                let loc = e.position().map_or(SourceLoc::new(1, 1), |p| {
                    idx.loc(usize::try_from(p.byte()).unwrap_or(usize::MAX))
                });
                diags.push(Diag::at(loc, None, format!("malformed CSV: {e}")));
                break;
            }
        }
        let start = record
            .position()
            .map_or(0, |p| usize::try_from(p.byte()).unwrap_or(usize::MAX));
        if start < resume_at {
            continue;
        }
        let fields = match scan_record(bytes, start) {
            Ok(f) if f.len() == record.len() => f,
            Ok(_) => {
                diags.push(Diag::at(idx.loc(start), None, "malformed CSV record".to_owned()));
                if header.is_none() {
                    return (rows, diags);
                }
                continue;
            }
            Err((at, msg)) => {
                diags.push(Diag::at(idx.loc(at), None, format!("malformed CSV: {msg}")));
                if header.is_none() {
                    // Without a usable header no row can be read.
                    return (rows, diags);
                }
                resume_at = bytes
                    .get(at..)
                    .and_then(|rest| rest.iter().position(|b| *b == b'\n'))
                    .map_or(usize::MAX, |p| at + p + 1);
                continue;
            }
        };
        let cells: Vec<(&str, Field)> = record
            .iter()
            .zip(fields)
            .map(|(raw, f)| (std::str::from_utf8(raw).unwrap_or_default(), f))
            .collect();

        let Some(columns) = &header else {
            let mut seen: HashMap<&str, SourceLoc> = HashMap::new();
            let mut names = Vec::with_capacity(cells.len());
            for (name, f) in &cells {
                let loc = idx.loc(f.start);
                if name.is_empty() {
                    diags.push(Diag::at(loc, None, "empty column name in the header".to_owned()));
                    names.push(None);
                } else if let Some(first) = seen.get(name) {
                    diags.push(Diag::at(
                        loc,
                        Some(name),
                        format!("column given twice in the header (first at {first})"),
                    ));
                    names.push(None);
                } else if csv_column(schema, name).is_none() {
                    seen.insert(name, loc);
                    diags.push(Diag::at(loc, Some(name), "unknown column".to_owned()));
                    names.push(None);
                } else {
                    seen.insert(name, loc);
                    names.push(Some((*name).to_owned()));
                }
            }
            header = Some(names);
            continue;
        };

        let row_loc = cells
            .first()
            .map_or_else(|| idx.loc(start), |(_, f)| idx.loc(f.start));
        if cells.len() != columns.len() {
            let (loc, what) = match cells.get(columns.len()) {
                Some((_, f)) => (idx.loc(f.start), "too many"),
                None => (row_loc, "too few"),
            };
            diags.push(Diag::at(
                loc,
                None,
                format!(
                    "{what} cells: the row has {}, the header has {}",
                    cells.len(),
                    columns.len()
                ),
            ));
            continue;
        }

        let mut input = RowInput::new(row_loc);
        let mut meta = RowMeta::default();
        let mut records = std::collections::BTreeMap::<&str, (SourceLoc, Vec<(String, InputValue)>)>::new();
        for ((raw, f), name) in cells.iter().zip(columns) {
            let Some(name) = name else { continue };
            let Some((column, field)) = csv_column(schema, name) else {
                continue;
            };
            let loc = idx.loc(f.start);
            meta.cells.insert(name.clone(), loc);
            if field.is_some() {
                meta.cells.entry(column.name.clone()).or_insert(loc);
            }
            let definition = field.unwrap_or(column);
            match parse_cell(&definition.ty, raw, f.quoted) {
                Ok(None) => {}
                Ok(Some(value)) => {
                    if let Some(field) = field {
                        let (_, fields) = records.entry(&column.name).or_insert_with(|| (loc, Vec::new()));
                        fields.push((field.name.clone(), value));
                    } else {
                        input.push(name.as_str(), value, Some(loc));
                    }
                }
                Err(e) => {
                    let message = match e.item {
                        Some(i) => format!("item {i}: {}", e.message),
                        None => e.message,
                    };
                    diags.push(Diag::at(loc, Some(name), message));
                    meta.failed.insert(column.name.clone());
                }
            }
        }
        for (name, (loc, fields)) in records {
            input.push(name, InputValue::record(fields), Some(loc));
        }
        rows.push(ParsedRow { input, meta });
    }
    if header.is_none() {
        diags.push(Diag::at(
            SourceLoc::new(1, 1),
            None,
            "missing header line with the column names".to_owned(),
        ));
    }
    (rows, diags)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn starts(s: &str) -> Result<Vec<(usize, bool)>, (usize, &'static str)> {
        scan_record(s.as_bytes(), 0).map(|v| v.iter().map(|f| (f.start, f.quoted)).collect())
    }

    #[test]
    fn scanner() {
        assert_eq!(starts("a,b\n"), Ok(vec![(0, false), (2, false)]));
        assert_eq!(starts("\n\r\na,\"b,\"\"c\"\r\n"), Ok(vec![(3, false), (5, true)]));
        assert_eq!(starts("a,"), Ok(vec![(0, false), (2, false)]));
        assert_eq!(starts("\"x\ny\",2"), Ok(vec![(0, true), (6, false)]));
        assert_eq!(starts("a\"b").unwrap_err().0, 1);
        assert_eq!(starts("\"a\"b").unwrap_err().0, 3);
        assert_eq!(starts("x,\"abc").unwrap_err(), (2, "unterminated quoted field"));
        assert_eq!(starts("a\rb").unwrap_err().0, 1);
    }
}
