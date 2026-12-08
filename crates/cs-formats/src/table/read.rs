//! The compiled-table reader (TBL-030, TBL-040, TBL-041). [`Table::from_bytes`] validates the whole
//! structure and every stored value up front; afterwards every access is infallible and cannot panic.

use std::cmp::Ordering;
use std::fmt;
use std::ops::Range;

use super::encoding::Cursor;
use super::error::TableError;
use super::ids;
use super::layout::{
    COLUMN_ENTRY_SIZE, DEFAULT_MAX_TABLE_BYTES, EXTENDED_FORMAT_VERSION, FORMAT_VERSION, HEADER_SIZE, MAGIC,
};
use super::schema::{ColumnDef, ColumnType, FloatType, KeyType, ScalarType, Schema, SchemaHash};
use super::value::{FlagSet, KeyPart, KeyRef, KeyTuple, Value};

/// Options for reading a compiled table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadOptions {
    /// Largest input accepted; larger input is refused before anything is parsed (PKG-073).
    pub max_bytes: usize,
    /// The schema the caller expects (TBL-012); a table built with another schema is refused.
    pub expected_schema: Option<SchemaHash>,
}

impl Default for ReadOptions {
    fn default() -> Self {
        ReadOptions {
            max_bytes: DEFAULT_MAX_TABLE_BYTES,
            expected_schema: None,
        }
    }
}

/// Summary of a valid compiled table, as returned by [`validate`](super::validate).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableInfo {
    /// The format version.
    pub format_version: u16,
    /// The hash of the schema the table was built with.
    pub schema_hash: SchemaHash,
    /// Number of rows.
    pub rows: usize,
    /// Number of columns.
    pub columns: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    Scalar,
    Array(usize),
    List,
}

#[derive(Debug, Clone)]
struct ColLayout {
    nulls: Range<usize>,
    offsets: Range<usize>,
    data: Range<usize>,
    width: usize,
    shape: Shape,
    items: usize,
    rows: usize,
}

struct Parsed {
    version: u16,
    schema: Schema,
    rows: usize,
    cols: Vec<ColLayout>,
    fields: Vec<Range<usize>>,
    pool_text: String,
    pool_offsets: Vec<u32>,
}

/// A compiled table, validated and immutable (TBL-041).
pub struct Table {
    bytes: Box<[u8]>,
    schema: Schema,
    rows: usize,
    cols: Vec<ColLayout>,
    fields: Vec<Range<usize>>,
    pool_text: String,
    pool_offsets: Vec<u32>,
}

impl fmt::Debug for Table {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Table")
            .field("schema_hash", &self.schema.hash())
            .field("rows", &self.rows)
            .field("columns", &self.schema.columns().len())
            .field("bytes", &self.bytes.len())
            .finish()
    }
}

fn malformed(msg: impl Into<String>) -> TableError {
    TableError::Malformed(msg.into())
}

#[inline]
fn le<const N: usize>(b: &[u8], at: usize) -> [u8; N] {
    at.checked_add(N)
        .and_then(|end| b.get(at..end))
        .and_then(|s| s.try_into().ok())
        .unwrap_or([0; N])
}

fn section(bytes: &[u8], off: u32, len: u32, what: &str) -> Result<Range<usize>, TableError> {
    let start = usize::try_from(off).map_err(|_| malformed(format!("{what}: offset out of range")))?;
    let len = usize::try_from(len).map_err(|_| malformed(format!("{what}: size out of range")))?;
    let end = start
        .checked_add(len)
        .ok_or_else(|| malformed(format!("{what}: offset overflows")))?;
    if end > bytes.len() {
        return Err(malformed(format!("{what}: extends past the end of the table")));
    }
    Ok(start..end)
}

fn bsearch(n: usize, f: impl Fn(usize) -> Ordering) -> Option<usize> {
    let (mut lo, mut hi) = (0usize, n);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        match f(mid) {
            Ordering::Less => lo = mid + 1,
            Ordering::Greater => hi = mid,
            Ordering::Equal => return Some(mid),
        }
    }
    None
}

/// Per-item value check, prepared once per column.
enum ItemCheck {
    Any,
    Bool,
    Int {
        signed: bool,
        width: usize,
        lo: i128,
        hi: i128,
    },
    Float {
        f32: bool,
        lo: f64,
        hi: f64,
    },
    Str {
        max_len: usize,
    },
    Text,
    Asset,
    PoolIndex,
    Enum {
        count: usize,
    },
    Flags {
        mask: u64,
    },
}

fn read_int(b: &[u8], signed: bool) -> i128 {
    let mut buf = [0u8; 8];
    for (d, s) in buf.iter_mut().zip(b) {
        *d = *s;
    }
    if signed && b.last().is_some_and(|x| x & 0x80 != 0) {
        for d in buf.iter_mut().skip(b.len()) {
            *d = 0xff;
        }
        i128::from(i64::from_le_bytes(buf))
    } else {
        i128::from(u64::from_le_bytes(buf))
    }
}

