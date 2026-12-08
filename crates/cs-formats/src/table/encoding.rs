//! The normalised schema encoding (TBL-012). It is the input of the schema hash and, unchanged, the column
//! directory of a compiled table. The layout is documented in `docs/formats/table.md`.

use super::check::{cell_to_input, normalize_cell};
use super::error::SchemaError;
use super::schema::{
    ColumnDef, ColumnType, FloatType, IntType, KeyType, MAX_COLUMNS, MAX_ENUM_VALUES, MAX_UNIQUE_SETS,
    MultiRef, ScalarType,
};
use super::value::{Cell, Scalar};

/// First bytes of the schema encoding.
pub const SCHEMA_MAGIC: [u8; 8] = *b"CSSCHEMA";
/// Version of the schema encoding.
pub const SCHEMA_ENCODING_VERSION: u16 = 3;
const LEGACY_SCHEMA_VERSION: u16 = 1;
const UNIQUE_SCHEMA_VERSION: u16 = 2;

const SHAPE_SCALAR: u8 = 0;
const SHAPE_ARRAY: u8 = 1;
const SHAPE_LIST: u8 = 2;

const FLAG_NULLABLE: u8 = 1;
const FLAG_DEFAULT: u8 = 2;

const HAS_MIN: u8 = 1;
const HAS_MAX: u8 = 2;

/// The type codes of the encoding and of the compiled form.
pub(crate) fn type_code(t: &ScalarType) -> u8 {
    match t {
        ScalarType::Bool => 0,
        ScalarType::Int { ty, .. } => match ty {
            IntType::I8 => 1,
            IntType::I16 => 2,
            IntType::I32 => 3,
            IntType::I64 => 4,
            IntType::U8 => 5,
            IntType::U16 => 6,
            IntType::U32 => 7,
            IntType::U64 => 8,
        },
        ScalarType::Float {
            ty: FloatType::F32, ..
        } => 9,
        ScalarType::Float {
            ty: FloatType::F64, ..
        } => 10,
        ScalarType::String { .. } => 11,
        ScalarType::Text => 12,
        ScalarType::Asset { .. } => 13,
        ScalarType::Ref { .. } => 14,
        ScalarType::Enum { .. } => 15,
        ScalarType::Flags { .. } => 16,
        ScalarType::Record(_) => 17,
    }
}

fn key_code(k: KeyType) -> u8 {
    match k {
        KeyType::U32 => 0,
        KeyType::I32 => 1,
        KeyType::U64 => 2,
        KeyType::String => 3,
    }
}

struct Out(Vec<u8>);

impl Out {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    fn len32(&mut self, n: usize) {
        // Every length written here is bounded by schema validation far below `u32::MAX`.
        self.u32(u32::try_from(n).unwrap_or(u32::MAX));
    }
    fn str(&mut self, s: &str) {
        self.len32(s.len());
        self.0.extend_from_slice(s.as_bytes());
    }
}

