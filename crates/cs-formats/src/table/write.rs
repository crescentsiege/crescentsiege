//! The compiled-table writer (TBL-030). Layout: `docs/formats/table.md`.

use std::collections::{BTreeSet, HashMap};

use super::layout::{COLUMN_ENTRY_SIZE, HEADER_SIZE, MAGIC};
use super::schema::{ColumnDef, ColumnType, FloatType, KeyType, ScalarType, Schema};
use super::value::{Cell, Scalar};

fn pad8(out: &mut Vec<u8>) {
    while !out.len().is_multiple_of(8) {
        out.push(0);
    }
}

fn u32_of(n: usize, what: &str) -> Result<u32, String> {
    u32::try_from(n).map_err(|_| format!("{what} ({n}) exceeds 2^32 - 1"))
}

fn put_scalar(out: &mut Vec<u8>, ty: &ScalarType, s: &Scalar, pool: &HashMap<&str, u32>) {
    match (ty, s) {
        (_, Scalar::Bool(b)) => out.push(u8::from(*b)),
        (ScalarType::Int { ty, .. }, Scalar::I(i)) => {
            out.extend_from_slice(i.to_le_bytes().get(..ty.width()).unwrap_or_default());
        }
        (ScalarType::Int { ty, .. }, Scalar::U(u)) => {
            out.extend_from_slice(u.to_le_bytes().get(..ty.width()).unwrap_or_default());
        }
        #[allow(clippy::cast_possible_truncation)]
        (
            ScalarType::Float {
                ty: FloatType::F32, ..
            },
            Scalar::F(f),
        ) => {
            out.extend_from_slice(&(*f as f32).to_le_bytes());
        }
        (
            ScalarType::Float {
                ty: FloatType::F64, ..
            },
            Scalar::F(f),
        ) => out.extend_from_slice(&f.to_le_bytes()),
        (_, Scalar::Str(s)) => out.extend_from_slice(&pool.get(&**s).copied().unwrap_or(0).to_le_bytes()),
        (
            ScalarType::Ref {
                key_type: KeyType::U64,
                ..
            },
            Scalar::U(u),
        ) => out.extend_from_slice(&u.to_le_bytes()),
        (ScalarType::Ref { .. }, Scalar::U(u)) => {
            out.extend_from_slice(u.to_le_bytes().get(..4).unwrap_or_default());
        }
        (ScalarType::Ref { .. }, Scalar::I(i)) => {
            out.extend_from_slice(i.to_le_bytes().get(..4).unwrap_or_default());
        }
        (_, Scalar::Enum(i)) => out.extend_from_slice(&i.to_le_bytes()),
        (_, Scalar::Flags(b)) => out.extend_from_slice(&b.to_le_bytes()),
        // Normalisation guarantees scalars match their column; keep the width right regardless.
        _ => out.extend(std::iter::repeat_n(0, ty.width())),
    }
}

fn put_u32(out: &mut [u8], at: usize, v: u32) {
    if let Some(dst) = out.get_mut(at..at + 4) {
        dst.copy_from_slice(&v.to_le_bytes());
    }
}

fn aligned_end(start: usize, bytes: usize) -> usize {
    let end = start.saturating_add(bytes);
    end.saturating_add((8 - end % 8) % 8)
}

struct StorageColumn<'a> {
    definition: &'a ColumnDef,
    index: usize,
    field: Option<(usize, &'a ColumnDef)>,
}

impl StorageColumn<'_> {
    fn cells<'a>(&self, rows: &'a [&[Cell]]) -> impl Iterator<Item = &'a Cell> + use<'a, '_> {
        rows.iter()
            .map(|row| {
                let cell = row.get(self.index).unwrap_or(&Cell::Null);
                let Some((field, parent)) = self.field else {
                    return (Some(cell), &[][..], 0);
                };
                match cell {
                    Cell::One(Scalar::Record(fields)) => (fields.get(field), &[][..], 0),
                    Cell::Many(records) => (None, records.as_slice(), field),
                    Cell::Null if matches!(parent.ty, ColumnType::Scalar(_)) => {
                        (Some(&Cell::Null), &[][..], 0)
                    }
                    _ => (None, &[][..], 0),
                }
            })
            .flat_map(|(cell, records, field)| {
                cell.into_iter()
                    .chain(records.iter().filter_map(move |record| match record {
                        Scalar::Record(fields) => fields.get(field),
                        _ => None,
                    }))
            })
    }
}