impl ItemCheck {
    fn for_type(t: &ScalarType) -> ItemCheck {
        match t {
            ScalarType::Record(_) => ItemCheck::Any,
            ScalarType::Bool => ItemCheck::Bool,
            ScalarType::Int {
                min: None, max: None, ..
            } => ItemCheck::Any,
            ScalarType::Int { ty, min, max } => ItemCheck::Int {
                signed: ty.signed(),
                width: ty.width(),
                lo: min.unwrap_or(ty.min_value()),
                hi: max.unwrap_or(ty.max_value()),
            },
            ScalarType::Float { ty, min, max } => ItemCheck::Float {
                f32: *ty == FloatType::F32,
                lo: min.unwrap_or(f64::NEG_INFINITY),
                hi: max.unwrap_or(f64::INFINITY),
            },
            ScalarType::String { max_len } => ItemCheck::Str {
                max_len: usize::try_from(*max_len).unwrap_or(usize::MAX),
            },
            ScalarType::Text => ItemCheck::Text,
            ScalarType::Asset { .. } => ItemCheck::Asset,
            ScalarType::Ref {
                key_type: KeyType::String,
                ..
            } => ItemCheck::PoolIndex,
            ScalarType::Ref { .. } => ItemCheck::Any,
            ScalarType::Enum { values } => ItemCheck::Enum { count: values.len() },
            ScalarType::Flags { values } => ItemCheck::Flags {
                mask: u32::try_from(values.len())
                    .ok()
                    .and_then(|n| 1u64.checked_shl(n))
                    .map_or(u64::MAX, |b| b - 1),
            },
        }
    }

    fn check(&self, b: &[u8], pool: &Pool<'_>) -> Result<(), String> {
        match self {
            ItemCheck::Any => Ok(()),
            ItemCheck::Bool => match b.first() {
                Some(0 | 1) => Ok(()),
                _ => Err("bool is not 0 or 1".to_owned()),
            },
            ItemCheck::Int {
                signed,
                width,
                lo,
                hi,
            } => {
                let v = read_int(b.get(..*width).unwrap_or_default(), *signed);
                if v < *lo || v > *hi {
                    Err(format!("{v} is outside {lo} to {hi}"))
                } else {
                    Ok(())
                }
            }
            ItemCheck::Float { f32, lo, hi } => {
                let v = if *f32 {
                    f64::from(f32::from_le_bytes(le(b, 0)))
                } else {
                    f64::from_le_bytes(le(b, 0))
                };
                if !v.is_finite() {
                    Err("float is not finite".to_owned())
                } else if v < *lo || v > *hi {
                    Err(format!("{v} is outside {lo} to {hi}"))
                } else {
                    Ok(())
                }
            }
            ItemCheck::Str { max_len } => {
                let s = pool.get(u32::from_le_bytes(le(b, 0)))?;
                if s.len() > *max_len {
                    Err(format!("string longer than {max_len} bytes"))
                } else {
                    Ok(())
                }
            }
            ItemCheck::Text => {
                let s = pool.get(u32::from_le_bytes(le(b, 0)))?;
                if ids::is_valid_string_id(s) {
                    Ok(())
                } else {
                    Err(format!("`{s}` is not a string ID"))
                }
            }
            ItemCheck::Asset => {
                let s = pool.get(u32::from_le_bytes(le(b, 0)))?;
                if ids::is_valid_asset_id(s) {
                    Ok(())
                } else {
                    Err(format!("`{s}` is not an asset ID"))
                }
            }
            ItemCheck::PoolIndex => pool.get(u32::from_le_bytes(le(b, 0))).map(|_| ()),
            ItemCheck::Enum { count } => {
                let i = usize::from(u16::from_le_bytes(le(b, 0)));
                if i < *count {
                    Ok(())
                } else {
                    Err(format!("enum index {i} out of range"))
                }
            }
            ItemCheck::Flags { mask } => {
                if u64::from_le_bytes(le(b, 0)) & !mask == 0 {
                    Ok(())
                } else {
                    Err("flag bits set beyond the declared names".to_owned())
                }
            }
        }
    }
}

struct Pool<'a> {
    text: &'a str,
    offsets: &'a [u32],
}

impl<'a> Pool<'a> {
    fn get(&self, idx: u32) -> Result<&'a str, String> {
        let i = usize::try_from(idx).map_err(|_| "string index out of range".to_owned())?;
        let (Some(a), Some(b)) = (self.offsets.get(i), self.offsets.get(i.saturating_add(1))) else {
            return Err(format!("string index {idx} out of range"));
        };
        let (a, b) = (usize::try_from(*a).unwrap_or(0), usize::try_from(*b).unwrap_or(0));
        self.text.get(a..b).ok_or_else(|| "bad string offsets".to_owned())
    }
}

