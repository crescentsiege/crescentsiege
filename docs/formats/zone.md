# Zone placement assets

A `.cszone` asset uses CSB kind letter `Z`, version 1. Folder packages infer the asset kind `zone` and
default role `both`. A compiled [`zones` table](../world/zone.md#zone-table) row refers to this asset and
selects its environment.
The row can also name a [server zone file](zone-server.md) with starts, binds, warps and spawns.

Use `cs_formats::zone::Zone::from_slice` to decode, `zone::validate` to check bytes, and `Zone::to_bytes`
to encode an in-memory zone. The writer emits the following sections in order, omits unused optional sections,
and writes both arrival sections together when the zone has an arrival grid. The reader skips unfamiliar tags.

| Tag | Required | Version 1 payload |
| --- | --- | --- |
| `HEAD` | Yes | Origin x/z, sub-cell side, sub-cells per main-cell side, main-cell counts x/z, map bounds, ray top and terrain asset |
| `SHAP` | With `OBJS` | Count and shape asset IDs |
| `OBJS` | | Count and 68-byte placement records with shape index, world TRS, home cell, flags and event/link fields |
| `OFXS` | | Count and records containing object index, effect asset ID, world-space offset, scale and rotation |
| `GRID` | Yes | Main-cell types padded to a 4-byte boundary, then the sub-cell lists for `FACE` |
| `FACE` | | Count and 40-byte face records with three vertices, flag byte and three reserved bytes |
| `XFAC` | With `XGRD` | The same face records for arrival checks |
| `XGRD` | With `XFAC` | Arrival sub-cell lists using the cells of `GRID` |
| `AREA` | | Count and event areas with geometry, action, code, colour, timing, flags and text ID |
| `SOND` | | Count and sound sets with eight sound/interval slots and a music ID, then count and rectangular set placements |
| `LGHT` | | Count and 76-byte point lights with position, diffuse/specular/ambient, range and attenuation |
| `FLAG` | | Count and flag records with TRS, texture, divisions, emblem slot, flags and cloth parameters |
| `BIRD` | | Count and birds with shape, pivot, horizontal/vertical radii, flight speed and heading offset |

Numbers are little-endian. Positions and distances use metres, rotations are x/y/z/w, and packed RGBA8
colours put red in the low byte. Variable strings have a u16 byte length and are validated as UTF-8.
The reader normalizes quaternions after checking their length against the format tolerance. The writer
checks the same tolerance and encodes the supplied components. Object effects have strictly increasing
object indices. Home cells must be in range and have type `normal` or `no_camera`.

Main cells are row-major with x varying fastest. The type bytes are 0 for absent, 1 for normal and 2 for
no-camera. Only non-absent main cells have lists. Each holds k² lists with local x varying fastest.
A list is its u32 count followed by u32 face indices, with order and repeated indices preserved. Each list
holds at most 65,535 indices and each grid holds at most 16,777,216. `GridLists::at` returns a slice by
whole-grid sub-cell coordinates, and `GridLists::list` looks up a slice by flat main and local sub-cell
indices. `GridLists::from_lists` takes lists in file order when constructing a zone for writing.

The fuzz corpus and format tests use hand-built synthetic v1 assets. One asset contains every section
and the other contains only the required sections.
