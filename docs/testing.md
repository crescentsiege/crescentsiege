# Test doubles for fast unit tests (TST-007)

specs/60 TST-007 asks for unit tests that run in process with no socket, GPU, window, release download,
external data or wall-clock wait, and for each crate to offer the doubles its users need. This page lists
the doubles of the server crates (sections 1 to 5) and of the client crates (section 6), and how to use
them from any crate, including content tools. Section 7 says which tests count as TST-007 unit
tests for the TST-040 trace check, how unit tests that need a GPU run, and names its temporary ratchet.
Section 8 lists the modules TST-045's coverage measure leaves out.

The rule for every double here: it replaces **only I/O and time**. Frames, encoders, tables, the profile
loader, the rule host, storage SQL and the session code are the real ones, so a test cannot pass against a
fake of the code under test.

| Double | Where | Replaces | Keeps real |
|---|---|---|---|
| in-memory transport | `cs_net::testing` (feature `testing`) | TCP socket, TLS, PROXY preface | `Connection` reader and writer, frame encoding and compression, frame limits, timeouts, pings, pre-decode and extension hooks, queues, admission check |
| bot on any transport | `cs_bot::Bot::from_connection`, `Bot::over` (feature `testing`) | the connect step | every bot helper and the protocol |
| in-process server | `cs_server::server::Harness` (feature `test-hooks`) | listeners, the database file, the tick timer, the world, limits and storage clocks, the status socket | content loading, sessions, zones, rules, the storage task and its SQL |
| in-memory storage | `cs_storage::SqliteStorage::open_in_memory` | the database file | schema, migrations, every query |
| stepped clocks | `cs_net::limits::ManualClock`, `cs_storage::ManualClock`, `Harness::advance` | the system clocks | everything that reads them |

## 1. In-memory transport: `cs_net::testing`

Enable it in the crate that tests:

```toml
[dev-dependencies]
cs-net = { path = "../cs-net", features = ["testing"] }
```

One connected pair, with the peer addresses the test chooses:

```rust
use cs_net::testing::{MemoryPair, memory_pair};

let (client, incoming) = memory_pair(MemoryPair {
    client_addr: "203.0.113.9:4242".parse()?,   // what the server end sees as its peer
    ..MemoryPair::default()
})?;
let (to_server, mut from_server) = client.split();          // ClientConnection, as cs_net::connect returns
let (to_client, mut from_client) = incoming.split_with(hook); // Incoming, as Listener::accept returns
```

`MemoryPair` also carries each end's `ConnectionConfig` (frame limits, timeouts, queue sizes) and the pipe
size. Both ends run the real connection tasks; the bytes between them are the real frames.

A listener without a socket, for code that serves a `cs_net::Listener`:

```rust
use cs_net::testing::MemoryListenerConfig;

let mut config = MemoryListenerConfig::new("127.0.0.1:15100".parse()?);
config.admission = Some(limits.admission_check());       // LIM-001 to LIM-004 run on the chosen peer
let (listener, connector) = cs_net::Listener::in_memory(config)?;
let client = connector.connect("203.0.113.5:1000".parse()?)?;   // a ClientConnection
let incoming = listener.accept().await?;                          // the matching Incoming
```

A refused admission returns `ConnectError::Admission` to the caller and reaches `accept`, a full accept
queue answers `Disconnect` as the bound listener does, and `accept` reports a broken pipe after the last
connector is dropped. `client_over` and `incoming_over` start an end on any `AsyncRead + AsyncWrite` stream.

Time: connection timers (first message, login deadline, ping, idle, queue-full) read Tokio's clock. Use
`#[tokio::test(start_paused = true)]` and `tokio::time::advance` to step them; nothing sleeps.

## 2. cs-bot on any transport

`Bot::from_connection(ClientConnection)` is always available: give it the client end of `memory_pair` or of
a `MemoryConnector`. With cs-bot's `testing` feature, `Bot::over(stream, server_addr)` takes any byte
stream. Every helper (`hello`, `login`, `select_server`, `ticket`, `select_character`, `zone_ready`,
`move_input`, …) works as it does over TLS.

## 3. In-process server: `cs_server::server::Harness`

