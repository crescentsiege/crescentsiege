# Play session fidelity

The developer client can record or replay a scripted play session against a running Crescent Siege server. It uses the live login, world session, input routing, layouts and renderer in a 1024 × 768 off-screen target. The client advances by exactly one simulation step per recorded tick. An external server continues on its own clock; the replay's own embedded server keeps the replay's clock (see below).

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
character = { name = "ReplayFixture", race = 1, class = 1, level = 1, zone = 1, position = [5, 0, 5], heading = 0 }
time_of_day = "12:00"

[settings]
"video.window_mode" = "windowed"
```

Use game time in `HH:MM` and a weather timeline such as
`weather = [{ t = 0, type = 1, amount = 20 }, { t = 12, type = 2, amount = 60 }]`.
Time `t` is in replay seconds, the type is the package's weather preset, and amount is a percentage.
Set `date = "YYYY-MM-DD"` to give the game date at the session's start. It is read as `capture.toml`'s `date`.
The replay sets it with the GM `clock` command, together with the start's time of day, before it sets the hour.
It then waits for the server's new time to reach the client, so the client scene takes the date (and its moon phase).
A refused command is noted. Without `date` the replay keeps the server's date.
Set `cloud_offset = [u1, v1, u2, v2]` to give both cloud UV sets' offsets at the session's t = 0. Without it
the replay sets `[0, 0, 0, 0]` and notes the default, so the clouds never depend on how long the setup ran.
Set `camera = "default"` or `camera = { yaw = 15, pitch = 25, distance = 7 }`. The angles
are in degrees relative to the character's heading and distance is in metres.
Set `hotkey_page` and `hotkeys = [{ page = 1, slot = 2, skill = 300 }]` using 1-based pages and slots
and the package's skill IDs. Fields ending in `_notes` are ignored within the start state.

In `[session.start.character]`, use the package's zone ID and position `[x, y, z]` in CS metres.
`name` is the synthetic name the character has on both sides. The replay creates and logs in its character with
it. The name must pass the release's character-creation name checks: the name rule's characters and length, at most
32 bytes, the store's name limit and the blocked-word filter. A name that fails is a setup error that names
`session.start.character.name`. Without `name`, the replay generates a name.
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

- `click`, `dclick` and `rclick` take `x` and `y`. The optional `hold` sets the seconds between each press and release, defaulting to one tick. A `control` such as `task_bar.base_task01/base_right/btn_00` places the pointer at the centre of that visible control in the current layout. Nested controls can use a slash-separated layout path after the window name. Use `entity = "<id>"` to click a placement in the live viewport. An `rclick` whose `entity` names an `npc` placement that is not the character's target gets a selecting `click` on the same point 0.3 s earlier, since a right press interacts only with the current target.
- `menu = "server"` on an `rclick` with an `entity` naming an `npc` placement stands for a menu opened by command: the frames show the menu with no selection. Replay adds no selecting click, and the right press itself selects nothing. Once it has played, replay asks the server to interact with that NPC, as talking to it does, waits for the NPC's menu and notes the character's target. If the NPC already is the target, the right press talks to it itself and replay asks for nothing. `menu` is refused on other steps, with any other value, and without such an `entity`.
- `drag` moves from `x1, y1` to `x2, y2` in a straight line, advancing the pointer each tick. Name controls with `control` and `target` (also accepted as `from_control` and `to_control`), or placements with `from_entity` and `to_entity`. Replay resolves each named endpoint when the drag starts. Choose `button = "left"` (the default) or `button = "right"` for the normal right-drag camera controls. The optional `duration` sets the travel time in seconds and defaults to one tick. Replay releases the button after the final movement tick. A right drag also reports each tick's step as raw motion. While the client holds the cursor at the press position for a right drag (`input.hold_cursor_on_drag`, on by default), the pointer moves as a real one does under that hold: each tick puts the cursor at the held position plus that tick's step, so the camera turns by each step in `cursor` and `raw` drag motion alike, and the button is released at the held position.
- `move` takes `x, y`. `wheel` takes `x, y, clicks`. `key` takes `name` and optional `hold` seconds. `type` takes `text`.
- `wait` is a timeline marker. Put later actions at the desired time.
- `mark` takes `name`. Optional `kind` (`still` or `motion`) and `settle` must match the checkpoint row.

Add one `name,t,frame,kind,settle,draw_rate` row per mark. A still is sampled at `t + settle`. A motion checkpoint spans `settle` seconds from `t`. Use the session rate for `draw_rate` in a recording template. The recorder writes it and the nominal frame index into its output.

Nothing is masked: the report scores every pixel of every checkpoint (REF-032). `[[mask]]`, a checkpoint or frame entry's `mask`, `vary`, `log_text` and `compare` are unknown keys, and a capture that has them fails to load with an error naming the key. In `capture.toml`, a `[[checkpoint]]` entry gives one checkpoint's REF-014 `align` table (`name` and `align`, with an `event`, `dt` and optional `within`), and a `[[frames]]` entry gives a retained frame's `align` or `milestone` (`file` and either field).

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

By default a live replay runs one client step per recorded frame, at the capture's `rate` (a step of 0.1 s at
`rate = 10`). To run the world finer, add `--world-rate <steps a second>`, for example `--world-rate 30`: each
recorded frame of 1 ÷ `rate` s is then split into the fewest equal client steps that make at least that many a second
(three at `rate = 10`). The extra steps run before each recorded frame and take no input; inputs, server events,
checkpoints and grabs stay on the recorded frames, and the server's clock follows the steps as before. The report notes
the steps per frame. Steps shorter than 1 ms are refused. Only `--run-captures` takes the option.

The replay's embedded server keeps the replay's virtual clock, not real time (Q-2023, REF-030). Its timers, NPC
moves, respawns and every other timed server rule run on a clock that moves only when the replay moves it. Before each
client step the server first takes everything the client has sent, then runs its simulation to the step's time on the
replay clock (the step number times the fixed step), settling at each millisecond: its tasks, its storage and its
password hashing finish before the clock moves on. The step then receives everything the server sent up to that time,
since a marker the server sends after it shows that all of it has arrived. Before the character is in the world there
is no one to send the marker to: the step's traffic then ends once the client's network thread, too, has run out of
work, having read and queued all that the settled server sent, not after a quiet period in real time. Likewise, the
client's requests are written to the server before it takes them, and an event the client's network thread queues
while a step runs (a connection opening, say) waits for the next step boundary rather than reaching the step that
happens to poll for it. So the login, character selection and entry replies
reach the same steps however promptly the client's network thread runs, and the character enters the world at the
same step and server time on every run. A wait outside the client's steps (a setup
waiting for a reply, say) moves the server's clock on by 10 ms at a time while it finds nothing, so it ends at the same
server time on every run. A setup wait gives up after its length on the server's clock, not in real time. Before the
replay acts on the server for the character (a GM command's privileges, a server event), the server first takes what
the client has sent. While the client loads a zone's assets, which takes real time, its steps leave the server's clock
where it is, so the server sees the client ready at the same time on every run. So two replays of the same capture
receive the same server traffic, NPC moves and timings included, at each frame, however fast or slow the run draws. The
server's clock runs ahead of the client's steps only by what such waits consumed, and behind them by the steps a zone's
loading took; the server sees the same times on every run. Spawns are not frozen: the zone's own NPCs move and act
as the server rules say. The smoke run and replays against an external server keep real time.

On the same clock, what the client draws depends only on the step and the traffic, not on how long its own loads take
(Q-2023, REF-030). In play, a character's look loads on worker threads and its textures and meshes decode on others;
each is used from the first frame after it is ready, so a look that loads a few frames later starts its idle, its
fade-in and its attached effects a few frames later, and a texture that arrives later shows its placeholder for longer.
A replay on its virtual clock instead loads the looks on worker threads it waits for at each step boundary, before the
world's update, and finishes every texture and mesh the world asked for before the update looks at it and before the
frame is drawn. A look the client asks for in one step is therefore drawn from the next, with its idle, its fade and its
effects started there, however long it took to load; the animation, effect and scene clocks advance only by the fixed
step. A developer build can hold the replay's load threads with `CS_LOAD_TEST_HOLD_MS=<n>`: each stops for n ms before
the loads of a step, as on a busy machine, and the replay draws the same frames. Play, the smoke run and replays against
an external server use their loads as soon as they are ready. With `CS_CAPTURE_LOG=replay_sync=debug`, a replay on its
virtual clock also logs, after each world update and with the replay's step, what the update changed of the world's
loads: each look drawn (its look, model, clip, animation frame and effect clocks), each clip change, the entity's size,
the world's effect instances, the target marker's selection and placement, the texture and mesh caches' counts and each
failed texture or mesh. The lines hold no addresses or wall times, so the logs of two runs can be compared line by line.

The runner's generated account names and passwords fit the release's `front.login` length limits. A preseeded login that exceeds them fails with the field and the limit, because the client would otherwise drop it without a message. Set `CS_CAPTURE_LOG` to a `tracing` filter such as `cs_server=debug,cs_client=info` to log a capture run to the console. A timeout names the screen, any message boxes and the visible windows. The start character may list `stats` (the stat values per profile stat key, as the reference character window shows them) and `free_stat_points`. The runner seeds them before entry, so derived HP and MP maximums match the recording (Q-1002). Without `stats`, the HP and MP gauges and numbers are scored like the rest of the frame. `quests = [{ id, state, count }]` (the profile's quest ids; `available`, `active`, `ready` or `done`; the current step's count) is seeded the same way (Q-1005). Before the first checkpoint, the replay answers or closes any quest pop-up, story scene or story text overlay the release opens on entry, and notes each one. A frame sampled at time T shows the steps with `t` < T. A step exactly at T takes effect from the next frame (Q-1003).

## Capture setups

Captures in `hud/`, `windows/`, `war/` and `entities/` use `start.toml` and `steps.toml`
beside `capture.toml`. Put the start fields at the top level of `start.toml` or under `[start]`.
A capture in those folders missing either sidecar is skipped with reason `no setup`. A capture in
any other folder that has both sidecars, such as a `ui/options-*` capture recorded from a setup,
is also replayed as a live session (Q-2211). Without them it keeps its own route, such as the
developer options page. Put one mark in
`steps.toml` for each PNG listed by `[[frames]]` or `[sequence]`. Name the mark after the
file stem, such as `image` for `image.png`. Each mark samples a still on the 60 Hz replay clock.
If supplied, the mark's `kind` must be `"still"` and its `settle` must be `0`.
A screenshot with no frame list or sequence uses its frame mark as the final step.
The listed images retain their own alignment and milestone. Every checkpoint scores the whole frame: the
world outside the windows, and every pixel inside them, the world behind translucent windows and log
windows' lines and scroll tracks included. A checkpoint above tolerance gives a failing exit status.
The recorded frame's windows come from the recording's
`recording.json` when it lists the frame. Otherwise they come from an optional top-level
`windows = ["<registry window>", …]` in `capture.toml`, which applies to every frame of the capture. Without
either list, the run's own open windows stand in. Names match the run's registry window names exactly. A
listed window the run has open is a region over the run's rectangle for it. A listed window the run does not
have open fails the checkpoint with `failure = "WINDOW_NOT_OPEN"`, whether or not the list gives its rectangle.
Its region is reported with `open = false`, behind the run's windows, over the listed rectangle where there is one,
and the frame lists such windows under `closed`. An empty name in `windows` is refused.

| Start fields | Replay behavior |
| --- | --- |
| `account`, `character`, `money`, `inventory`, `equipment`, `skills`, `skill_points` | The disposable server database supplies the character's profile, pose, possessions and skill points. Learned skills follow the release's rules. Equipment accepts the release's slot keys, including `upper`, `belt`, `lower`, `hands` and `feet` where defined. |
| `character.zone` in a war zone | A start in a war zone with no war open at login is sent home by the server (WAR-022). No war is open when the start's `war` names none that holds the zone. The replay logs in where the server places the character. Before the first step it moves to the start's zone and position with the GM `goto` command, the same on the embedded and an external server. It then waits for that zone's first world frame and records a setup note. The move keeps the placed heading, so a different start heading is noted. A refused move, or one that does not bring the character into the start's zone, fails the replay with a setup error. |
| `screen`, `camera`, `hotkey_page`, `hotkeys`, `time_of_day`, `date`, `weather` | The replay selects the initial screen, sets the camera and hotkeys in the client, and applies time, date and weather through ordinary GM requests. |
| `clan.grade`, `clan.role` | The database is seeded before world startup. A `member` starts alongside a seeded offline chief. Use `chief` or `leader` for the replay character to lead. |
| `letters` | Public mail storage seeds each `from`, `title`, `text`, `coins` and `read`. `coins_taken` leaves the letter with no remaining coins. |
| `party.size`, player placement `party` | The replay character invites the selected player bots and the bots accept over the world connection. The size includes the replay character. The replay seeds additional members when there are too few selected placements. The character invites them in placement order, seeded members last, spaced by the server's `party.invite_interval`, so the client lists the character first and then the members in that order (Q-1894). |
| `party.leader` | The party member that leads the start's party: the `id` of a player placement in the world with `party = true`, or `"character"`, the default, which keeps the row above. Any other value is a setup error. Either leader invites in placement order. With a placed leader, the leader's connection invites the replay character first, then the other members in placement order, seeded members last, spaced by the server's `party.invite_interval`. The other placed members accept the leader's invitations. The character's client gets the invitation box and the replay answers it Yes, as the box's Yes button does, so the client builds its party copy from the server's messages: the leader first, then the character, then each later member. No lead changes hands, so no new-leader line is printed. The report notes the rows the client lists, or how they differ from the expected rows (Q-1890). |
| `[[sealed]]` (`slot`) | Each entry names a bag slot the start fills with one `char_seal.sealed_items` item; a slot listed twice, a slot the start leaves empty or fills with a stack, an item the release does not list as sealed, and an account with no free character slot are setup errors. Before entry the replay creates a copy of the start character on its account, in the lowest free character slot and under another name, since a sealed character keeps its name reserved: the start's name with a number from 2 added (shortened to fit), or `Sealed` and the number, the first the release's name rules accept that no character holds. The copy has the start character's nation, race, class, appearance, level, stats and worn items (with new serials). The replay then seals it into the item through the store's seal write, the commit the server's own seal makes, which takes the copy off the account. The server's seal lookup for the item's serial answers with the copy. A setup note names the copy (Q-1897, Q-1899). |
| `[server]` | Server profile values the replay's server runs with in place of the release's, for a recorded realm that had a feature on that the release leaves off: quoted dotted profile keys such as `"char_seal.enabled" = true`, and `server_notes`, the note saying what in the capture shows them, which a table that sets any value must give. A key outside the profile schema, a value of the wrong type, and `mall.enabled` (the start's `mall` sets it) are setup errors, and so is a key no file of the release's server profile sets. Before the server starts the replay writes a copy of the release whose profile files hold the values, its other content linked to the release's, and the server loads it; the client keeps the release and accepts the copy's digest. A setup note gives each value and the release's (Q-1905). |
| `placements` | Each `id` identifies one `player`, `npc` or `monster`. `ground = [x, z]` samples terrain in metres. `ahead` offsets along the start heading, and `within` tries a point half the requested radius ahead, then to either side or behind if needed. An optional `heading` overrides the start heading in degrees. NPCs and monsters spawn from the converted `template`. `hold = true` suspends their AI until a `release_npc` event. |
| Player placement `name`, `nation`, `race`, `class`, `level`, `equipment`, `gm`, `friend` | Each player is seeded before server startup and joins through a bot login. Friend entries are seeded in the replay character's friends list. `gm` accepts a Boolean or a privilege level from 0 through 3. |
| Player placement `hp_fraction`, `mp_fraction` | A number from 0 to 1, default 1: the share of the placed player's derived maximum HP or MP it starts with, for bars a frame shows part-full. A value outside 0 to 1 or not a number is a setup error, and so is either key on an `npc` or `monster` placement, on a `dead` player or on one with `online = false`. The maximums come from the release's rules, so the replay takes them from the server: the player's bot selects its character, reads the maximums from its world entry, and returns to the character list before entering any zone; the replay then stores the shares as the character's current HP and MP, and the bot selects it again. Each share is rounded down, as the server rounds its own percentages of a maximum, with at least 1 HP for a share above 0; `hp_fraction = 0` stores 0 HP, as `dead` does. The member's party row, its own entry and what others see of it carry these values. For a party member the report notes the HP and MP the client's party row has (Q-1906). |
| `king`, placement `command_rank` | The report records the missing ruler or commander state as a setup note. |
| `server_notes` | Prose describing the capture realm's rates. The replay uses the release's authored rates. |
| `cloud_offset` | Four finite numbers. After the world update of the session's first tick in the world, and before that frame is drawn, the replay sets both cloud UV sets' offsets to them (or to zero) and restarts the scroll timer. The clouds scroll on from there. Smoke runs are unaffected. |
| `notices`, `notices_at` | The replay's server sends the listed lines (at most 16, `#` lines as headings) as `NoticeLines` when the character enters the world, and the replay waits for them before the arrival frame. `notices_at` sends them that many seconds after entry instead (a finite number, 0 or more, default 0), for a capture whose notice window is open at its mark after steps that would close an earlier one. The delayed send follows the replay's clock, as the steps and timed server events do, counted from the run's own arrival after an `arrive` step; the entry does not wait for it, and the run lasts until it is sent. `notices_at` without `notices` is a setup error. Sessions on an external server send no notices (Q-1898). |
| `mall` | The replay's server offers the premium store (`mall.enabled`), so NPC menus show their store choice whatever the release's own setting. Give `mall = false` for a recording made with the store off. Sessions on an external server and smoke runs are unaffected. |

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
| `war_open` | Runs the server's own war opening (WAR-011, Q-2575): the war state to every player, the war's `opened` notice and, when the war has an end, its timer. Optional `minutes` (a positive integer) is the war's `max_minutes` for this opening. Optional `war` names the war; without it the replay opens the profile war holding the next `zone_change` zone, else the profile's only nation war. |
| `warmap_flags`, `warmap_score`, `warmap_flag_change` | Sends the `owners` list, `nation1` and `nation2` scores, or `flag` and `owner` change. Optional `war` overrides the profile war for the current zone. |
| `release_npc` | Releases the held placement named by `entity`. |
| `remote_move`, `remote_turn`, `remote_emote`, `remote_attack` | Drive the named `entity` through the NPC hooks or real bot requests. Use `x`, `z`, optional `speed` in metres per second and `kind` of `move` or `stop` for movement, `heading` in degrees for turns, `emote` for actions and `target` for attacks. |
| `durability` | Applies `value` to the equipped `slot` through the GM durability command. `max` must match the item's release data. |

