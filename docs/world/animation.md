# Character animation runtime

`cs_world::animation` advances character animation and produces joint and skinning matrices on the CPU
(spec 23). It borrows the skeleton, timeline and clip table from `cs_formats::character`, checks that they
agree, and keeps the playback state and previous pose per character. Controller frames use timeline units.
Elapsed seconds, holds and blends use the profile-clamped animation speed factor.

## Playback and posing

- Create an `Animation` with an initial clip, inclusive joint ranges and `SpeedLimits`. Use `play_action`
  for game requests. Clip indices are also available for tools and scripted playback.
- Advance with `Playback::Step` or use `Playback::PoseAt` for an unblended whole-body pose for one update.
  Explicit frames leave the clip clocks in place and clear the current update's event queue.
- Main wrap subtracts the clip span once per update. A nonpositive span jumps to the start. Passing an
  end, blend duration or hold duration uses a strict comparison. A blend tick consumes that update's
  animation time without advancing the clip frame. Replacing a running blend uses the outgoing
  controller's timeline frame as the new source frame.
- An upper clip blends in from the main frame at the time of the request. On exit it blends from its
  end to the main controller's live pose. Parentless joints always follow main. Unmasked joints keep
  their local transforms and their character-space matrices during an overlay.
- `pose()` uses the timeline's node mapping and retains previous components when a channel cannot be
  sampled, or when one of the two blend samples is missing. The initial pose uses the skeleton's
  rest transforms. `Pose::joint_matrices()` is for attachments. `Pose::skin_matrices()` is for skinning
  and uses the stored inverse bind matrices. Both are column-major and in skeleton joint order.

## Events

The per-update queue contains the active controller, clip index and original event. The overlay owns
the update on which it finishes, including the final advancing interval of a zero-duration exit blend.
The main controller supplies events again on the next update.

CHR-013 tests `previous < event_frame <= current` within the clip bounds, using the two remembered
frames. A regular clip start puts the cursor at the start frame, so a marker there does not fire.
Backwards wraps produce no events and do not replay markers in a skipped tail or head. The
`looped_again()` query also requires a positive loop counter. Trail sampling uses the main frame and
the first in-range start and end markers of the active clip, inclusive.

## Profile entries

Pass `animation::register_profile` to `cs_profile::ProfileSchema::from_registrars` when assembling the engine.
The animation reader also validates relationships that the profile registry cannot express, such as
ordered speed bounds and well-formed binding records. An empty profile gives speed bounds 0.01 to 10,
no player mask defaults and an empty binding table.

Example `profile/anim.toml` content for a synthetic character set

```toml
fallback_action = "idle"
lower_range = [1, 3]
upper_range = [4, 9]
bindings = [
    "player idle - 0 name:base pose",
    "player swing - 1 index:1",
    "player swing staff 1 name:staff swing",
    "npc idle - 0 index:0",
]
```

Binding fields are separated by single spaces. The last field contains a clip name or a zero-based
index. The clip name can contain spaces. Use `-` for unarmed, and an unsigned 32-bit variant. Lookup
keeps the character kind and variant when falling back from a weapon to unarmed. For a main action
it then looks up the configured fallback action for that kind, unarmed and with variant 0. Configure
the profile's idle action here. An overlay stops lookup after the unarmed attempt. A binding that
names a missing clip is an error. Share `ActionBindings` across characters to obtain one
`report_unknown` diagnostic per unknown action for the caller to log.

`layers_from_profile` fills absent player ranges from the profile. Ranges present in a character descriptor
take priority. NPCs use their descriptor. The runtime resolves names against the skeleton and rejects
out-of-bounds, reversed and overlapping ranges.

## Frame integration

`update_frame` selects LOD at row 0, remembers and advances controller frames or sets the explicit pose
frame, and collects events. It then asks the caller to cull and, if visible, updates plug detail,
trails, effect attachments and cloak in that order. Event consumption works for culled characters.
The caller supplies the CHR-051 LOD value and frustum check, and owns the attachment, facing and
movement inputs used by those stages.

`draw_frame` selects LOD again with the crowding row and reduced-detail offset, poses, submits skinning
for the selected part slots and collision part, then draws parts, plugs with their trails, effect
attachments and the cloak. The caller supplies the slots in profile order and implements the renderer
callbacks. The part and plug opacities multiply their respective texture alphas for source-alpha /
inverse-source-alpha blending.

## T-ANI-06 captures

The default suite marks T-ANI-06 as ignored. The opt-in test uses the `anim/` captures from spec 61.
It runs the developer viewer's REF-013/014 comparator against a full content package store. Each of
walk, attack, and death needs a capture that identifies its character clip and has either timed
PNG frames or a timing CSV with `t,event,frame_before,frame_after`. The viewer samples the PNG
sequences on the capture's fixed clock and uses the manifest's timing tolerance for CSV events.

Build `cs-viewer` with `--features dev`. Put it on `PATH` or set `CS_ANI_VIEWER` to the executable.
Set `CS_CAPTURE_STORE` to the content store containing `channels/live.release` and `blobs/`.

```sh
cargo test -p cs-world --test animation_reference -- --ignored --nocapture
```
