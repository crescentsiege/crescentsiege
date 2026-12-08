# Table sources (`tables/<name>.toml`, `tables/<name>.csv`)

Normative for `cs_formats::table::source` (ARCH-012). Implements spec 11 §3 (TBL-020 to TBL-022) on top of
the schema files and compiled form of [table.md](table.md).

Authors write a table as `tables/<name>.toml` or `tables/<name>.csv`, next to its schema
`tables/<name>.schema.toml`. Both forms go through the same row checks (`TableBuilder`), so the same rows
give byte-identical compiled tables whichever form, row order or line endings they use (TBL-032).

## 1. Entry points

- `compile(schema_file, schema_bytes, source_file, source_bytes, resolver, options)`: reads the schema and
  the source (form chosen by extension: `.toml` or `.csv`) and returns a `CompiledSource` (the compiled
  bytes, row count, schema hash and the references the resolver could not check) or **every** error found,
  sorted by position.
- `compile_with_schema` / `compile_format`: the same with an already-read `Schema` (and, for
  `compile_format`, an explicit `SourceFormat`). `read_schema` reads a schema file with the same checks.
- `SourceOptions::max_bytes` (default 256 MiB, as for compiled tables) bounds the schema and source size;
  larger files are refused before parsing. `SourceOptions::table_name` names the table for self references
  (default: the source path after the last `tables/`, without extension: `tables/zones/a.csv` is `zones/a`).

Both files must be UTF-8 without NUL bytes. A CSV source must not start with a byte-order mark (TBL-021).

## 2. Errors (TBL-022)

Each error has the file (as the caller named it), a 1-based line, a 1-based column counted in characters
(Unicode scalar values) from the start of the line, the table column concerned when there is one, and a
message. Its text form is

```
tables/items.csv:14:9: column "price": -5 is out of range (0 to 4294967295)
```

The column part is left out when no table column is concerned, and the position when the problem has none
(for example a schema check such as an unknown schema key).

Positions point at:

| Problem | TOML | CSV |
|---|---|---|
| unknown column | the key | the header cell (reported once) |
| missing required value | the row's `[[row]]` header | the empty cell (or the row's first cell if the column is absent) |
| wrong type, out of range, string over its limit, bad item, unknown name | the value | the cell |
| duplicate key | the key value of the later row; the message names the first row's position | the key cell |
| `ref` to a missing key, asset of a wrong kind or missing | the value | the cell |
| syntax (invalid TOML, malformed CSV) | where the parser stopped | the offending character |

References, including multi-column references, to tables the resolver cannot see (and assets it cannot see) are not errors: they are returned
in `CompiledSource::unchecked` with their file, line and column, for a later release-wide check. References
to the table itself are checked against its own rows.

## 3. TOML form (TBL-020)

One `[[row]]` table per row; keys are column names. No other top-level key is allowed.

```toml
[[row]]
id = 1
name = "Sword"
class = "warrior"
tags = ["rare", "bound"]
pos = [1, -2, 3]
drops = []
```

Values use TOML's own types: integers for integer and integer-keyed `ref` columns (integers beyond the
`i64` range of TOML, up to the `u64` range, are accepted), integers or floats for float columns, booleans,
strings for `string`, `text`, `asset`, `enum` and string `ref` columns, arrays for `array` and `list`
columns, an array of names for `flags`. A column the row leaves out takes its default, or null when
nullable. Records are TOML tables and lists of records are arrays of tables. For example, write
`options = { note = "ready" }` or `rewards = [{ count = 2 }]`. An omitted field takes its default or null
when nullable. Dates and times are invalid cell values.

## 4. CSV form (TBL-021)

UTF-8 without a byte-order mark, RFC 4180:

- The first record is the header: the column names, each once, all known to the schema. Columns not named
  in the header take their default (or null).
- Records end with LF or CRLF. Blank lines are ignored. A final line ending is optional.
- Fields are separated by `,`. A field containing `,`, `"`, CR or LF is quoted with `"`, and a `"` inside
  it is doubled (`"a ""b"", c"`). A quote inside an unquoted field, text after a closing quote, an
  unterminated quoted field and a bare CR outside quotes are errors.
- Every record has exactly as many cells as the header.
- Cells are taken as written: no spaces are trimmed.
- A record uses one column per field with a `column.field` header. If all its cells are omitted or
  unquoted and empty, the record takes its default or null when nullable. A quoted empty field is explicit.
- A schema with `list<record>` requires TOML. CSV compilation reports the column name.

Cell values, by column type:

| Type | Cell text |
|---|---|
| `bool` | `true` or `false` |
| integers, integer `ref` | decimal, optional `+` or `-` sign (`-5`, `+7`, `42`) |
| `f32`, `f64` | Rust float syntax (`1.5`, `-2`, `1e-3`); `inf` and `nan` parse and are then rejected as not finite |
| `string`, `text`, `asset`, `enum`, string `ref` | the text |
| `flags` | names separated by `\|` (`rare\|bound`) |
| `array<T, N>`, `list<T>` | items separated by `;`, each written as for T (`1;-2;3`, `rare\|bound;rare`) |

Empty cells:

- An **unquoted empty cell** means "not given": the column's default, or null when nullable, and otherwise
  a "missing required value" error at that cell.
- A **quoted empty cell** `""` is an explicit empty value: the empty string for `string`, `text`, `asset`,
  `enum` and string `ref` columns (the last four then reject it as an invalid ID or name), the empty set for
  `flags`, and the empty list for `array` and `list` columns. For number and `bool` columns it is an error.

Item escapes: inside `array` and `list` cells only, `\;` is a literal `;` and `\\` a literal `\`; any other
`\` is an error. So `a\;b;c\\d;` is the three items `a;b`, `c\d` and the empty string. Scalar cells take
`;`, `|` and `\` literally. `|` cannot occur in a flag name (names are `[a-z0-9_]+`), so it needs no
escape. One limit remains: a list whose only item is the empty string cannot be written in CSV (`""` is
the empty list); write it in TOML.

## Quest, clan and war tables

These tables have engine schemas. The filenames under `crates/cs-profile/src/engine/c6/` match the
table names under `tables/`.

| Role | Tables |
|---|---|
| Both | `quests`, `quest_steps`, `clan_duties`, `clan_tiers`, `hostility_areas`, `war_objectives`, `clan_cloaks` |
| Server | `quest_scripts`, `schedules`, `rankings`, `nation_homes`, `clan_cloak_prices`, `war_waves` |

Use TOML for `quest_steps`. Its compound key is `(quest, step, variant)` and its `needs`, `kills` and
`rewards` columns are bounded lists of records. The compiled table uses version 2. Item-kind needs
and rewards must resolve as full item numbers using `items.variant_divisor` and `items.missing_variant`.
For example:

```toml
[[row]]
quest = 1
step = 1
variant = 0
needs = [{ kind = "money", count = 10, consume = false }]
rewards = [{ kind = "experience", count = 20 }]
```
