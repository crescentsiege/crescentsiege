# Profile format (profile API 3.0)

Normative for `cs-profile` (ARCH-012). Implements 02-architecture §5.1 (ARCH-040 to ARCH-043) and 11-tables §2
(TBL-010 to TBL-012). Current profile API version is **3.0** (`cs_profile::PROFILE_API`).

A **profile** is the data that makes the engine a particular game. It lives in a content package under the asset
IDs `profile/...` (PKG-033); it is never compiled into the engine. The engine itself ships no profile values,
only the schema and its neutral defaults (ARCH-041).

Any change to the file layout below, to the meaning of an entry or to the public API of `cs_profile` is a format
change: it is recorded in `crates/cs-profile/CHANGELOG.md` and, for profile files, bumps the profile API version
(section 2).

## 1. Layout

All paths are asset IDs (PKG-010: lowercase `[a-z0-9_.-]` segments joined by `/`).

| Asset ID | Part | Required |
|---|---|---|
| `profile/profile.toml` | manifest (section 3) | yes |
| `profile/<group>.toml` | value file: the constants, switches and bindings whose names start with `<group>.` (section 5), including the item settings exception below | no |
| `profile/entities/entities.toml` | the `entities` value group (section 10) | no |
| `profile/skills.toml` | shared skill settings (SKS-120), client skill and hotkey options and control bindings (SKC-100) | no |
| `profile/ui/items.toml` | client item-window keys and control bindings (IWN-100) | no |
| `profile/entities/bindings.toml` | ordered animation bindings (section 10) | no |
| `profile/tables/<name>.schema.toml` | table schema file: adds table `<name>` or extends the engine table `<name>` (section 6) | no |
| `profile/rules/**/*.luau` | rule scripts (ARCH-050 to ARCH-055, section 8) | no |
| `tables/<name>.cstbl` | compiled table `<name>` (`docs/formats/table.md`), checked against the effective schema (section 6) | no |

`<group>` matches `[a-z][a-z0-9_]*` and is not `profile`, `rules` or `tables`. `<name>` follows the table-name
syntax of `docs/formats/table.md` (an asset-ID path, so it may contain `/`).

Every file under `profile/` must be one of the above. Any other file (`profile/notes.txt`,
`profile/movement/x.toml`, `profile/tables/x.csv`) is an error naming the file. Value files and table schema
files must be listed in the manifest's `[parts]`; an unlisted file and a listed file that is missing are both
errors. The animation bindings and item UI documents are recognized by asset ID. Under `profile/rules/`, the loader checks files ending in `.luau`.

Each manifest, value file and table schema file is UTF-8 TOML of at most 1 MiB (`cs_profile::MAX_FILE_BYTES`).

## 2. Profile API version (ARCH-043)

The profile API version is `major.minor`: two decimal numbers without signs or leading zeros, such as `"1.0"`.

- **major** changes when an engine change can break an existing profile: an entry, value file, table column or
  rule removed or renamed, a type or range narrowed, a meaning changed, a column added to an engine table
  (because a profile that extends that table must restate it, section 6).
- **minor** changes for compatible additions: new entries with defaults, new switches, new engine tables.

An engine implementing `M.m` loads a profile that targets `M.n` with `n ≤ m`. It refuses a profile of another
major version, and a profile of its major version with a newer minor version, with a message naming
`profile/profile.toml`, the key `profile_api`, the profile's version and the engine's version. The check comes
first: a refused profile gets that one message, and none of its other files are read.

**Package manifests.** The package manifest's `profile_api` field (PKG-031, `docs/formats/package-manifest.md`)
is an integer: it is the profile API **major** version of the profile the package carries.
`ApiVersion::check_package_major` checks it.

## 3. Manifest: `profile/profile.toml`

```toml
name = "example"            # required: [a-z0-9][a-z0-9_-]*, at most 64 bytes
version = "1.4.0"           # required: Semantic Versioning 2.0
profile_api = "3.0"          # required: the profile API version targeted (section 2)

[parts]                     # optional; each list defaults to empty
values = ["camera", "movement"]   # value files profile/<group>.toml
tables = ["items", "mounts"]      # table schema files profile/tables/<name>.schema.toml
rules = ["derive_stats"]          # optional rule names (section 8)
```

Any other key, at the top level or in `[parts]`, is an error naming the key. List items must be valid names and
unique. The name is for display and logs only: engine code never branches on it (ARCH-042).

A manifest with only `name`, `version` and `profile_api` is a complete, valid profile: every entry takes its
default and the engine tables are used as declared (ARCH-041).

## 4. Schema entries (ARCH-040, ARCH-042)

The engine declares everything a profile can set in a registry (`cs_profile::ProfileSchema`). Each **entry** has:

- a **name**: two or more `.`-separated segments `[a-z][a-z0-9_]*` (each at most 64 bytes, the name at most 128
  bytes), such as `movement.walk_speed` or `camera.follow.lag`. The first segment is the **group**: it names the
  value file. No name is a prefix of another (`a.b` and `a.b.c` cannot both exist);
- a **kind**: `constant` (a tuning value), `switch` (turns an engine behaviour on or off or picks one of several;
  `bool` or `enum` only) or `binding` (which layout a screen uses, which animation an action plays). The kind is
  documentation; all kinds load the same way;
- a **type with its range** (below);
- a **neutral default**, valid for the type, used when the profile does not set the entry;
- a **description**: one non-empty line of at most 200 bytes.