/// Encodes one normalised scalar as the schema encoding stores defaults.
fn encode_scalar(out: &mut Out, ty: &ScalarType, v: &Scalar) {
    match (ty, v) {
        (ScalarType::Record(fields), Scalar::Record(cells)) => {
            for (field, cell) in fields.iter().zip(cells) {
                if field.nullable {
                    out.u8(u8::from(matches!(cell, Cell::Null)));
                }
                encode_cell(out, &field.ty, cell);
            }
        }
        (ScalarType::Bool, Scalar::Bool(b)) => out.u8(u8::from(*b)),
        (ScalarType::Int { ty, .. }, Scalar::I(i)) => {
            out.0
                .extend_from_slice(i.to_le_bytes().get(..ty.width()).unwrap_or_default());
        }
        (ScalarType::Int { ty, .. }, Scalar::U(u)) => {
            out.0
                .extend_from_slice(u.to_le_bytes().get(..ty.width()).unwrap_or_default());
        }
        #[allow(clippy::cast_possible_truncation)]
        (
            ScalarType::Float {
                ty: FloatType::F32, ..
            },
            Scalar::F(f),
        ) => out.u32((*f as f32).to_bits()),
        (
            ScalarType::Float {
                ty: FloatType::F64, ..
            },
            Scalar::F(f),
        ) => out.u64(f.to_bits()),
        (_, Scalar::Str(s)) => out.str(s),
        (
            ScalarType::Ref {
                key_type: KeyType::I32,
                ..
            },
            Scalar::I(i),
        ) => {
            out.0
                .extend_from_slice(i.to_le_bytes().get(..4).unwrap_or_default());
        }
        (
            ScalarType::Ref {
                key_type: KeyType::U32,
                ..
            },
            Scalar::U(u),
        ) => {
            out.0
                .extend_from_slice(u.to_le_bytes().get(..4).unwrap_or_default());
        }
        (
            ScalarType::Ref {
                key_type: KeyType::U64,
                ..
            },
            Scalar::U(u),
        ) => out.u64(*u),
        (_, Scalar::Enum(i)) => out.u16(*i),
        (_, Scalar::Flags(b)) => out.u64(*b),
        // Normalisation guarantees the scalar matches its type; nothing else reaches here.
        _ => {}
    }
}

fn encode_item_type(out: &mut Out, t: &ScalarType) {
    out.u8(type_code(t));
    match t {
        ScalarType::Record(fields) => {
            out.u8(u8::try_from(fields.len()).unwrap_or_default());
            for field in fields {
                let default = field
                    .default
                    .as_ref()
                    .and_then(|v| normalize_cell(&field.ty, false, v).ok());
                encode_column(out, field, default.as_ref());
            }
        }
        ScalarType::Bool | ScalarType::Text => {}
        ScalarType::Int { ty, min, max } => {
            out.u8(u8::from(min.is_some()) * HAS_MIN + u8::from(max.is_some()) * HAS_MAX);
            for b in [min, max].into_iter().flatten() {
                if ty.signed() {
                    out.0
                        .extend_from_slice(&i64::try_from(*b).unwrap_or_default().to_le_bytes());
                } else {
                    out.u64(u64::try_from(*b).unwrap_or_default());
                }
            }
        }
        ScalarType::Float { min, max, .. } => {
            out.u8(u8::from(min.is_some()) * HAS_MIN + u8::from(max.is_some()) * HAS_MAX);
            for b in [min, max].into_iter().flatten() {
                out.u64(b.to_bits());
            }
        }
        ScalarType::String { max_len } => out.u32(*max_len),
        ScalarType::Asset { kinds } => {
            out.len32(kinds.len());
            for k in kinds {
                out.str(k);
            }
        }
        ScalarType::Ref { table, key_type } => {
            out.str(table);
            out.u8(key_code(*key_type));
        }
        ScalarType::Enum { values } | ScalarType::Flags { values } => {
            out.len32(values.len());
            for v in values {
                out.str(v);
            }
        }
    }
}

fn encode_column(out: &mut Out, col: &ColumnDef, default: Option<&Cell>) {
    out.str(&col.name);
    let (shape, param) = match &col.ty {
        ColumnType::Scalar(_) => (SHAPE_SCALAR, 0),
        ColumnType::Array { len, .. } => (SHAPE_ARRAY, *len),
        ColumnType::List { max_items, .. } => (SHAPE_LIST, *max_items),
    };
    out.u8(shape);
    out.u32(param);
    out.u8(u8::from(col.nullable) * FLAG_NULLABLE + u8::from(default.is_some()) * FLAG_DEFAULT);
    encode_item_type(out, col.ty.item());
    if let Some(cell) = default {
        encode_cell(out, &col.ty, cell);
    }
}

