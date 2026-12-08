//! Typed column access for engine code (TBL-040).
//!
//! A column is bound once, by name, to a Rust-side cell type; binding checks the column's type and
//! nullability, after which reads are infallible. [`typed_table!`](crate::typed_table) binds a whole struct
//! to a table this way.
//!
//! Cell types:
//!
//! | Cell type | Columns | Reads as |
//! |---|---|---|
//! | `bool`, `i8` … `u64`, `f32`, `f64` | that type (and `ref` with that key type) | the value |
//! | [`Str`] | `string`, `text`, `asset`, string `ref` | `&str` |
//! | [`EnumIndex`] | `enum` | `u16` index |
//! | [`FlagBits`] | `flags` | `u64` bits |
//! | [`Elems<T>`] | `array<T, N>`, `list<T>` | [`ElemsView`] |
//! | [`Nullable<C>`] | a nullable column of cell type `C` | `Option<…>` |

use std::fmt;
use std::marker::PhantomData;

use super::read::Table;
use super::schema::{ColumnDef, ColumnType, FloatType, IntType, KeyType, ScalarType};

/// Why a column could not be bound to a cell type.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum BindError {
    /// The table has no such column.
    #[error("table has no column `{0}`")]
    NoColumn(String),
    /// The column's type does not match.
    #[error("column `{column}` has type `{found}`, expected {expected}")]
    WrongType {
        /// The column.
        column: String,
        /// The cell type asked for.
        expected: &'static str,
        /// The column's type.
        found: String,
    },
    /// A nullable column bound without [`Nullable`], or the reverse.
    #[error("column `{column}` is {}nullable; bind it {}", if *nullable { "" } else { "not " }, if *nullable { "with Nullable<_>" } else { "without Nullable<_>" })]
    Nullability {
        /// The column.
        column: String,
        /// Whether the column is nullable.
        nullable: bool,
    },
}

/// A scalar item type: the type of a scalar column or of the items of an `array`/`list` column.
pub trait ItemKind {
    /// What a read returns.
    type Out<'t>;
    /// Describes the accepted column types, for errors.
    const EXPECTED: &'static str;
    /// Whether this item type reads values of `ty`.
    fn accepts(ty: &ScalarType) -> bool;
    /// Reads one item from its stored bytes.
    fn read<'t>(table: &'t Table, bytes: &[u8]) -> Self::Out<'t>;
}

/// A non-null cell type.
pub trait CellKind {
    /// What a read returns.
    type Out<'t>;
    /// Describes the accepted column types, for errors.
    const EXPECTED: &'static str;
    /// Whether this cell type reads columns of `ty`.
    fn accepts(ty: &ColumnType) -> bool;
    /// Reads a cell.
    fn read(table: &Table, column: usize, row: usize) -> Self::Out<'_>;
}

/// A cell type a column can be bound to: a [`CellKind`] (non-nullable columns) or [`Nullable`] of one.
pub trait Bindable {
    /// What a read returns.
    type Out<'t>;
    /// Checks that the column fits.
    ///
    /// # Errors
    /// Why it does not.
    fn check(column: &ColumnDef) -> Result<(), BindError>;
    /// Reads a cell.
    fn read(table: &Table, column: usize, row: usize) -> Self::Out<'_>;
}

fn le<const N: usize>(b: &[u8]) -> [u8; N] {
    b.get(..N).and_then(|s| s.try_into().ok()).unwrap_or([0; N])
}

macro_rules! int_item {
    ($t:ty, $int:ident $(, $key:ident)?) => {
        impl ItemKind for $t {
            type Out<'t> = $t;
            const EXPECTED: &'static str = stringify!($t);
            fn accepts(ty: &ScalarType) -> bool {
                match ty {
                    ScalarType::Int { ty: IntType::$int, .. } => true,
                    $( ScalarType::Ref { key_type: KeyType::$key, .. } => true, )?
                    _ => false,
                }
            }
            fn read(_: &Table, bytes: &[u8]) -> $t {
                <$t>::from_le_bytes(le(bytes))
            }
        }
    };
}

int_item!(i8, I8);
int_item!(i16, I16);
int_item!(i32, I32, I32);
int_item!(i64, I64);
int_item!(u8, U8);
int_item!(u16, U16);
int_item!(u32, U32, U32);
int_item!(u64, U64, U64);

