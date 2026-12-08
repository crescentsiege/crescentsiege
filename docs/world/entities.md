# Client entities

The world screen creates a `cs_world::entities::EntityStore` on `EnterWorld`. It keeps
the local player's entity ID separately from the character ID. Session messages update
the store before reaching the host's inbox, including spawns during zone loading.
Headless hosts can inspect the records through `FrontRuntime::world_entities` and
advance motion and timers through `step_world` with a synthetic `MovementWorld`.

## Interest and motion

The server controls interest through spawn and despawn. A replacement spawn resets
the record, cancels fading and drops strikes from or to the previous instance. Zone
change removes remote records and retains the local player. Returning to character
select or closing the connection clears the store.

Remote records seek the latest wrapping tick and stop at its goal. The movement hold
keeps the last moving action for a short time. Catch-up increases displacement, and
the animation rate uses the reported speed divided by the mode speed. A spawn counts
as a ground sample on the first motion frame. Ground queries use the sent height at
the goal and the displayed height while seeking. A height-only segment takes the
goal height immediately when no ground is found. A missing NPC template is logged
once and resolves to empty hands, zero base speeds and no model or template link.

Hidden enemies immediately lose collision, picking and sound eligibility while their
body opacity fades. Opacity combines the looks, spawn or load fade, removal fade and
hidden terms. Character skin and attachments use the transparent pass below full opacity.

## Dressing and drawing

`EntityScene` requests outfits in own, selection and camera-distance order. Background
requests load descriptors and animation data and apply item dressing. The render thread
stages parts and plugs and pumps texture uploads within the texture cache's frame budget.
Character parts and animation sources are shared across instances. The placeholder
uses its own binding kind and has no clip sound, strike events or world shadow.

`EntityLooks` records a new outfit revision. The scene retains the previous outfit
until the requested pieces are ready. Missing pieces use the slot's default, and texture
uploads that miss the swap timeout can still replace those defaults when ready.
The scene retains playback across a swap with matching skeleton, timeline and clip
assets. It reselects the base action for a changed look or weapon kind.

Every loaded character advances its controller before draw selection. The scene applies
crowding, then caps the visible set by camera distance with reserved priority for the
own entity and current selection. A limit of one can draw both. Bundles are outside
the character limit. A bundle can use a configured shape and its solid collision mesh,
or a looks descriptor. The scene exposes shape hit tests to the input host.
Visible ready characters use the shared shadow-mask renderer with the world ground
height, ground normal, current sun angle and instance opacity.

## Actions, strikes and death

The entity bindings select clips by kind, look, weapon and action. The base action
follows motion, posture and combat stance. Event-driven overlays can play once on
the main controller or on the upper range while moving. The scene passes clip
sound events and resolved strikes to `cs-audio` using each character's displayed
position and outfit sound slots. This happens independently of culling.

An `AttackResult` updates HP on receipt. Its impact waits for the attacker's first
`hit0` event when a suitable overlay is ready, bounded by `strike_wait`. A replacement
result from the same attacker resolves the previous strike first. A successful impact
can emit sound, a hit or critical effect and a reaction on a living target.

Death immediately disables character contact. Death presentation waits for pending
strikes, starts the death clip and effect, and stops outfit effect plugs. The corpse
begins on clip completion or at `die_max`, whichever comes first. With no clip it
begins at `die_max`. A `died` despawn starts its fade once the corpse exists. Remote
NPC and monster corpses also support timed removal. A cleared dead bit revives the
character, and the local player respawns without blending.

## Shared objects

The latest spawn linking an event drives every placement with that event ID. The
explicit spawn link takes precedence over the template link. When it leaves, the latest
surviving linker takes over. Initial visibility and state return once the last linker
leaves. A linked object with no motion row remains visible with its parts at rest.