fn encode_cell(out: &mut Out, ty: &ColumnType, cell: &Cell) {
    match cell {
        Cell::One(s) => encode_scalar(out, ty.item(), s),
        Cell::Many(items) => {
            if matches!(ty, ColumnType::List { .. }) {
                out.len32(items.len());
            }
            for item in items {
                encode_scalar(out, ty.item(), item);
            }
        }
        Cell::Null => {}
    }
}

/// Encodes a validated schema. `defaults` are the normalised defaults, one per column.
pub(crate) fn encode_schema(
    columns: &[ColumnDef],
    defaults: &[Option<Cell>],
    key: &[usize],
    unique_sets: &[Vec<String>],
    references: &[MultiRef],
) -> Vec<u8> {
    let mut out = Out(Vec::with_capacity(64 + columns.len() * 32));
    out.0.extend_from_slice(&SCHEMA_MAGIC);
    let extended = key.len() > 1
        || !references.is_empty()
        || columns
            .iter()
            .any(|col| matches!(col.ty.item(), ScalarType::Record(_)));
    let version = if extended {
        SCHEMA_ENCODING_VERSION
    } else if unique_sets.is_empty() {
        LEGACY_SCHEMA_VERSION
    } else {
        UNIQUE_SCHEMA_VERSION
    };
    out.u16(version);
    out.u16(0);
    out.len32(columns.len());
    out.len32(key.first().copied().unwrap_or_default());
    for (col, default) in columns.iter().zip(defaults) {
        encode_column(&mut out, col, default.as_ref());
    }
    if version >= UNIQUE_SCHEMA_VERSION {
        out.len32(unique_sets.len());
        for set in unique_sets {
            out.u8(u8::try_from(set.len()).unwrap_or_default());
            for name in set {
                out.str(name);
            }
        }
    }
    if extended {
        out.u8(if key.len() == 1 {
            0
        } else {
            u8::try_from(key.len()).unwrap_or_default()
        });
        if key.len() > 1 {
            for &index in key {
                out.len32(index);
            }
        }
        out.len32(references.len());
        for reference in references {
            out.str(&reference.table);
            out.u8(u8::try_from(reference.columns.len()).unwrap_or_default());
            for name in &reference.columns {
                out.str(name);
            }
        }
    }
    out.0
}

/// A bounds-checked little-endian cursor.
pub(crate) struct Cursor<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    pub(crate) fn new(buf: &'a [u8]) -> Self {
        Cursor { buf, pos: 0 }
    }

    pub(crate) fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    pub(crate) fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let s = self.buf.get(self.pos..end)?;
        self.pos = end;
        Some(s)
    }

    pub(crate) fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.bytes(N)?.try_into().ok()
    }

    pub(crate) fn u8(&mut self) -> Option<u8> {
        self.array::<1>().map(|[b]| b)
    }
    pub(crate) fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_le_bytes)
    }
    pub(crate) fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }
    pub(crate) fn u64(&mut self) -> Option<u64> {
        self.array().map(u64::from_le_bytes)
    }
}

const TRUNC: SchemaError = SchemaError::Malformed("truncated");

fn read_len(c: &mut Cursor<'_>) -> Result<usize, SchemaError> {
    c.u32().and_then(|n| usize::try_from(n).ok()).ok_or(TRUNC)
}

fn read_str(c: &mut Cursor<'_>) -> Result<String, SchemaError> {
    let n = read_len(c)?;
    let b = c.bytes(n).ok_or(TRUNC)?;
    std::str::from_utf8(b)
        .map(str::to_owned)
        .map_err(|_| SchemaError::Malformed("string is not UTF-8"))
}

fn read_strs(c: &mut Cursor<'_>, max: usize) -> Result<Vec<String>, SchemaError> {
    let n = read_len(c)?;
    // Each string takes at least its 4-byte length: refuse counts the input cannot hold before allocating.
    if n > max || n > c.remaining() / 4 {
        return Err(SchemaError::Malformed("name count out of range"));
    }
    (0..n).map(|_| read_str(c)).collect()
}