| Type | Range | Written in a value file as |
|---|---|---|
| `bool` | | `true`, `false` |
| `int` | inclusive `min..=max` (64-bit signed) | a TOML integer |
| `float` | inclusive `min..=max`, finite | a TOML float or integer (an integer must be exactly representable); `nan` and `inf` are refused |
| `string` | at most `max_len` bytes of UTF-8 (1 to 65,536) | a TOML string |
| `enum` | one of 1 to 1,024 declared lowercase symbols or dot-separated names | a TOML string |
| `string ID` | STR-002 syntax | a TOML string such as `"hud.chat.line"` |
| `symbol` | one or more `[a-z0-9_]` bytes up to the entry's limit | a TOML string |
| `asset ID` | PKG-010 syntax | a TOML string, such as `"ui/layouts/inventory.layout"` |
| `duration` | inclusive `min..=max` | a TOML string: a decimal number and a unit `ms`, `s`, `m` (minutes) or `h`, such as `"250ms"`, `"1.5s"`, `"2m"`. No sign, exponent or spaces; a whole number of nanoseconds; at most 2^64 − 1 ns |
| `list` | `min_items..=max_items` items (at most 65,535) of a declared type, each checked against that type | a TOML array |
| `record` | declared fields, each with its own type and range. Optional fields may be omitted | a TOML table, including an inline table or an array-of-tables item |
| `map` | table keys and values checked against the declared types, with a maximum entry count | a TOML table |
| `optional` | omitted or valid for the declared type | omit the key or write `""` to unset it explicitly |
| `one of` | any of the declared types | a TOML value matching one of the types |

Engine crates register entries at start-up: each exports a `cs_profile::Registrar`
(`fn(&mut ProfileSchema) -> Result<(), RegisterError>`) and the program assembling the engine passes them, in a
fixed order, to `ProfileSchema::from_registrars`. When a profile needs behaviour the engine cannot express, the
engine gains a general feature with a registered switch or parameter (ARCH-042); there are no profile-specific
code paths.

`ProfileSchema::dump()` prints every entry as a Markdown table (name, value file, kind, type and range, default
in value-file syntax, description).

## 5. Value files: `profile/<group>.toml`

A value file holds entries of one group. Keys are the entry names without the group; deeper segments are TOML
tables or dotted keys, which are equivalent:

```toml
# profile/camera.toml sets camera.distance, camera.mode and camera.follow.lag
distance = 12.5
mode = "orbit"

[follow]
lag = "120ms"
# or, at the top level: follow.lag = "120ms"
```

Loading checks every key (ARCH-040) and reports, each with the file's asset ID and the key as written in the file:

- **unknown key**: a key that is not an entry or a group of entries of the schema, including quoted keys that
  are not valid segments (`"follow.lag" = ...` is one unknown key, not a nested one). The one open table is
  `effects.events`: besides the engine events it takes a profile's own event names, each with the engine
  events' `ids`, `choice` and `joint` fields (FXR-098, `docs/world/effects.md`);
- **wrong type**: a value of another TOML type than the entry takes, or a group written as a value;
- **out of range**: a number or duration outside `min..=max`, a string longer than `max_len`, a name not in the
  enum, an invalid asset ID or duration, a list with too few or too many items or a bad item (named by index).

Every problem in every file is reported, not only the first. Message form:

```
profile/movement.toml: key `turn_rate`: 9999 is out of range: must be 0 to 720
profile/movement.toml: key `walk_sped`: unknown key: the engine defines no profile entry `movement.walk_sped`
profile/camera.toml: key `follow.lag`: wrong type: expected a duration string such as "250ms" or "1.5s", found an integer
profile/profile.toml: key `profile_api`: the profile targets profile API 2.4, but this engine implements profile API 3.0 and loads only 3.x profiles
```

A value file for a group the schema does not define is an error naming the file. Entries a profile does not set
take their defaults; `Profile::origin` says where each value came from.

### UI

Set `text.wrap` in `profile/ui.toml` to choose the UIS-033 multiline wrapping
policy. The default `"plain"` fits lines by shaped width. `"carry"` measures
individual characters and starts the next line's width at the overflowing
character's advance. [Control wrapping](../ui/text.md#control-wrapping)

Set `copy_reverses_children = true` in `profile/ui.toml` to reverse the
children of run-time UI copies at every depth (UIS-028). This changes
drawing and hit-testing order. The default is `false`. [Layout and window settings](layout.md)

### Window icon (profile API 1.28)

Set `window_icon` in `profile/client.toml` to a texture asset ID to give the client's window an icon
(PLAT-013). The texture is 2D with an uncompressed colour payload (R8G8B8A8, B8G8R8A8 or packed 16-bit,
expanded to RGBA), square, each side 1 to 256 px; its top level is used. Unset (the default) means no icon.
The client sets it once the profile loads. An icon that is missing, not such a texture, not square or too
large is logged as a content error and the window has no icon. A headless client has no window and ignores it.

### Character and world keys

Write each key in its group's value file. Numeric ranges are inclusive. Time values in this table are in
seconds unless the key name specifies days.