impl ItemKind for bool {
    type Out<'t> = bool;
    const EXPECTED: &'static str = "bool";
    fn accepts(ty: &ScalarType) -> bool {
        matches!(ty, ScalarType::Bool)
    }
    fn read(_: &Table, bytes: &[u8]) -> bool {
        bytes.first().is_some_and(|b| *b != 0)
    }
}

impl ItemKind for f32 {
    type Out<'t> = f32;
    const EXPECTED: &'static str = "f32";
    fn accepts(ty: &ScalarType) -> bool {
        matches!(
            ty,
            ScalarType::Float {
                ty: FloatType::F32,
                ..
            }
        )
    }
    fn read(_: &Table, bytes: &[u8]) -> f32 {
        f32::from_le_bytes(le(bytes))
    }
}

impl ItemKind for f64 {
    type Out<'t> = f64;
    const EXPECTED: &'static str = "f64";
    fn accepts(ty: &ScalarType) -> bool {
        matches!(
            ty,
            ScalarType::Float {
                ty: FloatType::F64,
                ..
            }
        )
    }
    fn read(_: &Table, bytes: &[u8]) -> f64 {
        f64::from_le_bytes(le(bytes))
    }
}

/// Cell type for `string`, `text`, `asset` and string-keyed `ref` columns; reads as `&str`.
#[derive(Debug, Clone, Copy)]
pub struct Str;

impl ItemKind for Str {
    type Out<'t> = &'t str;
    const EXPECTED: &'static str = "string, text, asset or string ref";
    fn accepts(ty: &ScalarType) -> bool {
        ty.is_pooled()
    }
    fn read<'t>(table: &'t Table, bytes: &[u8]) -> &'t str {
        table.pool_str(u32::from_le_bytes(le(bytes)))
    }
}

/// Cell type for `enum` columns; reads as the `u16` index into the declared names.
#[derive(Debug, Clone, Copy)]
pub struct EnumIndex;

impl ItemKind for EnumIndex {
    type Out<'t> = u16;
    const EXPECTED: &'static str = "enum";
    fn accepts(ty: &ScalarType) -> bool {
        matches!(ty, ScalarType::Enum { .. })
    }
    fn read(_: &Table, bytes: &[u8]) -> u16 {
        u16::from_le_bytes(le(bytes))
    }
}

/// Cell type for `flags` columns; reads as the `u64` bits.
#[derive(Debug, Clone, Copy)]
pub struct FlagBits;

impl ItemKind for FlagBits {
    type Out<'t> = u64;
    const EXPECTED: &'static str = "flags";
    fn accepts(ty: &ScalarType) -> bool {
        matches!(ty, ScalarType::Flags { .. })
    }
    fn read(_: &Table, bytes: &[u8]) -> u64 {
        u64::from_le_bytes(le(bytes))
    }
}

impl<T: ItemKind> CellKind for T {
    type Out<'t> = T::Out<'t>;
    const EXPECTED: &'static str = T::EXPECTED;
    fn accepts(ty: &ColumnType) -> bool {
        matches!(ty, ColumnType::Scalar(t) if T::accepts(t))
    }
    fn read(table: &Table, column: usize, row: usize) -> Self::Out<'_> {
        T::read(table, table.item_bytes(column, row))
    }
}

/// Cell type for `array<T, N>` and `list<T>` columns; reads as an [`ElemsView`].
#[derive(Debug, Clone, Copy)]
pub struct Elems<T>(PhantomData<fn() -> T>);

impl<T: ItemKind> CellKind for Elems<T> {
    type Out<'t> = ElemsView<'t, T>;
    const EXPECTED: &'static str = "array or list";
    fn accepts(ty: &ColumnType) -> bool {
        matches!(ty, ColumnType::Array { item, .. } | ColumnType::List { item, .. } if T::accepts(item))
    }
    fn read(table: &Table, column: usize, row: usize) -> ElemsView<'_, T> {
        let width = table
            .schema()
            .columns()
            .get(column)
            .map_or(1, |c| c.ty.item().width().max(1));
        ElemsView {
            table,
            bytes: table.item_bytes(column, row),
            width,
            _t: PhantomData,
        }
    }
}

/// The items of one `array` or `list` cell.
pub struct ElemsView<'t, T> {
    table: &'t Table,
    bytes: &'t [u8],
    width: usize,
    _t: PhantomData<fn() -> T>,
}

impl<T> Clone for ElemsView<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for ElemsView<'_, T> {}

