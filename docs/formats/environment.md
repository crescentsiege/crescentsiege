# Environment asset format 1

A `.csenv` is a UTF-8 TOML environment asset of kind `environment` and default role `both`. Folder packages
preserve the source bytes, using the path including `.csenv` as the asset ID.

`cs_formats::environment::parse(file, bytes, day_length)` resolves defaults and validates the asset.
`validate` performs the same checks without keeping the parsed data. Errors include the supplied file name
and the key path, with zero-based indices in arrays of tables. File-level UTF-8 and TOML syntax errors use
`<document>`. `Environment::to_toml` writes the resolved structure deterministically, including defaulted fields.
It emits uppercase RGBA hex and writes clock times with seconds. The authoring order of changes is preserved,
including ties.

```toml
format = 1

[sky]
sun_disc = "sky/disc.ktx2"
sun_glow = "sky/glow.ktx2"
sun_flare = "sky/flare.ktx2"
moon = "sky/moon.ktx2"
clouds = ["sky/low.ktx2", "sky/high.ktx2"]

[[change]]
at = "06:00"
kind = "sun_disc"
duration = 20
colour = "#FFAA55FF"
size = 0.2

[weather]
snow_texture = "sky/snow.ktx2"
petal_textures = ["sky/petal.ktx2"]

[[weather.preset]]
id = 1
role = "base"
```

Spec 18 §§2, 4 and 8 define the field names and defaults.

- Every listed asset ID without a default is required and follows the package asset-ID grammar. Supply
  `initial.cloud_textures = [0, 0]` explicitly when using only one cloud texture.
- Schedule times can be civil strings `HH:MM` or `HH:MM:SS`, scaled to the profile day length, or literal
  nonnegative integer game seconds below that day length. Durations are real seconds unless a field specifies
  game seconds. A change must contain exactly the payload for its kind. `label` is optional and has no runtime effect.
- The schedule has at most 1,024 changes. There are 1–16 cloud textures, 1–8 petal textures, at most 16 weather
  cloud entries, and 1–32 weather presets. Cloud thresholds strictly decrease, and all cloud texture indices
  are checked. Preset IDs are unique and exactly one preset has role `base`.
- Numeric geometry, color multipliers and rates must be finite. Viewport fractions, fog start and lightning
  gains are in 0–1. Timer periods used as denominators are positive, while fades and change durations can be
  zero. The lightning split is strictly inside its duration. Random intervals are ordered positive pairs,
  camera attenuation is nonnegative, and both directional lights have nonzero direction vectors.
- Initial stars fit `stars_max`. Scheduled star counts accept any `u16` and clamp to `stars_max` when applied.
  Weather system pairs are finite coefficients evaluated at the active preset's scaled intensity.

The workspace has a libFuzzer harness that checks accepted inputs also survive a serialize-and-parse round trip.
