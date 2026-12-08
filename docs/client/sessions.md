# Play session fidelity

The developer client can record or replay a scripted play session against a running Crescent Siege server. It uses the live login, world session, input routing, layouts and renderer in a 1024 × 768 off-screen target. The client advances by exactly one simulation step per recorded tick. The server continues on its own clock.

Build with `cargo build -p cs-client --features dev`. Add `dev-plaintext` for an in-process or standalone developer server listening on a loopback IP. A standard developer build uses TLS with platform roots. Use a disposable server with the same release as the client and a precreated character. Supply its password in `CS_SESSION_PASSWORD`. An inline password in the manifest is supported for disposable synthetic fixtures. The release supplies the login realm. With loose content, pass `--realm <realm>` and use a server that admits the loose client's release number.

## Record a session

Start with a folder containing `capture.toml`, `steps.toml` and `checkpoints.csv`. The manifest names the session, the character's pose and game state, and the initial settings.

```toml
id = "synthetic-play"
kind = "session"
viewport = { width = 1024, height = 768 }

[session]
rate = 20
steps = "steps.toml"
video = "frames/frame-%05d.png"

[session.start]
account = { name = "ReplayFixture", world = 1 }
character = { name = "Replay Fixture", race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }
time_of_day = "12:00"

[settings]
"video.window_mode" = "windowed"
```

Use game time in `HH:MM` and a weather timeline such as
`weather = [{ t = 0, type = 1, amount = 20 }, { t = 12, type = 2, amount = 60 }]`.
Time `t` is in replay seconds, the type is the package's weather preset, and amount is a percentage.
Set `camera = "default"` or `camera = { yaw = 15, pitch = 25, distance = 7 }`. The angles
are in degrees relative to the character's heading and distance is in metres.
Set `hotkey_page` and `hotkeys = [{ page = 1, slot = 2, skill = 300 }]` using 1-based pages and slots
and the package's skill IDs. Fields ending in `_notes` are ignored within the start state.

In `[session.start.character]`, use the package's zone ID and position `[x, y, z]` in CS metres.
Heading is in degrees, with zero facing +z and positive angles clockwise from above. List the
the package's learned skill IDs in `skills` and the allocated points in `skill_points`, keyed by page
number or the release's skill-page key. Use `money`, `inventory = [{ slot = 5, item = 1001, count = 2 }]`,
and `equipment = [{ slot = 0, item = 1002 }]` to seed possessions. Inventory and numeric equipment
slots use the release's zero-based indices. An equipment slot can also use its profile key.

Standalone recording against `--server` uses the precreated character. Prepare its inventory,
money, skill points, height and heading on that server. The replay uses GM commands for time
and weather. The standalone path can also adjust class, level, equipment and horizontal position
using the existing GM commands.

The script starts in the world by default. Set `screen = "character_select"` in `[session.start]` to script entry into the world. Replay also recognizes a recording with an outgoing `SelectCharacter` in its traffic. The client applies any world-only GM setup when it first reaches the world.

Write `[[step]]` entries in nondecreasing `t` order. Times are seconds from the session start. The optional root `[session]` table in `steps.toml` can specify `rate`, which must match the session rate in `capture.toml`.

- `click`, `dclick` and `rclick` take `x` and `y`. The optional `hold` sets the seconds between each press and release, defaulting to one tick. A `control` such as `task_bar.base_task01/base_right/btn_00` places the pointer at the centre of that visible control in the current layout. Nested controls can use a slash-separated layout path after the window name. Use `entity = "<id>"` to click a placement in the live viewport.
- `drag` moves from `x1, y1` to `x2, y2` in a straight line, advancing the pointer each tick. Name controls with `control` and `target` (also accepted as `from_control` and `to_control`), or placements with `from_entity` and `to_entity`. Replay resolves each named endpoint when the drag starts. Choose `button = "left"` (the default) or `button = "right"` for the normal right-drag camera controls. The optional `duration` sets the travel time in seconds and defaults to one tick. Replay releases the button after the final movement tick.
- `move` takes `x, y`. `wheel` takes `x, y, clicks`. `key` takes `name` and optional `hold` seconds. `type` takes `text`.
- `wait` is a timeline marker. Put later actions at the desired time.
- `mark` takes `name`. Optional `kind` (`still` or `motion`) and `settle` must match the checkpoint row.

Add one `name,t,frame,kind,settle,draw_rate` row per mark. A still is sampled at `t + settle`. A motion checkpoint spans `settle` seconds from `t`. Use the session rate for `draw_rate` in a recording template. The recorder writes it and the nominal frame index into its output.

Add session-wide REF-010 `[[mask]]` entries to either `capture.toml` or `steps.toml`. Replay applies the union of the two files' masks. Each entry takes `rect` and `reason` and can include a time window such as `t = [0.5, 2.0]`. In `capture.toml`, use `[[checkpoint]]` with `name` and `mask` for one checkpoint or `[[frames]]` with `file` and `mask` for individual retained frames. Checkpoint and frame entries can also supply a REF-014 `align` table with an `event`, `dt` and optional `within`.