fn parse_pool(bytes: &[u8], range: Range<usize>) -> Result<(String, Vec<u32>), TableError> {
    let p = bytes.get(range).unwrap_or_default();
    let mut c = Cursor::new(p);
    let count = c.u32().ok_or_else(|| malformed("string pool: truncated"))?;
    let count = usize::try_from(count).map_err(|_| malformed("string pool: count out of range"))?;
    if count == 0 || count >= c.remaining() / 4 {
        return Err(malformed("string pool: count out of range"));
    }
    let mut offsets = Vec::with_capacity(count + 1);
    for _ in 0..=count {
        offsets.push(c.u32().ok_or_else(|| malformed("string pool: truncated"))?);
    }
    let text = c.bytes(c.remaining()).unwrap_or_default();
    let text = std::str::from_utf8(text).map_err(|_| malformed("string pool: not UTF-8"))?;
    if offsets.first() != Some(&0) || offsets.get(1) != Some(&0) {
        return Err(malformed("string pool: first string must be empty"));
    }
    if offsets.last().and_then(|l| usize::try_from(*l).ok()) != Some(text.len()) {
        return Err(malformed("string pool: offsets do not cover the pool"));
    }
    let mut prev: Option<&str> = None;
    for w in offsets.windows(2) {
        let (a, b) = match w {
            [a, b] => (
                usize::try_from(*a).unwrap_or(usize::MAX),
                usize::try_from(*b).unwrap_or(usize::MAX),
            ),
            _ => continue,
        };
        let s = text
            .get(a..b)
            .ok_or_else(|| malformed("string pool: bad offsets"))?;
        if let Some(p) = prev
            && p >= s
        {
            return Err(malformed("string pool: strings not sorted and unique"));
        }
        prev = Some(s);
    }
    Ok((text.to_owned(), offsets))
}

fn parse(bytes: &[u8], opts: &ReadOptions) -> Result<Parsed, TableError> {
    if bytes.len() > opts.max_bytes {
        return Err(TableError::TooLarge {
            len: bytes.len(),
            max: opts.max_bytes,
        });
    }
    if bytes.get(..8).is_some_and(|m| m != MAGIC) {
        return Err(TableError::BadMagic);
    }
    if bytes.len() < HEADER_SIZE {
        return Err(TableError::Truncated("shorter than the header"));
    }
    // The header, field by field (all little-endian).
    let mut c = Cursor::new(bytes.get(8..HEADER_SIZE).unwrap_or_default());
    let version = c.u16().unwrap_or(0);
    if !matches!(version, FORMAT_VERSION | EXTENDED_FORMAT_VERSION) {
        return Err(TableError::UnsupportedVersion(version));
    }
    if c.u16() != Some(0) {
        return Err(malformed("reserved header field is not zero"));
    }
    let rows = c.u32().unwrap_or(0);
    let ncols = c.u32().unwrap_or(0);
    let key = c.u32().unwrap_or(0);
    let hash: [u8; 32] = c.array().unwrap_or([0; 32]);
    let mut fields = [0u32; 6];
    for f in &mut fields {
        *f = c.u32().unwrap_or(0);
    }
    let [dir_off, dir_len, coltab_off, pool_off, pool_len, file_len] = fields;

    let file_len = usize::try_from(file_len).map_err(|_| malformed("size out of range"))?;
    match file_len.cmp(&bytes.len()) {
        Ordering::Greater => return Err(TableError::Truncated("shorter than the size in the header")),
        Ordering::Less => return Err(malformed("trailing bytes after the recorded size")),
        Ordering::Equal => {}
    }

    let dir = section(bytes, dir_off, dir_len, "column directory")?;
    let schema = Schema::decode(bytes.get(dir.clone()).unwrap_or_default()).map_err(TableError::BadSchema)?;
    if schema.hash().0 != hash {
        return Err(TableError::HashMismatch);
    }
    if let Some(expected) = opts.expected_schema
        && expected != schema.hash()
    {
        return Err(TableError::SchemaMismatch {
            expected,
            found: schema.hash(),
        });
    }
    let ncols = usize::try_from(ncols).map_err(|_| malformed("column count out of range"))?;
    if ncols != schema.columns().len() {
        return Err(malformed("column count does not match the column directory"));
    }
    if version != schema.format_version() {
        return Err(malformed("table version does not match schema encoding"));
    }
    if usize::try_from(key).ok() != Some(schema.key_index()) {
        return Err(malformed("key column does not match the column directory"));
    }
    let rows = usize::try_from(rows).map_err(|_| malformed("row count out of range"))?;

    let pool_range = section(bytes, pool_off, pool_len, "string pool")?;
    let (pool_text, pool_offsets) = parse_pool(bytes, pool_range.clone())?;

    let storage_count = ncols
        + schema
            .columns()
            .iter()
            .map(|col| match col.ty.item() {
                ScalarType::Record(fields) => fields.len(),
                _ => 0,
            })
            .sum::<usize>();
    let coltab_len =
        u32::try_from(storage_count * COLUMN_ENTRY_SIZE).map_err(|_| malformed("column table too large"))?;
    let coltab = section(bytes, coltab_off, coltab_len, "column table")?;
    let mut ct = Cursor::new(bytes.get(coltab.clone()).unwrap_or_default());

    let mut cols = Vec::with_capacity(storage_count);
    for col in schema.columns() {
        cols.push(parse_column(bytes, &mut ct, col, rows, col.nullable)?);
    }
    let mut fields = Vec::with_capacity(ncols);
    for (index, col) in schema.columns().iter().enumerate() {
        let start = cols.len();
        if let ScalarType::Record(definitions) = col.ty.item() {
            let items = cols
                .get(index)
                .ok_or_else(|| malformed("missing record column"))?
                .items;
            for field in definitions {
                cols.push(parse_column(bytes, &mut ct, field, items, field.nullable)?);
            }
        }
        fields.push(start..cols.len());
    }

    if version == EXTENDED_FORMAT_VERSION {
        let directory = section(bytes, dir_off, dir_len, "column directory")?;
        let mut end = HEADER_SIZE;
        for range in [directory, coltab, pool_range].into_iter().chain(
            cols.iter()
                .flat_map(|layout| [&layout.nulls, &layout.offsets, &layout.data])
                .filter(|range| range.start != 0 || !range.is_empty())
                .cloned(),
        ) {
            if range.start < end || !range.start.is_multiple_of(8) {
                return Err(malformed("overlapping or unaligned table sections"));
            }
            end = range.end;
        }
    }

    let parsed = Parsed {
        version,
        schema,
        rows,
        cols,
        fields,
        pool_text,
        pool_offsets,
    };
    validate_values(bytes, &parsed)?;
    Ok(parsed)
}