fn read_item_type(c: &mut Cursor<'_>, records: bool) -> Result<ScalarType, SchemaError> {
    let code = c.u8().ok_or(TRUNC)?;
    let ints = [
        IntType::I8,
        IntType::I16,
        IntType::I32,
        IntType::I64,
        IntType::U8,
        IntType::U16,
        IntType::U32,
        IntType::U64,
    ];
    let bounds_bits = |c: &mut Cursor<'_>| -> Result<u8, SchemaError> {
        let b = c.u8().ok_or(TRUNC)?;
        if b & !(HAS_MIN | HAS_MAX) != 0 {
            return Err(SchemaError::Malformed("reserved bound bits set"));
        }
        Ok(b)
    };
    Ok(match code {
        0 => ScalarType::Bool,
        1..=8 => {
            let ty = *ints
                .get(usize::from(code - 1))
                .ok_or(SchemaError::Malformed("type code"))?;
            let bits = bounds_bits(c)?;
            let mut read = |present: bool| -> Result<Option<i128>, SchemaError> {
                if !present {
                    return Ok(None);
                }
                let raw = c.u64().ok_or(TRUNC)?;
                Ok(Some(if ty.signed() {
                    i128::from(i64::from_le_bytes(raw.to_le_bytes()))
                } else {
                    i128::from(raw)
                }))
            };
            let min = read(bits & HAS_MIN != 0)?;
            let max = read(bits & HAS_MAX != 0)?;
            ScalarType::Int { ty, min, max }
        }
        9 | 10 => {
            let ty = if code == 9 { FloatType::F32 } else { FloatType::F64 };
            let bits = bounds_bits(c)?;
            let mut read = |present: bool| -> Result<Option<f64>, SchemaError> {
                if !present {
                    return Ok(None);
                }
                Ok(Some(f64::from_bits(c.u64().ok_or(TRUNC)?)))
            };
            let min = read(bits & HAS_MIN != 0)?;
            let max = read(bits & HAS_MAX != 0)?;
            ScalarType::Float { ty, min, max }
        }
        11 => ScalarType::String {
            max_len: c.u32().ok_or(TRUNC)?,
        },
        12 => ScalarType::Text,
        13 => ScalarType::Asset {
            kinds: read_strs(c, 64)?,
        },
        14 => {
            let table = read_str(c)?;
            let key_type = match c.u8().ok_or(TRUNC)? {
                0 => KeyType::U32,
                1 => KeyType::I32,
                2 => KeyType::U64,
                3 => KeyType::String,
                _ => return Err(SchemaError::Malformed("unknown ref key type")),
            };
            ScalarType::Ref { table, key_type }
        }
        15 => ScalarType::Enum {
            values: read_strs(c, MAX_ENUM_VALUES)?,
        },
        16 => ScalarType::Flags {
            values: read_strs(c, 64)?,
        },
        17 if records => {
            let count = usize::from(c.u8().ok_or(TRUNC)?);
            if !(1..=super::schema::MAX_RECORD_FIELDS).contains(&count) || count > c.remaining() / 11 {
                return Err(SchemaError::Malformed("record field count out of range"));
            }
            ScalarType::Record(
                (0..count)
                    .map(|_| read_column(c, false, false))
                    .collect::<Result<_, _>>()?,
            )
        }
        _ => return Err(SchemaError::Malformed("unknown type code")),
    })
}

