//! Values: what callers feed the builder ([`InputValue`]), what the reader hands out ([`Value`]), and keys
//! ([`KeyRef`], [`KeyValue`]).

use std::fmt;

/// A source value as a table source (TOML, CSV, code) supplies it, before it is checked against a column.
///
/// The builder converts it to the column's type: integers for integer and float columns, strings for
/// `string`, `text`, `asset`, `enum` and string-keyed `ref` columns, lists for `array`, `list` and `flags`
/// columns (a `flags` value is a list of names).
#[derive(Debug, Clone, PartialEq)]
pub enum InputValue {
    /// An explicit null. Only nullable columns accept it.
    Null,
    /// A boolean.
    Bool(bool),
    /// An integer (wide enough for every `i64` and `u64`).
    Int(i128),
    /// A float. Integer columns do not accept floats, even integral ones.
    Float(f64),
    /// A string.
    Str(String),
    /// A list of values.
    List(Vec<InputValue>),
}

impl InputValue {
    /// Creates a named record for a record column or a list of records.
    #[must_use]
    pub fn record(fields: Vec<(String, InputValue)>) -> Self {
        let mut values = Vec::with_capacity(fields.len().saturating_mul(2).saturating_add(1));
        // A scalar list never has a null item. The marker also distinguishes an empty record.
        values.push(Self::Null);
        for (name, value) in fields {
            values.extend([Self::Str(name), value]);
        }
        Self::List(values)
    }

    pub(crate) fn record_fields(&self) -> Option<impl Iterator<Item = (&str, &InputValue)>> {
        let Self::List(values) = self else { return None };
        let [Self::Null, fields @ ..] = values.as_slice() else {
            return None;
        };
        let (pairs, rest) = fields.as_chunks::<2>();
        if !rest.is_empty() || pairs.iter().any(|[name, _]| !matches!(name, Self::Str(_))) {
            return None;
        }
        Some(pairs.iter().filter_map(|[name, value]| match name {
            Self::Str(name) => Some((name.as_str(), value)),
            _ => None,
        }))
    }

    /// A short name of the value's kind, for error messages.
    #[must_use]
    pub fn kind_name(&self) -> &'static str {
        match self {
            InputValue::Null => "null",
            InputValue::Bool(_) => "bool",
            InputValue::Int(_) => "integer",
            InputValue::Float(_) => "float",
            InputValue::Str(_) => "string",
            InputValue::List(_) if self.record_fields().is_some() => "record",
            InputValue::List(_) => "list",
        }
    }
}

macro_rules! input_from_int {
    ($($t:ty),*) => {$(
        impl From<$t> for InputValue {
            fn from(v: $t) -> Self {
                InputValue::Int(i128::from(v))
            }
        }
    )*};
}
input_from_int!(i8, i16, i32, i64, u8, u16, u32, u64, i128);

impl From<bool> for InputValue {
    fn from(v: bool) -> Self {
        InputValue::Bool(v)
    }
}
impl From<f32> for InputValue {
    fn from(v: f32) -> Self {
        InputValue::Float(f64::from(v))
    }
}
impl From<f64> for InputValue {
    fn from(v: f64) -> Self {
        InputValue::Float(v)
    }
}
impl From<&str> for InputValue {
    fn from(v: &str) -> Self {
        InputValue::Str(v.to_owned())
    }
}
impl From<String> for InputValue {
    fn from(v: String) -> Self {
        InputValue::Str(v)
    }
}
impl<T: Into<InputValue>> From<Vec<T>> for InputValue {
    fn from(v: Vec<T>) -> Self {
        InputValue::List(v.into_iter().map(Into::into).collect())
    }
}
impl<T: Into<InputValue>> From<Option<T>> for InputValue {
    fn from(v: Option<T>) -> Self {
        v.map_or(InputValue::Null, Into::into)
    }
}

/// The flag bit for the `i`-th declared name (0 past bit 63).
pub(crate) fn bit(i: usize) -> u64 {
    u32::try_from(i)
        .ok()
        .and_then(|i| 1u64.checked_shl(i))
        .unwrap_or(0)
}

/// A checked, normalised scalar as the builder stores it and the writer encodes it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Scalar {
    Bool(bool),
    /// Signed integers and `i32` refs.
    I(i64),
    /// Unsigned integers and `u32`/`u64` refs.
    U(u64),
    /// Floats; `f32` columns hold values already rounded to `f32`.
    F(f64),
    /// `string`, `text`, `asset` and string `ref` values.
    Str(Box<str>),
    Enum(u16),
    Flags(u64),
    Record(Vec<Cell>),
}

/// A checked, normalised cell.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Cell {
    Null,
    One(Scalar),
    Many(Vec<Scalar>),
}

/// A single component of a compound key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum KeyPart<'a> {
    /// A boolean part.
    Bool(bool),
    /// An unsigned 32-bit part.
    U32(u32),
    /// A signed 32-bit part.
    I32(i32),
    /// An unsigned 64-bit part.
    U64(u64),
    /// A string part.
    Str(&'a str),
}