/// The first row whose key is not greater than the previous row's.
fn first_unsorted<T: PartialOrd>(data: &[u8], w: usize, f: impl Fn(&[u8]) -> T) -> Option<usize> {
    let mut prev: Option<T> = None;
    for (r, chunk) in data.chunks_exact(w).enumerate() {
        let v = f(chunk);
        if prev.as_ref().is_some_and(|p| *p >= v) {
            return Some(r);
        }
        prev = Some(v);
    }
    None
}

fn parse_column(
    bytes: &[u8],
    ct: &mut Cursor<'_>,
    col: &ColumnDef,
    rows: usize,
    nullable: bool,
) -> Result<ColLayout, TableError> {
    let mut e = [0u32; 6];
    for v in &mut e {
        *v = ct.u32().ok_or_else(|| malformed("column table truncated"))?;
    }
    let [n_off, n_len, o_off, o_len, d_off, d_len] = e;
    let name = &col.name;
    let item = col.ty.item();
    let width = item.width();
    let nulls = if nullable {
        let r = section(bytes, n_off, n_len, &format!("column `{name}` nulls"))?;
        if r.len() != rows.div_ceil(8) {
            return Err(malformed(format!(
                "column `{name}`: null bitmap has the wrong size"
            )));
        }
        if !rows.is_multiple_of(8)
            && let Some(last) = r.end.checked_sub(1).and_then(|i| bytes.get(i))
            && last >> (rows % 8) != 0
        {
            return Err(malformed(format!(
                "column `{name}`: null bitmap padding bits set"
            )));
        }
        r
    } else {
        if n_off != 0 || n_len != 0 {
            return Err(malformed(format!(
                "column `{name}`: null bitmap on a non-nullable column"
            )));
        }
        0..0
    };
    let (shape, offsets, items) = match &col.ty {
        ColumnType::Scalar(_) => (Shape::Scalar, 0..0, Some(rows)),
        ColumnType::Array { len, .. } => {
            let n = usize::try_from(*len).unwrap_or(usize::MAX);
            (Shape::Array(n), 0..0, rows.checked_mul(n))
        }
        ColumnType::List { max_items, .. } => {
            let r = section(bytes, o_off, o_len, &format!("column `{name}` list offsets"))?;
            if Some(r.len()) != rows.checked_add(1).and_then(|n| n.checked_mul(4)) {
                return Err(malformed(format!(
                    "column `{name}`: list offsets have the wrong size"
                )));
            }
            let offs = bytes.get(r.clone()).unwrap_or_default();
            let max = *max_items;
            let mut prev = 0u32;
            if u32::from_le_bytes(le(offs, 0)) != 0 {
                return Err(malformed(format!("column `{name}`: first list offset is not 0")));
            }
            for (row, chunk) in offs.as_chunks::<4>().0.iter().skip(1).enumerate() {
                let o = u32::from_le_bytes(*chunk);
                let count = o.checked_sub(prev).ok_or_else(|| {
                    malformed(format!("column `{name}`: list offsets decrease at row {row}"))
                })?;
                if count > max {
                    return Err(malformed(format!(
                        "column `{name}`: row {row} has {count} items, more than max_items {max}"
                    )));
                }
                prev = o;
            }
            (Shape::List, r, usize::try_from(prev).ok())
        }
    };
    if !matches!(shape, Shape::List) && (o_off != 0 || o_len != 0) {
        return Err(malformed(format!(
            "column `{name}`: list offsets on a non-list column"
        )));
    }
    let data = section(bytes, d_off, d_len, &format!("column `{name}` data"))?;
    if Some(data.len()) != items.and_then(|n| n.checked_mul(width)) {
        return Err(malformed(format!("column `{name}`: data has the wrong size")));
    }
    Ok(ColLayout {
        nulls,
        offsets,
        data,
        width,
        shape,
        items: items.ok_or_else(|| malformed("column item count out of range"))?,
        rows,
    })
}

fn null_at(bytes: &[u8], layout: &ColLayout, row: usize) -> bool {
    bytes
        .get(layout.nulls.clone())
        .unwrap_or_default()
        .get(row / 8)
        .is_some_and(|b| (b >> (row % 8)) & 1 == 1)
}

fn list_range(bytes: &[u8], layout: &ColLayout, row: usize) -> Range<usize> {
    let offsets = bytes.get(layout.offsets.clone()).unwrap_or_default();
    let at = |row: usize| u32::from_le_bytes(le(offsets, row.saturating_mul(4))) as usize;
    at(row)..at(row.saturating_add(1))
}

