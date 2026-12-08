# Local movement and camera

The client starts a movement session when it receives `EnterWorld`. It uses the entry tick and tick rate to
estimate server time. It runs local movement after UI routing once per engine frame, using the engine frame's
step. A fixed-step headless host calls `FrontRuntime::step_world` at the same point with a synthetic
`MovementWorld`. The windowed host uses the loaded zone and places the character model at the simulated result.

## Movement

`cs-world::movement` owns the gait, turn, collision, slide and fall calculations. `MovementWorld` supplies map
bounds, terrain heights and slopes, collision faces, and any nearby character collision data. The normal
zone adapter queries the same terrain, face grid and placed-object parts as the renderer. It derives the
ground target from the accepted step and continues falling toward it while the player is stopped.

The client uses the resolved bindings and profile values for the run switch, turning, and speed. Walking and
running use forward speed, and backing up uses signed negative speed. The client looks up the ID for
`move_speed` in the profile's `stats` table and applies percentage updates from the session. An absent stat
uses a factor of 1. The renderer resolves the movement action through the animation bindings. Changing gait
starts a new main clip and preserves the upper-body clip.

An open-ground click uses the zone ground ray. The profile chooses the initial direction from the screen or
the picked world point. Steering starts after the hold delay. Destination arrival is checked after movement
so a coarse step crossing the point stops without turning back. A configured `controls.move_marker` effect
marks the destination and briefly marks the player's feet when a step is blocked. Follow and chase accept an
entity and reach from the caller. The world screen keeps a lightweight view of entity positions for movement. The remote
entity renderer will supply loaded walk-on and platform triangles through `MovementWorld`.

## Reports and placement

The client reports the current position, heading, gait and signed speed at an accepted start, on a gait or
speed change, and every `move.report_interval` during motion. Repeated stop commands produce one transition
report. Falling and throttled heading updates can send further reports in stop mode because they carry new
position or facing. The server remains authoritative for the movement bounds in specs/43.

Corrections apply immediately when their modular sequence is newer and clear movement and follow state.
Teleports and zone entries use the placement as sent and restart the report timers. Zone changes cancel
auto-run. Teleports and respawns clear the target over the world session. A local entity motion echo is
discarded. The sequence counter and server tick estimate survive zone changes within the session.

## Camera

The follow camera stores the selected view, one pitch per view, shared behind/front zoom, and orbit yaw and
distance. The view is saved in per-character settings when it changes. Session values carry across zone changes.
The client uses the viewer camera's perspective and view math, converting the input spec's positive-down pitch.
Each frame it computes the eye from the current player placement and model height. Third-person views push
the eye through the zone face and terrain queries without changing the stored zoom. The first-person and
GM free-camera modes bypass that correction. The renderer continues to supply the zone far plane.

The tests use synthetic terrain and the scripted world session. The stub records protocol messages and delivers
scripted corrections. Movement acceptance and corrections computed by the live server are covered by T-WLD-01.

## Picking and targeting

The cursor ray goes through the centre of the physical pixel. Cursor picks use the last displayed character
poses, including their skinned collision parts and drawn LOD. The ground and event-object queries start at
the near plane. Key picks search the entity store and can select known characters beyond the draw range.

Selection sends `Target` through the world session. A change stops an active attack with `AttackStop`.
Activation sends one `AttackStart` for a hostile target. The server drives subsequent swings. A target's
death or despawn terminates the local attack state without an extra request. In click-to-move views, pursuit
uses horizontal distance and the Rust default from Q-348, half the sum of the two collision radii plus the
equipped weapon's reach. The built-in WAR-006 row applies until M12 zone and clan updates are available.

Right press interacts with the selected NPC or event object in range. An NPC type listed in
`interact.confirm` uses the profile's Yes/No text. Ground aiming can be driven by a skill host or script
through `aim_at_ground`. The current point follows the ground pick, an intervening world object or a hostile
player under the cursor. A left press fixes that point and Escape cancels. The world effect runtime draws
configured aim and cast-circle effects.

A headless host can pass a synthetic `PickScene` to `step_world_with_picks` at the normal post-UI step.
T-INP-05 and T-INP-06 exercise this path with the scripted session.
