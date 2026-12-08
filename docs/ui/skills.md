# Client skill foundation

The HUD registers `skills` and `class_change` from the window registry on world entry.
Both start hidden. The skill modules cover the window and provide the entry points for hotbar,
checks, cast, cooldown, buff and class-change work.

## Layouts and strings

Declare `skills` in the profile manifest's `parts.values`. Author the skill window
under `[window]` and the class window under `[class_window]` in `profile/skills.toml`.
This example remaps the points label, the first icon slot, and the class offer text.

```toml
[window]
slots = 6
ids = { points_free = "free_points", slot_0 = "icon_slot", group = "skill_panel" }
search = ["group", "root"]

[class_window]
ids = { message = "promotion_text" }
```

Search visits the direct children of each listed group in order. The last matching
child of the expected kind within a group wins. Skill slots match their authored
area kind when `slot_area_kind` is set. In the class window, `message`, `warning`
and `info` are text controls and `ok`, `cancel` and `accept` are buttons. The
HUD diagnostics and `cs-viewer` list missing canonical IDs (LAY-060). Controls
with no match are left inert.

For profile API 1.7 and later, supply `skills.class.offer` in the default language's
`skills` string namespace.
The other strings in SKC-090 are optional. `SkillString` lists the IDs and their
named arguments. Per-check override records go under `[messages]` in the profile
file. They can set a string, colour, silence, and ordered per-class string overrides.

## Session and rules