| Key | Type and range | Default | Requirement |
|---|---|---|---|
| `characters.delete` | bool | `true` | SES-013 |
| `characters.delete_max_level` | integer, 0–65,535. Zero means any level | `0` | SES-013 |
| `characters.name_hold_days` | integer, 0–65,535 days | `7` | CHA-003 |
| `characters.purge_days` | integer, 0–65,535 days | `30` | CHA-004 |
| `social.pending_days` (in `profile/social.toml`, `[social]`; server) | integer, 0–65,535 days. The daily maintenance drops pending clan entries older than this; `0` keeps them forever | `30` | OPS-033, CSS-170 |
| `characters.start` | list of 0–8 placement records | `[]` | CHA-011 |
| `characters.start_points` | integer, 0–4,294,967,295 national points a new character starts with; the server refuses a value above `points.max` at start-up | `0` | CHA-002 |
| `logout.combat_delay` | integer, 0–65,535 s | `0` | SES-015 |
| `move.tolerance` | float, 1–2 | `1.2` | WLD-010 |
| `move.slack` | float, 0–10 m | `0.5` | WLD-010 |
| `move.height_tolerance` | float, 0–10 m | `2.0` | WLD-010 |
| `move.report_interval` | float, 0.05–2 s | `0.1` | INP-095, WLD-010 |
| `move.window` | float, 0–30 s. Zero disables the sustained bound | `3.0` | WLD-013 |
| `move.window_tolerance` | float, 1–2 | `1.1` | WLD-013 |
| `move.window_jitter` | float, 0–2 s | `0.25` | WLD-013 |
| `move.speed_grace` | float, 0–10 s | `1.0` | WLD-013 |
| `move.stall_allowance` | float, 0–10 s. The most server time across a stalled tick that one move may count; zero counts ticks only | `2.0` | WLD-010 (Q-1668) |
| `move.broadcast_rate` | integer, 1–120 broadcasts per entity per second | `10` | WLD-011 |
| `move.suspect_count` | integer, 1–65,535 corrections | `5` | WLD-012 (Q-369) |
| `move.suspect_window` | float, 0.001–60 s | `10.0` | WLD-012 |
| `move.suspect_grace` | float, 0–10 s | `1.0` | WLD-012 |
| `move.suspect_kick` | bool | `false` | WLD-012 |
| `interest.region_size` | float, 8–512 m | `48.0` | WLD-002 |
| `interest.radius` | integer, 1–4 regions | `1` | WLD-002 |
| `chat.say_range` | float, 0–1,000 m. Zero uses the whole interest area | `0.0` | WLD-040 |
| `chat.shout_scope` | enum, `zone` or `interest` | `"zone"` | WLD-040 |
| `chat.shout_mp_percent` | integer, 0–100 | `0` | WLD-040 |
| `chat.max_bytes` | integer, 1–512 UTF-8 bytes | `512` | WLD-040 |

A start record has a unique `nation` (integer, 1–255), a `zone` (integer, 1–65,535), and an optional
`position = [x, z]` in metres (two finite numbers in the `f32` range). A record without a position uses its
zone's start point. A nation without a record or whose zone is unhosted uses the lowest-numbered hosted
zone (CHA-011).

```toml
# profile/characters.toml
start = [{ nation = 1, zone = 5, position = [12.5, -8] }, { nation = 2, zone = 7 }]
```

### M6 server world keys (WLD-033, WLD-050–099, WLD-120)

The schema dump lists the NPC, wander, leash, regeneration, combat, spawn, level, respawn and stat keys.
Times are TOML numbers in seconds, distances are in metres, and day boundaries are in hours.
`npc.activity_region` accepts zero (disabled) or 8–1,024 m. `npc.search_scope = "region_block"`
requires enabled activity regions. `level.max = 0` chooses one above the highest key in the
`levels` table. `wander.quadrant` is a pair of signs in x/z order, each exactly −1 or +1.
`respawn.sources` tries its entries in order, names each source at most once, and defaults to `["bind", "start"]`.