```sh
cs-client --dev --run-session ./template --content ./content/channels/live.release \
  --server 127.0.0.1:15100 --report ./recorded --record
```

The output is `recorded/session/<id>/`. It includes the script, manifest, checkpoint table, retained PNGs, their timestamps in `frames.csv` and the decoded client traffic in `traffic.csv`. The recorder writes `file,t` with the relative PNG path and session time in seconds. Replay also accepts `frame,t,grab,recorded_frame`, where `frame` is the retained PNG's number in `frames/frame-%05d.png` and `grab` and `recorded_frame` are informational. Replay rejects unknown columns and names them in the error. The `recording.json` file lists the open window rectangles for each retained frame and any setup notes. The recorder keeps full-rate samples in motion windows and samples roughly once a second elsewhere, plus still checkpoints. It drops consecutive identical images. Run each recording into a fresh output directory.

Recorded tables follow Q-998. A `draw_rate` at or above the session `rate` reads as `rate`, and 0 or below is an error. A checkpoint row's `t` is the grabbed frame used for sampling: it must be at or after its mark's `t`, and at most 0.25 s after it. `traffic.csv` times may be negative for traffic recorded just before the session's zero. Those rows are context only: replay never waits for them. Times stay finite and nondecreasing.

## Replay and read the report

```sh
cs-client --dev --run-session ./recorded/session/synthetic-play \
  --content ./content/channels/live.release --server 127.0.0.1:15100 --report ./report
```

For T-REF-03, point the developer client at the reference root and a content release
that contains both client and server assets.

```sh
cs-client --dev --run-captures ./reference \
  --content ./content/channels/live.release --report ./report
```

The runner starts a disposable loopback server with a temporary database and TLS certificate
for each live replay. It creates the capture's account and character, seeds the storage state
before login, and sets the hotkeys in the client. The character uses GM privileges only
while setting the time or weather, so NPC reactions and damage use normal player rules. It reports skills that the resulting class,
level and points do not imply. The runner can also find the reference root through
`CS_REFERENCE_DIR` and the release through `CS_CAPTURE_STORE`.

The runner's generated account names and passwords fit the release's `front.login` length limits. A preseeded login that exceeds them fails with the field and the limit, because the client would otherwise drop it without a message. Set `CS_CAPTURE_LOG` to a `tracing` filter such as `cs_server=debug,cs_client=info` to log a capture run to the console. A timeout names the screen, any message boxes and the visible windows. The start character may list `stats` (the stat values per profile stat key, as the reference character window shows them) and `free_stat_points`. The runner seeds them before entry, so derived HP and MP maximums match the recording (Q-1002). Without `stats`, the report masks the HP and MP gauges and numbers as `vary`, with that reason in `mask_reasons`. `quests = [{ id, state, count }]` (the profile's quest ids; `available`, `active`, `ready` or `done`; the current step's count) is seeded the same way (Q-1005). Before the first checkpoint, the replay answers or closes any quest pop-up, story scene or story text overlay the release opens on entry, and notes each one. A frame sampled at time T shows the steps with `t` < T. A step exactly at T takes effect from the next frame (Q-1003).

## Capture setups

Captures in `hud/`, `windows/`, `war/` and `entities/` use `start.toml` and `steps.toml`
beside `capture.toml`. Put the start fields at the top level of `start.toml` or under `[start]`.
A capture missing either sidecar is skipped with reason `no setup`. Put one mark in
`steps.toml` for each PNG listed by `[[frames]]` or `[sequence]`. Name the mark after the
file stem, such as `image` for `image.png`. Each mark samples a still on the 60 Hz replay clock.
If supplied, the mark's `kind` must be `"still"` and its `settle` must be `0`.
A screenshot with no frame list or sequence uses its frame mark as the final step.
The listed images retain their own masks, alignment and milestone. Use `compare = "ui"`
when the world position was unavailable. The report scores pixels within the visible UI window
rectangles. A checkpoint above tolerance gives a failing exit status.

