Crescent Siege packer (cs-pack) @VERSION@, @PLATFORM@

cs-pack builds content packages, composes and signs releases, and makes signing keys. A realm uses it to publish
its own content and, with the client archive from the same release, the game client for its players.

  cs-pack --help                            lists the subcommands
  cs-pack keygen --out <private key file>
  cs-pack build <package folder> --out <release directory>
  cs-pack release --out <release directory> --realm <realm ID> --channel live --number 1 ...
  cs-pack sign <release directory>/channels/live.release --key <private key file>

The hosting guide shows how to run a realm from the release downloads, with links to the detailed sections:
https://github.com/crescentsiege/crescentsiege/blob/v@VERSION@/docs/hosting.md#run-your-own-realm-from-release-binaries
The cs-pack guide describes packages and releases in full:
https://github.com/crescentsiege/crescentsiege/blob/v@VERSION@/docs/tools/cs-pack.md

Check this archive against SHA256SUMS from the same release before you use it.

Licensed under either of the Apache License 2.0 (LICENSE-APACHE) or the MIT licence (LICENSE-MIT), at your option.