WLD-120 gives these inclusive ranges (settled by Q-374, spec#96).

| Keys | Range | Basis |
|---|---|---|
| `regen.interval` | 0.05–600 s | Positive minimum avoids a zero-length tick and matches the shortest NPC think interval. The ceiling matches `regen.npc_interval`. |
| `wander.offset_min`, `wander.offset_max`, `wander.max_from_home`, `wander.cut_to`, `wander.max_goal` | 0–1,000 m each | Nonnegative distances with the same ceiling as `wander.player_radius`. The minimum offset must be at most the maximum. |
| `leash.search_extra`, `leash.react_extra`, `leash.react_max` | 0–1,000 m each | Nonnegative distances bounded at the same scale as the wander radius. |
| `npc.day_start`, `npc.day_end` | 0–24 h each | One game day, including 24 as an endpoint. |
| `combat.player_radius` | 0–100 m | Matches the NPC body-radius range (SVD-001). |
| `spawn.respawn_min`, `spawn.respawn_substitute` | 0–86,400 s each | Matches the spawn row's respawn delay (SVD-010). |
| `spawn.min_span` | 0–1,000 m | Nonnegative distance with the same ceiling as the wander distances. |
| `respawn.sources` | 1–4 distinct entries | At least one attempt, each source name at most once (Q-374). |
| `stats.hp_floor` | 1–4,294,967,295 HP | WLD-099's lower bound with the upper bound of the HP type. |
| `time.start` (NQS-110) | `year` 0–4,294,967,295; `month`, `day` 0–65,535 and at most `time.month_max`, `time.day_max`; `hour` 0–23 | ENV-002 wraps a month and a day to 0 and bounds them by those keys; a day has 24 hours. Default `{ year = 1, month = 1, day = 1, hour = 0 }`. |
| `war.start_last_winner` (SES-011) | 0–255 | A nation ID, or 0 for none: the realm's last war winner while no war has finished in the world (Q-2066). Default 0. |

### M8 item settings (ISV-150)

List `"items"` in `[parts].values` for `profile/items.toml`. Write the `items.*` keys without their prefix.
Write the remaining item keys under `[inventory]`, `[ground]`, `[npc]`, `[shop]`, `[repair]`, `[storage]`,
`[trade]` and `[stats]` in that file. Earlier ground keys remain available through their `items.ground.*`
profile API names. The `[ground]` TOML layout is the same. The schema dump lists every default and limit.

```toml
durability_notify_step = 5
durability_look_bands = [25, 50]

[inventory]
capacity = 1500

[ground]
bundle_max = 8

[npc]
window_range = 8.0
```

| Entry | Bounds chosen for underspecified values |
|---|---|
| `inventory.capacity`, `ground.look`, `ground.owner_time`, `ground.drop_owner_time` | 0–4,294,967,295, the u32 domain. |
| `inventory.duplicate_state` | 0–255, the u8 domain. |
| `ground.max_bundles` (ISV-051, Q-1694) | 1–20,000, default 1,000: ISV-151's bundles per zone. A new bundle beyond it first expires the zone's oldest, claimed or not. |
| `items.durability_look_bands` | 0–100 for each percentage. |
| `repair.cannot_when` | At most 4,096 UTF-8 bytes. |
| `storage.open_fee` | 0–9,007,199,254,740,991, matching the exact Luau integer range and `inventory.money_max`. |
| `stats.raisable`, `stats.points_stat` | Stat symbols of 1–32 bytes, as in the `stats` table. |

### Skill and hotkey values (SKC-100)

List `skills` in `parts.values` for `profile/skills.toml`. Write the `skills.*`
entries without the leading `skills.`, such as `window.slots = 6`. Write the
SKC hotkey entries under `[hotkeys]` and the marker under `[aim]` in the same
file. Existing `hotkeys.window.layouts` and IWN item-hotkey entries retain their
schema in `profile/ui/items.toml`. A previously authored numeric `marker_effect`
in `profile/aim.toml` still loads. Omit the key or write an empty string to use
the nullable default.

The three control maps are `window.ids`, `class_window.ids` and
`hotkeys.window.ids`. Set their corresponding `search` lists to override the
root-only lookup. For complete client profiles targeting 1.7 or newer and supplying
the skills file, the default language's `skills` namespace requires `skills.class.offer`. The loader accepts
compiled strings and loose development TOML. See [skill authoring](../ui/skills.md).

## 6. Tables (TBL-010 to TBL-012)

Engine crates declare the tables and columns they read in `cs_profile::EngineTables` as
`cs_formats::table::Schema` values, through `cs_profile::TableRegistrar` functions. Several crates may declare
the same table: columns they share must be identical and the key must be the same column; new columns are
appended in declaration order.

A profile schema file `profile/tables/<name>.schema.toml` uses the schema-file format of
`docs/formats/table.md` §2 and holds the **full** schema of table `<name>`:

- If the engine does not declare `<name>`, the profile **adds** the table.
- If the engine declares `<name>`, the profile **extends** it. It may add columns, place columns in any order and
  change an engine column's `default`. It must keep every engine column (removing one is refused, TBL-011) with
  the same type including every attribute (`min`, `max`, `max_len`, `max_items`, `values`, `kinds`, `table`,
  `key_type`, array length), the same `key` flag and the same `nullable` flag (changing any is refused as a type
  change, TBL-011). Refusals name the schema file, the table and the column.

The **effective schema** of a table is the profile's schema if the profile has one, otherwise the engine's. Its
hash is the schema hash of `docs/formats/table.md` §3 (TBL-012). `EffectiveTables::open` (bytes) and
`EffectiveTables::open_from` (the asset `tables/<name>.cstbl` of a source) open a compiled table only if its recorded
schema hash equals the effective schema's hash; a table compiled against another schema, for example before the
profile added a column, is refused (`TableError::SchemaMismatch`, which states both hashes).

Compiled tables are built with the effective schema (`cs_formats::table::TableBuilder::new(schema)`). Columns a
profile adds are read by name (`RowRef::get`); the engine's typed accessors bind only engine columns.

### Character stats and creation

`stats` can contain up to 256 rows. Each row has an `id` in 1–65,535, a unique `key` of 1–32 bytes matching
`[a-z0-9_]+`, and an optional `bonus` naming another stat by ID. The `u16` ID uses a bounded `u32` CSTBL
key (TBL-004). The `bonus` column is nullable `u16`. An absent table supplies zero rows.
Creation stat IDs match their IDs in `stats` when the table is present (CHA-010).

`creation.points` is the total allocation budget for the race and class, and `creation_stats.order` sets
the order of the allocations. The optional `creation_stat_limits` table has up to eight rows keyed by the
`creation_stats.id` and adds inclusive `u16` bounds `min_points` and `max_points` for points spent on each
stat. They default to 0 and 65,535. A stat without a limit row can take any share of the budget (CHA-007,
GST-110, GST-112, GST-122).

### Server item tables (SVD-005)

| Table | Key | CSTBL version |
|---|---|---|
| `shops` | `id` | 1 |
| `shop_items` | `(shop, page, place)` | 2 |
| `drop_tables` | `id` | 1 |
| `drop_entries` | `(table, index)` | 2 |
| `production` | `(code, index)` | 2 |
| `service_recipes` | `(service, id)` | 2 |

All six tables have package role `server`. Compound key parts narrower than u32 use a bounded u32
as specified by TBL-004. Tuple keys already enforce the specified uniqueness. `drop_tables.mode`
is `each` or `one_of`. The kind of a drop entry determines how its `value` is interpreted.
`service_recipes` uses TOML because `match` and `materials` are lists of records (TBL-021).
A match list has at most eight roles, matching the service's input-role limit (ISV-080). A condition
in that list is capped at 4,096 bytes. Role numbers in conditions and `consume` are 0–15, and a
`consume` list has at most 16 entries (ISV-151). The other five tables accept CSV and TOML.

The packer and server content check resolve shop items, direct drop items and recipe materials as
full numbers using `items.variant_divisor` and `items.missing_variant` when the `items` table is
available. A package without local `items` defers this check to release composition. An unresolved shop or
direct drop item fails validation. Drop value zero still represents an empty drop. An unresolved
recipe material produces a warning and the recipe is kept.

The profile loader rejects `shop_items` coordinates outside the parent shop's `pages` and
`page_size` (ISV-061). A listing's nullable `stock` is its initial and refill maximum. A null
value means unlimited stock. The `restock` value is in seconds, with zero disabling refills.
The server shares remaining stock across NPCs and viewers by world, shop, page and place
(ISV-062). Purchases use the price and stock of the selected cell.

### Shared inventory, service, menu and form choice tables

These four engine tables use package role `both` and have a single `id` key.

| Table | Row limit | CSTBL version | Source forms |
|---|---|---|---|
| `inventory_areas` (ISV-010) | 16 | 2 | TOML or CSV |
| `item_services` (ISV-080) | 256 | 2 | TOML |
| `npc_menus` (ISV-060) | 4,096 | 2 | TOML |
| `form_choices` (IXS-001) | 4,096 | 1 | TOML or CSV |

Inventory areas require one `worn` row and allow one `storage` row. An extra area can name an enabling
place with `enabled_by = { area = 1, index = 3 }` or the CSV columns `enabled_by.area` and
`enabled_by.index`. The place must be in another carried area. Set `weight = false` on a storage area
to exclude its items from carried weight. An omitted table uses the ISV-010 empty-profile areas.

Services use ordered `inputs` and `outcomes` lists of records. Each input has a unique role ID.
`required` is bounded by the input's slot count, and `limit_max` caps the number of inputs matching
`limit_when`. The build parses each input's
`accept` and non-null `limit_when` and each area's `accept` and `place_accept` with the ISV-081 condition
parser. A condition error names the source file, row key and field.

Menu choices are ordered records. A `menu` choice's argument refers to another menu row. Nonzero
arguments for `shop` and `service` choices refer to those tables. Zero uses the NPC template's shop
or service. Form choices reference `skills` and can specify a `cast_item` from `items`. Package build
checks references in the current package, and release composition checks the winning tables.

## 7. Sources

The loader reads through `cs_profile::ProfileSource`: list the asset IDs under a prefix, read one asset by ID
with a size limit. `FolderSource` maps asset ID `a/b` to the file `<root>/a/b` (for development and tests; it
refuses files whose path is not a valid asset ID). `MemorySource` holds assets in memory. The package resolver
will implement the same trait.

## 8. Rule bindings (ARCH-051, ARCH-054, ARCH-055)

`cs_profile::rules::engine_rules()` and `engine_rule(name)` describe each rule's inputs in call order, typed
output fields, client-side flag and default. The types support serde. `derive_stats(character)` runs on the
server and provides maximum HP and MP, attack interval and reach, and up to 64 named values (WLD-111).
`weapon_visuals(item)` is client-side and returns the glow effect ID, optional RGBA8 trail colour and hit
effect ID. Its default uses the corresponding fields of the combined item view (FXR-086, ITM-080).

The M6 registry adds the server rules of WLD-111, `hit_chance` through `warp_allowed`, with `respawn_redirect`. Entity arguments use WLD-110's
read-only view. Fields with no host type in the signature pass through the view. A player's `clan` is
`{ id, duty, tier, grade, ranking, alliance }`, or nil outside a clan (CSS-078); `ranking` is the clan's stored
CSS-092 ranking place as a u16 (not the social tag's u8 `place`), 0 when unranked (Q-2213, Q-2215). The script
result for a single output field is the value itself, so `experience` returns a list and `death_penalty` returns an integer.
Individual experience awards and death penalties accept exact integers from 0 through 2^53 − 1 (WLD-111, Q-372);
a larger result is out of range and the call falls back.
`experience` takes entity views in the damage list and returns player entity IDs in its awards.
Its award list allows up to 4,096 entries, covering 64 damage entries whose parties may each have 64 members.

`npc_action` returns a record with `kind`. For `strike`, omit all other fields. A `special` requires
`action`, `area` and `extra_delay`. A `skill` requires `skill`, `area` and `extra_delay`.
`warp_allowed` returns a record whose `kind` is `ok` or a WarpResult refusal code and whose optional
`args` is an array of argument strings. Omit `args` for `ok`. The `level`, `level_range`, `war`
and `siege` codes require the argument counts from the WarpResult message. After the typed result has
been checked, the server can call `check_npc_action_shape` or `check_warp_allowed_shape` to verify the
fields for the selected kind.

Defaults for `hit_chance`, `damage.hp`, `regen`, `experience`, `npc_action` and `npc_heal`
are marked engine-computed. The server supplies their WLD-111 behavior, including the default
`special_skill` dispatch. The generic script adapter uses typed fallback values for those outputs
until the server supplies the gameplay defaults. The server also caps `respawn_vitals` at the
character's maxima.

Optional outputs default to absent: `damage.defence_wear_amount` (no defence wear, ISV-040),
`respawn_vitals.protect_seconds` (the server uses `respawn.protect_time`) and `respawn_redirect`'s `zone` (respawn
in place). `death_penalty` receives the `cause` of death: `strike`, `skill` (periodic effects included) or `other`.

An asset under `profile/rules/` ending in `.luau` is a chunk of at most 1 MiB. Its returned table names the
rules it exports. Each export must be a function. An unknown name or a name exported twice fails the load
with the asset ID and rule name. A rule with no export uses its default. The optional `parts.rules` list
accepts registered names.

`Profile::load_with_rule_exports` receives a callback that runs each chunk once in the caller's Luau
sandbox and returns the function names. This lets the runtime keep the functions in its own sandbox while
the profile loader checks the names. `Profile::load` loads profiles without rule assets. Its API 1.0
compatibility path treats the rule directory and list as reserved.
`ItemProfile::load_with_rule_exports` uses the same callback when loading structured item and looks options.

The client checks the scripts available to its package role in a Luau sandbox and binds only client-side rules.
Server-role script blobs can be absent from the client store. A missing blob for a client-visible script fails the load.

### Item rules (ISV-140)

The item rule signatures use WLD-110 entity views and combined item views. `buy_price`, `sell_price`
and `repair_price` are shared with the client. Prices, money and fees in Luau use exact integers
0–2^53 − 1, except `repair_price`, which is signed (−(2^53 − 1) to 2^53 − 1): negative when an
instance's durability exceeds the maximum, as an item's `server_durability` allows. Table money columns declared as u64 retain their full storage range. A loot owner is
absent or a record with `kind = "character"` and `character`, or `kind = "party"` and `party`.
After type validation use `check_loot_owner_shape` to check the selected field. A party money
share list allows up to 64 entries. Secret text allows up to 64 bytes, the ServiceRequest limit.

`wear_amount` returns 0 by default, `drop_rate` returns 1, `shop_entries` takes the rows from
the supplied shop view, and `stat_point_cost` returns the requested points. The other defaults
that depend on gameplay state are supplied by the host:

| Rules | Host behavior |
|---|---|
| `carry_capacity`, `can_use`, `use_item` | Read `inventory.capacity`, check equipment requirements, and apply the item's use skill and consume count. |
| `loot_owner`, `drop_money`, `produce_item` | Choose the most damage, draw within the NPC money bounds, and choose a weighted eligible production row. |
| `party_loot_receiver`, `party_money_share` | Route loot using the party's mode and eligibility and split money equally, giving the remainder to the taker. |
| `buy_price`, `shop_tax`, `sell_price`, `repair_price` | Apply the shop price override and tax, resolve zone tax, divide the sell price with a positive floor of one, and round repair cost up after scaling by missing durability and the repair percent (negative, rounded toward zero, above the maximum). |
| `storage_open`, `trade_allowed` | Allow storage with `storage.open_fee`, and apply nation, zone and cross-nation trade settings. |
| `service_outcome`, `service_text_check` | Draw against the recipe chance and check the account's service secret. Enrol a first secret only with the effects of an accepted perform (ISV-085). |

`shop_entries` accepts up to 1,024 source entries and can return up to 2,048 rows, the largest
valid grid. The server checks coordinates for uniqueness and against that shop's dimensions before
publishing the first 1,024 in page and place order. Invalid rule coordinates make the shop
unavailable. Limited listings produced by rules at the same coordinates must agree on their stock
maximum and restock interval (ISV-061, ISV-062).

The service view for `service_outcome` and `service_text_check` includes optional
`unseal_state` (an `item_states` ID from 1 to 255). An omitted or null setting supplies no
unseal exception. The server applies this exception only to a matching role-0 target. For that
target the success branch must keep the item and set its state to 0. Neither branch may consume
or replace it (ISV-080, ISV-083, ISV-086).

## 9. HUD (HUD-001 to HUD-199)

List `"hud"` in `[parts].values` to supply `profile/hud.toml`. This file holds the HUD settings from spec 29,
including the HP and target bars, task bar and buffs, name plates and balloons, combat lines and floating
numbers, chat and notices, minimap, respawn, and experience. Use TOML numbers in seconds, metres or pixels as
specified for each entry, and integers such as `0xffff4040` for ARGB colours. The schema dump includes the
defaults, bounds and record fields. A partial text style inherits the style for its role. Setting a list
replaces that list in full.

```toml
target.hp_poll = 2
target.marker_classes = [
    { width = 2.0, height = 1.3, lift = 0.1, ring_ground = "vertex" },
    { width = 1.0, height = 1.0, lift = 0.2, ring_ground = "centre" },
]
target.objects = [{ kind = 8, name = "example.object.gate" }]
chat.max_input = 128

[windows.hp_bar]
search = ["root", "vitals"]
ids = { Text_HP = "current_health" }

[notices.system]
show = "banner"
colour = 0xffffff00

[[chat.channels]]
name = "say"
receive = ["say"]
send = "say"
route = "chat"
```

- `hud.windows.<role>.search` overrides the HUD-001 group search path. The selector `root` refers to the
  layout root. The task bar's `base_task00` and `base_task01` selectors apply to the shown variant.
  Keys in `ids` are compared without ASCII case and omitted IDs use their canonical spelling. Define
  layouts and placement in `profile/ui/windows.toml`. The established exit-menu binding keys remain
  available under `hud.windows.exit_menu.ids`.
- Each colour list accepts an array of ordered `{ when, colour }` records or a table with `default` and
  `rules`. A condition can combine relations, marks and `kind:` tests with `&`. Minimap rows can set
  `on_top`.
- Each chat view accepts `hide` (a list of control IDs), `output_only`, `fade` and `hidden`. The default
  list has four views, with fading in view 2 and the window hidden in view 3. Configure control IDs in
  the view's `hide` list for layouts that use view 1. A task-bar button's `show_when` is either one term
  or an array of terms. A `confirm_window` argument is `{ text, window }`. Emote arguments are numeric.
- `chat_filter` has one `word` key with a 64-byte limit. It is also used by STR-032. `npc_shouts` maps
  template type to a `text` string ID. Its current key is a bounded `u32` (0–255) until TBL-004 adds
  `u8` keys (engine issue #1). The NPC type, marker class and title come from the planned
  `npc_templates` table. `skills.icon` is an optional texture asset. Existing `zones.label` remains
  required under ZON-010 pending reconciliation with HUD-005's nullable label.
- HUD-199 localization lives in `strings/<lang>/hud.toml` and compiles to `strings/<lang>/hud.csstr`.
  `engine::hud::HudString` exposes each ID, its placeholder names and optionality. Required entries
  follow the STR-004 fallback chain. The optional `hud.cmd.unavailable` displays nothing when missing.

Use `engine::hud::HudSettings::from_profile` for scalar values and the other HUD accessors for typed rows,
styles, window roles and optional values. The existing settings defaults for alerts, buffs per row and
minimap opacity steps are accessible through `HudSettings`.

## 10. Client entities and animation bindings (ENT-050–059, ENT-130–132)

List `"entities"` in `[parts].values` for `profile/entities/entities.toml`. Settings cover the entity
store, asset loading, motion, strikes, corpses, opacity, drawing and shadows. With
`placeholder = "character"`, supply `placeholder_character` as a character asset ID. A weapon-kind
row names a stance. Rows can reuse a stance name or use `none` to select the unarmed stance. The first
matching row wins. Omit a hand to match any item in it, and write `[]` to match an empty hand. Mapped actions have a u16 `id`, an action name, optional `kinds` and `variant`, and
`strike` (default false). Action and weapon names are 1–32 lowercase ASCII letters, digits or underscores.

The optional `profile/entities/bindings.toml` is a separate file. Give both entity files package role
`client` in `package.toml`.

```toml
[roles]
client = ["profile/entities/*.toml"]
```

A binding file contains up to 4,096 rows in match order.

```toml
[[binding]]
kind = ["player"]
action = "attack"
weapon = "one_handed"
clips = [3, "overhand"]
choice = "cycle"
blend = 0.15
upper = true

[[binding]]
kind = ["npc", "monster"]
looks = [42]
action = "idle"
clips = ["rest"]
```

Each binding has at least one kind (`player`, `npc`, `monster` or `placeholder`) and one to sixteen clip
references (u16 indices or clip names). Omit `looks` to match every look, or supply up to 64 look IDs.
`weapon` defaults to `none`, `choice` to `first` (other choices are `random` and `cycle`), and
`upper` to false. An omitted `blend` uses the clip's blend time. An explicit `blend` is 0–10 seconds.
The loader checks row syntax, custom actions, weapon-kind names and references to looks and placeholder
assets. A composed profile validates references whose assets may come from a different package. The
character loader resolves clip references against that character's clips.

`Profile::animation_bindings()`, `engine::entities::EntitySettings::from_profile` and the entity module's
weapon-kind, mapped action and shadow accessors supply typed data. With an empty profile there are no binding,
weapon-kind or mapped-action rows. The client can use the ENT-056 clip-name and clip-zero fallbacks.

`profile/lod.toml` carries CHR-051's `thresholds` (1–16 rows of 1–4 nonnegative thresholds) and `crowding`
(an increasing list of up to 15 nearby-character counts). The default uses the first LOD at ordinary
distances and does not change rows with crowding. The shared message settings `npc.talk_action`,
`npc.cast_action` and `npc.heal_action` are u16 and default to zero. `emote.allowed` is an array of up to
64 u16 action numbers, empty by default.

## Item windows (IWN-100)

`profile/ui/items.toml` is an optional client asset. It contains the `[iwn]`, `[tooltip]` and
`[hotkeys]` tables. Leave it out of `[parts].values`. The existing input settings such as
`hotkeys.pages` can stay in `profile/hotkeys.toml`. Each key has a single value across the files.

On a complete load with the item UI document present, `strings/en/items.csstr` or the loose
`strings/en/items.toml` must define `items.cannot_equip`, `items.destroy_confirm` and
`items.count.quantity`. Other IWN-100 strings are optional. See [Item windows](../ui/items.md) for
control lookup, amount syntax and the condition language.

## 11. Skill server data (SKS-001–010, SKS-110, SKS-120)

`skills`, `skill_effects`, `statuses`, `skill_trees`, `skill_pages`, and `class_changes` have role `both`.
`skill_effects` uses TOML because its modifiers are a list of records. Its key is `(skill, order)`.
The key of `class_changes` is `(from, to)`. Other skill tables have a single `id` key. Status keys are unique
and use 1–32 lowercase ASCII letters, digits or underscores. An omitted status `slot` uses the row ID.
A skill may have no effect rows. A `status`, `transform`, or `script` effect requires its corresponding
`status`, `form`, or `rule` column. Durations of −1 indicate untimed effects. Finite durations are 0–604,800 s. A nonzero periodic total requires a status and a finite duration.
Builds refuse invalid rows with the file, row and column (TBL-022).

Set SKS-120 values in `profile/skills.toml`. The four `npc.*` keys also load from their ordinary group,
`profile/npc.toml`. Supply them only once.

```toml
range_margin = 0.5
auto_attack = [{ weapon_kinds = [2], classes = [1], skill = 4 }]

[npc]
cast_min = 0.25
```

Each auto-attack match list can hold 0–64 u16 values. The skill ID is a u32. Ground range margin
uses the general range margin when omitted. An omitted stun status disables player stuns from rule results.

SKS-110 uses the WLD-110 entity views and WLD-111 hit grades and damage output. The registry exposes
each rule's signature and its shared or server-side designation. Profile rule results represent `u64`
as exact integers from 0 to 2⁵³ − 1. The profile API provides shape checks for the class-change offer,
skill-check detail and status duration. Defaults requiring server state or simulation use
`RuleDefault::EngineComputed` with a typed fallback for the generic adapter.

### Profile API 1.6 rule changes

- WLD-110 character and player views expose nullable current `hp`, resolved `statuses`, and
  `base_stats` with raw stored stats and both free point pools. The pools are zero when empty.
  `skill_pages` and `quest_events` use canonical decimal string keys. Absent pages count as zero,
  while absent quest entries mean there is no record. Partial views may omit collections. Item
  checks also see nullable `form`, active `states`, and party booleans (false without a party).
- `derive_stats` reads base inputs after base modifiers. The `base_values` snapshot uses the same
  equipment with raw base stats and an empty status list. `level_rewards` sees allocations and
  pools before the award. `damage` and `skill_damage` may return `attacker_hp_loss` (0–1,000,000,000,
  default 0), applied after attacker healing.
- WAR-121 defines a realm-level `wars` view, keyed by numeric war ID. Entries are
  `{ state, last_winner }`, where the state is `closed`, `open` or `closing` and the winner can be
  absent. Undefined wars have no entry. Server rules can read this view directly. Shared
  `skill_reset_price` uses the client's latest realm war state for display.
- Shared `item_check_values` supplies up to 32 named numbers for `check.<key>` in item conditions,
  with an empty map by default. Shared `can_move` defaults to `ok` and receives two resolved
  `{ area, index }` positions. `can_equip` receives the destination slot ID, planned equipment
  and pre-move stats. `buy_price` receives the shop currency on the untaxed listing as
  `entry.currency` and retains its separate `tax_percent` input.
- `experience` and `loot_owner` share the death snapshot in damage insertion order, with parties
  in order of first appearance and members in party order. The default loot owner is the solo
  character or party with the greatest positive eligible damage, with ties broken by the first
  contributor. The result is nil with no eligible contributor. A solo result is
  `{ kind = "character", id }`. A party result is `{ kind = "party", id, representative }`.
  Drop rules get the selected tag and ID, representative and nation. Pickup party views also
  carry `loot_mode` and member `eligible`. Character IDs in these records are canonical decimal
  strings, including IDs above the exact Luau integer limit.
- `tooltip_extra` gets the hovered item and a read-only context containing the window kind,
  viewer, worn-instance flag, optional local position and applicable window values. Its default
  return is empty. It can return up to 256 lines with an STR-002 text ID, optional named number
  or string arguments, ARGB colour, style and alignment. `skill_tooltip` can replace the built-in
  lines with up to eight `{ control, string, args }` records. Skill arguments can also use
  `{ string = key }` to localize an argument before formatting the line.
- `skill_check`, `skill_client_check` and `skill_tooltip` receive carried item totals, equipment
  and form. Client checks and tooltips also see the local `selected_buddy`, independent of the
  cast target. `skill_over_time` and `warp_home` receive seeded RNG inputs. `status_repeat` gets
  the held instances in the incoming slot and the incoming caster relation. Both resurrection
  rules read the same optional `last_death` record. `warp_home` receives zone start and optionally
  bind centres as `{ zone, x, z }` in `character.home`.

The registry preserves keyed maps, decimal IDs and alternative record or value shapes. The
generic script adapter currently projects keyed maps to string-keyed maps, decimal IDs to
bounded strings and alternatives to their first branch. Runtime support for the full alternatives,
numeric keys, new snapshots and the realm global belongs to the consuming lanes.

### Quest, clan and war values

The `quests_party` manifest group covers `profile/quests_party.toml` (role `both`) and
`profile/world/quests_party.toml` (role `server`). Put the NQS-150 keys marked `both` in the shared
file and the server keys in the world file. Either file can be omitted to use the defaults for its keys.
Clan and related social options use `profile/social.toml`, and sale-board options use
`profile/boards.toml`. These files use named sections such as `[quests]`, `[clans]` and `[sale_board]`.

In `profile/war.toml`, war-wide scalar options appear before any `[[war]]` entries. Use `[[war]]` to
declare a war and `[[castle]]` to declare a castle. The profile resolves those arrays as `war.definitions`
and `castle.definitions`.

```toml
waves_per_tick = 16

[[war]]
id = 1
name = "war.example"
kind = "event"
zones = [10]
steps = [{ at = 30, action = "waves" }]
```

### Server helper values (profile API 1.20)

List `helper_world` in `[parts].values` when supplying `profile/world/helper.toml` and assign
the file the `server` role in the package. The `[town]` section supplies return checks, points
and ordered sources (HLS-001, HLS-002). The `[recommend]` section supplies the recommendation
cooldown (HLS-010). Omitted values use their schema defaults. In a town point, omit `to_zone`
to use the current zone and omit `heading` to keep the player's heading.

### C6 client declarations (profile API 1.10)

| Manifest value group | File | Key prefixes |
|---|---|---|
| `quests_party_ui` | `profile/ui/quests_party.toml` | `nqp` |
| `helper_ui` | `profile/ui/helper.toml` | `hlp`, `hud.cmd.categories`, `hud.notice.line_gap` |
| `boards_ui` | `profile/ui/boards.toml` | `blc` |
| `social` | `profile/social.toml` | CSC-170 social and clan presentation entries |
| `wkc` | `profile/wkc.toml` | `wkc` |

Use client role for the three UI value files. The social and WKC files use role
`both`. Keep the shared quest, war and sale-board settings in their existing
API 1.9 files. If an option derives its default from the active layout, omit that
option to preserve the layout-dependent default.

The client tables are `object_motions`, `portraits`, `quest_headings`,
`quest_locations`, `quest_maps`, `helper_messages`, `helper_keywords`,
`timer_kinds`, `help_pages`, `world_map_pages`, `world_map_finds`, `tips`,
`story_scenes` and `target_frames` (`template` key, `frame` u8; HUD-052A). Both `portraits` texture columns, `first` and `second`,
allow null. Recompile existing portrait tables against the updated schema.
The shared `board_sections` table uses role `both`.
`object_motions` has the compound key `(kind, open)`. Its parts, helper
answer and portrait entries, quest-location points, tip quest conditions,
and story captions use table v2 records. A world map table has one world
overview. Zone and close-up rows supply their control and world rectangles.

The existing `party_level_ok`, `party_level_band`, `quest_reward_amount`,
and `mail_postage` signatures support client presentation.

### Attack distance and forms

The client rule `attack_distance(attacker, target)` returns a distance in
metres, clamped to 0–100. A non-number or NaN uses the built-in distance.
The attacker view exposes `hands` for the displayed items and
`inventory_hands` for the worn items, each with optional item numbers
`right` and `left`. The `forms` table's `siege` boolean defaults to false
and is exposed as `attacker.form_siege`. Recompile existing forms tables
against the updated schema.

### Loading variants

In `profile/front/loading.toml`, a variant can name a war with `war`, a u16
ID from `[[war]]`. An unknown ID fails profile loading. With the key omitted,
the variant uses the destination zone's war. Both `when` and `winner` read
the selected war. An unobserved war has no open phase or known winner, so it
can match `winner = 0` and cannot match `won` or `lost`.
