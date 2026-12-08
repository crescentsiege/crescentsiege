# Table format (`table` assets)

Normative for `cs-formats` (ARCH-012). Implements spec 11 (TBL-001 to TBL-004, TBL-012, TBL-030 to TBL-032,
TBL-005 to TBL-007, TBL-014, TBL-040, TBL-041). Compiled table framing versions are **1** and **2**. Schema encoding versions are **1**, **2** and **3**.

Any change to the schema-file format, the schema encoding, the compiled layout or the public API of
`cs_formats::table` is a format change: it bumps the version and is recorded in
`crates/cs-formats/CHANGELOG.md`.

## 1. Schema model

A table has one schema: an ordered list of columns and a key consisting of one column or two to four ordered key parts (TBL-001, TBL-005).

| Type | Values | Stored as (compiled) |
|---|---|---|
| `bool` | true, false | 1 byte, 0 or 1 |
| `i8` `i16` `i32` `i64` | signed integers | 1, 2, 4, 8 bytes, two's complement |
| `u8` `u16` `u32` `u64` | unsigned integers | 1, 2, 4, 8 bytes |
| `f32` `f64` | finite floats only | IEEE 754 binary32 / binary64 |
| `string` | UTF-8, at most `max_len` bytes (default 255) | `u32` string-pool index |
| `text` | a string ID (STR-002) | `u32` string-pool index |
| `asset` | an asset ID (PKG-010), optionally restricted to `kinds` | `u32` string-pool index |
| `ref` | a key of table `table`, whose key type is `key_type` | the key: `u32`, `i32`, `u64`, or a `u32` pool index for `string` |
| `enum` | one of `values` (1 to 65,536 names) | `u16` index into `values` |
| `flags` | a set of `values` (1 to 64 names) | `u64`, bit *i* = `values[i]` |
| `array<T, N>` | exactly N items of scalar T (1 ≤ N ≤ 65,535) | N items, each as T |
| `list<T>` | 0 to `max_items` items of scalar T (default 64, at most 65,535) | items as T plus a `u32` offset array |
| `record` | 1 to 32 ordered, named fields | one slot per field per row, stored by field |
| `list<record>` | 0 to `max_items` records | row offsets into field storage |

A *scalar* type excludes arrays, lists and records. Item attributes (`min`, `max`, `max_len`, `values`,
`kinds`, `table`, `key_type`) of an `array` or `list` column apply to each item.

Rules checked when a schema is built (`Schema::new`, `Schema::from_toml`, `Schema::decode`):

- 1 to 1,024 columns; column names match `[a-z_][a-z0-9_]*`, at most 64 bytes, unique.
- A single key column has `key = true`. Its type is `u32`, `i32`, `u64`, `string`, or a `ref` stored as
  one of those types (TBL-004).
- A compound key uses top-level `key = ["group", "index", "active"]` and omits column-level key flags.
  It accepts the same types and `bool`. All key columns are required and have no default.
  Narrow integer key parts use a bounded `u32`.
- A multi-column reference lists two to four distinct scalar columns in target key order. Their stored
  types match the target key parts. A complete tuple must exist in the target table. Rows with any missing
  part are skipped.
- Record fields take the same type attributes and defaults as ordinary columns. A field can be a scalar,
  scalar array or scalar list. The parent column and its fields can be nullable.
- Each unique set contains one to four distinct non-key columns (TBL-007). Up to 1,024 sets are allowed.
  The compiler checks complete tuples after applying defaults. A tuple with a null column is skipped.
- `min`/`max` (TBL-003) only on integer and float types (or arrays/lists of them); inclusive; within the
  type's range; finite; `min ≤ max`. Integer bounds are TOML integers; float bounds may be integers or floats.