impl<'a> KeyPart<'a> {
    pub(crate) fn from_ref(key: KeyRef<'a>) -> Option<Self> {
        Some(match key {
            KeyRef::Bool(v) => Self::Bool(v),
            KeyRef::U32(v) => Self::U32(v),
            KeyRef::I32(v) => Self::I32(v),
            KeyRef::U64(v) => Self::U64(v),
            KeyRef::Str(v) => Self::Str(v),
            KeyRef::Tuple(_) => return None,
        })
    }

    pub(crate) fn as_ref(self) -> KeyRef<'a> {
        match self {
            Self::Bool(v) => KeyRef::Bool(v),
            Self::U32(v) => KeyRef::U32(v),
            Self::I32(v) => KeyRef::I32(v),
            Self::U64(v) => KeyRef::U64(v),
            Self::Str(v) => KeyRef::Str(v),
        }
    }
}

/// An ordered, borrowed compound key with two to four parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KeyTuple<'a> {
    parts: [KeyPart<'a>; 4],
    len: usize,
}

impl<'a> KeyTuple<'a> {
    /// Copies the given parts into a key, or returns none if the length is invalid.
    #[must_use]
    pub fn new(parts: &[KeyPart<'a>]) -> Option<Self> {
        if !(2..=4).contains(&parts.len()) {
            return None;
        }
        let mut key = Self {
            parts: [KeyPart::Bool(false); 4],
            len: parts.len(),
        };
        key.parts.get_mut(..parts.len())?.copy_from_slice(parts);
        Some(key)
    }

    /// The parts, in key order.
    #[must_use]
    pub fn parts(&self) -> &[KeyPart<'a>] {
        self.parts.get(..self.len).unwrap_or_default()
    }

    pub(crate) fn from_parts(mut parts: impl Iterator<Item = Option<KeyPart<'a>>>) -> Option<Self> {
        let mut key = Self {
            parts: [KeyPart::Bool(false); 4],
            len: 0,
        };
        for part in &mut parts {
            *key.parts.get_mut(key.len)? = part?;
            key.len += 1;
        }
        (key.len >= 2).then_some(key)
    }
}

/// A key value to look a row up by, borrowed.
///
/// Integer keys convert to the table's key type when the value fits, so `table.find(7u32)` also works on a
/// `u64`-keyed table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum KeyRef<'a> {
    /// A boolean key part.
    Bool(bool),
    /// An ordered compound key.
    Tuple(KeyTuple<'a>),
    /// A `u32` key.
    U32(u32),
    /// An `i32` key.
    I32(i32),
    /// A `u64` key.
    U64(u64),
    /// A `string` key.
    Str(&'a str),
}

impl KeyRef<'_> {
    /// The key as an owned value.
    #[must_use]
    pub fn to_owned_key(&self) -> KeyValue {
        match *self {
            KeyRef::Bool(v) => KeyValue::Bool(v),
            KeyRef::Tuple(v) => {
                KeyValue::Tuple(v.parts().iter().map(|p| p.as_ref().to_owned_key()).collect())
            }
            KeyRef::U32(v) => KeyValue::U32(v),
            KeyRef::I32(v) => KeyValue::I32(v),
            KeyRef::U64(v) => KeyValue::U64(v),
            KeyRef::Str(s) => KeyValue::Str(s.to_owned()),
        }
    }

    /// The key as an integer, if it is one.
    pub(crate) fn as_i128(&self) -> Option<i128> {
        match *self {
            KeyRef::U32(v) => Some(i128::from(v)),
            KeyRef::I32(v) => Some(i128::from(v)),
            KeyRef::U64(v) => Some(i128::from(v)),
            _ => None,
        }
    }
}

impl fmt::Display for KeyRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            KeyRef::Bool(v) => write!(f, "{v}"),
            KeyRef::Tuple(v) => {
                f.write_str("(")?;
                for (i, part) in v.parts().iter().enumerate() {
                    if i != 0 {
                        f.write_str(", ")?;
                    }
                    part.as_ref().fmt(f)?;
                }
                f.write_str(")")
            }
            KeyRef::U32(v) => write!(f, "{v}"),
            KeyRef::I32(v) => write!(f, "{v}"),
            KeyRef::U64(v) => write!(f, "{v}"),
            KeyRef::Str(s) => write!(f, "{s:?}"),
        }
    }
}

impl<'a> From<KeyTuple<'a>> for KeyRef<'a> {
    fn from(tuple: KeyTuple<'a>) -> Self {
        Self::Tuple(tuple)
    }
}

