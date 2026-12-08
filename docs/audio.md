# Audio mixer

The mixer runs at 48 kHz stereo. `cs_audio::mixer::Mixer` owns active voices, the
playback clock, listener state and gains. Update the listener with the player's feet
and heading in world space. Schedule offline triggers by rendering to the desired
sample index, issuing the trigger, then rendering the next span. `OfflineOutput`
fills a caller-owned buffer and `NullOutput` advances the same state without storing
samples.

Prepare one `Clip` per decoded short asset and clone it for playback. Clips share
their immutable `SoundBuffer`. Pass a seekable `PcmSource` to `play_stream` for music
and ambience loops. Both interfaces take mono or stereo PCM already converted
to 48 kHz. A stream decodes in blocks of at most 512 frames, with reads and seeks
on the mixer's owner thread. A failing source stops its voice and reports its
sound ID and error through `Mixer::take_stream_error`.

## Voices and gains

- UI plays in the centre and preserves stereo content. Repeated play requests
  keep one pending trigger, with the latest request's parameters. UI never loops.
- Positional sounds restart on play and loop when requested. Character slots
  and effect assets remember their last position. Give aliased sound rows the
  same stable effect asset identity. Use `OneShot` for a distinct voice per
  trigger, or `UiOneShot` for centred one-shots.
- Streams preserve stereo content, seek to the beginning on play and loop by
  default. Stop halts playback and releases the active source. Provide a seekable
  source again on the next trigger. Enabled loops use the asset's loop range or
  repeat the whole source.
- A positive sound-table `max_instances` gives that sound ID its own instance
  limit and supersedes the call-site policy. At the row limit the oldest
  instance is reused, retaining the UI pending-play rule. At the global limit
  a new request can steal the quietest active positional voice. Equal gains
  favour stealing the oldest. A full mix of UI and streams rejects new voices.
- Fade durations round up to whole frames. A fade-in starts at zero. A fade-out
  starts at the gain the next sample would have had and becomes silent at its
  endpoint.
- Spatial gain uses 3D distance from the feet. Pan uses the horizontal bearing
  dotted with the character's right vector. At heading zero, forward is +Z and
  right is −X. Pan maps from −1 to +1 through a quarter-circle, yielding equal
  power in the two channels. Positional stereo assets are averaged to mono
  before panning. The optional hall preset adds a light stereo tail.
- Master and group sliders slew by at most 0.01 per 10 ms. Background muting is
  a 200 ms linear master fade and leaves voice cursors advancing. Group switches
  stop active voices and pending triggers in the affected groups and reject new
  triggers while off. The device callback omits any stale queued samples from
  those groups once the worker services the switch. The playback worker can
  read the clamped effect distance from `Mixer::settings` for camera-based
  effect triggers.

## Device output

Enable `cs-audio/device` and construct `RealtimeOutput::new(CpalBackend::default())`
on the audio worker. Call `service` with the elapsed wall time every few
milliseconds (5 ms in the probe). Pass player settings, listener updates and
triggers to the same worker. The native callback takes mixed frames from a
bounded SPSC ring, converts the sample type and outputs silence on underrun.
Device discovery, decoding and source destruction happen outside the callback.

On failure or a change of default device, the worker drops the old stream and
tries the current default. Failed opens are retried every 250 ms. While silent,
the null backend advances the mixer by elapsed time. Reopening retains active
voice cursors and discards any samples queued for the old stream. The native
backend needs a default 48 kHz stereo PCM configuration. On Linux it uses the
default ALSA route, which can be provided by PipeWire. See the
[manual device checklist](manual-tests/audio.md).

## Profiles and MAP-172

Declare `audio` in the profile manifest's `parts.values` and put these entries
in `profile/audio.toml`. Sound row bindings default to zero (unbound).
Player audio keys supply defaults before applying per-player settings.

```toml
max_voices = 64
min_distance = 1.0
rolloff = 1.0
max_distance = 64.0
reverb = "off"
blow_sound = 17
blow_offset = 6.0
rain_sound = 18
wind_sound = 19
bird_sound = 20
effect_distance = 48
music_first_use_full_volume = false
town_volume = 0.6
battle_volume = 0.8
battle_radius = 12.0
town_suppressors = [1, 21, 2, 22, 1, 23]
story_tracks = [24, 25]

[events]
names = ["ui.confirm", "arrow"]
sounds = [26, 27]
```

The event names and sound row IDs pair by index. Town suppressors are
alternating nation and sound IDs, with one pair for each track in a nation.
The typed accessors `cs_profile::engine::audio::{events, town_suppressors}`
validate those relationships. The sample IDs above are synthetic.

Story scenes (`story_scenes.music`) and the arena lobby (`wkc.arena.music`)
play their tracks on the world's music player, so these lists apply to them.
A story scene stops all music at once and plays its track; the zone's music
rules then wait only if that track is in `story_tracks`, and town music waits
only if it is one of the player's nation's `town_suppressors` (AUD-052,
AUD-053). Any other story track gives way to town or area music on the next
frame. The arena lobby's track holds the zone's music rules until the lobby
ends (WKC-075).

The `sound` table's `asset` column is nullable (AUF-010, MAP-171). A row
with a null asset keeps its ID for profile and table references. Requests
for that ID consume no voice and produce no `SoundLog` entry. Sound captures
expect silence for those IDs. Sound tables built with the previous schema
need to be recompiled.

The optional front-end audio bindings are zero- or one-element asset-ID lists in
`profile/front.toml`, declared as `front` in the manifest.

```toml
music = ["tracks/intro"]
splash.sound = ["sfx/splash"]
```
