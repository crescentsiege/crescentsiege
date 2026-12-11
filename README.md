<p align="center"><img src="docs/media/banner.webp" alt="Crescent Siege title banner (concept art)" width="800"></p>

# Crescent Siege

## How to play

1. Download the launcher from the [latest release](https://github.com/crescentsiege/crescentsiege/releases/latest):
   - **Windows 10/11 (x86-64):** `CrescentSiege-<version>-windows-x86-64.zip`. Unzip it anywhere and run
     `cs-launcher.exe`. The launcher isn't code-signed yet, so Windows SmartScreen may say "Windows protected your
     PC"; choose **More info**, then **Run anyway**.
   - **Linux (x86-64):** `CrescentSiege-<version>-linux-x86-64.AppImage`. Make it executable
     (`chmod +x CrescentSiege-*.AppImage`), then run it.
2. The launcher opens on the official realm, **Crescent**. Press **Install**; the launcher downloads the game and
   keeps it up to date.
3. Press **Play** and log in. The official realm is invite-only for now, so you need an account from the realm's
   operator; registration in the game is off.

If you remove the official realm, add it back with its link, `csrealm://content.crescentsiege.com/crescent`:
click it, or choose **Add realm** in the launcher and paste it.

The client needs Windows 10 22H2 or later, or Linux (Ubuntu 22.04 or later), and a GPU with Vulkan or DX12; see
[Requirements](#requirements).

## About

Crescent Siege is an open-source online RPG about a river at war. The Lunar Accord and the Solar Dominion share one
waterway, and whoever holds its weirs, gates and crossings holds the valley. Take contracts from the towns that
work the river, grow your character from Bellwater Reach to Siltglass Weir, and fight with your clan for the
crossings.

<table>
  <tr>
    <td><img src="docs/media/stillmere-quay.jpg" alt="In-game screenshot: two Lunar Accord travellers on the market road at Stillmere Quay" width="400"><br>In-game: Stillmere Quay</td>
    <td><img src="docs/media/embercut-court.jpg" alt="In-game screenshot: a Solar Dominion beastfolk Warrior walking towards a crimson awning in Embercut Court" width="400"><br>In-game: Embercut Court</td>
  </tr>
  <tr>
    <td><img src="docs/media/bellwater-green.webp" alt="In-game screenshot: a traveller by the market well on Bellwater Green, with the game's interface" width="400"><br>In-game: Bellwater Green</td>
    <td><img src="docs/media/gate-step.webp" alt="In-game screenshot: a Solar Dominion warrior casting Gate Step at the Cistern Stair in Embercut Court" width="400"><br>In-game: Gate Step in Embercut Court</td>
  </tr>
  <tr>
    <td><img src="docs/media/siltglass-weir.jpg" alt="In-game screenshot: a Lunar guard and a Solar shield bearer before the closed gate of Siltglass Weir at dusk" width="400"><br>In-game: Siltglass Weir at dusk</td>
    <td><img src="docs/media/embercut-inventory.jpg" alt="In-game screenshot: the inventory window of a beastfolk Warrior in Embercut Court" width="400"><br>In-game: the inventory, Embercut Court</td>
  </tr>
</table>

Screenshots are in-game captures of the Crescent Siege content; the banner is concept art. See
[docs/media/CREDITS.md](docs/media/CREDITS.md) for each image's source and capture manifest.

Crescent Siege is an open-source, cross-platform client/server MMORPG written in Rust. This repository holds
the engine: the game client, the game server, the launcher and updater, the content packer and viewer, and the
shared crates they are built from. Game content (models, textures, sounds, tables and the profile) lives in a
separate assets repository and is packed into signed releases with `cs-pack`.

## Requirements

- **OS:** Linux x86-64 or Windows x86-64 for the client and launcher (minimum Ubuntu 22.04 and Windows 10
  22H2). The documented server setup is Linux.
- **GPU:** the client and viewer render through Vulkan or DX12.
- **Rust:** the toolchain pinned in [`rust-toolchain.toml`](rust-toolchain.toml). Install it with
  `rustup toolchain install` from this checkout.
- **C and C++ toolchain and CMake:** the bundled Opus, SQLite, Luau and zstd are built from source (a C and
  C++ compiler, CMake and Make or Ninja; Visual Studio C++ Build Tools on Windows).
- **Linux libraries:** `pkg-config` and the ALSA, X11, Wayland and xkbcommon development packages. On Debian
  or Ubuntu:

  ```sh
  sudo apt-get install build-essential cmake pkg-config libasound2-dev libxkbcommon-dev \
    libwayland-dev libx11-dev libxcursor-dev libxrandr-dev libxi-dev
  ```

- **Git LFS:** the assets repository stores its binary files in Git LFS. Run `git lfs install` before
  cloning it, or `git lfs pull` inside an existing checkout.

## Building

All programs build from the workspace root. The executables land in `target/release/`.

```sh
cargo build --locked --release -p cs-client     # the game client
cargo build --locked --release -p cs-server     # the game server
cargo build --locked --release -p cs-launcher   # the launcher and updater
cargo build --locked --release -p cs-pack       # the content packer
cargo build --locked --release -p cs-viewer     # the asset and zone viewer
```

To ship your own launcher, set both or neither of `CS_BUILD_URL` and `CS_BUILD_KEYS` when you build it. They
compile in the HTTPS host of your client and launcher builds and its public signing keys; see
[Client and launcher builds](docs/hosting.md#client-and-launcher-builds).

### Packing content

`cs-pack` turns a package folder into a content-addressed store and composes signed releases from it:

```sh
cs-pack keygen --out "$HOME/.config/crescent/realm-signing.pem"
cs-pack build /path/to/assets/package --out ./release-1
cs-pack release --out ./release-1 --realm example-realm --channel live \
  --number 1 --created 2026-12-03T17:00:00Z --package crescent@1.0.0
cs-pack sign ./release-1/channels/live.release --key "$HOME/.config/crescent/realm-signing.pem"
```

Use the package name and version from the package's `package.toml`. `cs-pack --help` lists every command,
including `verify`, `inspect`, `extract` and `diff`. See [docs/tools/cs-pack.md](docs/tools/cs-pack.md) for
the package folder layout and every option.

## Quick local playtest

On Windows or Linux, `cs-playtest` builds the server, client and launcher, packs an assets checkout into a
signed release, starts a loopback realm with a fresh database and TLS key, and starts the client:

```sh
cargo run --release -p cs-playtest -- --crescent /path/to/assets
```

It needs only the build requirements above and Git LFS. It prints the passwords of a player account and a GM
account and the command that starts the client. Stop it with Ctrl-C, or from another terminal with
`cargo run --release -p cs-playtest -- --stop`. On Linux, `tools/playtest.sh` is a shortcut for the same
command. See [docs/playtest.md](docs/playtest.md) for the Windows steps, the pack cache, the other modes and
window rules for tiling compositors.

## Hosting a realm

A realm is a Linux host running `cs-server`, a static HTTPS host that serves the signed content release, and a `.csrealm` file that points players' launchers at both. Build the server and packer with `cargo build --locked --release -p cs-server -p cs-pack` ([requirements](docs/hosting.md#requirements)). Each release also has `cs-server`, `cs-pack` and a client package for your own build host as downloads, so you can run a realm without the Rust toolchain ([run your own realm from release binaries](docs/hosting.md#run-your-own-realm-from-release-binaries)), and a `cs-playtest` download that runs a local test realm with your content on Windows or Linux ([from a release download](docs/playtest.md#from-a-release-download)). Build and sign a release with `cs-pack` and upload it ([game content](docs/hosting.md#game-content)), write and publish the realm file ([realm file](docs/hosting.md#realm-file-and-news)), then configure the server's ports, TLS and content ([configuration](docs/hosting.md#configure-the-game-server), [ports and TLS](docs/hosting.md#ports-and-tls)). The guide includes a systemd unit and a container setup ([run the game server](docs/hosting.md#run-the-game-server)). For a local playtest, run `cs-playtest` ([local playtest](docs/playtest.md)).

## Accounts and GMs

Registration is closed by default. Create accounts on the game host and grant GM levels (0 player, 1 helper, 2 GM, 3 admin):

```sh
cs-server account create <name> --config server.toml --password-file <file>
cs-server account set-gm <name> 2 --config server.toml
```

The commands work whether or not the server is running. See [Accounts and GMs](docs/hosting.md#accounts-and-gms) for passwords, bans and open registration.

## Updates and backups

To update content, publish the new release, point `[content].release_dir` at its directory, run `cs-server check-content` and restart. A new server version applies its database migrations at startup ([update a realm](docs/hosting.md#update-a-realm)). All realm state is one SQLite file. Back it up while the server runs with `cs-server backup --config server.toml <new-file>`, and check the copy before storing it ([back up and restore](docs/hosting.md#back-up-and-restore)).

## Documentation

| Topic | Where |
|---|---|
| Hosting a realm: content, builds, server, updates and backups | [docs/hosting.md](docs/hosting.md) |
| Local playtest | [docs/playtest.md](docs/playtest.md) |
| Command-line tools: `cs-pack`, `cs-viewer`, `cs-client`, `cs-testdata` | [docs/tools/](docs/tools/) |
| File formats | [docs/formats/](docs/formats/) |
| Zone and terrain authoring | [docs/zone-authoring.md](docs/zone-authoring.md), [docs/terrain-authoring.md](docs/terrain-authoring.md) |
| Client, UI, world and renderer internals | [docs/client/](docs/client/), [docs/ui/](docs/ui/), [docs/world/](docs/world/), [docs/render/](docs/render/) |
| Tests and test doubles | [docs/testing.md](docs/testing.md), [docs/manual-tests/](docs/manual-tests/) |
| Contributing | [CONTRIBUTING.md](CONTRIBUTING.md) |

## Licence

Licensed under either of [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT) at your option.