impl From<u32> for KeyRef<'_> {
    fn from(v: u32) -> Self {
        KeyRef::U32(v)
    }
}
impl From<i32> for KeyRef<'_> {
    fn from(v: i32) -> Self {
        KeyRef::I32(v)
    }
}
impl From<u64> for KeyRef<'_> {
    fn from(v: u64) -> Self {
        KeyRef::U64(v)
    }
}
impl<'a> From<&'a str> for KeyRef<'a> {
    fn from(v: &'a str) -> Self {
        KeyRef::Str(v)
    }
}
impl<'a> From<&'a String> for KeyRef<'a> {
    fn from(v: &'a String) -> Self {
        KeyRef::Str(v)
    }
}
impl<'a> From<&'a KeyValue> for KeyRef<'a> {
    fn from(v: &'a KeyValue) -> Self {
        v.as_key_ref()
    }
}

/// An owned key value.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum KeyValue {
    /// A boolean key part.
    Bool(bool),
    /// An ordered compound key.
    Tuple(Vec<KeyValue>),
    /// A `u32` key.
    U32(u32),
    /// An `i32` key.
    I32(i32),
    /// A `u64` key.
    U64(u64),
    /// A `string` key.
    Str(String),
}

impl KeyValue {
    /// Borrows the key.
    #[must_use]
    pub fn as_key_ref(&self) -> KeyRef<'_> {
        match self {
            KeyValue::Bool(v) => KeyRef::Bool(*v),
            KeyValue::Tuple(v) => {
                KeyTuple::from_parts(v.iter().map(|part| KeyPart::from_ref(part.as_key_ref())))
                    .map_or(KeyRef::Bool(false), KeyRef::Tuple)
            }
            KeyValue::U32(v) => KeyRef::U32(*v),
            KeyValue::I32(v) => KeyRef::I32(*v),
            KeyValue::U64(v) => KeyRef::U64(*v),
            KeyValue::Str(s) => KeyRef::Str(s),
        }
    }
}

impl fmt::Display for KeyValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_key_ref().fmt(f)
    }
}

/// A set of flags read from a `flags` column: the bits plus the names the schema declares for them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct FlagSet<'a> {
    bits: u64,
    names: &'a [String],
}

impl<'a> FlagSet<'a> {
    pub(crate) fn new(bits: u64, names: &'a [String]) -> Self {
        FlagSet { bits, names }
    }

    /// The raw bits; bit `i` is the `i`-th declared name.
    #[must_use]
    pub fn bits(&self) -> u64 {
        self.bits
    }

    /// Whether the named flag is set. Unknown names are not set.
    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.names
            .iter()
            .position(|n| n == name)
            .is_some_and(|i| self.bits & bit(i) != 0)
    }

    /// The names of the set flags, in declaration order.
    pub fn names(&self) -> impl Iterator<Item = &'a str> + 'a {
        let bits = self.bits;
        self.names
            .iter()
            .enumerate()
            .filter(move |(i, _)| bits & bit(*i) != 0)
            .map(|(_, n)| n.as_str())
    }
}

impl fmt::Debug for FlagSet<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.names()).finish()
    }
}

/// A value read from a compiled table through the by-name (dynamic) API, for rule scripts and UI bindings
/// (TBL-040). Engine code uses the typed accessors instead.
#[derive(Debug, Clone, PartialEq)]
pub enum Value<'a> {
    /// A null in a nullable column.
    Null,
    /// A `bool`.
    Bool(bool),
    /// A signed integer (`i8` to `i64`, and `i32` refs).
    Int(i64),
    /// An unsigned integer (`u8` to `u64`, and `u32`/`u64` refs).
    UInt(u64),
    /// An `f32`.
    F32(f32),
    /// An `f64`.
    F64(f64),
    /// A `string` (and string-keyed `ref`).
    Str(&'a str),
    /// A `text` value: a string ID (STR-002) to localise.
    Text(&'a str),
    /// An `asset` value: an asset ID (PKG-010).
    Asset(&'a str),
    /// An `enum` value: its index and name.
    Enum {
        /// Index into the declared names.
        index: u16,
        /// The declared name.
        name: &'a str,
    },
    /// A `flags` value.
    Flags(FlagSet<'a>),
    /// The items of an `array` or `list` value.
    List(Vec<Value<'a>>),
}

impl<'a> Value<'a> {
    pub(crate) fn record(fields: impl ExactSizeIterator<Item = (&'a str, Value<'a>)>) -> Self {
        let mut values = Vec::with_capacity(fields.len().saturating_mul(2).saturating_add(1));
        values.push(Self::Null);
        for (name, value) in fields {
            values.extend([Self::Str(name), value]);
        }
        Self::List(values)
    }

    /// The named fields of a record in declaration order.
    ///
    /// A list of records is a list whose items each have named fields.
    pub fn record_fields(&self) -> Option<impl Iterator<Item = (&'a str, &Value<'a>)>> {
        let Self::List(values) = self else { return None };
        let [Self::Null, fields @ ..] = values.as_slice() else {
            return None;
        };
        let (pairs, rest) = fields.as_chunks::<2>();
        if !rest.is_empty() || pairs.iter().any(|[name, _]| !matches!(name, Self::Str(_))) {
            return None;
        }
        Some(pairs.iter().filter_map(|[name, value]| match name {
            Self::Str(name) => Some((*name, value)),
            _ => None,
        }))
    }
}