```toml
[dev-dependencies]
cs-server = { path = "../cs-server", features = ["test-hooks"] }
cs-bot = { path = "../cs-bot" }
```

```rust
use cs_server::server::Harness;

let release = build_a_small_release();                       // a folder, written by the real writers
let mut config = Harness::config(&release.root, "synthetic-test")?;
config.worlds[0].simulation_seed = Some(9684);               // any ServerConfig field can change
let harness = Harness::start(config).await?;

let mut login = harness.connect()?;                          // cs_bot::Bot on the login listener
let mut world = harness.connect_world(1)?;                   // … on world 1's listener
let chosen = harness.connect_from("203.0.113.7:1000".parse()?)?;   // with a chosen peer address

harness.storage().create_account("Player", hash)?.await?;    // the real storage task, in memory
harness.tick(2).await?;                                      // two simulation ticks in every zone
harness.tick_zone(1, 2, 5).await?;                           // five ticks in world 1, zone 2
harness.advance(Duration::from_secs(90)).await?;             // world, limits and storage clocks
harness.server();                                            // the Server: its *_for_test hooks and services
harness.shutdown().await?;                                   // saves, disconnects, drains storage
```

What it does:

- **Content** is loaded from the release folder by the server's real loader. Build the folder in a
  `tempfile::TempDir` with the real writers; `crates/cs-server/tests/support/synthetic_release.rs` builds
  `cs-testdata`'s synthetic package that way in under 0.2 s and takes replacement files
  (`profile/…`, `tables/…`, `zones/….cszsrv`).
- **Connections** come from in-memory listeners (section 1). After accept, a session runs the same
  `net::session::run` as a socket session, with the server's limits as its admission check.
- **Storage** is `SqliteStorage::open_in_memory` behind the real bounded storage task.
- **Ticks** run only when stepped (`manual_zone_ticks_for_test`). `tick(n)` runs one tick in each zone, in
  world and zone order, `n` times.
- **Clocks**: `advance` steps each world's clock (elapsed and game time), the limits clock and the storage
  clock. It does not run ticks and does not move Tokio's clock.

`Harness::start` overrides only `manual_zone_ticks_for_test`, `limits_clock_for_test` and
`server.status_socket`. It does not read `[tls]` or `[storage] path`.

### Patterns

- **Seed through storage** after `start`: `create_account`, `set_gm_level`, `create_character` on
  `harness.storage()`.
- **Barrier before a tick.** A client message reaches its zone through the session task. Before stepping a
  tick that must see it, do a round trip on that session, then tick:

  ```rust
  bot.move_input(input)?;
  bot.gm_command("unit-test-barrier")?;      // any request with a reply; wait for its GmResult
  harness.tick(1).await?;
  ```
- **No sleeps.** Wait for messages, not for time. A `tokio::time::timeout` around a receive is a watchdog
  for a failing test only.
- **Zone hooks** (`CombatTestCommand::Strike`, `Inspect`, …) are reached with
  `harness.server().test_combat(world, zone, command)`.

### Limits

- Transport timers and the server's background intervals (world clock broadcast, party, war, board sweeps,
  audit flush) stay on Tokio's clock. A test that needs one to fire pauses Tokio's clock itself; with a
  paused clock, remember that Tokio advances time whenever the runtime is idle, including while the
  storage thread or the password hash pool works.
- The GM item-log command opens the database file directly, so it finds nothing here.
- Listeners are found by address. Port 0 stays 0: give each world that does not share the login listener
  its own address or port.
- Manual ticks do not count in `Server::zone_tick_stats`.

## 4. Examples and times

`crates/cs-server/tests/unit_harness.rs` ports TST-004's list from the acceptance suite: log in and enter
the world, move, chat, one combat strike, zone change, logout, plus a test of the doubles. Each takes about
0.2 s (release build included) and the whole target about 0.3 s in parallel:

```
cargo test -p cs-server --features test-hooks --test unit_harness -- --nocapture
```

The acceptance tests they were ported from stay in `tests/acceptance.rs` and run over loopback TLS in the
integration run (TST-043).

## 5. For client tests

