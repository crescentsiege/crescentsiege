# M6 server exit test

Run the headless T-WLD-19 bot session with the synthetic release.

```sh
cargo test -p cs-server --features test-hooks --test acceptance t_wld_19_m6_exit_bot_session -- --nocapture
```

The test uses a temporary database and two bots connected to the real server over loopback TLS. It runs the session twice with the same `world.simulation_seed` and compares the ordered protocol message bytes received by each bot after its first `ZoneEntered`. Manual zone ticks drive movement, fighting, the 120-second kill fallback and the protection timer.

## Run with a packaged profile

Run the same command for each packaged profile. A release directory supplied in `CS_M6_EXIT_RELEASE` takes the place of the synthetic release. With the variable unset, the test prints that the external run was skipped.

| Variable | Value |
| --- | --- |
| `CS_M6_EXIT_RELEASE` | Server-readable package store with `channels/live.release`, a `current` marker, or a single channel manifest under `channels/`. If present, `realm.toml` supplies release verification keys. |
| `CS_M6_EXIT_ZONE` | Numeric ID of the hosted zone that contains the initial monster. |
| `CS_M6_EXIT_MONSTER` | Numeric template ID of an attackable monster already in that zone's regular spawns. Choose a monster with clear ground nearby that trades blows with a level-1 player. |
| `CS_M6_EXIT_STRONG_MONSTER` | Numeric template ID of a much higher-level monster. Choose an aggressive monster that can find and kill the level-1 player. If the player survives 120 seconds of zone time, the helper uses `kill`. |

The test expects the selected zone's respawn placement to be on clear ground and checks the profile's configured `respawn.protect_time`. The bots keep the release content read-only.