fn storage_columns(schema: &Schema) -> Vec<StorageColumn<'_>> {
    let columns = schema.columns();
    let mut storage: Vec<_> = columns
        .iter()
        .enumerate()
        .map(|(index, definition)| StorageColumn {
            definition,
            index,
            field: None,
        })
        .collect();
    for (index, parent) in columns.iter().enumerate() {
        if let ScalarType::Record(fields) = parent.ty.item() {
            storage.extend(
                fields
                    .iter()
                    .enumerate()
                    .map(|(field, definition)| StorageColumn {
                        definition,
                        index,
                        field: Some((field, parent)),
                    }),
            );
        }
    }
    storage
}

fn encoded_len(
    schema: &Schema,
    storage: &[StorageColumn<'_>],
    rows: &[&[Cell]],
    strings: &BTreeSet<&str>,
) -> usize {
    let mut size = aligned_end(HEADER_SIZE, schema.encoded().len());
    size = aligned_end(size, COLUMN_ENTRY_SIZE * storage.len());
    let pool_bytes = strings.iter().fold(
        strings.len().saturating_add(2).saturating_mul(4),
        |total, string| total.saturating_add(string.len()),
    );
    size = aligned_end(size, pool_bytes);
    for column in storage {
        let ty = &column.definition.ty;
        let count = if column.field.is_some() {
            column.cells(rows).count()
        } else {
            rows.len()
        };
        if column.definition.nullable {
            size = aligned_end(size, count.div_ceil(8));
        }
        let items = match ty {
            ColumnType::Scalar(_) => count,
            ColumnType::Array { len, .. } => count.saturating_mul(*len as usize),
            ColumnType::List { .. } => {
                size = aligned_end(size, count.saturating_add(1).saturating_mul(4));
                column.cells(rows).fold(0usize, |count, cell| match cell {
                    Cell::Many(items) => count.saturating_add(items.len()),
                    _ => count,
                })
            }
        };
        size = aligned_end(size, items.saturating_mul(ty.item().width()));
    }
    size
}

/// Writes rows (already checked and sorted by key) as a compiled table.
pub(crate) fn write_table(schema: &Schema, rows: &[&[Cell]], max_bytes: usize) -> Result<Vec<u8>, String> {
    let storage = storage_columns(schema);
    let row_count = u32_of(rows.len(), "row count")?;

    // The string pool: every distinct string of the table plus "", sorted by bytes.
    let mut strings: BTreeSet<&str> = BTreeSet::new();
    strings.insert("");
    for column in &storage {
        if !column.definition.ty.item().is_pooled() {
            continue;
        }
        for cell in column.cells(rows) {
            match cell {
                Cell::One(Scalar::Str(s)) => {
                    strings.insert(s);
                }
                Cell::Many(items) => {
                    for it in items {
                        if let Scalar::Str(s) = it {
                            strings.insert(s);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let size = encoded_len(schema, &storage, rows, &strings);
    if size > max_bytes {
        return Err(format!(
            "compiled table is {size} bytes; the limit is {max_bytes}"
        ));
    }
    u32_of(size, "table size")?;
    let mut out = Vec::new();
    out.try_reserve_exact(size).map_err(|error| error.to_string())?;

    let mut pool_index = HashMap::with_capacity(strings.len());
    for (i, s) in strings.iter().enumerate() {
        pool_index.insert(*s, u32_of(i, "string count")?);
    }

    out.resize(HEADER_SIZE, 0);

    let dir_off = out.len();
    out.extend_from_slice(schema.encoded());
    let dir_len = out.len() - dir_off;
    pad8(&mut out);

    let coltab_off = out.len();
    out.resize(coltab_off + COLUMN_ENTRY_SIZE * storage.len(), 0);
    pad8(&mut out);

    let pool_off = out.len();
    out.extend_from_slice(&u32_of(strings.len(), "string count")?.to_le_bytes());
    let mut acc = 0usize;
    out.extend_from_slice(&0u32.to_le_bytes());
    for s in &strings {
        acc += s.len();
        out.extend_from_slice(&u32_of(acc, "string pool size")?.to_le_bytes());
    }
    for s in &strings {
        out.extend_from_slice(s.as_bytes());
    }
    let pool_len = out.len() - pool_off;
    pad8(&mut out);

    let mut entries: Vec<[u32; 6]> = Vec::with_capacity(storage.len());
    for column in &storage {
        let col = column.definition;
        let item = col.ty.item();
        let width = item.width();
        let mut entry = [0u32; 6];

        if column.definition.nullable {
            let off = out.len();
            let mut bitmap = vec![0u8; column.cells(rows).count().div_ceil(8)];
            for (r, cell) in column.cells(rows).enumerate() {
                if matches!(cell, Cell::Null)
                    && let Some(b) = bitmap.get_mut(r / 8)
                {
                    *b |= 1 << (r % 8);
                }
            }
            out.extend_from_slice(&bitmap);
            entry[0] = u32_of(off, "offset")?;
            entry[1] = u32_of(bitmap.len(), "null bitmap size")?;
            pad8(&mut out);
        }

        if matches!(col.ty, ColumnType::List { .. }) {
            let off = out.len();
            let mut acc = 0usize;
            out.extend_from_slice(&0u32.to_le_bytes());
            for cell in column.cells(rows) {
                if let Cell::Many(items) = cell {
                    acc += items.len();
                }
                out.extend_from_slice(&u32_of(acc, "list item count")?.to_le_bytes());
            }
            entry[2] = u32_of(off, "offset")?;
            entry[3] = u32_of(out.len() - off, "list offsets size")?;
            pad8(&mut out);
        }

        let off = out.len();
        for cell in column.cells(rows).filter(|_| width != 0) {
            match (cell, &col.ty) {
                (Cell::One(s), _) => put_scalar(&mut out, item, s, &pool_index),
                (Cell::Many(items), _) => {
                    for s in items {
                        put_scalar(&mut out, item, s, &pool_index);
                    }
                }
                (_, ColumnType::Scalar(_)) => out.extend(std::iter::repeat_n(0, width)),
                (_, ColumnType::Array { len, .. }) => {
                    let n = usize::try_from(*len).unwrap_or(0).saturating_mul(width);
                    out.extend(std::iter::repeat_n(0, n));
                }
                (_, ColumnType::List { .. }) => {}
            }
        }
        entry[4] = u32_of(off, "offset")?;
        entry[5] = u32_of(out.len() - off, "column data size")?;
        pad8(&mut out);
        entries.push(entry);
    }

    let file_len = u32_of(out.len(), "table size")?;
    for (ci, entry) in entries.iter().enumerate() {
        for (k, v) in entry.iter().enumerate() {
            put_u32(&mut out, coltab_off + ci * COLUMN_ENTRY_SIZE + k * 4, *v);
        }
    }

    // Header.
    if let Some(dst) = out.get_mut(0..8) {
        dst.copy_from_slice(&MAGIC);
    }
    if let Some(dst) = out.get_mut(8..10) {
        dst.copy_from_slice(&schema.format_version().to_le_bytes());
    }
    put_u32(&mut out, 12, row_count);
    put_u32(&mut out, 16, u32_of(schema.columns().len(), "column count")?);
    put_u32(&mut out, 20, u32_of(schema.key_index(), "key column")?);
    if let Some(dst) = out.get_mut(24..56) {
        dst.copy_from_slice(&schema.hash().0);
    }
    put_u32(&mut out, 56, u32_of(dir_off, "offset")?);
    put_u32(&mut out, 60, u32_of(dir_len, "directory size")?);
    put_u32(&mut out, 64, u32_of(coltab_off, "offset")?);
    put_u32(&mut out, 68, u32_of(pool_off, "offset")?);
    put_u32(&mut out, 72, u32_of(pool_len, "string pool size")?);
    put_u32(&mut out, 76, file_len);
    Ok(out)
}