`cs-client`'s `net_session` tests start `cs_server::server::Server` on loopback TLS and connect the client
runtime with sockets. `Harness::connection(world, from)` returns the client end as a plain
`cs_net::ClientConnection`, so those tests can move onto the harness once the client's session layer
accepts an established `ClientConnection` (today it calls `cs_net::connect`). Nothing in `cs-client`
changed for this.

## 6. The client's doubles

| Double | Where | Replaces | Keeps real |
|---|---|---|---|
| stub session port | `cs_client::front::stub::{StubConfig, StubPort}` | the login and world connections | `FrontRuntime`, every screen, the typed client and server messages, the session state machine |
| scripted world | `cs_client::session::stub::WorldScript`, `StubPort::world_recording` | the world server | the world session, entities, HUD, item, skill and social windows that the messages drive |
| stepped frame loop | `cs_engine::frame::FrameLoop` with `FrameClock::new(max, Some(FixedStep))`, headless | the system clock, the window and the GPU frame | every frame step in order: completions, network, UI, screen, audio, send |
| in-memory assets | `cs_profile::source::MemorySource` | the package folder and its files | the profile loader, table adapters and layout readers |
| synthetic content builders | `cs_testdata` (`build_files`, `generate`, `front::login::source`, `front::settings::source`, `hud::source`, `smoke::generate`) | released content packages | the format writers and readers, the package builder |
| recording render sink | `cs_ui::draw::UiDrawList` | the UI renderer and the GPU | the UI tree, layout, text shaping and every control's draw |

A headless session, as `cs-client/tests/world_session.rs` builds it:

```rust
use cs_client::{front::{FrontRuntime, stub::StubConfig}, session::stub::WorldScript};
use cs_engine::{clock::FrameClock, frame::FrameLoop};

// The world answers a request two ticks later; anything at a tick arrives on its own.
let script = WorldScript::new(OWN)
    .at(0, spawn)
    .on_send(request.clone(), [(2, reply.clone())]);
let port = StubConfig::parse(stub_toml.as_bytes())?   // accounts, worlds, characters, answers
    .into_port(3, "|")?
    .with_world_script(script);
let recording = port.world_recording();               // what the client sent, in order

let source = cs_testdata::front::login::source(false, false)?;   // a MemorySource
let profile = Profile::load(&source, &profile_schema()?, &engine_tables()?)?;
let mut front = FrontRuntime::new(options, defaults, FrontContent::load(profile, &source), Box::new(port))?;

// 50 ms per frame whatever the wall clock does; `true` skips the platform and render steps.
let mut frames = FrameLoop::new(FrameClock::new(Duration::from_millis(100), Some("0.05".parse()?)), true);
frames.run(&mut front);

let mut list = UiDrawList::default();                 // what the renderer would draw
front.draw_ui(&mut list);
assert!(list.quads.iter().any(|quad| quad.texture == UiTexture::Asset(expected_icon.clone())));
```

- **Content** comes from `MemorySource` (`MemorySource::new().with(id, bytes)`), filled by the
  `cs_testdata` builders or by the real writers in the test. A test changes one asset with `.with(…)` or
  `insert`, and the profile loader checks it as it would a package.
- **Time** is the frame number times the fixed step. `WorldScript` ticks follow it. Nothing sleeps: a
  test runs frames until a condition holds, with a frame limit as its watchdog.
- **Drawing** fills a `UiDrawList` (quads in back-to-front order and glyph atlas updates). Tests read
  rectangles, textures and colours from it; the GPU path draws the same list in the `cs-render` targets.

`hud_core`, `world_session`, `input_routing`, `settings_window`, `front_create`, `front_login`,
`front_select`, `front_states`, `front_handover` and `front_runtime_stub` in `cs-client/tests` are built
this way.

## 7. What counts as a TST-007 unit test (TST-040, Q-1545)

TST-040 ends: "A requirement that states behaviour lists at least one TST-007 unit test among its
`tested` names, or `unit = "none"` with the reason it can only be tested end to end." The trace check
(`crates/cs-testdata/tests/trace/checker.rs`) applies it as follows.

**A `tested` name is a TST-007 unit test** when it is

- a library test: `<crate>::<module path>::<test>` whose test function is in the crate's `src/` (for
  example `cs-client::hud::windows::tests::hud_accepts_a_shorter_control_run`); or