/// Decodes one scalar of the given type, as `encode_scalar` writes it.
fn read_scalar(c: &mut Cursor<'_>, ty: &ScalarType) -> Result<Scalar, SchemaError> {
    let int = |c: &mut Cursor<'_>, width: usize, signed: bool| -> Result<Scalar, SchemaError> {
        let b = c.bytes(width).ok_or(TRUNC)?;
        let mut buf = [0u8; 8];
        for (d, s) in buf.iter_mut().zip(b) {
            *d = *s;
        }
        if signed && b.last().is_some_and(|x| x & 0x80 != 0) {
            for d in buf.iter_mut().skip(width) {
                *d = 0xff;
            }
        }
        Ok(if signed {
            Scalar::I(i64::from_le_bytes(buf))
        } else {
            Scalar::U(u64::from_le_bytes(buf))
        })
    };
    Ok(match ty {
        ScalarType::Record(fields) => {
            let mut cells = Vec::with_capacity(fields.len());
            for field in fields {
                let null = if field.nullable {
                    match c.u8().ok_or(TRUNC)? {
                        0 => false,
                        1 => true,
                        _ => return Err(SchemaError::Malformed("invalid field null marker")),
                    }
                } else {
                    false
                };
                cells.push(if null {
                    Cell::Null
                } else {
                    read_cell(c, &field.ty)?
                });
            }
            Scalar::Record(cells)
        }
        ScalarType::Bool => Scalar::Bool(c.u8().ok_or(TRUNC)? != 0),
        ScalarType::Int { ty, .. } => int(c, ty.width(), ty.signed())?,
        ScalarType::Float {
            ty: FloatType::F32, ..
        } => Scalar::F(f64::from(f32::from_bits(c.u32().ok_or(TRUNC)?))),
        ScalarType::Float {
            ty: FloatType::F64, ..
        } => Scalar::F(f64::from_bits(c.u64().ok_or(TRUNC)?)),
        ScalarType::String { .. }
        | ScalarType::Text
        | ScalarType::Asset { .. }
        | ScalarType::Ref {
            key_type: KeyType::String,
            ..
        } => Scalar::Str(read_str(c)?.into()),
        ScalarType::Ref {
            key_type: KeyType::U32,
            ..
        } => int(c, 4, false)?,
        ScalarType::Ref {
            key_type: KeyType::I32,
            ..
        } => int(c, 4, true)?,
        ScalarType::Ref {
            key_type: KeyType::U64,
            ..
        } => int(c, 8, false)?,
        ScalarType::Enum { .. } => Scalar::Enum(c.u16().ok_or(TRUNC)?),
        ScalarType::Flags { .. } => Scalar::Flags(c.u64().ok_or(TRUNC)?),
    })
}

fn read_column(c: &mut Cursor<'_>, key: bool, records: bool) -> Result<ColumnDef, SchemaError> {
    let name = read_str(c)?;
    let shape = c.u8().ok_or(TRUNC)?;
    let param = c.u32().ok_or(TRUNC)?;
    let flags = c.u8().ok_or(TRUNC)?;
    if flags & !(FLAG_NULLABLE | FLAG_DEFAULT) != 0 {
        return Err(SchemaError::Malformed("reserved column flag bits set"));
    }
    let item = read_item_type(c, records)?;
    let ty = match shape {
        SHAPE_SCALAR if param == 0 => ColumnType::Scalar(item),
        SHAPE_ARRAY if !matches!(item, ScalarType::Record(_)) && (1..=super::MAX_ITEMS).contains(&param) => {
            ColumnType::Array { item, len: param }
        }
        SHAPE_LIST if (1..=super::MAX_ITEMS).contains(&param) => ColumnType::List {
            item,
            max_items: param,
        },
        _ => return Err(SchemaError::Malformed("bad column shape")),
    };
    let default = if flags & FLAG_DEFAULT == 0 {
        None
    } else {
        Some(cell_to_input(&ty, &read_cell(c, &ty)?))
    };
    Ok(ColumnDef {
        name,
        ty,
        key,
        nullable: flags & FLAG_NULLABLE != 0,
        default,
    })
}

fn read_cell(c: &mut Cursor<'_>, ty: &ColumnType) -> Result<Cell, SchemaError> {
    let count = match ty {
        ColumnType::Scalar(item) => return Ok(Cell::One(read_scalar(c, item)?)),
        ColumnType::Array { len, .. } => *len as usize,
        ColumnType::List { max_items, .. } => {
            let count = read_len(c)?;
            if count > *max_items as usize {
                return Err(SchemaError::Malformed("default exceeds max_items"));
            }
            count
        }
    };
    if count > c.remaining() {
        return Err(TRUNC);
    }
    Ok(Cell::Many(
        (0..count)
            .map(|_| read_scalar(c, ty.item()))
            .collect::<Result<_, _>>()?,
    ))
}

