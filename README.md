# Crescent Siege

Crescent Siege is an open-source, cross-platform client/server MMORPG written in Rust. This repository holds
the engine: the game client, the game server, the launcher and updater, the content packer and viewer, and the
shared crates they are built from. Game content (models, textures, sounds, tables and the profile) lives in a
separate assets repository and is packed into signed releases with `cs-pack`.

## Requirements

- **OS:** Linux x86-64, Windows x86-64 or macOS on Apple silicon for the client and launcher (minimum
  Ubuntu 22.04, Windows 10 22H2 and macOS 13). The documented server setup is Linux.
- **GPU:** the client and viewer render through Vulkan, Metal or DX12.
- **Rust:** the toolchain pinned in [`rust-toolchain.toml`](rust-toolchain.toml). Install it with
  `rustup toolchain install` from this checkout.
- **C and C++ toolchain and CMake:** the bundled Opus, SQLite, Luau and zstd are built from source (a C and
  C++ compiler, CMake and Make or Ninja; Visual Studio C++ Build Tools on Windows, Xcode Command Line Tools on
  macOS).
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

On Linux, `tools/playtest.sh` builds the server and client (and, on x86-64, the launcher), packs an assets
checkout into a signed release and starts a loopback realm with a fresh database and TLS key:

```sh
tools/playtest.sh --crescent /path/to/assets
```

It needs Python 3.11 or newer, OpenSSL and `flock`. It prints the passwords of a player account and a GM
account and the command that starts the client. Stop it with Ctrl-C or `tools/playtest.sh --stop`. See
[docs/playtest.md](docs/playtest.md) for the pack cache, the other modes and window rules for tiling
compositors.

## Hosting a realm

A realm is a Linux host running `cs-server`, a static HTTPS host that serves the signed content release, and a `.csrealm` file that points players' launchers at both. Build the server and packer with `cargo build --locked --release -p cs-server -p cs-pack` ([requirements](docs/hosting.md#requirements)). Build and sign a release with `cs-pack` and upload it ([game content](docs/hosting.md#game-content)), write and publish the realm file ([realm file](docs/hosting.md#realm-file-and-news)), then configure the server's ports, TLS and content ([configuration](docs/hosting.md#configure-the-game-server), [ports and TLS](docs/hosting.md#ports-and-tls)). The guide includes a systemd unit and a container setup ([run the game server](docs/hosting.md#run-the-game-server)). For a local playtest, run `tools/playtest.sh` ([quick local realm](docs/hosting.md#quick-local-realm)).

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