The world stub accepts all Skills requests, replies and updates alongside Items.
See [world stub fixtures](../tools/world-stub.md#skill-fixtures).

The registered `skill_tooltip(character, skill)` rule can return up to eight
`lines` with `control`, `string` and named `args`. Arguments can be numbers,
text, or `{ string = key }` records for localized text. The built-in tooltip
uses `skills.tooltip.lines` in order. The rule
`skill_client_check(character, skill, target, point, stage)` returns a record
with a `kind`, optional `text` string ID, and optional ARGB `colour`. Both rules
receive the local character's optional `selected_buddy`. The point is an optional
`{x, y, z}` record, the target is optional, and plain `rule` passes stage `main`.
The built-in check returns `{ kind = "ok" }`. The client uses the built-ins under Q-348.

The profile table registry provides the shared SKS-001 through SKS-008 tables.

## Shared hotkey bar

Item slots and skill slots use the same bar and character setting `state.hotkeys`.
The persisted references for skills use `skill:<id>`. Items retain the existing
`item:<id>` format, including items placed in item-skill mode. The reset and class
change policies apply to skill references across all pages and layouts.

`hotkeys.window.layouts` supplies ordered slot, icon, name, and count controls.
Grouped layouts can use the same IDs in every group. Layout and page buttons
resolve within the current group, and the layout choice is saved with the bar in
`state.hotkeys_layout`. The current page starts at page 1 on world entry.

After filling the visible page, the skill window gives the bar the current
area nodes and their skill IDs. Hiding the window clears those sources. The bar
checks eligibility when the gesture starts and again when the slot is assigned.
Hotkeys call `FrontRuntime::request_cast(skill, target)` for
the same checks and aiming used by other skill triggers.

Run `cargo test -p cs-client --test world_session t_skc_` for the headless bar
cases of T-SKC-04 and T-SKC-11.

The SKC hotkey settings are available through the profile for the hotkey work.

## Casting

Skill triggers enter through `FrontRuntime::request_cast`. The runtime checks the
local copy in `skills.check_order` and continues against the world scene when an
object ray is needed. Use `skill_light_check` for skill icon tints. The item
windows pass skill-bearing uses through the same checks. They allocate the item
request sequence and lock the source window when the resolved request is sent.

A ground trigger holds the aim marker until a point is fixed or the trigger is
cancelled. The fixed point keeps the cast circle through prepare. For an
`own_status` skill, the HUD supplies its buff rectangles with
`set_skill_status_regions` or forwards a right-click instance to
`pick_skill_status`. The cast runtime validates the instance against the latest
`StatusUpdate`.

The scene uses the same cast lifecycle as the headless stub. The local request
sequence is correlated to the server cast ID. A predicted cast can prepare and
fire on the frame clock, and its first projectile collision is held until
`SkillFire` confirms the cast. The server's effect entries supply the damage and
HP percentages. An entry waits for its cast's animation hit event up to
`skills.landing_wait`. Background casts own their effects independently of a
main cast's overlay and its input locks.

To exercise the fixed-frame stub acceptance cases, run
`cargo test -p cs-client --test world_session t_skc_`.

## Skill window

The window lists the client's `skill_trees`, `skills`, and `skill_pages` tables.
A matching form tree replaces ordinary trees. The window keeps the tree and page
when `window.rebuild_keeps_page` is enabled. A spend reply keeps the current view
so it can correct the predicted points in place. Level, class, and form updates
rebuild from the current character. The quest journal can supply its completed
IDs through `FrontRuntime::set_completed_skill_quests`.

A filled slot uses the known or unknown icon from the resolved skill and profile.
The light check uses the local vitals, status flags, zone, form, worn items, and
carried inventory. The front runtime retains the client rule sandbox from the
same loader as `RuntimeProfile`. The window calls bound shared rules for
knowledge, quests, costs, and timing and uses the built-ins for unbound rules.
The hotbar presentation can obtain the localized drag line and colour through
`FrontRuntime::skill_drag_tooltip`.

An NPC menu action of `skill_reset` requests a quote. The client displays it in
the registered `reset_bill` layout or an OK/Cancel box. The bill uses
`string_gold`, `btn_ok`, and `btn_cancel`. Enter accepts the displayed price and
Escape leaves the quote. A changed price requests confirmation again. A successful
reset applies `skills.reset_hotkeys` to saved skill references.

Run the headless window acceptance cases with
`cargo test -p cs-client --test world_session t_skc_`.

## Cooldowns and statuses

The HUD tracks cooldowns by skill and group. An own `SkillFire` starts the
timer from its cooldown field and applies the configured global cooldown to
other main skills. A full `Cooldowns` replaces the authoritative timers.
An entry with zero remaining clears its timer without ready feedback.
The hotkey bar draws its covers from `hotkeys.cooldown`. Set
`skills.window.cooldown_pie` to true to draw the same covers on the skill
window's current page. Both use the configured shape, direction and colour.
When a key expires, the HUD emits one configured UI sound and advances each
visible hotkey slot's flash by client time or by draw, depending on
`flash_frame_time`.

`StatusUpdate` supplies the buff bar and harmful HP-bar layers. Time shown
in the tooltip counts down from receipt. Cancellation sends the instance ID
and the icon stays in the bar until the server removes it. Right-click an
eligible entry while an item is picking an own status to send the item use.
Escape cancels the pick. When a held entry turns extended, the new remaining
time and the localized information line come from the same update.

The entity store resolves status and form draw scale separately from the
model. The scene applies status opacity, hands and attachments while the
client's HUD applies the own tint. Compatible form models can use the base
character's animations and bindings with their original hand items.

Run `cargo test -p cs-client --test world_session t_skc_` for the headless
cooldown, buff bar and status-picking scenarios.

## Class changes

An NPC menu's `class_change` choice sends `ClassChangeQuery`. The server's offer
selects the message and buttons. An available offer shows the first class's
localized name from the `classes` table and enables Accept and Cancel. Other
offers show OK. The optional warning appears when its string is defined.
Use `place = "centre_on_show"` in the registry and a root drag rectangle in the
layout to centre the window each time it opens and let players move it.

Accept sends the NPC and the first offered class in `ClassChange`. OK and Cancel
close the window without sending a request. A refused result uses
`skills.class.refused` and the configured skill error colour.

`ClassChanged` updates the local character page and rebuilds the skill window.
The shared bar applies `skills.class_change_hotkeys` to skill references on all
pages and layouts. For each affected character, the world plays the first
`skills.class_change_effects` row whose nation matches the character or is zero.

Run T-SKC-09 with `cargo test -p cs-client --test world_session t_skc_09`.