Some setups require engine functionality beyond the replay API. The runner reports a missing
prerequisite for `premium` (no public storage field), an overriding NPC `type`, NPC `dead`
or a `die` targeting an NPC (no spawn/death hook), `select_window` and `show_icon` (item extras),
or `provisions` (no equivalent war message).

Open `report/<id>/summary.json` for the checkpoint results and ranked region differences. Each checkpoint directory includes `scores.json`, the expected and actual images, and the per-channel difference image. Motion checkpoints have image directories for individual aligned pairs and a `run/` directory with the full fixed-rate sample window. Open window rectangles are in front-to-back order. Each pixel belongs to its frontmost window or one of the world categories below. The score used for ranking is the larger of the share of pixels above the channel limit and the largest channel mean divided by 255. Each reported failure includes the step that led to the checkpoint.

The reference image is located by capture time in `frames.csv`. Motion at a lower measured draw rate compares each retained reference frame with the best client frame in a forward window of one measured reference frame interval, unless an explicit alignment overrides it. Replay uses traffic timestamps to wait for known state-changing replies before dependent input. It receives live messages from the server throughout.

Each compared image pair has a `categories.png` beside its difference image. The report uses the replay's visible world at each pixel because the reference frames supply only RGB(A). It scores `sky` (including sun, moon and clouds, `#56b4e9`), `terrain` (including water, `#009e73`), `object` (zone shapes and flags, `#e69f00`), `character` (including equipment, cloaks and shadows, `#cc79a7`), and `effect` (including object effects and weather particles, `#f0e442`). Black marks UI and pixels without a world category. Pixels outside windows with no world category are scored as `unclassified`. A window whose name matches a world region appears under `ui/<name>`. The developer replay records categories with the frame's draw order, depth tests and alpha cutouts. A blended draw takes ownership only where its alpha exceeds 1/255, or for additive blending where its source contribution exceeds 1/255 in any working RGB channel. Additive blends with a destination-dependent source factor use its upper bound. With MSAA, the most frequent sample category wins, with ties resolved by sample order.