impl<T> fmt::Debug for ElemsView<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ElemsView")
            .field("len", &(self.bytes.len() / self.width))
            .finish()
    }
}

impl<'t, T: ItemKind> ElemsView<'t, T> {
    /// Number of items.
    #[must_use]
    pub fn len(&self) -> usize {
        self.bytes.len() / self.width
    }

    /// Whether there are no items.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// The item at `i`.
    #[must_use]
    pub fn get(&self, i: usize) -> Option<T::Out<'t>> {
        let start = i.checked_mul(self.width)?;
        let b = self.bytes.get(start..start.checked_add(self.width)?)?;
        Some(T::read(self.table, b))
    }

    /// The items in order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = T::Out<'t>> + 't {
        let table = self.table;
        self.bytes
            .chunks_exact(self.width)
            .map(move |b| T::read(table, b))
    }
}

/// Cell type for nullable columns: reads `None` for null.
#[derive(Debug, Clone, Copy)]
pub struct Nullable<C>(PhantomData<fn() -> C>);

impl<C: CellKind> Bindable for C {
    type Out<'t> = C::Out<'t>;
    fn check(column: &ColumnDef) -> Result<(), BindError> {
        if !C::accepts(&column.ty) {
            return Err(BindError::WrongType {
                column: column.name.clone(),
                expected: C::EXPECTED,
                found: column.ty.to_string(),
            });
        }
        if column.nullable {
            return Err(BindError::Nullability {
                column: column.name.clone(),
                nullable: true,
            });
        }
        Ok(())
    }
    fn read(table: &Table, column: usize, row: usize) -> Self::Out<'_> {
        C::read(table, column, row)
    }
}

impl<C: CellKind> Bindable for Nullable<C> {
    type Out<'t> = Option<C::Out<'t>>;
    fn check(column: &ColumnDef) -> Result<(), BindError> {
        if !C::accepts(&column.ty) {
            return Err(BindError::WrongType {
                column: column.name.clone(),
                expected: C::EXPECTED,
                found: column.ty.to_string(),
            });
        }
        if !column.nullable {
            return Err(BindError::Nullability {
                column: column.name.clone(),
                nullable: false,
            });
        }
        Ok(())
    }
    fn read(table: &Table, column: usize, row: usize) -> Self::Out<'_> {
        if table.is_null(column, row) {
            None
        } else {
            Some(C::read(table, column, row))
        }
    }
}

/// A column bound to a cell type, borrowed from its table.
pub struct TypedColumn<'t, C> {
    table: &'t Table,
    column: usize,
    _c: PhantomData<fn() -> C>,
}

impl<C> fmt::Debug for TypedColumn<'_, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TypedColumn")
            .field("column", &self.column)
            .finish_non_exhaustive()
    }
}

impl<C> Clone for TypedColumn<'_, C> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<C> Copy for TypedColumn<'_, C> {}

impl<'t, C: Bindable> TypedColumn<'t, C> {
    /// The cell at `row`; `None` when `row` is out of range.
    #[must_use]
    pub fn get(&self, row: usize) -> Option<C::Out<'t>> {
        (row < self.table.len()).then(|| C::read(self.table, self.column, row))
    }

    /// Every cell in row (key) order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = C::Out<'t>> + 't {
        let (table, column) = (self.table, self.column);
        (0..table.len()).map(move |row| C::read(table, column, row))
    }
}

/// A column bound to a cell type, kept apart from its table (for structs that own the table, like the ones
/// [`typed_table!`](crate::typed_table) generates).
pub struct ColumnHandle<C> {
    column: usize,
    _c: PhantomData<fn() -> C>,
}

impl<C> fmt::Debug for ColumnHandle<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ColumnHandle")
            .field("column", &self.column)
            .finish()
    }
}

impl<C> Clone for ColumnHandle<C> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<C> Copy for ColumnHandle<C> {}

impl<C: Bindable> ColumnHandle<C> {
    /// Reads the cell at `row` of `table`, which must be the table the handle was bound on. Out-of-range
    /// rows read as zero values; they never panic.
    pub fn read<'t>(&self, table: &'t Table, row: usize) -> C::Out<'t> {
        C::read(table, self.column, row)
    }
}

