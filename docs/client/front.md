# Client front runtime

`cs-engine::frame::FrameLoop` samples a `FrameClock` at F1 and passes the same
timestamp and step to every frame callback. The front runtime applies a pending
screen change at F1. It closes boxes, restores UI input, drops the old windows,
and enters the new screen before any other step can see it. F3 consumes asset
completions, F4 dispatches session events, F5 routes UI input and named actions,
F6 ticks the active screen, F7 advances audio, and F8 sends the outbox in order.
Headless frames skip platform pumping and rendering. Their mixer uses the
48 kHz sample clock and keeps fractional samples between frames.

The windowed client uses the native client area's physical size for the surface, world
viewport, camera aspect and UI layout. It reads the initial size after applying the display
mode, including on X11 without a window manager, and updates the viewport on resize. A
windowed startup can settle at the size the window manager provides. `ui.scale` controls
the size of HUD and UI elements within that viewport. Headless captures use their manifest's
viewport (PLAT-011, REN-002, LAY-050).

The headless boot command mounts loose packages in overlay order, validates
their profile, tables, compiled strings, front layouts and fonts, and walks
through startup to login. The boot command advances past the splash after its first frame.
It exits with code 0 when it reaches login. When the start-up check stops it with its box (a build or
content the launcher did not verify, no launch token, or content that does not load), it exits with
code 3 so scripts can tell the two apart (GST-006).
To boot with a local session fixture, use a developer build.

```sh
cargo run -p cs-client --features dev -- \
  --headless --content ./test-content --front-stub ./stub.toml --fixed-dt 0.033333333
```

`--fixed-dt` takes a value from 0.001 to 0.1 seconds. Virtual frame 0 has timestamp
zero and the requested step, rounded to f32. Later frames advance by that value.
The fixed clock disables frame-loop pacing. Real time starts with a zero step and
clamps steps to the configured maximum.

## Driving a session

A test or a capture host constructs `FrontRuntime` with `FrontContent` and a
`SessionPort`, queues `ScreenAction` values, and calls `FrameLoop::run`. The action
type also accepts TOML tables with `action` and optional `args`.

```toml
action = "world_list.connect"
args = { world = 1 }
```

`FrontRuntime::state` gives the active screen, visible window names, message box
roles and rendered text, character slots, cursor nation, camera path and time,
loading display, and exit status. `take_commands` hands options, homepage, save,
end-screen and exit requests to the host. The windowed host can call `run_ui`
with a platform adapter and obtain draw commands with `draw_ui`. The C1
headless screens exercise the runtime transitions. The windowed screen
controllers, select-scene rendering and capture driver build on them.

`create_points_left` gives the stat points the open create screen's row leaves
unspent, the number its `points` text shows (GST-117). The playtest smoke spends
them before it presses `create`, because `points_left` refuses a create while
any remain (GST-121). It presses `stat_up` for each creation stat in `order`,
one point at a time to each stat in turn, within `creation_stat_limits`, and reads
`create_points_left` after every press. A stat at its limit takes no more, and
the next stat takes the points. When a press spends nothing, it tries other places
on the button, those with no other control over them first. If the button still
spends nothing while its stat is below its limit, the create step fails, because a
player would meet the same button (Q-2642). The failure names the button, the
places pressed and what lies over them. A box posted after `create` also fails the
step at once and names the box.

Control paths come from the validated profile and fall back to the spec defaults.
An unmapped window has an empty tree, an empty control path binds nothing, and
the first unresolved nonempty path for a window is logged. Login, select and
create capture the full viewport while keeping their children in their placed
positions. Message styles, behaviours and argument names come from the profile
crate's GST-190 catalogue. The catalog resolves the text and title in the
player's language with fallback to the profile default language.

## Offline fixture

`StubConfig::parse` and `StubConfig::read` implement the same strict, bounded
reader. The stub uses an in-memory event queue and schedules replies against
the F1 frame timestamp. A delay is in seconds. Replies due at the same time are
delivered in the order they were scheduled. Closing a connection removes its
undelivered events.

```toml
account = { name = "tester", password = "fixture" }
last_winner = 1
notices = [{ title = "Test", text = "An offline notice." }]

[[groups]]
name = "Example group"
worlds = [{ id = 1, name = "Example world", band = "medium", status = "open" }]

[[characters]]
slot = 0
name = "Example"
nation = 1
race = 1
class = 1
level = 2
zone = 1
appearance = [0, 0]
equipment = [[0, 101]]

[answers.login]
result = "ok"
delay = 0.25

[answers.create]
result = "ok"
level = 3
```

Use `accounts` for multiple logins and `worlds` for a flat world list. Groups
use the profile's world-list separator. `motd` is an optional localized string ID.
Literal `notices` replace it when supplied. A fixture may set `content_release`
to exercise content version checks. Character IDs default to slot plus one.
The optional appearance list maps to `CharSummary`. A capture may supply an
omitted appearance with `set_appearance` before opening the port. For bare item
numbers in `equipment`, the loader uses the first free slot from the item's
authored `slots` list.

The accepted request keys and results are listed below. Each row also accepts
`delay` and either `disconnect = "reason"` or `drop = true` in place of
`result`. The former delivers the chosen disconnect reason then closes the
connection. The latter closes it without a message. Unknown keys, enum values
and contradictory fields fail during startup.

| Request key | Values of `result` |
|---|---|
| `connect_login`, `connect_world` | `ok`, `failed` |
| `hello_login`, `hello_world` | `ok`, `version`, `realm`, `maintenance`, `full` |
| `login` | `ok`, `bad_credentials`, `banned`, `already_online`, `rate_limited`, `maintenance` |
| `register` | `ok`, `name_taken`, `name_invalid`, `password_weak`, `disabled`, `rate_limited` |
| `create` | `ok`, `name_taken`, `name_invalid`, `slot_used`, `not_allowed`, `other` |
| `delete` | `ok`, `name_mismatch`, `not_found`, `level_too_high`, `not_allowed` |
| `logout` | `ok`, `countdown` |
| `server_list`, `select_server`, `ticket`, `select`, `zone_ready`, `return_to_character_select`, `disconnect` | `ok` |

`login` can supply `until` or `seconds` for its refusal, and `logout` and
`return_to_character_select` can supply a countdown in `seconds`. Leaving the
result unspecified uses the stub's ordinary response to the request.

## Loading contexts

The asset owner registers an ID, load class and manifest size in `Loading`.
F3 drains completions during play and may wait for blocking completions in
startup, select's black frames, zone loading, capture setup or the viewer's
open action. The default slice is 30 ms. Completion handlers can add new
dependencies before F3 checks the remaining work. The reported phase fraction
counts both ready and failed bytes, never decreases, and is 1 for a phase with
no work. An all-loaded wait also checks high and normal requests and GPU
uploads. Request IDs supplied by the host must remain unique across in-flight
work.

The front runtime chooses the loading window once at Start using the new zone
and the last known war winner. It reports GST-153 phases in order, including
objects and object effects after the colour map. A phase row controls the text
and the constant, interpolated or count-driven bar. The runtime sends
`ZoneReady` once after blocking phases and keeps the loading screen through
world data until it sees `ZoneEntered` for that zone. A capture can hold the
display at an explicit phase and percentage, or at a world-data page and count.