- a test in a file that a **unit target** compiles: `<crate>/tests/<file>.rs::<test>`, or a crate-wide
  `<crate>::<test>` that such a file defines.

The unit targets are listed in `docs/trace-unit-targets.txt`, one `<crate>/tests/<target>.rs` per line.
The check follows each target's `mod` and `#[path]` declarations, so `cs-client/tests/world_session/m10/helper.rs`
counts through `world_session`. A target is listed only if all of its tests run in process with no socket,
GPU, window, child process, release, reference capture or other external data, and no wall-clock wait;
temporary folders written by the real writers are allowed. Not listed today, among others: `net_session`,
`smoke_session`, `cli`, `fidelity_ui`, `front_handover_capture` and `front_runtime` (each runs the client
binary once; their in-process tests moved to `front_handover` and `front_states`), the GPU targets of `cs-render` and `cs-viewer`, `cs-pack`'s CLI targets, `cs-server`'s `acceptance`
and `limits` (loopback TLS; this includes `tests/zone`, `tests/world`, `tests/chat_gm`, `tests/login`),
`cs-net`'s `transport` and `limits`, `cs-storage`'s `storage_task_timing` (retry backoff, the write-delay
hook and lock contention, timed on the wall clock), `storage_process` (crash recovery and log capture in a child
process) and `storage_heavy` (a full-cost password hash and a world filled to its clan limit; `storage_tests`,
`migrations` and `mall` are listed), and `cs-launcher`'s `play`, `startup`, `headless_process` and `transport` (child processes and
loopback HTTPS; `updater`, `ui_model` and `headless` use in-memory doubles and are listed). Moving
the one out-of-process test of a target into its own target lets the rest
be listed.

**Unit tests that need a GPU (T-TST-05, Q-1703).** A library test, or a test in a listed unit target, that
opens a GPU device (`cs_render::GpuDevice::headless()`, an off-screen target, a capture run) is still a
TST-007 unit test, but it compiles only with its crate's `gpu` feature. `cs-render`, `cs-engine`, `cs-client` and
`cs-viewer` have the feature, off by default, so the default run (`cargo test -p <crate> --lib` and the
listed targets) needs no GPU. On a GPU host, run them with the feature:

```
cargo test -p cs-render --lib --features gpu
cargo test -p cs-engine --lib --features gpu
cargo test -p cs-client --lib --features dev,gpu
cargo test -p cs-client --features dev,gpu --test front_handover
```

Gate such a test with `#[cfg(feature = "gpu")]`, or its whole test module with `#[cfg(test)]` followed by
`#[cfg(feature = "gpu")]` (two attributes, so clippy still treats it as test code). Helpers that only those
tests use get the same gate, so `cargo clippy --all-targets -- -D warnings` passes with and without `gpu`.
A test that needs a window, a display server or the client binary is not a unit test; it stays in an
unlisted target.

**Every engine row names its code or its status.** A row of a `client` or `server` file needs `implemented`,
or a `status` (`todo`, `deferred`, `n/a`, the last with a `reason`); `tested` alone is not enough, and neither is
a `unit` mark. An `assets` row may give `tested` alone. `tools/trace-skeleton.py` writes `status = "todo"` on a
new row it finds no code for.

**A row states behaviour** unless it has a `status` (`todo`, `deferred`, `n/a`) or a `unit` mark:

- `unit = "none"`: the behaviour can only be tested end to end (a GPU pass, a real socket, the process
  boundary). `reason` says why.
- `unit = "n/a"`: the row states no behaviour: a definition, a document, a process or packaging rule.
  `reason` says which.

A mark with a unit test in `tested` is an error (the mark is stale), as is a mark without a `reason`, a
mark on a row with a `status`, or any other value. `todo` rows are exempt until they claim evidence; the
rule then applies at once. `tools/trace-skeleton.py` rewrites `source = "auto"` rows, so a row that gets a
mark drops `source = "auto"`.

The check also rejects unknown keys anywhere in `docs/trace.toml` (a misspelt `tested` or `unit` no
longer passes silently).