type DecodedSchema = (
    Vec<ColumnDef>,
    Option<Vec<String>>,
    Vec<Vec<String>>,
    Vec<MultiRef>,
);

/// Decodes the directory. The caller validates the schema and checks its canonical encoding.
pub(crate) fn decode_schema(bytes: &[u8]) -> Result<DecodedSchema, SchemaError> {
    let mut c = Cursor::new(bytes);
    if c.array::<8>() != Some(SCHEMA_MAGIC) {
        return Err(SchemaError::Malformed("bad magic"));
    }
    let version = c.u16().ok_or(TRUNC)?;
    if !(LEGACY_SCHEMA_VERSION..=SCHEMA_ENCODING_VERSION).contains(&version) {
        return Err(SchemaError::Malformed("unsupported schema encoding version"));
    }
    if c.u16() != Some(0) {
        return Err(SchemaError::Malformed("reserved field is not zero"));
    }
    let count = read_len(&mut c)?;
    let key = read_len(&mut c)?;
    if count == 0 || count > MAX_COLUMNS || count > c.remaining() / 11 {
        return Err(SchemaError::Malformed("column count out of range"));
    }
    if key >= count {
        return Err(SchemaError::Malformed("key column index out of range"));
    }
    let mut columns = Vec::with_capacity(count);
    for index in 0..count {
        columns.push(read_column(
            &mut c,
            index == key,
            version == SCHEMA_ENCODING_VERSION,
        )?);
    }
    let mut unique_sets = Vec::new();
    if version >= UNIQUE_SCHEMA_VERSION {
        let count = read_len(&mut c)?;
        if count > MAX_UNIQUE_SETS || count > c.remaining() / 5 {
            return Err(SchemaError::Malformed("unique set count out of range"));
        }
        unique_sets.reserve(count);
        for _ in 0..count {
            let len = usize::from(c.u8().ok_or(TRUNC)?);
            if !(1..=4).contains(&len) || len > c.remaining() / 4 {
                return Err(SchemaError::Malformed("unique set length out of range"));
            }
            unique_sets.push((0..len).map(|_| read_str(&mut c)).collect::<Result<_, _>>()?);
        }
    }
    let mut compound = None;
    let mut references = Vec::new();
    if version == SCHEMA_ENCODING_VERSION {
        let parts = usize::from(c.u8().ok_or(TRUNC)?);
        if parts != 0 {
            if !(2..=4).contains(&parts) {
                return Err(SchemaError::Malformed("invalid compound key part count"));
            }
            columns.get_mut(key).ok_or(TRUNC)?.key = false;
            let mut names = Vec::with_capacity(parts);
            for _ in 0..parts {
                let index = read_len(&mut c)?;
                names.push(
                    columns
                        .get(index)
                        .ok_or(SchemaError::Malformed("invalid key part index"))?
                        .name
                        .clone(),
                );
            }
            compound = Some(names);
        }
        let count = read_len(&mut c)?;
        if count > MAX_COLUMNS || count > c.remaining() / 13 {
            return Err(SchemaError::Malformed("reference count out of range"));
        }
        for _ in 0..count {
            let table = read_str(&mut c)?;
            let parts = usize::from(c.u8().ok_or(TRUNC)?);
            if !(2..=4).contains(&parts) {
                return Err(SchemaError::Malformed("invalid reference part count"));
            }
            let columns = (0..parts).map(|_| read_str(&mut c)).collect::<Result<_, _>>()?;
            references.push(MultiRef { table, columns });
        }
    }
    if c.remaining() != 0 {
        return Err(SchemaError::Malformed("trailing bytes"));
    }
    Ok((columns, compound, unique_sets, references))
}
