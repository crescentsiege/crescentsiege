Crescent Siege game client @VERSION@, @PLATFORM@, as a folder package for a realm's build host

@PACKAGE@/ is the client package that players' launchers install: bin/, formats.json and package.toml. Don't
run it from here and don't change its files. To serve this client to your realm's players, build the folder
into a build release with cs-pack, sign it with your build signing key and publish it on your build host:

  cs-pack build ./@PACKAGE@ --out ./build-release-1
  cs-pack release --out ./build-release-1 --realm builds --channel live --number 1 \
    --created <UTC time> --client-minimum @VERSION@ --client-recommended @VERSION@ \
    --package @PACKAGE@@@VERSION@
  cs-pack sign ./build-release-1/channels/live.release --key <build signing key>

Add the other platform's client package to the same release to serve both. Then set build_url and build_keys in
your realm file. The hosting guide has the details:
https://github.com/crescentsiege/crescentsiege/blob/v@VERSION@/docs/hosting.md#run-your-own-realm-from-release-binaries

Check this archive against SHA256SUMS from the same release before you use it.

Licensed under either of the Apache License 2.0 (LICENSE-APACHE) or the MIT licence (LICENSE-MIT), at your option.