| Start fields | Replay behavior |
| --- | --- |
| `account`, `character`, `money`, `inventory`, `equipment`, `skills`, `skill_points` | The disposable server database supplies the character's profile, pose, possessions and skill points. Learned skills follow the release's rules. Equipment accepts the release's slot keys, including `upper`, `belt`, `lower`, `hands` and `feet` where defined. |
| `screen`, `camera`, `hotkey_page`, `hotkeys`, `time_of_day`, `weather` | The replay selects the initial screen, sets the camera and hotkeys in the client, and applies time and weather through ordinary GM requests. |
| `clan.grade`, `clan.role` | The database is seeded before world startup. A `member` starts alongside a seeded offline chief. Use `chief` or `leader` for the replay character to lead. |
| `letters` | Public mail storage seeds each `from`, `title`, `text`, `coins` and `read`. `coins_taken` leaves the letter with no remaining coins. |
| `party.size`, player placement `party` | The replay character invites the selected player bots and the bots accept over the world connection. The size includes the replay character. The replay seeds additional members when there are too few selected placements. |
| `placements` | Each `id` identifies one `player`, `npc` or `monster`. `ground = [x, z]` samples terrain in metres. `ahead` offsets along the start heading, and `within` tries a point half the requested radius ahead, then to either side or behind if needed. An optional `heading` overrides the start heading in degrees. NPCs and monsters spawn from the converted `template`. `hold = true` suspends their AI until a `release_npc` event. |
| Player placement `name`, `nation`, `race`, `class`, `level`, `equipment`, `gm`, `friend` | Each player is seeded before server startup and joins through a bot login. Friend entries are seeded in the replay character's friends list. `gm` accepts a Boolean or a privilege level from 0 through 3. |
| `king`, placement `command_rank` | The report records the missing ruler or commander state as a setup note. |
| `server_notes` | Prose describing the capture realm's rates. The replay uses the release's authored rates. |

Each click or drag endpoint can name one control or one placement. Include the recorded
pixel coordinates in the step. Replay uses those coordinates for endpoints without a name.

List `[[server_events]]` in nondecreasing `t` order. Times use the replay clock and events
at the same time follow file order. Select the event with `event = "<name>"`.

| Event | Replay behavior |
| --- | --- |
| `die` | Uses the normal death path. Optional `entity` selects a placed player and optional `killer` credits a placed entity. Use `self` for the replay character. |
| `experience` | Applies the signed `amount` through the server's experience and level rules. |
| `zone_change` | Places the replay character in the package's `zone` using `position = [x, y, z]` in metres and optional `heading` in degrees. With no position, the replay uses the destination's authored start. |
| `notice_top`, `logos_shout`, `whisper` | Delivers `text` through a notice or chat message. `logos_shout` accepts `from` and `whisper` requires it. |
| `war_open`, `warmap_flags`, `warmap_score`, `warmap_flag_change` | Sends the war state, `owners` list, `nation1` and `nation2` scores, or `flag` and `owner` change. Optional `war` overrides the profile war for the current zone. |
| `release_npc` | Releases the held placement named by `entity`. |
| `remote_move`, `remote_turn`, `remote_emote`, `remote_attack` | Drive the named `entity` through the NPC hooks or real bot requests. Use `x`, `z`, optional `speed` in metres per second and `kind` of `move` or `stop` for movement, `heading` in degrees for turns, `emote` for actions and `target` for attacks. |
| `durability` | Applies `value` to the equipped `slot` through the GM durability command. `max` must match the item's release data. |

Some setups require engine functionality beyond the replay API. The runner reports a missing
prerequisite for `premium` (no public storage field), an overriding NPC `type`, NPC `dead`
or a `die` targeting an NPC (no spawn/death hook), `select_window` and `show_icon` (item extras),
or `provisions` (no equivalent war message).

Open `report/<id>/summary.json` for the checkpoint results and ranked region differences. Each checkpoint directory includes `scores.json`, the expected and actual images, and the per-channel difference image. Motion checkpoints have image directories for individual aligned pairs and a `run/` directory with the full fixed-rate sample window. Masked areas are grey in the difference image. Open window rectangles are in front-to-back order. Each unmasked pixel belongs to its frontmost window or one of the world categories below. The score used for ranking is the larger of the share of pixels above the channel limit and the largest channel mean divided by 255. Each reported failure includes the step that led to the checkpoint.

The reference image is located by capture time in `frames.csv`. Motion at a lower measured draw rate compares each retained reference frame with the best client frame in a forward window of one measured reference frame interval, unless an explicit alignment overrides it. Replay uses traffic timestamps to wait for known state-changing replies before dependent input. It receives live messages from the server throughout.

Each compared image pair has a `categories.png` beside its difference image. The report uses the replay's visible world at each pixel because the reference frames supply only RGB(A). It scores `sky` (including sun, moon and clouds, `#56b4e9`), `terrain` (including water, `#009e73`), `object` (zone shapes and flags, `#e69f00`), `character` (including equipment, cloaks and shadows, `#cc79a7`), and `effect` (including object effects and weather particles, `#f0e442`). Black marks UI, masked pixels and pixels without a world category. Unmasked pixels outside windows with no world category are scored as `unclassified`. A window whose name matches a world region appears under `ui/<name>`. The developer replay records categories with the frame's draw order, depth tests and alpha cutouts. A blended draw takes ownership only where its alpha exceeds 1/255, or for additive blending where its source contribution exceeds 1/255 in any working RGB channel. Additive blends with a destination-dependent source factor use its upper bound. With MSAA, the most frequent sample category wins, with ties resolved by sample order.