fn validate_column(
    bytes: &[u8],
    pool: &Pool<'_>,
    col: &ColumnDef,
    layout: &ColLayout,
    parent: Option<&ColLayout>,
) -> Result<(), TableError> {
    let bad = |row: usize, message: String| TableError::BadValue {
        column: col.name.clone(),
        row,
        message,
    };
    let check = ItemCheck::for_type(col.ty.item());
    let is_null = |r| null_at(bytes, layout, r) || parent.is_some_and(|p| null_at(bytes, p, r));
    let data = bytes.get(layout.data.clone()).unwrap_or_default();
    let w = layout.width;
    match layout.shape {
        Shape::Scalar | Shape::Array(_) => {
            let per_row = match layout.shape {
                Shape::Array(n) => n * w,
                _ => w,
            };
            if per_row == 0 {
                return Ok(());
            }
            for (r, cell) in data.chunks_exact(per_row).enumerate() {
                if is_null(r) {
                    if cell.iter().any(|b| *b != 0) {
                        return Err(bad(r, "null cell holds a value".to_owned()));
                    }
                    continue;
                }
                if matches!(check, ItemCheck::Any) {
                    continue;
                }
                for item in cell.chunks_exact(w) {
                    check.check(item, pool).map_err(|m| bad(r, m))?;
                }
            }
        }
        Shape::List => {
            let offs = bytes.get(layout.offsets.clone()).unwrap_or_default();
            for r in 0..layout.rows {
                let a = usize::try_from(u32::from_le_bytes(le(offs, r * 4))).unwrap_or(0);
                let b = usize::try_from(u32::from_le_bytes(le(offs, (r + 1) * 4))).unwrap_or(0);
                if is_null(r) {
                    if a != b {
                        return Err(bad(r, "null cell holds items".to_owned()));
                    }
                    continue;
                }
                if w == 0 {
                    continue;
                }
                let cell = data.get(a * w..b * w).unwrap_or_default();
                for item in cell.chunks_exact(w) {
                    check.check(item, pool).map_err(|m| bad(r, m))?;
                }
            }
        }
    }
    Ok(())
}

fn validate_values(bytes: &[u8], p: &Parsed) -> Result<(), TableError> {
    let pool = Pool {
        text: &p.pool_text,
        offsets: &p.pool_offsets,
    };
    for ((col, layout), range) in p.schema.columns().iter().zip(&p.cols).zip(&p.fields) {
        validate_column(bytes, &pool, col, layout, None)?;
        if let ScalarType::Record(fields) = col.ty.item() {
            let parent = (layout.shape == Shape::Scalar).then_some(layout);
            for (field, child) in fields.iter().zip(
                p.cols
                    .get(range.clone())
                    .ok_or_else(|| malformed("missing record fields"))?,
            ) {
                validate_column(bytes, &pool, field, child, parent)?;
            }
        }
    }

    // Keys: strictly increasing (sorted and unique). String keys are pool indices, and the pool is sorted,
    // so index order is string order.
    let key = p.schema.key_index();
    let layout = p.cols.get(key).ok_or_else(|| malformed("key column missing"))?;
    let data = bytes.get(layout.data.clone()).unwrap_or_default();
    let key_bad = |row: usize| TableError::BadValue {
        column: p.schema.key_column().name.clone(),
        row,
        message: "keys are not strictly increasing".to_owned(),
    };
    if p.schema.key_indices().len() > 1 {
        for row in 1..p.rows {
            let order = p
                .schema
                .key_indices()
                .iter()
                .filter_map(|&ci| {
                    let layout = p.cols.get(ci)?;
                    let data = bytes.get(layout.data.clone())?;
                    let key_type = p.schema.columns().get(ci)?.ty.item().key_type();
                    let part = |r: usize| {
                        let b = data.get(r * layout.width..).unwrap_or_default();
                        match key_type {
                            Some(KeyType::I32) => i128::from(i32::from_le_bytes(le(b, 0))),
                            Some(KeyType::U64) => i128::from(u64::from_le_bytes(le(b, 0))),
                            Some(KeyType::String | KeyType::U32) => i128::from(u32::from_le_bytes(le(b, 0))),
                            None => i128::from(b.first().copied().unwrap_or_default()),
                        }
                    };
                    Some(part(row - 1).cmp(&part(row)))
                })
                .find(|&order| order != Ordering::Equal);
            if order != Some(Ordering::Less) {
                return Err(key_bad(row));
            }
        }
        return Ok(());
    }
    let unsorted = match p.schema.key_type() {
        KeyType::U32 | KeyType::String => first_unsorted(data, 4, |b| u32::from_le_bytes(le(b, 0))),
        KeyType::I32 => first_unsorted(data, 4, |b| i32::from_le_bytes(le(b, 0))),
        KeyType::U64 => first_unsorted(data, 8, |b| u64::from_le_bytes(le(b, 0))),
    };
    if let Some(row) = unsorted {
        return Err(key_bad(row));
    }
    Ok(())
}

/// Validates a compiled table (the `table` kind validator used by `cs-pack build`, PKG-091).
///
/// # Errors
/// Why the table is invalid.
pub fn validate(bytes: &[u8]) -> Result<TableInfo, TableError> {
    validate_with(bytes, &ReadOptions::default())
}

