Crescent Siege game server (cs-server) @VERSION@, @PLATFORM@

cs-server runs one realm: its login and world listeners and its SQLite database. It needs a signed content
release made with cs-pack, the realm file, and a TLS certificate and private key.

  cs-server --help                          lists the subcommands
  cs-server config schema                   prints every configuration key with its default
  cs-server check-content --config server.toml
  cs-server migrate --config server.toml
  cs-server run --config server.toml

server.example.toml is a commented starter configuration: copy it beside the realm's files as server.toml
and change the names, addresses and paths. Relative paths in it are resolved from the file's folder.

Linux archives also hold systemd/ (cs-server.service, and cs-server-backup.service with its timer) and
backup-rotate.sh, which backs the database up, checks the copy and keeps 7 daily and 4 weekly copies. The hosting
guide's "Run the game server" and "Back up and restore" sections explain them.

The hosting guide shows how to run a realm from the release downloads, with links to the detailed sections:
https://github.com/crescentsiege/crescentsiege/blob/v@VERSION@/docs/hosting.md#run-your-own-realm-from-release-binaries

Check this archive against SHA256SUMS from the same release before you use it.

Licensed under either of the Apache License 2.0 (LICENSE-APACHE) or the MIT licence (LICENSE-MIT), at your option.
