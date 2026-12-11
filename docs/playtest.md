# Local playtest

`cs-playtest` runs a complete realm on one machine, on Windows and Linux alike. From source checkouts of the
engine and an assets repository it:

- builds the server, client and launcher with Cargo's release profile (from a
  [release download](#from-a-release-download), it uses the programs that come with it instead);
- packs `assets/package/` and signs it into a `playtest` release on `live` (or uses a composed release store);
- makes a self-signed TLS certificate for `127.0.0.1` and puts its public-key pin in the realm file;
- starts a fresh loopback realm with a new SQLite database, `accounts.auto_register` and two printed test
  accounts, `Playtester` and the level-2 GM `PlaytestGM`;
- prints the client command and starts the client against the realm;
- keeps the realm running until you press Ctrl-C (or Ctrl-Break on Windows) or run `--stop` from another
  terminal.

It needs the engine's build requirements (see the [README](../README.md#requirements)) and Git LFS for the
assets checkout. It does not use Bash, Python or OpenSSL. The release download needs no build requirements.

```text
cs-playtest --crescent <assets-checkout> [--repack] [--trace-anim] [--no-client]
cs-playtest --package-store <release-dir-or-store> [--trace-anim] [--no-client]
cs-playtest --stop
```

Run it from the engine checkout with `cargo run --release -p cs-playtest -- <options>`. On Linux,
`tools/playtest.sh <options>` does the same.

- `--repack` rebuilds the packed assets even when the cache has them.
- `--trace-anim` adds the client's own-animation trace (`cs_client::own_animation=debug`, developer mode) to
  the client command.
- `--no-client` prints the client command without starting the client.

## From a release download

Each release has a playtest download for Windows and Linux on x86-64:
`CrescentSiege-<version>-cs-playtest-windows-x86-64.zip` and
`CrescentSiege-<version>-cs-playtest-linux-x86-64.tar.gz`. Each holds one folder named like the archive, with
`cs-playtest` and the `cs-server`, `cs-pack`, `cs-client` and `cs-launcher` of the same release (`.exe` names on
Windows), the licence files and a `README.txt`. It needs no Rust toolchain or C compiler. An assets checkout still
needs Git LFS. Check the download against the release's `SHA256SUMS` (see
[Run your own realm from release binaries](hosting.md#run-your-own-realm-from-release-binaries)), then unpack it
and run the tool from its folder. On Linux:

```sh
tar xzf CrescentSiege-<version>-cs-playtest-linux-x86-64.tar.gz
cd CrescentSiege-<version>-cs-playtest-linux-x86-64
./cs-playtest --package-store /path/to/release/store
./cs-playtest --crescent ../assets
./cs-playtest --stop
```

On Windows, in PowerShell:

```powershell
Expand-Archive CrescentSiege-<version>-cs-playtest-windows-x86-64.zip -DestinationPath .
cd CrescentSiege-<version>-cs-playtest-windows-x86-64
.\cs-playtest.exe --package-store C:\path\to\release\store
.\cs-playtest.exe --stop
```

**Which programs a run uses.** `cs-playtest` uses the programs beside it, as they are, when all four of
`cs-server`, `cs-pack`, `cs-client` and `cs-launcher` (`.exe` on Windows) are files in the folder of its own
executable (on Linux after following links to it), and that folder is not one of Cargo's build-output folders
such as `target/release/`. Those hold Cargo's lock files (`.cargo-lock`, `.cargo-artifact-lock` or
`.cargo-build-lock`), `deps/` or `.fingerprint/`, or a `cs-playtest.d` file beside the tool. It then builds
nothing, and runs neither Cargo nor Git. Otherwise it builds the programs from the engine checkout it was built from, as described
above, even when `target/release/` already holds programs from earlier builds, so a checkout run never uses stale
ones. Keep the programs of one release together: the launcher refuses a client of another version.

A run from a release download differs from a checkout run in these ways:

- The direct client is the release client, not a developer build, so its command has no `--dev`. Like the
  launcher, `cs-playtest` gives it a launch token (LCH-030). The token is in the printed client command and is
  valid for 60 s, so start the client again by running `cs-playtest` again (or, for an assets run, with the
  launcher command).
- The release client checks the release's signature against its realm file. With `--package-store`, the tool
  signs the client's copy of the release with a key made for the run and puts that key in the client's realm file.
  The store itself is not changed.
- The [assets pack cache](#assets-pack-cache) key takes this version and the contents of the four programs in
  place of the engine commit and local engine edits. The assets checkout's commit is not read either: the
  hashed files decide.
- To make a new account a GM, run the `cs-server` beside `cs-playtest` ([Accounts](#accounts)).

## Linux

Install the [requirements](../README.md#requirements) and Git LFS, then:

```sh
git clone https://github.com/crescentsiege/crescentsiege.git
git lfs install
git clone https://github.com/crescentsiege/assets.git assets
cd crescentsiege
rustup toolchain install
cargo run --release -p cs-playtest -- --crescent ../assets
```

The first build and pack can take several minutes. When the realm is ready, the tool prints the server PID and
log path, the `Playtester` and `PlaytestGM` passwords, the client command and the command that stops the
realm, then starts the client. Log in with one of the printed accounts, create a character and enter the
world.

To stop the realm, press Ctrl-C in the tool's terminal, or run this from another terminal:

```sh
cargo run --release -p cs-playtest -- --stop
```

Folders (PLAT-030):

| What | Where |
|---|---|
| Each run's logs, database, keys and client folder | `${XDG_STATE_HOME:-$HOME/.local/state}/crescentsiege/logs/playtest/run.*/` |
| Packed assets | `${XDG_CACHE_HOME:-$HOME/.cache}/crescentsiege/_playtest/<key>/` |

## Windows

Prerequisites:

- Rust through [rustup](https://rustup.rs) with the default MSVC toolchain;
- Visual Studio 2022 Build Tools with the "Desktop development with C++" workload (the C and C++ compiler and
  Windows SDK);
- CMake, for the bundled C libraries (installed with that workload, or from cmake.org);
- Git for Windows with Git LFS (included in the standard installer);
- a GPU driver with DX12.

In PowerShell, the build tools, Rust and CMake install with:

```powershell
winget install Microsoft.VisualStudio.2022.BuildTools --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
winget install Rustlang.Rustup
winget install Kitware.CMake
```

Open a new PowerShell window afterwards, so that `cargo` and `cmake` are on the path.

On Windows 11, Smart App Control blocks the unsigned programs a Cargo build runs (each crate's build script),
so the build fails while it is on. Its setting is in Windows Security → App & browser control → Smart App
Control. Before you turn it off, note that Windows may not let you turn it back on without resetting Windows.

Then, in PowerShell:

```powershell
git clone https://github.com/crescentsiege/crescentsiege.git
git lfs install
git clone https://github.com/crescentsiege/assets.git assets
cd assets
git lfs pull
cd ..\crescentsiege
rustup toolchain install
cargo run --release -p cs-playtest -- --crescent ..\assets
```

When the realm is ready, the tool prints the passwords, the client command (in PowerShell form, starting with
`&`) and the stop command, then starts the client. Log in as `Playtester` with its printed password, create a
character and enter the world. Log in as `PlaytestGM` to try the GM commands.

To stop the realm, press Ctrl-C or Ctrl-Break in the tool's window. Or open a second PowerShell window and
run:

```powershell
cd crescentsiege
cargo run --release -p cs-playtest -- --stop
```

It prints `Playtest realm stopped.` when the server has saved and closed its database (see
[Stop and reset](#stop-and-reset)). The first window then
prints the same line and returns to the prompt.

Folders (PLAT-030):

| What | Where |
|---|---|
| Each run's logs, database, keys and client folder | `%LOCALAPPDATA%\CrescentSiege\logs\playtest\run.*\` |
| Packed assets | `%LOCALAPPDATA%\CrescentSiege\cache\_playtest\<key>\` |

The server's log is `server.log` in the run folder, and the client's output is `client.log` there; the client
also keeps its own logs in the run folder's `client\logs\`. To open the folder:
`explorer "$env:LOCALAPPDATA\CrescentSiege\logs\playtest"`.

Windows does not let ordinary users create symbolic links, so the tool hard-links the packed content into each
run instead, or copies it where a hard link is refused (another drive).

## Accounts

You don't have to use the printed passwords. The playtest server runs with `accounts.auto_register`
(ACC-005A), so logging in with any new account name and a password creates that account. The usual account
name and password rules apply. A wrong password for an existing account still fails. The option is refused
unless every listener is on a loopback address, so it can't be turned on for a public realm. To make a new
account a GM while the realm runs, go to the run folder (the printed `Server log` path's folder) and run the
server binary the tool built, from your engine checkout (from a release download, the `cs-server` beside
`cs-playtest`). On Linux:

```sh
<checkout>/target/release/cs-server account set-gm <name> 2 --config server.toml
```

On Windows, in PowerShell:

```powershell
& <checkout>\target\release\cs-server.exe account set-gm <name> 2 --config server.toml
```

## The run

Each start creates a private `run.*` folder with a fresh SQLite database and a self-signed TLS key and
certificate for `127.0.0.1`. The game uses one free loopback port for both login and world traffic. The
client command uses `--dev` (from a release download, a launch token instead) and a portable client folder in
the run folder, with the realm file (with the TLS public-key pin) and the release cache already in place.

On x86-64, an assets playtest also prints a launcher command that opens a local `.csrealm` file. Accept the
realm and choose **Play**. A small HTTP server on loopback serves the signed content and a signed client build
while the playtest runs. It publishes only the release, its signature and the blobs a client may receive.

If the assets checkout contains Git LFS pointers, the tool stops and prints the Git LFS commands to run
there. If the package references event sets or an NPC menu table that exist only as authoring drafts under
`src/`, the tool uses empty event sets and leaves out the menu references in a private copy of the package.

## Assets pack cache

The packed assets are kept in the cache folder above, one entry per key. Both checkout commits, the package
contents (including untracked files), local engine edits and `CS_PACK_*` settings affect the key. From a release
download, the programs' version and contents take the place of the commits and the engine edits. The tool
prints the key and whether it reused or rebuilt the pack. It checks the release and its blobs before serving
them and rebuilds a broken entry.

The cache holds the three most recently used packs. Every start still composes and signs its own release and
creates fresh signing keys, TLS credentials, passwords and SQLite state. Pass `--repack` to rebuild the
current key. To clear all packed entries, stop the playtest and delete the `_playtest` cache folder.

## Using a content package store

To play an existing composed release instead of packing an assets checkout, pass its root or its `store/`
folder:

```sh
cargo run --release -p cs-playtest -- --package-store /srv/cs/releases/RELEASE_NAME/store
```

A package-store run turns off the chat rate limit and the duplicate window (`[limits] chat_rate = 0` and
`chat_duplicate_window = "0s"`, Q-1402), so fast or repeated short lines are delivered, not dropped. The
store is used in place and keeps its own realm, release number and signatures, so the local launcher setup,
which needs content signed by this run, is not available. Use the direct client.

On Linux, if your account can't read the release (for example, it is readable only by another group), print
the one-time root commands first and review them before running them as an administrator:

```sh
cargo run --release -p cs-playtest -- --print-store-copy /path/to/releases/RELEASE_NAME
```

The commands grant traversal on `/srv/cs` and copy only the composed `store/` to
`/srv/cs/releases/RELEASE_NAME/store`. Other folders keep their permissions.

## Stop and reset

**Stopping the realm.** `cs-playtest` starts the server as `cs-server run --config <run>/server.toml
--ready-file <run>/cs-server.ready --stop-file <run>/cs-server.stop --set server.shutdown_countdown=0s`, where
`<run>` is the run folder. It waits for the ready file to appear before it starts the client. Ctrl-C in the
playtest's console, and Ctrl-Break on Windows, stop the realm. `cs-playtest --stop` from another terminal
creates the stop file (any content), then waits for the ready file to disappear. The server removes it last,
after it saves characters and closes the database, so the realm is then fully down. Creating the stop file a
second time skips the countdown, and a third time exits at once (exit status 3, saves may be lost). A stop
file left from an earlier run is deleted when the server starts. On Windows,
`cs-server status --config <run>/server.toml` reaches the running realm through a local named pipe.

Don't rely on closing the playtest's console window on Windows: Windows ends the tool about five seconds
later. The tool asks the server to stop when the window closes, and the server finishes its stop on its own,
but the tool can no longer report it. With a server build that lacks `--stop-file`, Linux falls back to
SIGTERM; on Windows, Ctrl-C still reaches the server directly, but Ctrl-Break ends it without saving and
`--stop` reports that it needs the option.

Starting again resets the realm with a new database, passwords and TLS pin. After stopping, delete the printed
`run.*` folder to remove that run's database, logs, keys and client files.

## Window size on tiling compositors

The client opens a fixed-size window at `video.resolution`. Without stored settings, that is the profile default:
1024 × 768 for the legacy profile, the size of every reference capture. The minimum and maximum size hints both equal that size
(SET-020). A tiling compositor may still tile the window at another size. The client then renders at the size it
was given and logs `window refused …` once, but the UI then lays out at a size no capture uses.

To float the window at its requested size, add a rule matching its application id `cs-client` (the Wayland
`app_id` and the X11 `WM_CLASS`):

- **Hyprland, Lua config** (`~/.config/hypr/hyprland.lua`):
  `hl.window_rule({ match = { class = "^cs-client$" }, float = true, center = true })`.
  On Omarchy the helper is `o.window("^cs-client$", { float = true, center = true })`.
- **Hyprland, `hyprland.conf`:** the equivalent float rule matching class `^cs-client$`, in your version's
  rule syntax.
- **Sway or i3:** `for_window [app_id="cs-client"] floating enable` (Sway) or
  `for_window [class="cs-client"] floating enable` (i3).

`hyprctl clients` shows the window's class and size, to check that the rule applied.

## What to try

Log in, create a character and enter the world: movement, chat, zones and warps,
NPCs and monsters, combat, death and respawn, items, shops and trade. As
`PlaytestGM`, try the level-2 GM commands such as `/heal`, `/spawn`, `/kill` and
`/level`.

See [server administration](hosting.md) for running a realm for other players.