/// [`validate`] with options.
///
/// # Errors
/// Why the table is invalid.
pub fn validate_with(bytes: &[u8], opts: &ReadOptions) -> Result<TableInfo, TableError> {
    let p = parse(bytes, opts)?;
    Ok(TableInfo {
        format_version: p.version,
        schema_hash: p.schema.hash(),
        rows: p.rows,
        columns: p.schema.columns().len(),
    })
}

impl Table {
    fn from_parsed(bytes: Box<[u8]>, p: Parsed) -> Table {
        Table {
            bytes,
            schema: p.schema,
            rows: p.rows,
            cols: p.cols,
            fields: p.fields,
            pool_text: p.pool_text,
            pool_offsets: p.pool_offsets,
        }
    }

    /// Reads and validates a compiled table, copying the bytes.
    ///
    /// # Errors
    /// Why the table is invalid.
    pub fn from_bytes(bytes: &[u8]) -> Result<Table, TableError> {
        Table::from_bytes_with(bytes, &ReadOptions::default())
    }

    /// [`from_bytes`](Self::from_bytes) with options.
    ///
    /// # Errors
    /// Why the table is invalid, or [`TableError::SchemaMismatch`].
    pub fn from_bytes_with(bytes: &[u8], opts: &ReadOptions) -> Result<Table, TableError> {
        let p = parse(bytes, opts)?;
        Ok(Table::from_parsed(bytes.into(), p))
    }

    /// Reads a compiled table built with the expected schema (TBL-012).
    ///
    /// # Errors
    /// Why the table is invalid, or [`TableError::SchemaMismatch`] if it was built with another schema.
    pub fn from_bytes_expecting(bytes: &[u8], expected: &Schema) -> Result<Table, TableError> {
        Table::from_bytes_with(
            bytes,
            &ReadOptions {
                expected_schema: Some(expected.hash()),
                ..Default::default()
            },
        )
    }

    /// Reads and validates a compiled table, taking ownership of the bytes (no copy).
    ///
    /// # Errors
    /// Why the table is invalid.
    pub fn from_vec(bytes: Vec<u8>, opts: &ReadOptions) -> Result<Table, TableError> {
        let p = parse(&bytes, opts)?;
        Ok(Table::from_parsed(bytes.into_boxed_slice(), p))
    }

    /// The schema stored in the table's column directory.
    #[must_use]
    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    /// The hash of the schema the table was built with.
    #[must_use]
    pub fn schema_hash(&self) -> SchemaHash {
        self.schema.hash()
    }

    /// Number of rows.
    #[must_use]
    pub fn len(&self) -> usize {
        self.rows
    }