- `max_len` only on `string` (at most 16 MiB). `max_items` only on `list`. `values` is required for, and only
  allowed on, `enum` and `flags`; names match `[a-z0-9_]+`, at most 64 bytes, unique. `kinds` only on
  `asset`: kinds of PKG-050, unique. `table` is required for, and `key_type` (default `u32`) only allowed
  on, `ref`; `table` follows the asset-ID syntax (the table's asset ID without `tables/`).
- `nullable` (default false): the column accepts null. `default`: the value used when a source row omits
  the column (TBL-003). It must be a valid non-null value of the column. An omitted column with no default is
  null if the column is nullable and an error otherwise.

## 2. Schema files: `tables/<name>.schema.toml`

TOML. The required top-level key `column` is an array of tables, one per column in column order. An
optional top-level `unique = [["zone", "nation"]]` declares one or more unique sets. A column can also
declare a single-column set with `unique = true`. Use `[[ref]]` at the top level for each multi-column
reference, with `columns = ["group", "index", "active"]` and `table = "entries"`. Column keys:

| Key | Type | Applies to | Default |
|---|---|---|---|
| `name` | string | all (required) | |
| `type` | string: a type name, `array<T, N>` or `list<T>` | all (required) | |
| `key` | bool | single key column | false |
| `fields` | array of inline column definitions | `record`, `list<record>` | required |
| `unique` | bool | non-key columns | false |
| `nullable` | bool | all | false |
| `default` | a TOML value of the column's type | all but the key | none |
| `min`, `max` | integer or float | numbers | none |
| `max_len` | integer | `string` | 255 |
| `max_items` | integer | `list` | 64 |
| `values` | array of strings | `enum`, `flags` | required |
| `kinds` | array of strings | `asset` | any kind |
| `table` | string | `ref` | required |
| `key_type` | `"u32"`, `"i32"`, `"u64"` or `"string"` | `ref` | `"u32"` |

Any other key, at the top level or in a column, is an error naming the key. Defaults are written as source
values: numbers, strings, names for `enum`, an array of names for `flags`, arrays for `array` and `list`.

```toml
[[column]]
name = "id"
type = "u32"
key = true

[[column]]
name = "name"
type = "string"
max_len = 64

[[column]]
name = "class"
type = "enum"
values = ["warrior", "rogue", "mage", "priest"]

[[column]]
name = "drops"
type = "list<ref>"
table = "items"
max_items = 8
default = []

[[column]]
name = "icon"
type = "asset"
kinds = ["texture"]
nullable = true
```

## 3. Schema encoding and schema hash (TBL-012)

The schema hash is the BLAKE3 hash (32 bytes) of the schema's **normalised encoding**. The encoding depends
only on schema content, never on TOML formatting, key order, comments, inline-table versus `[[column]]`
syntax, or how a default or bound was spelled (`1` and `1.0` for a float column encode the same). Column order,
enum and flag name order (they define indices and bits) are content. `asset` kinds are a set: they are sorted
before encoding. A float bound of `-0.0` is encoded as `0.0`.

All integers are little-endian. `str` is a `u32` byte length followed by UTF-8 bytes.

```
magic            8 bytes  "CSSCHEMA"
version          u16      1 legacy, 2 adds unique sets, 3 adds compound keys, references and records
reserved         u16      0
column_count     u32
key_index        u32      index of the first key column
column_count times:
  name           str
  shape          u8       0 scalar, 1 array, 2 list
  shape_param    u32      0 (scalar), N (array), max_items (list)
  flags          u8       bit 0 nullable, bit 1 has default; other bits 0
  item type      (below)
  default        (only if flags bit 1) value encoding of the column, below
versions 2 and 3:
  set_count      u32
  set_count times:
    part_count   u8
    part_count times:
      name       str      name of a column in the set
version 3 only:
  key_part_count u8       zero for a single key, otherwise 2 to 4
  key_part_count times:
    column_index u32      in key order, starting with key_index
  reference_count u32
  reference_count times:
    table        str      target table name
    part_count   u8
    part_count times:
      name       str      referencing column in target key order
```

Set members and sets are sorted by name before encoding, and repeated sets are encoded once. Version 1
and version 2 schemas retain their encodings and hashes. References are sorted by ordered columns and
then target name, and repeated references are encoded once.

Item type: a `u8` type code, then the attributes of that type.

| Code | Type | Attributes |
|---|---|---|
| 0 | `bool` | none |
| 1 to 4 | `i8` `i16` `i32` `i64` | `u8` bounds (bit 0 min, bit 1 max), then each present bound as an 8-byte `i64` |
| 5 to 8 | `u8` `u16` `u32` `u64` | `u8` bounds, then each present bound as an 8-byte `u64` |
| 9, 10 | `f32`, `f64` | `u8` bounds, then each present bound as the 8-byte bits of an `f64` |
| 11 | `string` | `u32` max_len |
| 12 | `text` | none |
| 13 | `asset` | `u32` count, then that many `str` kinds (sorted) |
| 14 | `ref` | `str` table, `u8` key type (0 `u32`, 1 `i32`, 2 `u64`, 3 `string`) |
| 15 | `enum` | `u32` count, then that many `str` names |
| 16 | `flags` | `u32` count, then that many `str` names |
| 17 | `record` | `u8` field count, then ordinary column definitions in field order |

Value encoding of a default: a scalar is encoded by its item type: `bool` 1 byte (0/1); integers in their
own width; `f32` 4 bytes, `f64` 8 bytes; `string`, `text`, `asset` and string `ref` as `str`; integer
`ref`s in the key type's width; `enum` as `u16` index; `flags` as `u64` bits. An `array` default is N such
values. A `list` default is a `u32` count followed by the values. A record default encodes the
fields in declaration order. Each nullable field starts with a byte (0 present, 1 null), followed by
the field value when present. Omitted fields are resolved before encoding.

A decoder accepts an encoding only if it is exactly the normalised encoding of the schema it describes
(`Schema::decode` re-encodes and compares), so equal schemas always have equal bytes and equal hashes.

## 4. Compiled table layout (TBL-030)

Version 1 supports schema encodings 1 and 2 and retains the original bytes. Version 2 is used with
schema encoding 3.

All integers are little-endian. Offsets are absolute byte offsets from the start of the table. Every
section starts at a multiple of 8; padding bytes are 0. A table is at most 2^32 − 1 bytes (and, by default,
at most 256 MiB when read, PKG-073).

```
header                 80 bytes
column directory       the schema encoding (section 3), then padding
column table           24 bytes per storage column, then padding
string pool            then padding
per storage column, in order:  null bitmap (nullable columns), padding,
                       list offsets (list columns), padding,
                       data, padding
```

Header:

| Offset | Size | Field |
|---|---|---|
| 0 | 8 | magic `"CSTABLE\0"` (43 53 54 41 42 4C 45 00) |
| 8 | 2 | format version, 1 or 2 |
| 10 | 2 | reserved, 0 |
| 12 | 4 | row count |
| 16 | 4 | column count |
| 20 | 4 | first key column index |
| 24 | 32 | schema hash (BLAKE3 of the column directory) |
| 56 | 4 | column directory offset |
| 60 | 4 | column directory length |
| 64 | 4 | column table offset |
| 68 | 4 | string pool offset |
| 72 | 4 | string pool length |
| 76 | 4 | total table length (must equal the input length) |

The storage columns are the schema columns, followed by the fields of each record column in schema
and field order. The column table has one entry per storage column, each with six `u32`s: null bitmap offset and length, list
offsets offset and length, data offset and length. Absent sections have offset 0 and length 0.

String pool: `u32` count *n* (≥ 1), then *n* + 1 `u32` offsets relative to the start of the pool bytes, then
the pool bytes. String *i* is `bytes[off[i]..off[i+1]]`. `off[0] = 0`, `off[n]` = length of the pool bytes.
Strings are valid UTF-8, unique and sorted by byte order; string 0 is always the empty string. Every
`string`, `text`, `asset` and string-`ref` value of the table, items included, is one pool entry
(deduplicated).

Rows are sorted lexicographically by key parts (integers numerically, false before true, strings by bytes).
Keys are unique. Storage is by
column (TBL-030):

- **Null bitmap** (nullable columns only): ⌈rows / 8⌉ bytes; bit *r* mod 8 of byte *r* / 8 is 1 when row *r*
  is null. Unused high bits of the last byte are 0.
- **List offsets** (list columns only): rows + 1 `u32` item offsets; row *r* holds items
  `off[r]..off[r+1]`. `off[0] = 0`, non-decreasing, each row at most `max_items`.
- **Data**: scalar columns hold one value per row; arrays hold N values per row, row after row; lists hold
  all items of all rows, row after row. Value widths are in the table of section 1.
- A null cell stores all-zero bytes for a scalar or array and no items for a list.
- **Records** have no parent data bytes. A plain record's child columns use the table row count. A
  list of records uses its row offsets to index child columns, whose length is the final offset.
  A list field has its own offsets over the records. Each field uses the ordinary column layout and
  shares the table string pool. Fields under a null plain record store the null representation.

### Reader validation

`Table::from_bytes` (and `validate`) check everything before any access, so later access is infallible and
never panics (ARCH-121):

- input size limit (checked first, before parsing), magic, version, reserved fields, total length equal to
  the input length (truncated and trailing input are refused);
- the column directory decodes to a valid schema in normalised form, its hash equals the header hash, and
  the header's column count and key index match it; optionally, the hash equals the schema the caller
  expects (TBL-012: `Table::from_bytes_expecting`, `ReadOptions::expected_schema`);
- every offset and length lies inside the input, and every section has exactly the size the row count and
  types imply (checked arithmetic throughout);
- string pool structure, UTF-8, order and uniqueness;
- every non-null value: `bool` 0 or 1; integer and float bounds; floats finite; pool indices in range;
  `string` lengths; `text` and `asset` syntax; `enum` indices; `flags` bits within the declared names;
  list item counts; null cells empty;
- keys strictly increasing.

## 5. Builder and determinism (TBL-022, TBL-032)

`TableBuilder` takes rows as column-name/value maps (`RowInput`) with an opaque, caller-supplied source
location per row and optionally per cell. It applies defaults and nullability and checks types, ranges,
string lengths, item counts, enum and flag names, text and asset ID syntax and key uniqueness. Errors
(`RowError`) carry the row's push index, the row and cell locations, the column and the error kind; all
errors are collected, not only the first.

`ref` values are checked through a `RefResolver` hook (a trait, or a closure
`Fn(&str, KeyRef) -> Lookup`): `Found` passes, `Missing` is an error, `Unknown` is returned to the caller
in `BuiltTable::unchecked`. A builder given its own table name (`with_name`) checks references to itself
against its own rows. The resolver can also report asset kinds (`asset_kind`), which checks the `kinds`
restriction of `asset` columns.

The output is a pure function of the schema and the set of rows: rows are sorted by key, the pool is sorted,
padding is zero, and nothing depends on input order, hash-map order, time or platform. Building the same
rows twice, in any order, gives identical bytes.

## 6. Access (TBL-040, TBL-041)

- Lookup by key: `Table::find` / `Table::get`, a binary search over the key column (no index is built at
  load). Integer keys convert to the table's key type when they fit.
- Compound lookup uses `Table::find_tuple` for all parts or `Table::find_prefix` for the contiguous row
  range sharing leading parts. `RowRef::key` returns the ordered tuple for a compound row.
- By name (scripts, UI): `RowRef::get(name)` / `Table::value_by_name` return a dynamic `Value`. Use `Value::record_fields` to iterate the named fields of a record, or to
  inspect each record in a list of records. Use `InputValue::record` to build a named record.
- Typed (engine code): `Table::column::<C>(name)` binds a column once, checking type and nullability; cell
  types are `bool`, the integer and float types, `Str`, `EnumIndex`, `FlagBits`, `Elems<T>` and
  `Nullable<C>`. The `typed_table!` macro binds a whole Rust struct to a table at load.
- Tables are immutable: there is no mutating API.

Performance (TBL-031, T-TBL-03): measured by `crates/cs-formats/tests/perf.rs` (release mode, ignored by
default). Reference hardware is not defined yet, so its numbers are provisional.
