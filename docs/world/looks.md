# Looks and dressing

The engine defines `tables/looks.cstbl` (ITM-050) and compiles its source from `tables/looks.toml`
or `tables/looks.csv`. Use a package `[roles]` rule to set the source's role to `client`. For an
already compiled input, set its role on the `.cstbl` path and declare its kind as `table` under
`[kinds]`. A profile may extend the engine schema under TBL-011. In a TOML schema extension,
set the minimum for `radius` and `height` to `0.009999999776482582`, the stored `f32` value of
0.01. The registry also defines the `sound` (AUF-010) and `effects` (FXR-100) schemas for table
references. A non-null reference needs its target row in the assembled release.

`cs_world::looks::register_tables` registers the schemas and `register_profile` registers the
slot keys. The part slots default to `upper`, `lower`, `face`, `hands`, `feet`, and `hair`
in draw order. `looks.face_slot` and `looks.hair_slot` specify which slots the two patterns fill.
`validate_profile` checks slot-name syntax after profile loading.

Open the compiled table using `LooksTable::open` with the effective profile schemas and the
resolved asset bytes, or use `open_from` with a profile source that can read the compiled asset.
`get` finds a looks ID and `for_character` finds a row by its descriptor asset ID, for example
`looks/1.cschr`. If rows share a descriptor, the reverse lookup returns the lowest looks ID.
Call `resolve_joints` when the descriptor's skeleton has loaded. It returns -1 for any override
outside the skeleton and emits one warning per looks row for the lifetime of the table.

Load the descriptor named by the row and pass it to `LooksRow::dress_parts` with the profile
and optional face and hair numbers. The result maps occupied slots to part asset IDs. Draw
them in profile slot order and use the descriptor for the skeleton, animation, collision,
and plugs. A null pattern or absent number keeps the descriptor's part. Given a pattern,
0 through 99 name the two-digit part and a value above 99 empties the slot. An authored pattern
must contain one `{nn}` and yield a valid asset ID. Dressing returns the ID for the caller to
resolve, including when a numbered asset is absent.

`cs_testdata::generate_with_looks` writes the synthetic package with three additional looks
descriptors. Its player supplies face and hair variants 00 and 07, its NPC uses descriptor
defaults, and its whole character uses a single skinned part. The player references a silent
effect row.
