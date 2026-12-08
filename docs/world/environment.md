# Environment state

`cs_world::environment` consumes the parsed environment asset and emits plain frame data for spec 18.
The caller resolves texture IDs from the asset and owns the monotonic clock, zone lifecycle, network and audio.

1. Derive `Settings` from the loaded profile. Parse the asset with the same `clock.day_length`.
2. Create a `PresentationRandom` from the session's resolved seed and keep it across zone changes. Load
   the asset with the current monotonic timestamp, camera, zone holds and any prior server time sample.
   With no sample, the clock starts at `time.initial` and the visuals at `[initial]`. A supplied sample seeks
   the schedule to its current game time. The new environment starts at base weather.
3. Call `advance` with each frame's timestamp and camera. At that frame boundary, use
   `receive_server_time` for a new server sample, `receive_weather` for a weather-only update, and
   `change_zone` when the environment asset stays the same. Use `load` for a different asset.
4. Pass the unscaled far plane to `frame`, which applies the visibility factor before deriving fog
   distances. Draw the first `star_count` stars, the two cloud layers and any incoming blend, and insert zone
   lights after the three environment light slots. Particle geometry has box-local x/z and world-space y for
   the renderer's tiling. `weather_fog` determines whether weather draws use the fog parameters.
5. Drain `WeatherSound` events at the audio boundary. Rain and snow events carry AUD-041's volume and fade
   values. The audio caller resolves the configured sound asset and plays the loop.

The schedule is stable for equal times. At midnight the phase uses the incremented day and the old month
before the calendar wraps. The runtime then applies schedule entries due at 00:00.

Under ENV-005, entering a zone with `sun_hour` sets the clock and the schedule to the held hour. After
entry the clock and calendar run, and server samples set both normally. Sun and moon positions and
scheduled values use the held hour. Midnight updates the moon phase and reapplies the held schedule.
Weather transitions queue changes at the running clock time, including the delay for darkening. On the
next frame, changes due strictly before the held hour start with the elapsed time measured at that hour.
Changes due at or after the held hour stay queued during the hold.

`clock_lock` and `clock_lock_date` set the clock, calendar, moon phase and schedule every frame. A clock
lock takes precedence if a row also sets `sun_hour`. The weather in a server sample still applies. Visibility,
cloud UV scroll, lightning and particles advance with real frame time.

The presentation streams follow ENG-100. Star generation restarts from the session seed for each load.
Particles and the weather lightning timer use the continuing weather stream. Replaying the same inputs and
frame times with the same seed produces the same draw data. Particle systems expose both their total count
and the count admitted by the fade. The first snow spawn uses the isosceles triangle, later spawns replace it
with the equilateral triangle and preserve the circling phase.

## Profile entries

| Group | Keys and defaults |
|---|---|
| `time` | `day_length = 86400`, `scale = 1.0`, `day_max = 30`, `month_max = 12`, `initial = 36000` |
| `weather` | `transitions = "full"`, `fog = false`, `scope = "zone"`, `timing = "interval"` |

The client-side environment consumes time, transitions and fog. Server weather selection can use the registered
scope and timing entries. The environment asset supplies global ambient through its `[lights]` table.

For world scope, author the server-only `profile/world/weather.toml` with a `[weather]` table.
Set `presets` to up to 32 records with `id`, `weight`, and a two-number `intensity` range
from 0 to 100 percent. Use at least one positive weight. Repeated IDs can assign separate
weights to different intensity ranges. Set `interval` to an ordered pair of nonnegative
seconds. With `weather.timing = "game_hour"`, rolls occur at changes of the game hour.
Zones with a weather lock keep their local preset.
