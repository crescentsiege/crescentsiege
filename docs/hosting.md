# Hosting a Crescent Siege realm

A realm is one game world that players reach through the launcher.

A realm needs a Linux game host running `cs-server` with a SQLite database and a TLS certificate and key for the public game hostname, a static HTTPS content host (a web server, object store or CDN) for the signed content release, a realm file that tells players' launchers where the game server and content host are, and a content signing key. Keep the content signing secret on the publishing machine and the game TLS key on the game host.

This guide covers each part in order. [Run the game server](#run-the-game-server), [Accounts and GMs](#accounts-and-gms), [Update a realm](#update-a-realm) and [Back up and restore](#back-up-and-restore) are the day-to-day sections. For a throwaway realm on one machine, see [Quick local realm](#quick-local-realm). To measure a host's headroom with scripted players, see [Load check](#load-check), and to check that a realm running for hours stays within bounds, see [Soak](#soak) and, for the realm host itself, [Soak on another host](#soak-on-another-host).

## Requirements

- **Game host:** Linux with persistent local storage for the SQLite database, its WAL and backups. The status socket and the live admin commands use a Unix socket. The repository ships a systemd unit (`deploy/systemd/`) and a container build (`deploy/container/`). `cs-server` also builds and runs on Windows x86-64, for local playtests and small realms; see [Windows](#windows) for what differs there.
- **Build machine:** the Rust toolchain pinned in [`rust-toolchain.toml`](../rust-toolchain.toml). `rustup` installs it on the first `cargo` command in the checkout. A C and C++ compiler is also needed, for the bundled SQLite, the Luau script runtime and zstd.
- **Content:** a package folder to build with `cs-pack`, or a finished signed release. If your content comes from a Git checkout that stores large files with Git LFS, install Git LFS and fetch the files there before packing (`git lfs install --local && git lfs pull`).
- **Network:** a DNS name or IP address for the login host, a client-reachable IP address for the world listener, and an HTTPS host for content.
- **Optional:** the `sqlite3` command-line tool, only to shrink the database file (see [Database growth](#database-growth)). Backups are checked by `cs-server` itself.

## Build the server and tools

From the engine checkout:

```sh
cargo build --locked --release -p cs-server -p cs-pack
```

The binaries are `target/release/cs-server` and `target/release/cs-pack`. Install `cs-server` on the game host and `cs-pack` on the publishing machine. Every `cs-server` subcommand prints its options with `--help`.

To distribute your own client and launcher, build them on each target platform:

```sh
cargo build --locked --release -p cs-client -p cs-launcher
```

The launcher reads two optional build-time variables, `CS_BUILD_URL` and `CS_BUILD_KEYS`. Set both or neither. `CS_BUILD_URL` is the HTTPS base URL of your client build host. `CS_BUILD_KEYS` is the build signing public-key table that `cs-pack keygen` prints, for example `[{ id = "<build key ID>", key = "<build public key>" }]`. Those settings supply the launcher's self-update source and its default client build source. A launcher built without them needs each realm file to name a build host (see [Realm file and news](#realm-file-and-news)).

## Run your own realm from release binaries

Every [release](https://github.com/crescentsiege/crescentsiege/releases) carries the programs a realm needs, so you can run one with your own content without the Rust toolchain. Take all the files from the same release:

| Download | Platforms | Use |
| --- | --- | --- |
| `CrescentSiege-<version>-cs-server-<platform>` | `linux-x86-64`, `linux-aarch64` (`.tar.gz`), `windows-x86-64` (`.zip`) | The game server, for the game host. |
| `CrescentSiege-<version>-cs-pack-<platform>` | `linux-x86-64`, `linux-aarch64` (`.tar.gz`), `windows-x86-64` (`.zip`) | The packer, for the publishing machine. |
| `CrescentSiege-<version>-client-<platform>` | `linux-x86-64` (`.tar.gz`), `windows-x86-64` (`.zip`) | The game client as a folder package, for your build host. |
| `CrescentSiege-<version>-cs-playtest-<platform>` | `linux-x86-64` (`.tar.gz`), `windows-x86-64` (`.zip`) | A whole realm on one machine for testing your content: `cs-playtest` with the server, packer, client and launcher ([local playtest](playtest.md#from-a-release-download)). |
| `SHA256SUMS` | | The SHA-256 of every download. |

Each archive holds one folder named like the archive, with the program, the licence files and a `README.txt`. The client archive holds the `client.<platform>` folder package instead of a program, and the playtest archive holds `cs-playtest` with the four programs it runs. The steps below link to the sections with the details.

1. **Download and verify.** Put the downloads and `SHA256SUMS` in one folder and check them, then unpack them. On Linux, run `sha256sum --ignore-missing -c SHA256SUMS` and unpack each archive with `tar xzf`. On Windows, compare the output of `Get-FileHash <file> -Algorithm SHA256` in PowerShell with the file's line in `SHA256SUMS`, then choose **Extract All** on each zip. Put the folders with `cs-pack` and `cs-server` on your `PATH`, or run the programs by their path.
2. **Make the signing keys.** A realm that publishes its own client needs two keys: one for content and one for client builds.

   ```sh
   cs-pack keygen --out "$HOME/.config/crescent/realm-signing.pem"
   cs-pack keygen --out "$HOME/.config/crescent/build-signing.pem"
   ```

   Each command prints the public-key table of its key. Save both tables for the realm file, and keep the `.pem` files private, outside the web root ([Build and sign a release](#build-and-sign-a-release)).
3. **Build, sign and publish your own content.** Build your content package folder into a signed release with `cs-pack build`, `cs-pack release` and `cs-pack sign`, as in [Build and sign a release](#build-and-sign-a-release); the [cs-pack guide](tools/cs-pack.md) describes package folders. Upload it to your static HTTPS content host in the order that [Upload to the content host](#upload-to-the-content-host) gives, with the [static host settings](#static-host-settings). Keep a complete copy of the output, with its server-only blobs, for the game server.
4. **Publish the client.** Build the unpacked client packages into one release of the `builds` realm, signed with the build key. Use the release's version for `<version>`, and raise `--number` with every new build release.

   ```sh
   cs-pack build ./CrescentSiege-<version>-client-linux-x86-64/client.linux-x86-64 --out ./build-release-1
   cs-pack build ./CrescentSiege-<version>-client-windows-x86-64/client.windows-x86-64 --out ./build-release-1
   cs-pack release --out ./build-release-1 --realm builds --channel live \
     --number 1 --created 2026-12-09T12:00:00Z \
     --client-minimum <version> --client-recommended <version> \
     --package client.linux-x86-64@<version> --package client.windows-x86-64@<version>
   cs-pack sign ./build-release-1/channels/live.release --key "$HOME/.config/crescent/build-signing.pem"
   ```

   Upload `./build-release-1` to your build host, an HTTPS location of its own such as `https://builds.example.net/realm`, in the same order as content. The launcher updates itself only from the build host compiled into it, so the build release needs no launcher packages. [Client and launcher builds](#client-and-launcher-builds) has the details. If you leave this step out, players' launchers install the client from their compiled-in build host, which may serve a different client version from your `cs-server`'s.
5. **Write the realm file.** Write it as in [Realm file and news](#realm-file-and-news), with the content key's table in `content_keys`, and set `build_url` to your build host and `build_keys` to the build key's table:

   ```toml
   id = "example-realm"
   name = "Example Realm"
   channel = "live"
   content_url = "https://content.example.net/realm"
   content_keys = [{ id = "<content key ID>", key = "<content public key>" }]
   build_url = "https://builds.example.net/realm"
   build_keys = [{ id = "<build key ID>", key = "<build public key>" }]

   [login]
   host = "game.example.net"
   port = 15100
   ```

   Check your content release against it with `cs-pack verify ./release-1 --realm-file ./example-realm.csrealm`, then upload it to `<content_url>/<realm-id>.csrealm`.
6. **Configure and run `cs-server`.** On the game host, install the complete signed content output, the realm file, and a TLS certificate and key ([Ports and TLS](#ports-and-tls)). Copy the archive's `server.example.toml` to `server.toml` and set the values as in [Configure the game server](#configure-the-game-server) and [Run the game server](#run-the-game-server), then check the content, set up the database and start the server:

   ```sh
   cs-server check-content --config server.toml
   cs-server migrate --config server.toml
   cs-server run --config server.toml
   ```

   To run it as a service, install the unpacked `cs-server` as `/usr/local/bin/cs-server` and follow [systemd](#systemd) with the units in the Linux archive's `systemd/` folder. The archive's `backup-rotate.sh` and `cs-server-backup` units take the nightly backups ([Back up and restore](#back-up-and-restore)). On Windows, read [Windows](#windows) first. Create the players' accounts as [Accounts and GMs](#accounts-and-gms) shows.
7. **Add the realm in the launcher.** Players download the launcher from the same release, as the [README](../README.md#how-to-play) describes. They click your realm link, `csrealm://content.example.net/realm/example-realm` for this example, or choose **Add realm** in the launcher and paste it, then press **Install** and **Play**.

## Game content

A realm serves one signed content release. On disk, a release is a package store: the `blobs/` tree, the `packages/` indexes, `channels/<channel>.release` and its detached signature `channels/<channel>.release.sig`, and `server-only.txt`. The [cs-pack guide](tools/cs-pack.md#publish-and-read-a-release) describes the layout.

You can build the release yourself from a package folder with `cs-pack`, as below, or obtain a finished store. Either way, the release must be signed by a key listed in your realm file's `content_keys`, and the game server needs the complete store, including its server-only blobs.

### Build and sign a release

Run these examples on the publishing machine with `cs-pack` on the path. Replace the example realm, package name, version, release number and paths for your realm. Use a fresh output directory per release. Generate the signing key once, in an existing private directory outside the web root and repository. Save the public-key table printed by the command for your realm file, and write the realm file before running `verify`.

```sh
cs-pack keygen --out "$HOME/.config/crescent/realm-signing.pem"
cs-pack build ./my-package --out ./release-1
cs-pack release --out ./release-1 --realm example-realm --channel live \
  --number 1 --created 2026-12-03T17:00:00Z --package my-package@1.0.0
cs-pack sign ./release-1/channels/live.release --key "$HOME/.config/crescent/realm-signing.pem"
cs-pack verify ./release-1 --realm-file ./example-realm.csrealm
```

Repeat `--package name@version` to compose overlays, in order from bottom to top. Use a higher release number whenever the signed release bytes change. Keep a complete private copy of each output for the game server, including its server-only blobs.

### Upload to the content host

Upload objects in this order. Keep the same relative paths on the content host.

1. Upload the asset blobs under `blobs/<first-two-hash-digits>/<hash>`. Pass `./release-1/server-only.txt`, written by `cs-pack release`, to your uploader as the list of blob hashes to exclude. A hash shared with any public asset stays public. Keep the exclusion file and the `packages/` indexes on the publishing machine.
2. Upload the package manifest blobs to the same `blobs/` hierarchy. Each local `packages/<name>/<version>.manifest` index gives the corresponding hash. The public client fetches the hashed manifest blobs.
3. Once all referenced public blobs and manifests are readable from the public origin, publish `channels/live.release` and `channels/live.release.sig` last, in that order. Make each object visible only after the upload completes. On a file server, stage it on the same filesystem and rename it into place. A client polling between the two channel uploads may see a mismatched signature and retry. Keep the prior release's objects available throughout the upload.

When preparing an update, run `cs-pack diff ./release-1 ./release-2 --channel live`. The `update_objects` section lists the two channel files and the new public blob hashes with their stored sizes. Use it to review what a client updating from the prior release will fetch and confirm every referenced public object is available before publishing the channel files.

## Client and launcher builds

Players' launchers download the game client from a build host: the one compiled into the launcher, or the one the realm file names. To serve your own builds, use a separate signing key. Generate it with `cs-pack keygen --out "$HOME/.config/crescent/build-signing.pem"`, put its public-key table in the realm file's `build_keys` and set `build_url` to your HTTPS build host. For a launcher you build yourself, set `CS_BUILD_URL` and `CS_BUILD_KEYS` as described in [Build the server and tools](#build-the-server-and-tools). To have it list your realm from the start, also set `CS_DEFAULT_REALM` to the HTTPS URL of your realm file, for example `https://<content host>/<realm-id>.csrealm`. On its first start the launcher fetches that file, adds the realm without asking and selects it; it adds it only once, so a player who removes it keeps it removed, and a failed fetch is tried again at the next start.

Make one folder package per program and platform. Use `client.<platform>` and `launcher.<platform>`, where the platform is `windows-x86-64` or `linux-x86-64`. Set the package version to the program's version. For example, the Linux client folder has this `package.toml`.

```toml
name = "client.linux-x86-64"
version = "0.1.0"

[kinds]
raw = ["**"]

[roles]
client = ["**"]
```

Place the client executable and its adjacent files under `bin/`, using `bin/cs-client.exe` on Windows and `bin/cs-client` elsewhere. From the client package root, run `./bin/cs-client --formats > formats.json` (use `bin/cs-client.exe` on Windows). The command exports the client's supported asset format versions and profile API and exits before starting the game.

For launcher packages, put `cs-launcher.exe` at the package root on Windows, and `cs-launcher.appimage` and `cs-launcher` on Linux.

`tools/release/build.sh linux-x86-64` on Linux and `tools/release/build.ps1 windows-x86-64` on Windows make these folders for you, with their `package.toml` and `formats.json`, and an archive of each. They also make the player download: the launcher as an AppImage on Linux (built only when `appimagetool` is on `PATH`) and as a zip on Windows. The usage notes are at the top of each script. `tools/release/sums.sh DIR` writes a `SHA256SUMS` file for the output. On Linux, `build.sh` removes debug information from the packaged client and launcher (`strip --strip-debug`), because a release client with it is larger than the 256 MiB asset limit; do the same when you make the folders by hand.

Every release needs a new version. The launcher updates itself only when `launcher.<platform>` is newer than its own version, so a rebuilt launcher with the same version never reaches installed launchers. Before you build a release, raise `version` under `[workspace.package]` in the root `Cargo.toml` above the last published version, and run `cargo update --workspace --offline` so that `Cargo.lock` follows. `tools/release/published-version` records the last published version, and both build scripts stop before building anything when the crate version isn't newer, comparing MAJOR.MINOR.PATCH as numbers. After you publish a release, write its version into that file. If the release changes the database schema version (`LATEST_SCHEMA_VERSION` in `crates/cs-storage/src/migrations.rs`) since the last published release, add `crates/cs-storage/tests/fixtures/schema/release-N.sql`, where N is the last published release's number, before you publish: a `sqlite3 .dump` of a realm that release's own server wrote, with `PRAGMA user_version=<its schema version>;` added before the final `COMMIT`. Make it with `make_schema_fixture.rs` beside the fixtures, run from a checkout of that release as its header says, and add the characters the upgrade test plays to `PLAYERS` in `crates/cs-server/tests/unit_server/upgrade.rs`. The fixtures' `README.md` lists what each one holds and how it was made. To rebuild a version that's already published, set `CS_RELEASE_SAME_VERSION=1`; the scripts then warn and carry on, but installed launchers won't update themselves to that build. An empty value counts as unset, and an older version is always refused.

The `release` workflow (`.github/workflows/release.yml`) builds every platform and runs one set of tests: before the Windows build, its `windows-tests` job runs the workspace's tests on Windows with `tools/release/windows-tests.sh`. That is `cargo test --workspace` without the tests that need a GPU, and a failure stops the Windows build. The Linux builds run no tests and don't wait for it. Before you publish a release, run the gates in `.github/workflows/ci.yml` (formatting, `clippy`, `cargo test --workspace`, the window smoke test and `cargo deny`) on the exact commit you're building, and publish only if they all pass.

Build every folder into the same output, then compose one release on the `builds` realm's `live` channel. Set both client version fields to the version you're shipping. This example publishes both Linux packages. Add the other platform packages to the same release when shipping them.

```sh
cs-pack build ./client.linux-x86-64 --out ./build-release-1
cs-pack build ./launcher.linux-x86-64 --out ./build-release-1
cs-pack release --out ./build-release-1 --realm builds --channel live \
  --number 1 --created 2026-12-03T17:00:00Z \
  --client-minimum 0.1.0 --client-recommended 0.1.0 \
  --package client.linux-x86-64@0.1.0 --package launcher.linux-x86-64@0.1.0
cs-pack sign ./build-release-1/channels/live.release --key "$HOME/.config/crescent/build-signing.pem"
```

Publish to the build host using the same object order as game content.

## Realm file and news

Save `example-realm.csrealm` like this, filling in the content URL, game host and content signing public keys. Omit both `build_url` and `build_keys` to use the build host and signing keys compiled into the launcher. Set both fields when publishing your own client builds or when players use a launcher built without a default build host.

```toml
id = "example-realm"
name = "Example Realm"
channel = "live"
content_url = "https://content.example.net/realm"
content_keys = [{ id = "<content key ID>", key = "<content public key>" }]

[login]
host = "game.example.net"
port = 15100
```

The [realm file format](formats/release-manifest.md#realm-file) lists every key, including the optional `website`, `support`, `crash_url` and `tls_pins`.

Upload the realm file to `<content_url>/<realm-id>.csrealm`. For this example, give players `csrealm://content.example.net/realm/example-realm`. The link comes from the HTTPS file URL by replacing `https:` with `csrealm:` and dropping the final `.csrealm`. Players can also open a downloaded `.csrealm` file with the launcher. Install a local copy of the same file on the game host. To rotate the content key, add the new public key to both copies, publish the realm file, sign with both keys during the transition, then retire the old public key. Rotating signatures preserves the release bytes.

Put `news.json` at `<content_url>/news.json`. Use UTF-8 JSON, at most 64 KiB. The launcher displays the first 20 items in file order. Each item has a `YYYY-MM-DD` date and a title of 1–128 bytes. The optional body is plain text up to 2,048 bytes. The optional URL must be HTTPS.

```json
{"format":1,"items":[{"date":"2026-12-03","title":"Realm opens","body":"Welcome to the realm.","url":"https://example.net/news"}]}
```

### Static host settings

- Serve everything over HTTPS with a certificate trusted by the players' platforms. Realm file URLs must use HTTPS, except on `localhost` and loopback addresses.
- Serve files byte-for-byte, with no `Content-Encoding`. Disable automatic content compression on these paths at both the origin and the CDN.
- Serve byte-range requests for `blobs/` with HTTP `206 Partial Content`. Without range support, an interrupted download restarts from the beginning.
- Cache immutable `blobs/` objects for up to one year. Use a maximum of 60 seconds for `channels/*`, `news.json` and the realm file.
- Keep old blobs for at least 24 hours after a replacement release goes live. Use the `unreferenced_blobs` section from `cs-pack diff ./release-1 ./release-2 --channel live` to identify deletion candidates. Check every channel's currently published release and keep all its manifest and asset references.

## Configure the game server

`cs-server` reads one TOML file, given with `--config <file>`. Every key has a default, so the file only needs the values you change. Unknown keys are errors.

`deploy/server.example.toml` is a commented starter file with the keys most realms set; copy it beside the realm's files and change the names, addresses and paths.

- `cs-server config schema` prints every key with its type, default, allowed range and description. It is the complete key reference.
- `cs-server config dump --config <file>` prints the effective value of every key and where it came from.
- Environment variables named `CS_<SECTION>_<KEY>`, such as `CS_LOGIN_PORT`, override the file. `--set section.key=value`, repeatable, overrides both.
- Relative paths in the file are resolved from the file's directory. Relative paths given with `--set` or the environment are resolved from the working directory.

The keys most realms set:

| Key | Default | Meaning |
| --- | --- | --- |
| `login.address`, `login.port` | `127.0.0.1`, `15100` | Bind address and TCP port of the login listener. The address is an IP address. |
| `login.open_registration` | `false` | Let clients register accounts themselves, at most `login.registration_per_ip_per_day` (3) attempts per address per UTC day. |
| `login.maintenance` | `false` | Refuse new connections and logins. |
| `world.id`, `world.name` | `1`, `World 1` | World number and display name. One server process hosts one world. |
| `world.address`, `world.port` | `127.0.0.1`, `15101` | World listener bind address and port. Unless `world.public_host` or `world.public_port` is set, the server also sends this address and port to clients in their world ticket, so use a client-reachable IP address. |
| `world.public_host`, `world.public_port` | unset (empty, `0`) | Host name or IP address, and port, that clients are sent in their world ticket instead of `world.address` and `world.port`. Set them when players reach the world through a TCP forwarder or NAT. |
| `world.capacity`, `world.status` | `1000`, `open` | Online character limit, and `open`, `locked` or `maintenance` at start (`cs-server world status` changes it live). |
| `tls.cert`, `tls.key_file` | `server.crt`, `server.key` | PEM certificate chain and PEM private key files. |
| `content.release_dir`, `content.realm_file` | unset | Signed release directory and the local realm file. See [Content modes](#content-modes). |
| `storage.path` | `server.sqlite` | SQLite database file. |
| `server.status_socket` | `run/cs-server.sock` | Owner-only status and admin socket. The default sits in a `run/` directory next to the database. On Windows the server answers on a local named pipe named after this path instead (see [Windows](#windows)). Empty turns it off. |
| `server.shutdown_countdown`, `server.shutdown_save_timeout` | `60s`, `120s` | Countdown announced before a graceful shutdown, and the limit on saving characters and closing connections. |
| `server.status_interval` | `60s` | Interval of the status line in the log. |
| `log.level`, `log.console`, `log.dir` | `info`, `true`, unset | Log level, logging to standard error, and an optional directory for rotated log files. |
| `log.max_file_mib`, `log.max_files`, `log.file_prefix` | `10`, `5`, `cs-server` | Size of each log file in MiB, how many files the server keeps, and their name prefix. See [Log files](#log-files). |
| `log.queue_lines`, `log.audit_queue_lines` | `65536`, `4096` | Log lines and audit lines waiting to be written (each 256 to 1,048,576). See [Log files](#log-files). |
| `log.audit_days` | `365` | Days the audit files keep GM, account and operator command lines, whatever their size (1 to 36,500). See [Log files](#log-files). |
| `accounts.auto_register` | `false` | Playtest aid: logging in with an unknown name creates the account. Refused unless every listener is on a loopback address. |
| `accounts.hash_reserved` | `16` | Password hashing queue slots (of `login.hash_queue_capacity`, `64`) kept for source addresses with a successful login in the last 24 hours, so a login flood from new addresses cannot lock out returning players. The list is kept in memory; a restart clears it. |
| `proxy.trusted_addresses` | `[]` | Addresses of a TCP proxy that sends PROXY v2 headers. |
| `[limits]` keys | see [Abuse limits](#abuse-limits) | Connection, rate and frame limits. |

The `login` section also sets account name and password rules (`login.account_name_*`, `login.password_*`; by default names are 3–20 ASCII letters, digits or `_`, and passwords 8–128 bytes) and login lockouts (`login.account_fail_*`, `login.ip_fail_*`).

### Content modes

The server loads its release at startup and fails to start if authenticity, identity or server-asset validation fails. Run `cs-server check-content --config <file>` to perform the same checks without starting.

- **Signed release directory (recommended).** Set `content.release_dir` to the complete signed output and `content.realm_file` to the local realm file. The server takes the realm ID, channel and verification keys from the realm file and reads `channels/<channel>.release` from the directory. It opens the directory read-only.
- **Package store or release file.** Set `content.path` to a store directory that contains `channels/<content.channel>.release` or a `current` marker naming the release file, or to a `.release` file. `content.realm` names the expected realm ID and `content.channel` the channel (default `live`). With `content.realm_file` set, the server verifies the signature and records accepted release numbers in `history.json` at the store root, refusing an older release; the service account then needs write access there. Without a realm file the release loads unverified and the server logs a warning, which suits local testing only.

## Ports and TLS

The server listens on two TCP ports: login (`login.port`, default 15100) and world (`world.port`, default 15101). Allow inbound TCP on those ports only. If the world uses the same address and port as login, one listener serves both. Keep SQLite, the status socket and the admin tools off public interfaces.

Clients connect to the login host named in the realm file, then to the world address and port from their world ticket. The ticket carries `world.public_host` and `world.public_port` when they are set, and otherwise `world.address` and `world.port`. Without `world.public_host`, bind `world.address` to a client-reachable IP address assigned to a host interface: binding `0.0.0.0` would hand clients an address they can't reach.

Both listeners use TLS 1.3 with the same certificate and key. The server reads them at startup, so restart it after renewing the certificate.

- **Trusted certificate.** Use a certificate trusted by the client's platform, with subject alternative names for the login hostname and the world IP address.
- **Pinned certificate.** For a self-signed certificate, set the realm file's top-level `tls_pins` array to the Base64-encoded SHA-256 hashes of the acceptable leaf public keys' DER SubjectPublicKeyInfo. Clients then accept only those keys. List both the old and the new key while you replace a pinned certificate.

The content and build hosts always need trusted HTTPS certificates.

### Behind a TCP forwarder

Players can reach the server through a TCP forwarder, such as HAProxy on a public host that passes both ports over a private link (a VPN tunnel or a LAN) to the game host. The forwarder must pass TCP through unchanged: TLS ends at `cs-server`, not at the forwarder.

- **Bind to the private link.** Set `login.address` and `world.address` to the game host's address on that link, and point the forwarder's login and world ports at them.
- **Send players to the forwarder.** Set `world.public_host` to the forwarder's public host name or IP address, and `world.public_port` to its public world port if it differs from `world.port`. Clients get these in their world ticket. The realm file's login host names the forwarder too, and the TLS certificate covers both public names.
- **Pass the player's address.** Have the forwarder send PROXY v2 on both ports, and list its exact source address on the private link in `proxy.trusted_addresses`. Abuse limits, blocks, logs and the world ticket's address binding then use each player's own address. A connection from a listed address without a PROXY header is refused, and so is a PROXY header from an address that isn't listed.
- **Health checks.** The forwarder's checks can be plain TCP connects or carry a PROXY v2 header (`LOCAL`, or the forwarder's own address). They count against no abuse limit and are logged at `debug` only.

With the game host at `10.77.0.2` and the forwarder at `10.77.0.1` on the private link:

```toml
[login]
address = "10.77.0.2"
port = 15100

[world]
address = "10.77.0.2"
port = 15101
public_host = "play.example.org"
public_port = 15101

[proxy]
trusted_addresses = ["10.77.0.1"]
```

And on the forwarder, an HAProxy sketch:

```
defaults
    mode tcp
    timeout connect 5s
    timeout client 10m
    timeout server 10m

listen cs_login
    bind :15100
    server realm 10.77.0.2:15100 send-proxy-v2 check inter 30s

listen cs_world
    bind :15101
    server realm 10.77.0.2:15101 send-proxy-v2 check inter 30s
```

The server sends a ping on a connection that has been quiet for `limits.ping_interval` (10 s), so any forwarder timeout well above that keeps idle players connected.

## Run the game server

Put `server.toml`, the local realm file and the certificate chain and private key under `/etc/cs-server/`. Install the complete signed output in its own directory, for example `/srv/cs/releases/<release>/`, with read access for the service user. This example serves release 1.

```toml
[login]
address = "0.0.0.0"
port = 15100
open_registration = false

[world]
id = 1
name = "Example World"
address = "203.0.113.10"
port = 15101

[tls]
cert = "server.crt"
key_file = "server.key"

[content]
release_dir = "/srv/cs/releases/1"
realm_file = "example-realm.csrealm"

[storage]
path = "/var/lib/cs-server/realm.sqlite"

[log]
level = "info"
console = true
```

Replace the example world address with your host's client-reachable IP.

### systemd

From the engine checkout, install the release binary and unit. The service uses a dedicated system account. Grant it read access to the config, TLS files and complete releases, with the TLS private key restricted to the service account and its administrators. The state and backup directories must be writable by the service account.

```sh
sudo useradd --system --user-group --no-create-home --shell /usr/sbin/nologin cs-server
cargo build --locked --release -p cs-server
sudo install -m 0755 target/release/cs-server /usr/local/bin/cs-server
sudo install -m 0644 deploy/systemd/cs-server.service /etc/systemd/system/cs-server.service
sudo install -d -o cs-server -g cs-server -m 0700 /var/lib/cs-server /var/lib/cs-server/backups
```

Validate the release, initialize SQLite and start the service. Registration is closed by default; [Accounts and GMs](#accounts-and-gms) shows how to create accounts.

```sh
sudo -u cs-server cs-server check-content --config /etc/cs-server/server.toml
sudo -u cs-server cs-server migrate --config /etc/cs-server/server.toml
sudo systemctl daemon-reload
sudo systemctl enable --now cs-server.service
sudo journalctl -u cs-server.service -f
```

### Container

Build from the engine checkout. The runtime image runs as UID and GID 10001 by default. The example reuses directories prepared for the systemd account, so it selects that account's numeric UID and GID. Prepare the config, TLS files, signed release and writable state directories as above. On Linux, host networking lets the container listen on the same reachable world IP that it puts in world tickets. Run either the service or the container for a given database and pair of ports.

```sh
docker build -f deploy/container/Containerfile -t cs-server:local .
docker run -d --name cs-server --restart on-failure --stop-timeout 210 \
  --log-opt max-size=10m --log-opt max-file=5 \
  --network host \
  --user "$(id -u cs-server):$(id -g cs-server)" \
  --mount type=bind,src=/etc/cs-server,dst=/etc/cs-server,readonly \
  --mount type=bind,src=/srv/cs/releases,dst=/srv/cs/releases,readonly \
  --mount type=bind,src=/var/lib/cs-server,dst=/var/lib/cs-server \
  cs-server:local
docker logs -f cs-server
docker exec cs-server cs-server status --config /etc/cs-server/server.toml
```

In the container, prefix the admin commands in this guide with `docker exec cs-server`, or `docker exec -i cs-server` for a command that reads a password on standard input. `--stop-timeout` gives the server time to save everyone when the container stops (see [Stop and restart](#stop-and-restart)), and the `--log-opt` options bound the log the runtime keeps of the server's standard error (see [Log files](#log-files)).

Before players use a new image or container, check it:

1. `docker inspect --format '{{.Config.StopSignal}} {{json .Config.Entrypoint}} {{.Config.User}}' cs-server:local` prints `SIGTERM ["/usr/local/bin/cs-server"] 10001:10001`.
2. `docker inspect --format '{{.Config.StopTimeout}} {{.Config.User}}' cs-server` prints `210` (or your larger stop timeout) and the user you passed with `--user`.
3. `docker exec cs-server cat /proc/1/cmdline | tr '\0' ' '` prints `/usr/local/bin/cs-server run --config /etc/cs-server/server.toml`. The server is the container's first process, so `docker stop` signals it directly.
4. `docker exec cs-server cs-server status --config /etc/cs-server/server.toml` prints the status numbers, and `docker exec cs-server ls -ln /var/lib/cs-server/run` shows the socket as `srw-------`, owned by the number that `docker exec cs-server id -u` prints. `docker exec` runs as the container's user, the one that owns the socket.
5. With a test character online, `docker stop cs-server` takes about the countdown plus a second or two, `docker logs cs-server` ends with `cs-server stopped cleanly`, and `docker inspect --format '{{.State.ExitCode}}' cs-server` prints `0`. After `docker start cs-server`, the character logs in where it stopped.

#### Memory

A server's peak memory is its steady resident size plus `login.hash_threads` × `login.argon2_memory_kib`: by default 2 × 64 MiB = 128 MiB. Each Argon2id password hash allocates its whole memory cost for as long as the hash runs and returns it afterwards, so a burst of logins or account creations raises memory by up to that amount on top of the steady figure. Set a container memory limit (`docker run --memory`, or `MemoryMax=` in a systemd unit) from that sum plus headroom, not from the steady figure alone. If you raise either key, raise the limit with it. As a measured example, a 60-minute soak with 50 bots on an arm64 host had a steady resident size of about 89 MiB and a peak `VmHWM` of 215 MiB, so a limit of 320 MiB or more is sensible at that load.

### Windows

Build with the MSVC toolchain (`cargo build --locked --release -p cs-server`) and run `target\release\cs-server.exe run --config <file>` from a console as the user who owns the realm's files. Use the same commands as on Linux with Windows paths. What differs:

- **Stopping.** Ctrl-C and Ctrl-Break in the server's console act like SIGTERM: the countdown, the saves and the disconnects follow, a second press skips the rest of the countdown, and a third exits at once. Closing the console window or shutting Windows down leaves the server only a few seconds before Windows ends it, so the server skips the countdown and saves every character at once, as after a second press. Any signal after that exits at once without waiting for the saves. A program that cannot press a key in the server's console uses `--stop-file`, see [Stop and restart](#stop-and-restart). There is no SIGHUP, so use `cs-server reload` to reload the profile.
- **Status and live commands.** The server answers `status`, `reload`, `account` and the other live commands on a local named pipe instead of a Unix socket. The pipe is named `\\.\pipe\cs-server-<16 hex digits>`, from a hash of the absolute `server.status_socket` path, so two realms on one machine get different pipes and nothing is created at that path. The commands find the pipe from the same `--config`, `--db` or `--socket` as on Linux, and the server logs the pipe's name when it starts. The server refuses remote clients and refuses to start if another program already holds the pipe name.
- **Who can use the pipe.** The pipe has Windows' default named-pipe access: full control for the user running the server, Administrators and SYSTEM, and read-only access for other users. Other users can open it but can't send a command. The commands can't check which user serves the pipe. Start the server before running commands that carry a password (`account create`, `account password`) on a machine shared with users you don't trust.
- **File permissions.** On Linux, the status socket's directory and the socket are created owner-only (`0700` and `0600`), and the guide relies on owner-only state directories. Windows has no such modes, and the server doesn't change any file's access list. Its database, WAL, lock file, backups, logs and TLS key get the access list inherited from their folder. Keep them in a folder that only you can open, such as one under your user profile (`%LOCALAPPDATA%`). Folders such as `C:\ProgramData` or a new folder under `C:\` are readable by every user by default.

### Status, logs and live commands

The server logs a status line every minute by default, with connection states, characters per zone, tick timing, queue depths and the number of log lines dropped. `cs-server status --config <file>` prints the same numbers from the running server, and `--json` prints them as JSON. Container logs go to the runtime and systemd logs go to the journal. Set `[log].dir` to a writable state subdirectory if you also want rotated log files.

#### Log files

Every log the server writes has a size bound:

- **Rotated files.** With `log.dir` set, the server writes `<file_prefix>-<yyyymmdd>-<hhmmss>.log` and starts a new numbered part when the next line would take the file past `log.max_file_mib` MiB. It keeps the newest `log.max_files` files, counting the one it is writing and the files of earlier runs, and deletes older ones as it starts and as it rotates. With the defaults the directory holds at most 5 files of 10 MiB, 50 MiB in all. The bound counts log bytes only. Each kept file has an empty lock file beside it, `.<file name>.lock`, that is deleted with it, and each prefix has one more, `.<file_prefix>.log-retention.lock`, that stays. Leave them in place: they keep a process from deleting a file another process is still writing, and two processes from pruning at once.
- **Admin commands.** The `account`, `character`, `clan`, `mail`, `mall`, `migrate` and `check-content` commands log to the same directory under `<file_prefix>-admin`, with the same two limits counted separately, so running them never deletes the server's files. Allow twice the bound for the directory: 100 MiB with the defaults. A file still open in a running process is never deleted, so each process running at that moment can add one more.
- **Audit files.** Audit lines (GM commands, account and character changes, status socket commands, and offline clan and mail commands) also go to their own files, `<file_prefix>-audit-<yyyymmdd>-<hhmmss>.log`, from the server and from the admin commands alike. A part ends at `log.max_file_mib` MiB as the other files do, but no count applies: the server deletes an audit file only once its last line is more than `log.audit_days` days old (365 by default), when it or an admin command starts and then daily. Ordinary logging never rotates them out, however much the server logs, so the audit trail of a year stays even when the ordinary log keeps only hours. They are not in the size bound above: they grow with the number of commands, typically a few hundred bytes each. A file still open in a running process is never deleted. Without `log.dir` there are no audit files.
- **Queues.** No server task writes the log itself. Each line goes into a queue, and one writer thread writes the file and standard error in order. A log disk that stalls for seconds doesn't stall zone ticks or connections.
  - Ordinary lines use a queue of `log.queue_lines` lines (default 65,536). If it fills, new lines are dropped. The writer then logs a `the log queue was full: <n> lines dropped` warning, and the status line shows the total as `log lines dropped <n>`. A full queue of typical 200-byte lines takes about 13 MiB of memory. Raise the key if drops show up during bursts, and check the log disk.
  - Audit lines use their own queue of `log.audit_queue_lines` lines (default 4,096) and are never dropped. These are GM commands, account and character changes, status socket commands, and offline clan and mail commands. If that queue fills, the command that logs waits until the writer catches up.
  - Before the server exits (status 0, 2 or 3), it waits up to 2 seconds for the writer to finish both queues. Admin commands also wait before they exit, so their audit lines are in the file when the command returns.
- **Standard error.** With `log.console = true` (the default) the same lines also go to standard error, and their size is up to whatever collects them. The journal applies its own limits (`SystemMaxUse` in `journald.conf`). Docker's default `json-file` driver keeps everything unless you pass `--log-opt max-size=` and `--log-opt max-file=`, as the container example does; with `max-size=10m` and `max-file=5` the runtime keeps at most 50 MiB. If you keep `log.dir` files in the container as well, set `log.console = false` or bound both.

`status` and the commands below talk to the running server through its owner-only status socket, by default `run/cs-server.sock` next to the database. Run them as the server user with `--config <file>`, `--db <path>` for a default socket, or `--socket <path>`.

| Command | Effect |
| --- | --- |
| `cs-server status [--json]` | Print the running server's status numbers. |
| `cs-server shutdown [--countdown <duration>]` | Shut the server down as SIGTERM does, with this countdown (for example `30s` or `5m`, at most `1h`) or `server.shutdown_countdown`. See [Stop and restart](#stop-and-restart). |
| `cs-server reload` | Validate the live release's profile and apply reloadable settings. The reply lists changed keys that need a restart. |
| `cs-server notice "<text>"` | Broadcast a GM notice to players in all hosted worlds. |
| `cs-server reload-notices` | Reload the two entry notice files together for future entrants. |
| `cs-server war open <id> [minutes]` | Open a war with an optional duration override. |
| `cs-server war close <id>` | Start the war's configured closing steps. |
| `cs-server war list` | Show war definitions, phases, resident counts by nation, and winners. |
| `cs-server world status <id> open \| locked \| maintenance` | Set a world's status until the next restart. It prints `world <id> status <new> (was <old>)`. |

`world status` changes only new server selections and world entries. `locked` and `maintenance` refuse accounts with GM level 0 when they select the world and again when they enter it with a ticket, both with `Disconnect { maintenance }`, which the client shows as `world.maintenance`. GM accounts still get a ticket and enter. Characters already in the world stay, and a ticket issued before the change still works once the world is open again. The server list shows the new status at once. A restart reads `world.status` from the configuration again, so change the file too if the status should last. Each change is logged as an audit line (`event="ops_command"`) with the caller's uid and pid, the world, `old_status` and `new_status`. An unknown world ID fails with exit status 1 and names the worlds the server hosts; a status other than the three fails with exit status 2, as other mistyped arguments do. Like the other commands in this table, it fails with exit status 1 when no server answers on the status socket.

War commands use the first configured world by default and accept `--world <id>`. File formats and reload behavior are in [Server wars](server/war.md#notices). The `character`, `clan`, `mail` and `mall` subcommands manage stored characters, clans, mail and mall balances; see their `--help`.

### Stop and restart

A stop or restart sends SIGTERM. The server drains itself:

1. It refuses new connections and logins at once (`maintenance`), and marks itself as shutting down in `status`.
2. It announces the countdown, `server.shutdown_countdown` (60 s by default), to every player in the world, and repeats it at 60, 30, 10 and 5 seconds left, each that falls within the countdown. A countdown of 0 shuts down at once without a notice. Players still at login or character select are not warned. The countdown ends early when nobody is left in the world. The notice is the string `server.shutdown_countdown` with the argument `{seconds}`, so every package set the realm publishes must define it.
3. It saves every online character and disconnects each client with the reason `shutdown`. The saves may take up to `server.shutdown_save_timeout` (120 s by default).
4. It closes the status socket, writes what is left in its storage queue, and exits with status 0. If the saves ran out of time it still writes what it can, logs the characters that were not confirmed saved, and exits with status 2.

A second signal skips the rest of the countdown, and a third exits at once without waiting for saves (exit status 3). The next start on the same database finds every saved character where the stop saved it. A player who moved just before the stop, or just before logging out, disconnecting or changing zones, comes back where they stopped: the moves the server had received but not yet applied are checked and applied before the save, and a move the server refuses is not saved.

A signal that arrives during a countdown an operator started with `cs-server shutdown` counts as the second signal: it skips the rest of that countdown and the server goes straight to the saves. So `docker stop`, `systemctl stop` or Ctrl-C during an operator's countdown does not wait for it to run out. One more signal after that forces an immediate exit with status 3, without waiting for the saves.

The stop timeout of the service manager must cover the whole drain: at least `server.shutdown_countdown` + `server.shutdown_save_timeout` + 30 s for the last storage writes. The 210-second stop timeout in the systemd unit (`TimeoutStopSec`) and the container example (`--stop-timeout`) covers the default 60-second countdown and 120-second save timeout. Increase it if you increase those server settings. A shorter timeout kills the server in the middle of its saves; Docker's own default is 10 seconds, so always create the container with `--stop-timeout`. `docker stop` and `docker restart` use the value set at creation.

To give players more warning than the countdown, send `cs-server notice "<text>"` first, then stop. To drain the server without a signal, run `cs-server shutdown --config <file>` as the server user. It goes through the status socket, prints `shutdown scheduled in <n>s` and starts the same drain, with the countdown from `--countdown <duration>` (for example `30s` or `5m`, at most `1h`) or else `server.shutdown_countdown`. It returns at once, so wait for the server to exit before you reuse its database. Running it again during the countdown skips the rest of it, as a second signal does, and prints how much was left. It never forces an exit. A GM of level 3 can also start a shutdown with its own countdown in game (`/shutdown <seconds>`), with the same notices. Ctrl-C in the server's terminal does the same as SIGTERM, and so does Ctrl-Break on Windows. Closing the console window or shutting Windows down skips the countdown and saves at once (see [Windows](#windows)).

Two options of `cs-server run` help scripts and tools that start the server, on every platform:

- `--ready-file <path>` writes the file, holding the server's process ID, once the server is ready and its shutdown handlers are installed. The server removes it as the last step of its exit, after the saves, the status socket and the database are closed. The exception is a forced exit by a third signal, which removes it without waiting for the saves. Wait for it to appear before connecting, and for it to disappear before reusing the database.
- `--stop-file <path>` stops the server when a file appears at that path, as a signal does. Create the file with any content. The server checks for it every quarter second and deletes it when it is found. Creating it again counts as a second signal, which skips the countdown, and a third time exits at once. A stop file left over from an earlier run is deleted when the server starts. If it can't be deleted, the server refuses to start.

## Accounts and GMs

Registration is closed by default, so you create accounts yourself. The `account` commands work on a stopped server by opening the database directly. While the server runs, commands that change an account are sent to it through the status socket, and `account list` reads the database directly. Run them as the server user with `--config <file>` (or `--db <path>`).

| Command | Effect |
| --- | --- |
| `cs-server account create <name> [--password-file <file> \| --generate-password]` | Create an account. `--generate-password` makes up a random password and prints it once. |
| `cs-server account set-password <name> [--password-file <file>]` | Change an account's password. |
| `cs-server account list` | List accounts with their GM level, ban state, creation and last login times. |
| `cs-server account ban <name> [--until <time>] [--reason <text>]` | Ban an account. `--until` takes an RFC 3339 UTC time, Unix seconds or a duration such as `24h` or `7d`. Without it the ban is permanent. |
| `cs-server account unban <name>` | Remove any active ban. |
| `cs-server account set-gm <name> <level>` | Set the account's GM level. |

Passwords are never taken on the command line. Let `account create --generate-password` make one up, or put the password in a temporary file readable only by the provisioning account, pass it with `--password-file` and remove the file after use, or omit the option and give the password as the first line of standard input. The command reads standard input as it is and does not hide what you type, so prefer the file. The file's whole content is the password, without one trailing line break. The same name and password rules apply as for registration: by default the name is 3–20 ASCII letters, digits or `_`, and the password 8–128 bytes.

### Invite a player

1. Choose the account name with the player.
2. Create the account with a generated first password:

   ```sh
   sudo -u cs-server cs-server account create ExamplePlayer --config /etc/cs-server/server.toml --generate-password
   ```

   The command prints `created account id=<id> name=ExamplePlayer`, then `password: <password>` on the next line. It comes from the operating system's secure random source and meets the configured password rules; with the default rules it is 20 letters and digits in four groups joined by `-`, leaving out characters that are easy to misread such as `0`, `O`, `1` and `l`. It is shown only this once and never written to a log, so copy it now. It works whether the server is running or not. In the container, run `docker exec cs-server cs-server account create ExamplePlayer --config /etc/cs-server/server.toml --generate-password`.
3. Send the player the realm link, the account name and the password over a private channel. The player logs in with them in the launcher, then creates a character.

To choose the password yourself, write it to a file that only the server user can read, pass it with `--password-file` instead of `--generate-password`, and remove the file:

```sh
sudo install -m 0600 -o cs-server -g cs-server /dev/null /var/lib/cs-server/player-password
sudo -u cs-server sh -c 'cat > /var/lib/cs-server/player-password'   # type or paste the password, then Ctrl-D
sudo -u cs-server cs-server account create ExamplePlayer --config /etc/cs-server/server.toml \
  --password-file /var/lib/cs-server/player-password
sudo rm /var/lib/cs-server/player-password
```

In the container, pass a chosen password on standard input instead, from a file on the host: `docker exec -i cs-server cs-server account create ExamplePlayer --config /etc/cs-server/server.toml < player-password`.

`cs-server account list` shows every account with its creation and last login time, so you can see whether an invitee has logged in.

### Reset a forgotten password

Players cannot change their own password, so a reset is the operator's job. Make up a new password, write it to a private file as above, and run:

```sh
sudo -u cs-server cs-server account set-password ExamplePlayer --config /etc/cs-server/server.toml \
  --password-file /var/lib/cs-server/player-password
sudo rm /var/lib/cs-server/player-password
```

The command prints `updated password for account id=<id> name=ExamplePlayer`. From then on the old password is refused and the new one works. A player who was locked out by failed attempts (`login.account_fail_limit`, 5 within 5 minutes by default) can log in at once with the new password; a lockout of their address (`login.ip_fail_*`) still runs its course. A session that is already logged in stays connected. In the container use `docker exec -i cs-server cs-server account set-password ExamplePlayer --config /etc/cs-server/server.toml < player-password`.

GM levels are `0` player, `1` helper, `2` GM and `3` admin. Each in-game GM command has a minimum level. To make an account a GM:

```sh
sudo -u cs-server cs-server account set-gm ExampleGM 2 --config /etc/cs-server/server.toml
```

The new level takes effect at the account's next login. Set level `0` to remove GM rights. Every change is logged with the old and new level. In game, a GM types `/help` in chat to list the commands their level allows. The `/` prefix is the default; a profile can change it with `hud.chat.command_prefix`.

To let players register from the client instead, set `login.open_registration = true`.

## Update a realm

### New content release

1. Build, sign and upload the next release to the content host as in [Game content](#game-content), with a higher release number.
2. Install the complete output in a new local directory, such as `/srv/cs/releases/2/`, and change `[content].release_dir` to point at it. Keep the previous directory until the new release has run cleanly.
3. Run `check-content` with the updated config, then restart and check status.

```sh
sudo -u cs-server cs-server check-content --config /etc/cs-server/server.toml
sudo systemctl restart cs-server.service
sudo -u cs-server cs-server status --config /etc/cs-server/server.toml
```

For the container, run `check-content` through `docker exec` and restart with `docker restart cs-server`.

### New server version

1. Back up the database with `cs-server backup` and check the copy, as in [Back up and restore](#back-up-and-restore). Keep that backup until the new version has run cleanly: it's the only way back.
2. Build and install the new `cs-server` binary, or rebuild the container image.
3. Stop the server, then run the new binary's `migrate` on the stopped realm. It prints the versions it applied, or that the schema is already up to date:

   ```sh
   sudo systemctl stop cs-server.service
   sudo -u cs-server cs-server migrate --config /etc/cs-server/server.toml
   ```

4. Start the server, then check `status`, the log, and a login.

`cs-server run` also migrates on its own: at startup it applies every pending migration before it opens the listeners. Running `migrate` first is still the safer order, because a migration that fails stops there with the realm still down and the server never half-started. Each migration runs in its own transaction, so a failed one leaves the database at the version before it.

The admin commands that open a stopped realm's database (`account`, `character`, `clan`, `mail`, `mall`) never migrate. Given a database that the new binary would migrate, they change nothing, print ``run `cs-server migrate` first`` and exit with status 2, so upgrading stays the one deliberate step above. Run `migrate` (step 3), then the command again. `backup` still copies an older database, so step 1 works with either binary, and the commands that talk to a running server through its status socket (`status`, `notice`, `shutdown`, `reload`, `world status`) are unaffected.

Migrations only move forward. A `cs-server` refuses a database whose schema is newer than the binary knows, such as one a newer version has already migrated: `migrate`, `run` and every admin command stop with `database schema version N is newer than supported version M` and change nothing. They also refuse a database whose two version records disagree. To go back to an older version, restore the backup taken before the upgrade. Anything players did after the upgrade is lost.

Every released schema has a test copy under `crates/cs-storage/tests/fixtures/schema/`, and the tests upgrade each copy to the current schema and play on it. So a released realm's database upgrades the same way the tests check.

### Settings

Configuration changes take effect at the next restart. `cs-server reload` re-reads the live release's profile and applies the switches that can change while running; its reply lists changed profile keys that need a restart.

## Back up and restore

The realm's state is one SQLite file, `[storage].path`, plus its `-wal` and `-shm` files while the server runs. Don't copy those files while the server runs. Use `cs-server backup`, which takes a consistent snapshot through a separate read-only connection while the server keeps running and writing. The destination must not exist yet; the backup appears there only once it is complete.

Schedule backups at the interval your realm requires. Give each backup a fresh filename in a private directory. Verify the copy before transferring it to separate storage with restricted access. A backup holds everything the server had written when it started: accounts, characters, items and clans. A character who is online is in it as of their last save, which the server makes every `world.save_interval` (60 s by default), at a zone change and at logout.

```sh
sudo -u cs-server cs-server backup --config /etc/cs-server/server.toml \
  /var/lib/cs-server/backups/realm-2026-12-03.sqlite
```

`cs-server backup` writes the copy under a temporary name in the destination's directory, runs SQLite's full `PRAGMA integrity_check` on it, and only then renames it to the file you named, so a backup that exists is always a checked one. If the check fails, it deletes the copy, prints the first problems and exits with status 4: the realm's database itself is probably damaged (see [A damaged database](#a-damaged-database)). Any other failure exits with status 1 and also leaves nothing behind.

`cs-server check-database <file>` runs the same check on any database file: a backup you are about to restore or have copied elsewhere, or a stopped realm's database. It needs no configuration and no `sqlite3` on the host. It prints `ok` and exits with status 0, or prints the first problems (one per line, at most five and `and more`) and exits with status 4; a file it can't read exits with status 1. It opens the file read-only and never changes it: a file without a `-wal` file beside it is read as it is, creating no journal, WAL or `-shm` file; with a `-wal` (a running realm's database), the WAL's frames are checked too, and SQLite may create the `-shm` file if it is missing.

```sh
sudo -u cs-server cs-server check-database /var/lib/cs-server/backups/realm-2026-12-03.sqlite
```

In the container deployment use `docker exec cs-server cs-server backup --config /etc/cs-server/server.toml /var/lib/cs-server/backups/realm-2026-12-03.sqlite`, and `docker exec cs-server cs-server check-database <file>` for the check.

### Scheduled backups

`deploy/backup-rotate.sh` is a small POSIX `sh` script for a timer or cron. Each run:

1. runs `cs-server backup` to `<dir>/realm-<UTC timestamp>.sqlite`, which checks its copy before it publishes it;
2. checks the published copy again, as it lies in the directory, with `cs-server check-database <copy>`, which must print `ok`;
3. keeps the first good copy of each ISO week as `<dir>/weekly-<year>-W<week>.sqlite`, a hard link to the day's copy;
4. deletes all but the newest `KEEP_DAILY` (default 7) `realm-*.sqlite` and the newest `KEEP_WEEKLY` (default 4) `weekly-*.sqlite`.

If the backup's own check fails, `cs-server backup` has already deleted the copy: the script prints the problems, rotates nothing and exits with status 3. If `check-database` then finds problems in the published copy, the script renames it to `<copy>.damaged`, prints the first problems, deletes nothing and exits with status 3; if it can't read the copy at all, it renames it to `<copy>.unchecked` and exits with status 2. If `cs-server backup` fails for another reason, the script exits with status 2 and writes nothing. It exits with status 1 when its setup is wrong (no directory, a bad `KEEP_DAILY`). A timer or cron job that fails shows in `systemctl --failed` or in cron's mail, so watch for it. Status 3 usually means the realm's database itself is damaged: see [A damaged database](#a-damaged-database).

The script reads `CS_BACKUP_COMMAND` (the command that runs `cs-server`, default `cs-server`), `CS_BACKUP_CONFIG` (default `/etc/cs-server/server.toml`), `CS_BACKUP_TARGET` (the backup directory as `cs-server` sees it, if it differs), `KEEP_DAILY` and `KEEP_WEEKLY` from the environment. Its names don't start with `CS_SERVER_`, because `cs-server` reads those as configuration overrides. Both checks run through `CS_BACKUP_COMMAND`, so the host needs no `sqlite3`, and in the container deployment nothing but `docker`. The copies are complete databases: copy them to separate storage with restricted access as well, since a disk that fails takes the backups next to the database with it.

With the systemd unit, install the script and the timer, which runs it daily at 04:30 UTC as the service account:

```sh
sudo install -m 0755 deploy/backup-rotate.sh /usr/local/bin/cs-server-backup-rotate
sudo install -m 0644 deploy/systemd/cs-server-backup.service deploy/systemd/cs-server-backup.timer /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl enable --now cs-server-backup.timer
sudo systemctl start cs-server-backup.service   # one run now, to check it
sudo journalctl -u cs-server-backup.service
```

Set `KEEP_DAILY` and `KEEP_WEEKLY` in the service (`sudo systemctl edit cs-server-backup.service`). Without systemd, a cron line in `/etc/cron.d/cs-server-backup` does the same:

```cron
PATH=/usr/local/bin:/usr/bin:/bin
30 4 * * * cs-server KEEP_DAILY=7 KEEP_WEEKLY=4 /usr/local/bin/cs-server-backup-rotate /var/lib/cs-server/backups
```

For the container, run the script on the host as root, with `docker exec` as the command. The container example mounts `/var/lib/cs-server` at the same path, so the backup directory has the same name on both sides:

```cron
PATH=/usr/local/bin:/usr/bin:/bin
30 4 * * * root CS_BACKUP_COMMAND="docker exec cs-server cs-server" /usr/local/bin/cs-server-backup-rotate /var/lib/cs-server/backups
```

If you mount the state directory somewhere else in the container, set `CS_BACKUP_TARGET` to the backup directory's path inside the container.

### Restore

To restore:

1. Stop the server and wait until it has exited.
2. Move the existing database aside together with its `-wal` and `-shm` files, if any; they belong together.
3. Copy the backup to the database path, or to a new path in an empty state directory that you set as `[storage].path`, owned by the service user and readable only by it (`install -m 0600 -o cs-server -g cs-server <backup> /var/lib/cs-server/realm.sqlite`). Never copy a backup next to another database's `-wal` file.
4. Start the server, check `status` and the log, and log in with an account to check its characters.

A backup made by an older server version is upgraded by `cs-server migrate` or by the server's migrations at the start. Until then the offline admin commands refuse it with ``run `cs-server migrate` first``.

A restore takes the whole realm back to the moment of the backup. Everything after it is gone: characters and accounts created later don't exist (their players get the usual wrong name or password answer, `bad_credentials`), items, trades, clans and mail go back to where they were, and characters are where their last save before the backup put them. Tell players what was lost. Nothing of a login session is stored in the database, so world tickets the old server issued are refused by the restored one. A backup is always consistent in itself: no row in it points at one that is missing.

### A damaged database

Before `cs-server run` and `cs-server migrate` write anything, they run SQLite's `PRAGMA quick_check` on the database. It reads every page and checks the structure of every table and index; it doesn't compare each index with its table, which the full `integrity_check` adds at many times the cost. On a 640 MiB database with 10,000 characters and 5 million item log rows it takes about a second with the file in the page cache, and longer from a cold disk. A start logs `database passed PRAGMA quick_check` with the time it took.

If the check fails, the command changes nothing, prints the first problems SQLite found and `restore from backup`, and exits with status 4. The systemd unit doesn't restart the server after status 4 (`RestartPreventExitStatus=4`). Docker's `--restart on-failure` restarts it, and each start refuses again until you act; stop the container first. Damage comes from the disk or the file system (or from copying a database while it runs), not from the game: check the disk, then restore the newest backup that `cs-server check-database` answers `ok` for, as above. Keep the damaged file and its `-wal` and `-shm` files aside, outside the state directory, in case they are needed later.

### Database growth

Most of the database grows with the number of players and stays that size. These parts are pruned:

- `item_log`, the record of every item and money movement, keeps `items.log_days` days (90 by default). The server deletes older rows a minute after it starts and then daily, in batches of 1,000 rows. Each batch is its own storage operation of about a tenth of a second, so saves and trades queued behind a large backlog run between batches instead of waiting for all of it. The first pass after you lower `items.log_days` can take a while; it logs `item_log_pruned` with the rows and batches when it's done. With its indexes a row takes about 120 bytes, and an active realm writes millions of rows over 90 days.
- `script_log` keeps `events.log_days` days (90), and `mall_log` keeps `mall.log_days` days (0, the default, keeps it forever).
- Mail expires as the `mail.*` keys set, reports go after `report.keep_days`, disbanded clans after `clans.purge_days`, and war results beyond `war.results_kept` per war.
- Characters deleted more than `characters.purge_days` days ago (30 by default; until then an administrator can restore them) are purged with their items: inventory, familiars, letters sent to them, and their own storage when `storage.scope` is `character`. A sealed character held by one of those items is purged with it; one sealed in an item that survives, such as an item in the account's storage, stays. Expired name holds go with them. Pending clan entries waiting for an offline character (removed, disbanded, made chief) go after `social.pending_days` (30; set in `profile/social.toml` under `[social]`). With `social.pending_days = 0` they are kept forever and the pass skips them. Both run in the same daily pass as `item_log`, a minute after the start and then daily, in batches of 100 characters and 1,000 entries, and log `characters_purged` and `social_pending_pruned`.
- Kept whatever their age: accounts, `mall_log` (unless `mall.log_days` is set), the rename history `name_changes`, and the cloak purchase log. A purged character's `item_log` rows stay until `items.log_days` removes them.

SQLite reuses the space of deleted rows but doesn't give it back to the file system. To shrink the file after a large prune, stop the server and run `sqlite3 <database> 'VACUUM;'` as the service user, with free disk space of the database's size.

## Quick local realm

For a playtest on one Linux machine, `tools/playtest.sh` builds the server, client and launcher, packs a content package into a signed release, and starts a fresh loopback realm with a self-signed certificate, a new database and two printed test accounts, one of them a level-2 GM. It runs with `accounts.auto_register`, so any new name and password also logs in. See [Local playtest](playtest.md) for its options, requirements and cleanup.

```sh
tools/playtest.sh --crescent /path/to/assets
```

## Load check

The `load` example of `cs-bot` drives scripted players against a running server. Use it to see how much tick-time headroom a realm host has. Each bot logs in, enters the world and loops: it runs to random points of a bounded area, reporting its position every 0.1 s as the client does, then strikes the nearest monster with the basic attack and, with `--skill`, casts its skills at it (see **Roles** below). A bot that dies asks to respawn at once and carries on. Run the check on the realm host against the loopback listener, on a test realm if you can, while no builds or other heavy jobs run. The tool connects only to the `--addr` you give, which has no default, and reaches the world at the same IP address.

1. **Turn on the per-tick event.** Start the server with `--set log.filter=cs_server::zone::tick=debug`, or set `CS_LOG_FILTER` to that, and write its standard error to a file or set `log.dir`. Each zone then logs one `debug` line per tick: `zone tick world=1 zone=1 tick=… micros=… budget_micros=…`. `micros` is the tick's work, which is the commands handled since the previous tick plus the step. `budget_micros` is the tick period, 50 ms at the default 20 Hz. The status line and `cs-server status` are unchanged. Restart without the filter afterwards.
2. **Accounts.** Bots log in as `<prefix>001`, `<prefix>002` and so on, with one password from `--password-env` (default `CS_LOAD_PASSWORD`) or `--password-file`. On a realm with `login.open_registration`, bots register missing accounts themselves. Otherwise create the accounts beforehand with `cs-server account create`. Every registration and every login is one password hash, and the realm's hashing pool (`login.hash_threads`, `login.hash_queue_capacity`) refuses logins `RateLimited` while it is full, so with open registration start 200 bots with `--ramp 300ms` or slower, or create the accounts first. A bot refused `RateLimited` waits (1 s, doubling to 8 s) and logs in again, up to five times, and only a bot that never gets in counts as failed. On a loopback `--addr` each bot connects from its own address in 127.1.0.0/16, so the per-address connection and registration limits apply to each bot separately. `--no-spread` turns this off. Several load processes on one host each need their own addresses: give each one a `--spread-offset` past the bots of the others (bot *i* of a process connects from source offset + *i*, 127.1.0.1 being source 0). A bot with no character creates one named like its account, using `--nation`, `--race`, `--class`, `--appearance` and `--stats id:points,…`, and plays the account's first character.
3. **Run it.**

```sh
cargo build --release -p cs-server
cargo build --release -p cs-bot --example load
CS_LOAD_PASSWORD='<password>' target/release/examples/load \
  --addr 127.0.0.1:15100 --realm <realm id> --pin <base64 SPKI pin> \
  --zone 1 --area <x1,z1,x2,z2> --speed <run speed> --bots 50 --duration 5m \
  --release <the server's content.path> \
  --server-pid "$(pgrep -x cs-server)" --server-log <server log file>
```

`--pin` is the certificate's pin, as in the realm file's `tls_pins`. `--area` should hold monsters, and `--zone` makes a bot that enters another zone count as an error. Set `--speed` to the realm's `move.run_speed` (default 4.5 m/s), otherwise the server corrects the bots. With `--release` (and `--channel`, default `live`, for a release folder) the bots read the zones' terrain and collision from the release the server loads and report the ground height at every step, as a client does. Without it they keep the height the server last placed them at, and the server corrects their moves wherever the ground rises more than `move.height_tolerance` (2 m) from there. Any move the server makes that the bot did not walk into (a GM `summon` or `goto`, a teleport, a zone change) centres the bot's area on the new point, in the new zone, with the same half-widths, or with the half-widths of that zone's `--zone-area`; the bot fights there and, with `--revive`, walks back there. `--area <zone>:<x1,z1,x2,z2>` is the same as `--zone-area`. A bot picks a monster whose body (its `reach_radius`) reaches into its area, so a large boss next to where the bots were summoned is fought even when its centre lies outside the area. `--targets players` makes the bots strike the nearest living player of another nation instead of monsters (in a zone whose hostility allows it), `--targets both` either, and `--target-template <id>` only monsters of that template. `--target-template` also finds monsters a GM made with `spawn`. Against a large monster the bots stop at their attack reach from its edge (its `reach_radius`), not at its centre.

**Parties and revives.** With `--party` the bots of one process form parties: the first bot of each party invites the others as they enter the world, and they accept only its invitation. Bots fill parties of `--party-size` (the realm's `party.max_size`, default 8) in order, so 20 bots make parties of bots 1–8, 9–16 and 17–20, and a lone last bot stays out of any party; the tool prints the split when it starts. `--party-invite <names>` makes the first party's leader also invite those characters: a GM client, whose party window then shows every bot's hit points, or the bots of another process. It takes a comma list and may be repeated. Each name takes one of the first party's places, so with `--party-size 8` and five names the first party holds three of the process's bots. The leader asks each name at once, one invitation every 1.5 s, then again at most every 30 s while there is room, and stops asking a name once it has joined. With `--party-join <leader>` instead, the process's bots form no party of their own: each accepts an invitation only from that character (the name in any case), declines every other, and ignores one that comes while it is already in a party led by someone else. Each logs `load: bot <n>: joined party <id> led by <leader>`. When the leader leaves the world, they wait for its next invitation. A process either leads or joins: `--party-join` is refused with `--party` or `--party-invite`. A death leaves the party as it is. When the inviting bot leaves the world, the realm's `party.leader_leaves` decides: with `promote` the bot the server makes leader invites from then on; with `disband` the first bot left in the world invites the others again. Every bot that dies sends its respawn request at once, then every 3 s until the server places it. With `--revive`, a bot revived outside its area (at the zone's bind or start) walks back and picks a target as soon as it is inside, and one revived in another zone stays there. A bot keeps hunting a target while its strikes on it land or while it gets nearer to it, so a monster of millions of hit points is fought until it falls; after 30 s with neither it leaves that target alone for 30 s. The tool logs each death, revive and party change as `load: bot <n>: …`. The areas take world coordinates, as the protocol carries them; `where` and `goto` show and take z multiplied by the profile's `hud.coords.z_sign`, so with a z sign of −1 negate the z that `where` prints. With `--server-pid` the tool samples `VmRSS`, `VmHWM` and CPU time from `/proc` every `--sample-interval` (2 s). It first samples the idle server for `--idle` (20 s), then starts one bot every `--ramp` (100 ms). The measured span of `--duration` starts once every bot is in the world or has failed. The report gives:

- bots entered, failed and disconnected, the logins retried after `RateLimited` and the bots that got in after retrying, the errors by kind, and the moves, corrections, strikes, kills, deaths, respawns and casts;
- per skill, the casts, fires and refusals by code;
- the login latency: the count, p50, p95, p99, maximum and mean time from `Login` to its acceptance, which is mostly the server's Argon2id password check and its hashing queue;
- the idle and steady RSS (mean over the second half of the span), the RSS per bot over idle, the peak `VmHWM`, and the server's CPU use in percent of one core;
- per zone, the tick count, budget, p50, p95, p99, maximum and mean tick time over the idle and measured spans;
- the server's `WARN` and `ERROR` lines in the span, grouped with counts;
- `/proc/loadavg` before and after.

**Repairs** (off by default). With `--repair <strikes>:<template>:<choice>` (it needs `--release`) a bot, after every `<strikes>` strikes of its own, walks to the nearest NPC of `<template>` in view, picks choice `<choice>` (zero-based, hidden rows counted) of the menu it opens, and repairs each item its copy of its inventory shows worn, at the price it works out from that copy with the default `repair_price` and the release's item columns, as a client does; then it fights again. With no such NPC in view it fights on and looks again. A profile's own `repair_price` rule is not run, so against one the bots' quotes may be refused. The report counts repairs answered `ok` (`repairs:`); each refusal is an error `repair refused: <code>`, so a `price_changed` there means the client's copy of an item was not the server's (ISV-041).

**Roles.** One process runs one role; start one process per class, each with its own `--prefix` and `--spread-offset`, and put them in one party: the leading process names the other processes' bots and the GM in `--party-invite`, and the others run with `--party-join <leader>`. A healer then heals the bots of every process, since `--heal` targets party members.

- `--skill <id>` is repeatable (or takes a list, `--skill 101,102`). While in reach of its target a bot casts its skills in turn, one every `--skill-interval` (default 5 s), passing over a skill whose cooldown runs or whose mana it lacks, and strikes with the basic attack between casts. With `--release` a cast is aimed as the release's `skills` table says (`aim`): the target, a ground point at the target's feet, or nothing for a skill around the caster. Without it the cast names the target and its position. A refused cast is not sent again for one interval, then twice that, up to 60 s; a skill point spend ends every wait, and a cast of that skill that fires resets it.
- `--heal <id>` (repeatable) and `--heal-below <percent>` (default 90): every `--skill-interval` the bot casts its next heal at the party member in view, itself included, with the lowest hit points as a fraction of the maximum under that percentage. A heal around the caster (aim `around_self`) is cast on the bot itself. With no one under it the bot does its other role: it strikes and casts its `--skill`s. From sending a cast until the server answers it, and while the cast runs, the bot sends no movement: it stops before it casts, so a cast with a cast time is not interrupted by its own walking. `--hold-position` (or `--speed 0`) makes a bot stand where it was placed and never walk, for a healer that should stay put; it still strikes what is in reach and casts its skills and heals. It reads the members' hit points from the party's vitals and from the strikes and skill hits it sees on them.
- `--skill-tabs <page:points,…>` spends free skill points after entering and whenever free points come (a GM's `skillpoints`, a level, a reset) until each page holds that many points, as far as the free points allow. `--skill-tabs 1:20,4:5` asks for 20 points on page 1 and 5 on page 4. A refused page is not asked again until more points come.

Each cast is logged as `load: bot <n>: cast <skill> at <target>: fired`, `refused <code>` or `interrupted <reason>`, each spend as `load: bot <n>: spent <n> skill points on page <p>: …`, and each server move as `load: bot <n>: placed in zone <z> at (x, z): walks and fights in (…) to (…)`. The report adds the casts, fires and refusals (by code) of each skill.

A raid scene for a video, say: start the warriors, the casters and the healers as their own processes in zone 1, have a GM select the boss and `hold` it, `summon` each bot (or move them with `goto`), and `immortal on <name>` each one. Leave out `--zone` for bots summoned into another zone: a bot that logs in again there would count as an error. Bots are named by `--prefix` and number (`War001`, `War002`, …). Here the three warriors lead one party of eight: `War001` invites its two warriors, the two casters, the two healers and the GM, and the casters and healers join it with `--party-join War001`.

```sh
CS_LOAD_PASSWORD='<password>' target/release/examples/load --addr 127.0.0.1:15100 --realm <realm id> --pin <pin> \
  --prefix War --bots 3 --class <warrior class> --release <content.path> --revive \
  --party --party-invite Mage001,Mage002,Heal001,Heal002,<GM name> \
  --target-template <boss template> --area 1:<x1,z1,x2,z2> --skill <id>
CS_LOAD_PASSWORD='<password>' target/release/examples/load --addr 127.0.0.1:15100 --realm <realm id> --pin <pin> \
  --prefix Mage --bots 2 --spread-offset 3 --class <mage class> --release <content.path> --revive --party-join War001 \
  --target-template <boss template> --area 1:<x1,z1,x2,z2> --skill-tabs 1:20 --skill <id> --skill <id> --skill <id>
CS_LOAD_PASSWORD='<password>' target/release/examples/load --addr 127.0.0.1:15100 --realm <realm id> --pin <pin> \
  --prefix Heal --bots 2 --spread-offset 5 --class <priest class> --release <content.path> --revive --party-join War001 \
  --target-template <boss template> --area 1:<x1,z1,x2,z2> --heal <id> --heal <id> --heal-below 80
```

`load ticks <log file>` prints the same tick and warning summary for a whole log. The tool exits 1 when more bots failed to enter or disconnected early than `--max-failures` (default 0), and 2 on bad arguments. `--help` lists every option. Results depend on the host, so measure on the realm host itself. A good first check is 50 bots for 5 minutes. If p99 stays well under the budget, try 100 and 200 bots for 2 minutes each to see where p99 crosses it.

### Event rooms

With `--event <id>` the bots play an event room (specs/4H) from sign-up to the return place. Each bot sends `RoomEventJoin` for the event and again every `--event-retry` (5 s) while the answer is `not_open`, `dead` or `busy`, so open the sign-up with the event's schedule, a GM's `room start <id> <seconds>` or the rule, before or after the bots start. When the sign-up ends the server forms the rooms and moves the bots in; each then plays towards goals until the result, stands still (striking stops at the result), follows the move back and logs out once the server says the event is over for it. Outside a room an event bot strikes nothing. The run ends when every bot is done (back, refused, or left out of a full event), at the latest after `--duration`, which here is a limit, not a measured span.

- **Goals.** `--event-objective <percent>` (default 50) of the bots go for the boss first, then the score object worth most, then the nearest enemy player, then the nearest monster; the others go for the nearest enemy player first, then the objectives. The boss and score templates are the event's `boss` and `npc_score` from the release's profile (with `--release`), plus any given with `--event-boss` and `--event-score`; `--event-style` gives the style when the release does not. A goal of a higher rank that comes into view is gone for at once. A bot revived at its team's arrival walks back to where it last fought.
- **Walkable NPCs.** With `--release` the bots read the zones' walkable surfaces (the server file's `[[surface]]`, ZON-105) and test each step with the surfaces of the NPCs in view, upright or leaned by their `open` bit, as the server does; a leaning one counts as ground half a second after its lean's time. In a room a bot takes no step that drops more than 3 m, so it waits at a gap whose bridge is still up. The bots tell walkable NPCs apart by template, so when the event's zone has a template whose spawns name two different surfaces the tool says so and stops before any bot starts.
- **Teams.** One process is one nation. For a `teams` event run one process per nation, each with its own `--nation` (and a `--race` of that nation), `--prefix` and `--spread-offset`; for a `squad` event one process. Each bot's role is fixed by its number, so the share holds in every process.
- **Stuck.** During play a living bot that neither moves 2 m nor lands a strike for `--event-stuck` (45 s) counts a stuck spell, logged as `load: bot <n>: event <id>: stuck at (x, z)`, and picks a new goal.

The report ends with the event's summary: the bots signed up, moved in and back at their return place; the rooms played (bots that saw a player in common are in one room), the winners, draws and squads lost; the kills, deaths, corrections (those on walkable NPCs apart) and stuck spells in the rooms; one line per room; and the bots refused, left out, still waiting or not back. Bots left out of the rooms (`full`, `too_few`) are counted, not failed. It passes when every bot that moved in is back where it stood, none was stuck, every room has a result, no correction came on a walkable NPC, no more bots failed than `--max-failures`, and no more than `--max-left-out` percent of the bots (default 25) were left out; otherwise the tool exits 1.

```sh
# A teams event: one process per nation, the sign-up opened by the schedule or a GM.
CS_LOAD_PASSWORD='<password>' target/release/examples/load --addr 127.0.0.1:15100 --realm <realm id> --pin <pin> \
  --prefix Dawn --bots 16 --nation 1 --race <race of nation 1> --release <content.path> \
  --event <id> --event-objective 50 --duration 45m
CS_LOAD_PASSWORD='<password>' target/release/examples/load --addr 127.0.0.1:15100 --realm <realm id> --pin <pin> \
  --prefix Dusk --bots 16 --spread-offset 16 --nation 2 --race <race of nation 2> --release <content.path> \
  --event <id> --event-objective 50 --duration 45m
```

### Soak

A soak shows that a realm running for hours stays within bounds: memory, file descriptors, the database's write-ahead log and the log directory level off instead of growing. With `--cycle`, each bot of the load tool keeps leaving and coming back. It plays a session of about `--session` (default 5 minutes), then logs out, or with chance `--drop-chance` (default 0.2) closes its connection without logging out. It waits about `--pause` (default 20 s) and logs in again. Every one of these times varies by up to half either way, so the bots drift out of step. While in the world a bot walks and fights as above, and optionally:

- `--chat <time>` says a line in `Say` about that often;
- `--trade <time>` asks the nearest player within 6 m to trade about that often; bots accept every request and agree to the empty trade at once;
- `--travel <time>` walks into the zone's gate about that often. Give each zone's gate rectangle with `--gate <zone>:<x1,z1,x2,z2>`, matching a warp trigger of the zone, and each zone's walk area with `--zone-area <zone>:<x1,z1,x2,z2>`.

When the run ends, bots in the world log out. `--census` then logs in one more bot and prints what its zone's first snapshot holds, which should be monsters and NPCs only. The report adds the sessions, logouts, dropped connections, failed logins after a bot's first session, gate trips, chat lines, trade requests and how the trades ended, counted on each side.

```sh
CS_LOAD_PASSWORD='<password>' nice -n 19 target/release/examples/load \
  --addr 127.0.0.1:15100 --realm <realm id> --pin <base64 SPKI pin> \
  --bots 50 --duration 65m --cycle --session 5m --pause 20s --drop-chance 0.2 \
  --chat 1m --trade 3m --travel 3m --area <x1,z1,x2,z2> \
  --gate 1:<x1,z1,x2,z2> --gate 2:<x1,z1,x2,z2> --zone-area 2:<x1,z1,x2,z2> --census \
  --server-pid "$(pgrep -x cs-server)" --server-log <server log file>
```

Run the server as its own release process, with the default `world.save_interval` and a small `[log]` `max_file_mib` and `max_files`, so that the log rotates during the run. Every 30 s or so, record the server's `VmRSS`, `VmHWM` and thread count from `/proc/<pid>/status`, its open descriptors (`ls /proc/<pid>/fd`), the sizes of the database file and its `-wal` file, the log directory's size and file count, and `cs-server status --json`. Judge the samples after a warm-up of about 20 minutes. Memory and descriptors should stay level, with no upward trend. The `-wal` file should stop growing once SQLite's automatic checkpoints reuse it. The log directory should hold at most `max_files` files of `max_file_mib` per prefix, plus the open file. The database should grow only with the characters and items the bots create. Once every bot has logged out, `cs-server status` should show 0 characters in every zone.

### Soak on another host

To soak the realm host itself without disturbing its live realm, make a soak bundle on a build machine and run it there. The bundle holds a scratch realm and `run-soak.sh`, which does all of the above with one command: it starts its own `cs-server` on loopback scratch ports with a new database, runs the soak bots, samples the server every 30 s, shuts everything down and writes `results/summary.md`.

```sh
tools/soak/make-bundle.sh --arch aarch64 --out ./soak
```

This writes `soak/cs-soak-aarch64.tar.gz` and its `.sha256`. `--arch` is `aarch64` (the default) or `x86_64`. When the build machine has the target's architecture, the bundle carries release builds of `cs-server` and the `load` example, with the server's default features. Otherwise it carries the engine source of the checked-out commit, and the first run builds the two programs on the soak host with that host's own `cargo`, niced, into the bundle's `build/` folder. The host then needs Rust installed with `rustup` (it fetches the pinned toolchain), a C and C++ compiler, and access to the crate registry unless the crates are already cached. `--prebuilt` forces a cross build instead, which needs `aarch64-linux-gnu-gcc` and `-g++` on the build machine; `--source` forces a source bundle. The build machine needs `cargo`, `git`, `openssl` and `base64`.

The scratch realm is the synthetic smoke fixture (`cs-testdata smoke`) with the overlay in `tools/soak/realm/`: two zones with monsters and a gate each way, monsters that fight back, and a second skill. It is released unsigned, so the scratch server logs one warning at startup, as in local testing. The bundle has its own self-signed certificate for `127.0.0.1`, its pin and a random password for the bots. `tools/soak/realm/load.args` holds the load tool's arguments for that realm.

On the soak host, unpack the bundle and run it as an ordinary user, in a terminal that stays open:

```sh
tar -xzf cs-soak-aarch64.tar.gz && cd cs-soak-aarch64 && ./run-soak.sh
```

- **Options:** `--minutes N` sets the measured span (default 60), `--bots N` the bots (default 50), `--port N` the login port (default 47100; the world uses N+1), `--interval S` the sampling interval (default 30 s), and `--jobs N` the compile jobs for a source build (default 2). `--build-only` only builds.
- **What it checks first:** that the host has the bundle's architecture, that both ports are free, that no other soak of the bundle runs, and that the data directory (`data/`, or `--data DIR`) lies inside the bundle. It refuses to run otherwise.
- **What it runs:** `cs-server` under `nice -n 19` (and `ionice -c3` if present), bound to `127.0.0.1` only, with its database, logs and status socket in the data directory, which each run empties first. The server and the bots get a minimal environment, so `CS_*` variables meant for the live realm can't reach them. The sampler is `tools/soak/sample.sh`; the summary comes from `tools/soak/analyse.py` (Python 3, standard library only).
- **Stopping:** Ctrl-C, or `./run-soak.sh --stop` from another terminal, ends the run early. On every exit path the script stops the bots and the sampler, shuts its server down with `cs-server shutdown` and waits for it, and still writes a summary, marked incomplete.
- **Results:** `results/summary.md` has the slopes over the last 40 minutes of the measured span, the tick mean, p99 and worst per zone, the login latency (p50 and p99, mostly the Argon2id check), RSS, the final status after the bots logged out, the warning and error counts of the whole run, a 5-minute timeline and the raw samples. `results/` also keeps the raw `samples.tsv`, `status.jsonl`, the load tool's report and the server's console log.

The bundle's `README.txt` says the same for whoever runs it.

## Abuse limits

The defaults apply without a `[limits]` section. Change one setting at a time and check status, violation counts and impact on legitimate players. Keep SQLite, the status socket and admin tools off public interfaces. If a TCP proxy or scrubbing service fronts the game listeners, list only its exact source addresses in `[proxy].trusted_addresses` and require it to send PROXY v2. This makes the connection limits apply to the original client addresses.

| Requirement | Default and configuration | When to change it |
| --- | --- | --- |
| LIM-001 | 5 concurrent connections and 10 new connections/minute per address, before TLS. Keys `max_connections_per_ip`, `new_connections_per_ip_per_minute`. IPv6 is grouped by `ipv6_prefix_len`, default 64. | Raise per-address limits cautiously for confirmed shared NATs. Change the IPv6 prefix only to match the client network's allocation. |
| LIM-002 | 2,000 concurrent connections server-wide and 200 concurrent TLS handshakes. Keys `max_connections`, `max_tls_handshakes`. | Size these from measured socket, CPU and memory capacity, including reconnect spikes. |
| LIM-003 | 5 seconds each for TLS and the first message, and 30 seconds to complete login. Keys `tls_handshake_timeout`, `first_message_timeout`, `login_timeout`. | Increase the affected timeout if measured latency or login work causes legitimate failures. |
| LIM-004 | Block after 5 violations in 10 minutes, for 10 minutes. Violations that count: refused connections over the LIM-001 limits, LIM-011 flood disconnects, a timeout before login (handshake, PROXY header, first message or login), and an oversized or undecodable frame at any time. A client's own disconnect and an idle timeout after login do not count. Behind a forwarder they count against the player's address, never the forwarder's. Keys `auto_block_violations`, `auto_block_window`, `auto_block_duration`. Optional `blocklist_file` lists IP addresses or CIDRs, one per line, and reloads on change, checked every 5 seconds by default (`blocklist_poll_interval`). | Add persistent offenders to the file. Tune automatic blocks when legitimate shared addresses are affected or repeated abuse returns after expiry. |
| LIM-010 | Frame caps of 4 KiB before login, 64 KiB client-to-server after login, and 1 MiB server-to-client after login. Keys `frame_max_pre_login_bytes`, `frame_max_client_bytes`, `frame_max_server_bytes`. Oversized frames close the connection before allocation. | Change only for a measured, supported payload that needs the space, with matching client/server limits. |
| LIM-011 | Per-connection token buckets by message class, listed below. Excess messages are dropped and counted. Sending more than 5 × (10 × rate + burst) messages of a class in 10 seconds disconnects the sender for `protocol_error`. | Tune only the affected bucket after reproducing a legitimate burst or sustained rate. Keep the burst large enough for the class's highest-cost allowed message. |
| LIM-012 | Apply at most 4 player inputs per simulation tick, dropping and counting excess. Key `max_inputs_per_tick`. | Raise only when legitimate input is lost and the zone has measured tick-time headroom. |
| LIM-013 | Duplicate chat with the same channel, recipient and text is suppressed for 3 seconds (`chat_duplicate_window`; `0s` turns the check off, Q-1402). Duplicate and bucket-limited sends receive at most one `rate_limited` reply per second. GM mutes return `muted`. | Change the duplicate window to suit moderation needs. The reply cadence stays at one per second. |
| LIM-020 | Count violations per address and log totals at most once per minute per address (`violation_log_interval`). The tracking caps `max_tracked_addresses` and `max_auto_blocks` default to 100,000 each. | Increase the interval to reduce log volume, or tune the caps to match available memory and observed address counts. |

Set token bucket rates with `rate_<class>_per_sec` and bursts with `rate_<class>_burst`, except chat, whose keys are `chat_rate` and `chat_burst` (Q-1402); `chat_rate = 0` or `chat_burst = 0` turns the chat bucket off, so chat is neither dropped nor counted towards a flood disconnect. The default `message_costs` entry charges 5 tokens for a clan symbol upload, half the social burst, so it can follow its check at once. Other messages cost one.

| Class | Rate per second / burst | Traffic |
| --- | --- | --- |
| `movement` | 20 / 40 | Movement input |
| `chat` | 2 / 5 | Chat, whispers and whisper blocking, room chat, war lobby chat, reports and questions, familiar speech and stall adverts |
| `combat` | 10 / 20 | Targeting, target HP, attacks, respawn, skill casts/cancellation/projectile hits/status cancellation and companion commands |
| `gm` | 5 / 5 | GM commands |
| `items` | 10 / 20 | Item operations, familiar feeding, stalls and mall, item extras, boards and scenes |
| `social` | 5 / 10 | NPC, quest, party, clan and social operations including symbol uploads and guide recommendations. Room chat uses the chat bucket. |
| `war` | 5 / 10 | War operations other than lobby chat, reports and questions |
| `other` | 30 / 60 | Login, characters, posture, interaction, emotes, town return, familiar loot filter and other uncategorized messages |