    /// Whether the table has no rows.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows == 0
    }

    /// The compiled bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The compiled framing version admitted by this reader.
    #[must_use]
    pub fn format_version(&self) -> u16 {
        self.schema.format_version()
    }

    /// The row index of `key`, by binary search (rows are sorted by key). Integer keys convert to the
    /// table's key type when they fit; a key of the wrong kind finds nothing.
    pub fn find<'k>(&self, key: impl Into<KeyRef<'k>>) -> Option<usize> {
        let key = key.into();
        if let KeyRef::Tuple(tuple) = key {
            return self.find_tuple(tuple.parts());
        }
        if self.schema.key_indices().len() != 1 {
            return None;
        }
        let layout = self.cols.get(self.schema.key_index())?;
        let d = self.bytes.get(layout.data.clone())?;
        match self.schema.key_type() {
            KeyType::U32 => {
                let k = u32::try_from(key.as_i128()?).ok()?;
                bsearch(self.rows, |i| u32::from_le_bytes(le(d, i * 4)).cmp(&k))
            }
            KeyType::I32 => {
                let k = i32::try_from(key.as_i128()?).ok()?;
                bsearch(self.rows, |i| i32::from_le_bytes(le(d, i * 4)).cmp(&k))
            }
            KeyType::U64 => {
                let k = u64::try_from(key.as_i128()?).ok()?;
                bsearch(self.rows, |i| u64::from_le_bytes(le(d, i * 8)).cmp(&k))
            }
            KeyType::String => {
                let KeyRef::Str(s) = key else { return None };
                let idx = u32::try_from(self.pool_find(s)?).ok()?;
                bsearch(self.rows, |i| u32::from_le_bytes(le(d, i * 4)).cmp(&idx))
            }
        }
    }

    /// The row with `key`.
    pub fn get<'k>(&self, key: impl Into<KeyRef<'k>>) -> Option<RowRef<'_>> {
        self.find(key).map(|index| RowRef { table: self, index })
    }

    /// The row at `index` (rows are in key order).
    #[must_use]
    pub fn row(&self, index: usize) -> Option<RowRef<'_>> {
        (index < self.rows).then_some(RowRef { table: self, index })
    }

    /// All rows in key order.
    pub fn rows(&self) -> impl ExactSizeIterator<Item = RowRef<'_>> + '_ {
        (0..self.rows).map(move |index| RowRef { table: self, index })
    }

    /// The key of the row at `index`.
    #[must_use]
    pub fn key_at(&self, index: usize) -> Option<KeyRef<'_>> {
        if index >= self.rows {
            return None;
        }
        if self.schema.key_indices().len() == 1 {
            return Some(self.key_part_at(self.schema.key_index(), index)?.as_ref());
        }
        KeyTuple::from_parts(
            self.schema
                .key_indices()
                .iter()
                .map(|&column| self.key_part_at(column, index)),
        )
        .map(KeyRef::Tuple)
    }

    fn key_part_at(&self, column: usize, row: usize) -> Option<KeyPart<'_>> {
        let ColumnType::Scalar(ty) = &self.schema.columns().get(column)?.ty else {
            return None;
        };
        let b = self.item_bytes(column, row);
        Some(match ty.key_type() {
            Some(KeyType::U32) => KeyPart::U32(u32::from_le_bytes(le(b, 0))),
            Some(KeyType::I32) => KeyPart::I32(i32::from_le_bytes(le(b, 0))),
            Some(KeyType::U64) => KeyPart::U64(u64::from_le_bytes(le(b, 0))),
            Some(KeyType::String) => KeyPart::Str(self.pool_str(u32::from_le_bytes(le(b, 0)))),
            None if *ty == ScalarType::Bool => KeyPart::Bool(b.first() == Some(&1)),
            None => return None,
        })
    }

    /// Finds a row by all its compound key parts.
    #[must_use]
    pub fn find_tuple(&self, parts: &[KeyPart<'_>]) -> Option<usize> {
        if parts.len() != self.schema.key_indices().len() || parts.len() < 2 {
            return None;
        }
        let range = self.find_prefix(parts);
        (!range.is_empty()).then_some(range.start)
    }

    /// The contiguous range matching the supplied leading key parts.
    #[must_use]
    pub fn find_prefix(&self, parts: &[KeyPart<'_>]) -> Range<usize> {
        let indices = self.schema.key_indices();
        if parts.is_empty() || parts.len() > indices.len() {
            return 0..0;
        }
        let compare = |row| {
            indices
                .iter()
                .zip(parts)
                .map(|(&column, part)| self.key_part_at(column, row).as_ref().cmp(&Some(part)))
                .find(|&order| order != Ordering::Equal)
                .unwrap_or(Ordering::Equal)
        };
        let bound = |upper| {
            let (mut lo, mut hi) = (0, self.rows);
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let order = compare(mid);
                if order == Ordering::Less || (upper && order == Ordering::Equal) {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            lo
        };
        bound(false)..bound(true)
    }

    /// Gets a multi-column reference tuple for this row. Returns none if any part is null.
    #[must_use]
    pub fn reference_key(&self, row: usize, reference: &super::MultiRef) -> Option<KeyTuple<'_>> {
        if row >= self.rows {
            return None;
        }
        KeyTuple::from_parts(reference.columns.iter().map(|name| {
            let column = self.schema.column_index(name)?;
            if self.is_null(column, row) {
                return None;
            }
            self.key_part_at(column, row)
        }))
    }

    /// A value by row index and column index (the dynamic API for scripts and UI, TBL-040).
    #[must_use]
    pub fn value(&self, row: usize, column: usize) -> Option<Value<'_>> {
        if row >= self.rows {
            return None;
        }
        let col = self.schema.columns().get(column)?;
        if col.nullable && self.is_null(column, row) {
            return Some(Value::Null);
        }
        if let ScalarType::Record(fields) = col.ty.item() {
            let indices = self.fields.get(column)?;
            let layout = self.cols.get(column)?;
            let record = |item| {
                Value::record(
                    fields
                        .iter()
                        .zip(indices.clone())
                        .map(|(field, index)| (field.name.as_str(), self.field_value(field, index, item))),
                )
            };
            return Some(match col.ty {
                ColumnType::List { .. } => {
                    Value::List(list_range(&self.bytes, layout, row).map(record).collect())
                }
                _ => record(row),
            });
        }
        Some(self.field_value(col, column, row))
    }

    fn field_value<'a>(&'a self, col: &'a ColumnDef, column: usize, row: usize) -> Value<'a> {
        if self.is_null(column, row) {
            return Value::Null;
        }
        let b = self.item_bytes(column, row);
        let item = col.ty.item();
        match &col.ty {
            ColumnType::Scalar(t) => self.scalar_value(t, b),
            _ => Value::List(
                b.chunks_exact(item.width().max(1))
                    .map(|e| self.scalar_value(item, e))
                    .collect(),
            ),
        }
    }

    /// A value by row index and column name.
    #[must_use]
    pub fn value_by_name(&self, row: usize, column: &str) -> Option<Value<'_>> {
        self.value(row, self.schema.column_index(column)?)
    }

    /// Whether the cell is null. Cells of non-nullable columns never are.
    #[must_use]
    pub fn is_null(&self, column: usize, row: usize) -> bool {
        let Some(layout) = self.cols.get(column) else {
            return false;
        };
        self.bytes
            .get(layout.nulls.clone())
            .and_then(|n| n.get(row / 8))
            .is_some_and(|b| (b >> (row % 8)) & 1 == 1)
    }

    fn scalar_value<'a>(&'a self, t: &'a ScalarType, b: &[u8]) -> Value<'a> {
        let idx = || u32::from_le_bytes(le(b, 0));
        match t {
            ScalarType::Bool => Value::Bool(b.first().is_some_and(|x| *x != 0)),
            ScalarType::Int { ty, .. } => {
                let v = read_int(b.get(..ty.width()).unwrap_or_default(), ty.signed());
                if ty.signed() {
                    Value::Int(i64::try_from(v).unwrap_or_default())
                } else {
                    Value::UInt(u64::try_from(v).unwrap_or_default())
                }
            }
            ScalarType::Float {
                ty: FloatType::F32, ..
            } => Value::F32(f32::from_le_bytes(le(b, 0))),
            ScalarType::Float {
                ty: FloatType::F64, ..
            } => Value::F64(f64::from_le_bytes(le(b, 0))),
            ScalarType::String { .. }
            | ScalarType::Ref {
                key_type: KeyType::String,
                ..
            } => Value::Str(self.pool_str(idx())),
            ScalarType::Text => Value::Text(self.pool_str(idx())),
            ScalarType::Asset { .. } => Value::Asset(self.pool_str(idx())),
            ScalarType::Ref {
                key_type: KeyType::I32,
                ..
            } => Value::Int(i64::from(i32::from_le_bytes(le(b, 0)))),
            ScalarType::Ref {
                key_type: KeyType::U32,
                ..
            } => Value::UInt(u64::from(idx())),
            ScalarType::Ref {
                key_type: KeyType::U64,
                ..
            } => Value::UInt(u64::from_le_bytes(le(b, 0))),
            ScalarType::Enum { values } => {
                let index = u16::from_le_bytes(le(b, 0));
                Value::Enum {
                    index,
                    name: values.get(usize::from(index)).map_or("", String::as_str),
                }
            }
            ScalarType::Record(_) => Value::Null,
            ScalarType::Flags { values } => Value::Flags(FlagSet::new(u64::from_le_bytes(le(b, 0)), values)),
        }
    }

    /// The bytes of every item of a cell: one item for scalars, N for arrays, the row's items for lists.
    /// Empty when out of range.
    pub(crate) fn item_bytes(&self, column: usize, row: usize) -> &[u8] {
        let Some(layout) = self.cols.get(column) else {
            return &[];
        };
        let Some(data) = self.bytes.get(layout.data.clone()) else {
            return &[];
        };
        let w = layout.width;
        let range = match layout.shape {
            Shape::Scalar => row.checked_mul(w).map(|a| a..a.saturating_add(w)),
            Shape::Array(n) => n
                .checked_mul(w)
                .and_then(|per| Some(row.checked_mul(per)?..row.checked_add(1)?.checked_mul(per)?)),
            Shape::List => {
                let offs = self.bytes.get(layout.offsets.clone()).unwrap_or_default();
                let a = usize::try_from(u32::from_le_bytes(le(offs, row.saturating_mul(4)))).unwrap_or(0);
                let b = usize::try_from(u32::from_le_bytes(le(
                    offs,
                    row.saturating_add(1).saturating_mul(4),
                )))
                .unwrap_or(0);
                a.checked_mul(w).zip(b.checked_mul(w)).map(|(a, b)| a..b)
            }
        };
        range.and_then(|r| data.get(r)).unwrap_or_default()
    }

    /// The pooled string at `idx` ("" when out of range, which validation rules out).
    pub(crate) fn pool_str(&self, idx: u32) -> &str {
        let i = usize::try_from(idx).unwrap_or(usize::MAX);
        let a = self.pool_offsets.get(i).and_then(|v| usize::try_from(*v).ok());
        let b = self
            .pool_offsets
            .get(i.saturating_add(1))
            .and_then(|v| usize::try_from(*v).ok());
        a.zip(b)
            .and_then(|(a, b)| self.pool_text.get(a..b))
            .unwrap_or_default()
    }

    fn pool_find(&self, s: &str) -> Option<usize> {
        let count = self.pool_offsets.len().saturating_sub(1);
        bsearch(count, |i| {
            self.pool_str(u32::try_from(i).unwrap_or(u32::MAX)).cmp(s)
        })
    }
}

/// A row of a [`Table`].
#[derive(Clone, Copy)]
pub struct RowRef<'t> {
    table: &'t Table,
    index: usize,
}

impl fmt::Debug for RowRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut m = f.debug_map();
        for (i, c) in self.table.schema.columns().iter().enumerate() {
            m.entry(&c.name, &self.table.value(self.index, i));
        }
        m.finish()
    }
}

impl<'t> RowRef<'t> {
    /// The row's index (rows are in key order).
    #[must_use]
    pub fn index(&self) -> usize {
        self.index
    }

    /// The table.
    #[must_use]
    pub fn table(&self) -> &'t Table {
        self.table
    }

    /// The row's key.
    #[must_use]
    pub fn key(&self) -> KeyRef<'t> {
        self.table.key_at(self.index).unwrap_or(KeyRef::U32(0))
    }

    /// A value by column name; `None` if there is no such column.
    #[must_use]
    pub fn get(&self, column: &str) -> Option<Value<'t>> {
        self.table.value_by_name(self.index, column)
    }

    /// A value by column index.
    #[must_use]
    pub fn value(&self, column: usize) -> Option<Value<'t>> {
        self.table.value(self.index, column)
    }
}
