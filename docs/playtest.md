# Local playtest

Run from the engine checkout on Linux with the Rust build prerequisites, Bash,
Python 3.11+, OpenSSL and `flock`. Crescent also uses Git and, for the launcher
on Linux x86-64, `strip`. The `--package-store` mode uses `zstd`.

```sh
tools/playtest.sh --crescent /path/to/assets
```

The script builds the server, client and launcher with Cargo's release profile.
It packs `assets/package/` into a signed `playtest` release on `live`. The first
build and pack can take several minutes. If the checkout contains Git LFS
pointers, it prints the Git LFS commands to run there. If the package references
unpublished M10 event or NPC menu drafts, the script uses empty event sets and
omits the unpublished menu references in a private package copy.

Each start creates a private `run.*` directory under
`${XDG_STATE_HOME:-$HOME/.local/state}/crescent-playtest/`, with a fresh SQLite
database and a self-signed TLS key and certificate for `127.0.0.1`. The game
uses one free loopback port for both login and world traffic. The script prints
its PID and log path, the `Playtester` and level-2 `PlaytestGM` passwords, and
the direct client command. That command uses `--dev` and a portable realm with
the TLS public-key pin and matching release cache.

You don't have to use the printed passwords. The playtest server runs with
`accounts.auto_register` (ACC-005A), so logging in with any new account name and
a password creates that account. The usual account name and password rules
apply. A wrong password for an existing account still fails. The option is
refused unless every listener is on a loopback address, so it can't be turned on
for a public realm. To make a new account a GM while the realm runs, run
`cs-server account set-gm <name> 2 --config server.toml` from the run folder
(the printed `Server log` path's folder).

Leave the server terminal open and run the printed client command in another
terminal. Log in, create a character and enter the world. Try `/heal` in chat
as `PlaytestGM`. On Linux x86-64,
Crescent also prints a launcher command that opens a local `.csrealm` file.
Accept the realm and choose **Play**. A static HTTP server on loopback serves
signed content and a signed client build while the playtest runs.

## Crescent pack cache

The packed store is kept under
`${XDG_STATE_HOME:-$HOME/.local/state}/crescent-playtest/cache/<key>/`.
Both checkout commits, package contents, local engine edits and the script's
staging rules affect the key. Content changes in untracked package files count.
The script prints the key and whether it reused or rebuilt the pack. It checks
the release and its blobs before serving them and rebuilds a broken entry.

The cache holds the three most recently used packs. Every start still composes
and signs its own release and creates fresh signing keys, TLS credentials,
passwords and SQLite state. Pass `--repack` to rebuild the current key.

```sh
tools/playtest.sh --crescent /path/to/assets --repack
```

To clear all packed entries, stop the playtest and remove the `cache` directory.

```sh
rm -rf -- "${XDG_STATE_HOME:-$HOME/.local/state}/crescent-playtest/cache"
```

## Using a content package store

To play an existing composed release instead of packing an assets checkout, pass
its root or its `store/` directory.

```sh
tools/playtest.sh --package-store /srv/cs/releases/RELEASE_NAME/store
```

Replace `RELEASE_NAME` with the actual release directory name. A package-store run
turns off the chat rate limit and the duplicate window (`[limits] chat_rate = 0` and
`chat_duplicate_window = "0s"`, Q-1402), so fast or repeated short lines are
delivered, not dropped.

If your account can't read the release (for example, it is readable only by
another group), print the one-time root commands first and review them before
running them as an administrator.

```sh
tools/playtest.sh --print-store-copy /path/to/releases/RELEASE_NAME
```

The commands grant traversal on `/srv/cs` and copy only the composed `store/`
to `/srv/cs/releases/RELEASE_NAME/store`. Other folders keep their permissions.
The script reads the supplied store in place and leaves its release and
signatures as supplied, so the local launcher setup, which needs content signed
by this run, is not available. Use the direct client.

## Stop and reset

Press Ctrl-C or run `tools/playtest.sh --stop` from another terminal with the
same `XDG_STATE_HOME`. The server saves and disconnects active players before
exiting. Starting again resets the realm with a new database, passwords and
TLS pin. After stopping, delete the printed `run.*` directory to remove that
run's database, logs, keys and local client files.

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