**The ratchet (a temporary deviation from TST-040).** TST-040 fails on any gap. When the rule arrived
(spec `fad3530`), 690 behaviour rows had none: client 301, server 389. They are listed in
`docs/trace-unit-gaps.txt`. The check fails on a gap that is not listed, and on a listed ID that is no
longer a gap, so the list only shrinks: whoever adds a unit test or a mark to a listed row deletes its
line in the same change. Of the 690, 151 client rows list no test at all (many are definitions that
need `unit = "n/a"`); the others name only end-to-end, GPU, CLI or socket tests. The deviation ends when
the file is empty.

Largest backlogs at that point: `49-clans-social-server.md` 70, `48-npc-quest-party-server.md` 53,
`4C-familiars-server.md` 49, `4A-war-server.md` 49, `47-skills-server.md` 42 (server);
`22-world-rendering.md` 24, `28-game-states.md` 23, `21-renderer.md` 19, `02-architecture.md` 18 (client). `cargo test -p cs-testdata --test trace -- --nocapture`
prints the current count per side (the `side` of each `[file."…"]` table: `client`, `server` or
`assets`) and per file.

```
cargo test -p cs-testdata --test trace_rules    # the checker's own unit tests
cargo test -p cs-testdata --test trace          # the live check (needs ../spec or CS_SPEC_DIR)
```

## 8. What TST-045 coverage measures (Q-1703)

A crate's coverage is measured over its library tests (`--lib`), its binaries' own unit tests (`--bins`,
Q-1707) and its unit targets in `docs/trace-unit-targets.txt`; other test targets do not count. `cs-testdata` is not measured. The figures
are line % and region % (region coverage stands in for branch coverage on the stable toolchain).

Modules that only glue a window, the GPU or the operating system are left out of their crate's figure and
reported on their own:

| Crate | Modules left out | What they glue |
|---|---|---|
| `cs-client` | `ui_test.rs` | the developer entry and IME test window (`--dev --ui-test`, T-UIS-04): its renderer, clipboard, IME and cursor calls and the system font lookup; it runs only with a display server (`ime_x11`) |
| `cs-client` | `test_process.rs` | a test helper that re-runs a library test in a child process |
| `cs-client` | `capture/session/` (all its modules) | a whole capture or smoke session driven against a real local server, its traffic and its reports; the integration run's live and smoke suites cover it instead (Q-1707) |
| `cs-engine` | `test_process.rs` | the same, for `cs-engine`'s library tests |
| `cs-launcher` | `ui/window.rs`, `ui/window/` (`display`, `fonts`, `gpu`, `widgets`) | the winit window, the wgpu surface and egui drawing |
| `cs-launcher` | `desktop.rs`, `instance.rs`, `spawn.rs`, `play.rs`, `startup.rs`, `files.rs` | desktop link registration, the OS file lock, child processes and install paths |
| `cs-launcher` | `http.rs` | the HTTPS socket transport (the updater's logic is tested through an in-memory double) |
| `cs-launcher` | `test_process.rs` | a test helper that re-runs a test in a child process |

For `cs-client` and `cs-engine`, `cargo llvm-cov` applies the list with:

```
--ignore-filename-regex 'crates[/\\]cs-client[/\\]src[/\\]((test_process|ui_test)\.rs$|capture[/\\]session[/\\])|crates[/\\]cs-engine[/\\]src[/\\]test_process\.rs$'
```

Modules that mix glue with logic count until the glue is split into a module of its own: in `cs-client`,
`src/capture/render.rs` (the off-screen draw beside `texture_phase` and `text_rect`),
`src/m11/symbols_preview.rs` (symbol texture uploads beside the preview overlay), `src/items/preview.rs`
(render targets beside the preview rules) and `src/settings/diagnostics.rs` (`open_in_file_manager` beside
the folder services); in `cs-engine`, `src/scene/debug_draw.rs` (`LineDrawer` and `Lines::upload` beside the
line geometry), `src/scene/draw.rs` (`SceneRenderer` beside `Placement` and `View`) and
`src/front_scene/render.rs` (GPU staging beside slot movement and clip playback). The client binary's
`src/main.rs`, `src/app.rs`, `src/args.rs` and `src/config.rs` are not part of the library; their own unit
tests count (`--bins`), and what stays uncovered in `src/app.rs`'s window event loop is glue (Q-1707).