impl Table {
    /// Binds a column by name to a cell type (TBL-040).
    ///
    /// # Errors
    /// No such column, or its type or nullability does not match.
    pub fn column<C: Bindable>(&self, name: &str) -> Result<TypedColumn<'_, C>, BindError> {
        let h = self.handle::<C>(name)?;
        Ok(TypedColumn {
            table: self,
            column: h.column,
            _c: PhantomData,
        })
    }

    /// Binds a column by name to a cell type, returning a handle that does not borrow the table.
    ///
    /// # Errors
    /// No such column, or its type or nullability does not match.
    pub fn handle<C: Bindable>(&self, name: &str) -> Result<ColumnHandle<C>, BindError> {
        let column = self
            .schema()
            .column_index(name)
            .ok_or_else(|| BindError::NoColumn(name.to_owned()))?;
        let def = self
            .schema()
            .columns()
            .get(column)
            .ok_or_else(|| BindError::NoColumn(name.to_owned()))?;
        C::check(def)?;
        Ok(ColumnHandle {
            column,
            _c: PhantomData,
        })
    }
}

/// Declares a typed view of a table for engine code (TBL-040): a struct that owns a [`Table`] and binds
/// named columns once, at load, plus a row struct with one typed field per column.
///
/// ```
/// use cs_formats::table::{Str, Nullable, Elems, EnumIndex};
/// cs_formats::typed_table! {
///     /// Items, as the engine sees them.
///     pub struct Items => Item {
///         id: u32 = "id",
///         name: Str = "name",
///         price: Nullable<u32> = "price",
///         tags: Elems<EnumIndex> = "tags",
///     }
/// }
/// ```
///
/// generates `Items::bind(table) -> Result<Items, BindError>`, `Items::get(key) -> Option<Item<'_>>`,
/// `Items::row(index)`, `Items::iter()`, `Items::len()` and `Items::table()`, and
/// `pub struct Item<'t> { pub id: u32, pub name: &'t str, pub price: Option<u32>, pub tags: ElemsView<'t, EnumIndex> }`.
/// Columns the struct does not name (for example ones a profile adds) are ignored.
#[macro_export]
macro_rules! typed_table {
    (
        $(#[$meta:meta])*
        $vis:vis struct $name:ident => $row:ident {
            $( $(#[$fmeta:meta])* $field:ident : $cell:ty = $col:literal ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug)]
        $vis struct $name {
            table: $crate::table::Table,
            $( $field: $crate::table::ColumnHandle<$cell>, )+
        }

        #[doc = concat!("One row of [`", stringify!($name), "`].")]
        #[derive(Debug, Clone, Copy)]
        $vis struct $row<'t> {
            $( $(#[$fmeta])* pub $field: <$cell as $crate::table::Bindable>::Out<'t>, )+
            #[doc(hidden)]
            pub _table: ::core::marker::PhantomData<&'t $crate::table::Table>,
        }

        #[allow(dead_code)]
        impl $name {
            /// Binds the columns, checking each one's type and nullability once.
            ///
            /// # Errors
            /// A missing column or a type or nullability mismatch.
            pub fn bind(table: $crate::table::Table) -> ::core::result::Result<Self, $crate::table::BindError> {
                Ok(Self {
                    $( $field: table.handle::<$cell>($col)?, )+
                    table,
                })
            }

            /// The underlying table, for by-name access to other columns.
            pub fn table(&self) -> &$crate::table::Table {
                &self.table
            }

            /// Number of rows.
            pub fn len(&self) -> usize {
                self.table.len()
            }

            /// Whether the table has no rows.
            pub fn is_empty(&self) -> bool {
                self.table.is_empty()
            }

            /// The row at `index` (rows are in key order).
            pub fn row(&self, index: usize) -> ::core::option::Option<$row<'_>> {
                (index < self.table.len()).then(|| self.read_row(index))
            }

            /// The row with `key`.
            pub fn get<'k>(&self, key: impl ::core::convert::Into<$crate::table::KeyRef<'k>>)
                -> ::core::option::Option<$row<'_>>
            {
                self.table.find(key).map(|index| self.read_row(index))
            }

            /// All rows in key order.
            pub fn iter(&self) -> impl ::core::iter::Iterator<Item = $row<'_>> + '_ {
                (0..self.table.len()).map(move |index| self.read_row(index))
            }

            fn read_row(&self, index: usize) -> $row<'_> {
                $row {
                    $( $field: self.$field.read(&self.table, index), )+
                    _table: ::core::marker::PhantomData,
                }
            }
        }
    };
}
