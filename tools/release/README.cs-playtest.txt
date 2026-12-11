Crescent Siege local playtest (cs-playtest) @VERSION@, @PLATFORM@

cs-playtest runs a whole realm on this machine for testing content: it takes a composed release store, or packs
and signs an assets checkout, makes a loopback TLS certificate, starts the game server with a fresh database and
two printed test accounts, and starts the client against it. This folder holds it with the programs it runs,
from the same release: cs-server, cs-pack, cs-client and cs-launcher. Keep them together in this folder;
cs-playtest uses them as they are and builds nothing.

  cs-playtest --package-store <release directory or its store folder>
  cs-playtest --crescent <assets checkout> [--repack]
  cs-playtest --stop                        stops the running realm from another terminal
  cs-playtest --help

The realm runs until you press Ctrl-C (or Ctrl-Break on Windows) or run cs-playtest --stop. Its database, logs and
keys go in a new run folder each time, which the tool prints. On Windows, run the programs with their .exe names.

The playtest guide describes the options, the printed accounts, the folders and what a run from this download
does differently from a run from source:
https://github.com/crescentsiege/crescentsiege/blob/v@VERSION@/docs/playtest.md#from-a-release-download

Check this archive against SHA256SUMS from the same release before you use it.

Licensed under either of the Apache License 2.0 (LICENSE-APACHE) or the MIT licence (LICENSE-MIT), at your option.
