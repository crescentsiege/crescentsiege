# Server wars

The world actor advances one instance per war definition. Each transition waits for the storage acknowledgement before publishing the phase or applying its effects. A scheduled deadline and the next closing step are stored with the instance. On restart, the world resumes a live open instance and completes expired or closing instances with announcement steps suppressed.

The server reads definitions and zone rules from the registered profile data. An open war can override a zone's hostility. Character transfer leases account for residents and loading sessions across the entire war. The same lease follows a charged NPC warp through its storage acknowledgement and through the loading handshake. War head counts sent to clients come from resident sessions.

An administrator can use `war open <id> [minutes]` and `war close <id>` in the world. A helper can use `war list` to see definitions, phases, resident counts by nation, and winners. Operators can use the same commands through the status socket with `cs-server war open <id> [minutes]`, `cs-server war close <id>` and `cs-server war list`. The operator commands use the first configured world by default and accept `--world <id>`. Both command paths audit the caller, command, and outcome.

Initial `WarState` messages immediately follow `EnterWorld` for running wars and closed wars with a last winner (Q-977). An open war sends its objective owners and base scores on arrival in its zones. Its timer is sent after `ZoneEntered` in timer zones and cleared on departure from them or on closing. `WarInfoRequest` returns the current or last owners and base scores. `EventJoin` checks the live event and keeps its join list in memory.

The scheduler calculates recurring windows from UTC plus `war.utc_offset_minutes`. It handles overnight windows and startup inside a window. The typed server configuration exposes the schedule for in-process callers. The server configuration registry currently supports scalar keys and top-level arrays of tables. The nested WAR-113 `[[war.schedule]]` file setting needs a registry extension.

Migration `008_war` adds the standing columns and the per-world instance and result tables. The instance schema stores commander appointments and their previous duties. Closing an instance and inserting and pruning its result are one SQLite transaction. Earlier reserved migrations can still apply when they appear in the registry.

Clan battle gathering saves each member's origin in the table added by `015_battle_returns` before moving them. An interrupted battle ends as a draw after restart, and each return is cleared after the position is saved, including on the next login for offline members (WAR-082).

## Notices

Run `cs-server notice "<text>"` through the status socket to send a GM notice to players in all hosted worlds. It uses the same text rules as the in-world GM notice.

Set the optional `notices_file` and `strip_file` keys in the profile's `war` group. Relative paths are rooted at the content store, including when `[content].path` names a manifest under `channels/`. With `[content].release_dir`, use paths relative to that directory. Absolute paths are used as supplied.

- The notice file contains up to 40 UTF-8 lines of at most 256 bytes each. LF and CRLF line endings are stripped, empty lines are kept, and a final newline adds no line.
- The strip file contains up to 20 TOML `[[item]]` entries with string keys `title` and `text`. Their limits are 64 and 2,048 UTF-8 bytes after parsing. Unknown keys are rejected. The server uses the position of `notice` in `wkc.strip.styles` as the style index, with index 0 as the fallback.

```toml
[[item]]
title = "Repairs"
text = "Use the side gate this afternoon."
```

The server reads both files at startup and reports the path and reason if a configured file cannot be read or parsed, or exceeds a limit. After `EnterWorld` it sends `NoticeLines` followed by a `StripItems` set, skipping either message if its file is unset or empty. It sends `ServerClock` when it handles the first `ZoneReady`, and again to every in-world player at each new wall-clock hour. Run `cs-server reload-notices` to replace the pair for future entries. If either file fails to load, the command reports the error and future entrants continue to get the previous pair.

## Registration points

Paths in this table are relative to `crates/cs-server/src`.

| File | Function or type | Registration |
| --- | --- | --- |
| `config.rs:47`, `config.rs:1125–1130`, `config.rs:1385` | `registry`, `ServerConfig`, `ServerConfig::from_config` | Load the UTC offset and expose typed war settings. |
| `lib.rs:23` | Module declarations | Compile the war module. |
| `net/mod.rs:330–343`, `net/mod.rs:560–561`, `net/mod.rs:585–592` | `Network::start`, `serve_all` | Restore before admitting sessions and advance wars on the world timer. |
| `world/mod.rs:110–111` | `max_startup_npcs` | Include war-gated spawns when sizing the default entry queue. |
| `world/session.rs` | `WorldSession`, `dispatch`, `select`, `receive_transfer` | Reply to `WarInfoRequest` and `EventJoin`, correct entry placement and persist it with any quest changes, send the initial war state and entry notices, and clear timers when leaving their zones. |
| `gm/mod.rs` | `dispatch`, `broadcast_notice` | Route GM war commands through the audit and reply path and share notice delivery with the status socket. |
| `zone/simulation.rs:24`, `zone/simulation.rs:75`, `zone/simulation.rs:89–90`, `zone/simulation.rs:602–607` | `Simulation`, `Simulation::new`, `ZoneSession::send_war` | Load the shared runtime, register its WAR-023 provider, and gate broadcasts on the receiving session's protocol state. |
| `zone/mod.rs:38–39`, `zone/mod.rs:115–116`, `zone/mod.rs:226`, `zone/mod.rs:397`, `zone/mod.rs:613–617`, `zone/mod.rs:1354–1360`, `zone/mod.rs:1594–1603`, `zone/mod.rs:1786–1792`, `zone/mod.rs:1842` | War adapter, `ZoneError`, `TransferMovement`, `Command`, `ZoneHandle::war_spawns`, `Zone::run`, `Zone::enter` | Hold the transfer lease, dispatch spawn changes, apply WLD-097 protection, send objectives, scores and timers on arrival, and exempt GM placement. |
| `zone/live.rs:230–246`, `zone/live.rs:269–276`, `zone/live.rs:284–300`, `zone/live.rs:311`, `zone/live.rs:339`, `zone/live.rs:343`, `zone/live.rs:350`, `zone/live.rs:388` | `place`, `place_unrestricted`, `place_warp`, `place_arrival`, `transfer_admitted` | Run war admission before detaching a player, carry the lease into the zone load, and protect same-zone arrivals. |
| `zone/warp.rs:41–83` | `allowed`, `refusal` | Check war admission before invoking `warp_allowed`. |
| `zone/warp.rs:206`, `zone/warp.rs:379–386`, `zone/warp.rs:405`, `zone/warp.rs:416–425` | `Commit`, `fire_warp`, `finish_queued_warps` | Reserve before committing the warp fee and retain the NQS-104 reply form. |
| `zone/events/mod.rs:99`, `zone/events/actions.rs:47–56`, `zone/events/actions.rs:614–615` | `Effect`, `Run::action`, `publish_event_effects` | Keep a reserved place while an event write is pending, then hand it to the transfer. |
| `zone/respawn.rs:59`, `zone/respawn.rs:92`, `zone/respawn.rs:339–377`, `zone/respawn.rs:485`, `zone/respawn.rs:533–537` | `Source`, `Source::load`, `respawn`, `respawn_destination`, `first_arrival` | Resolve invaded-home placement and check admission before applying respawn. |
| `zone/npc/mod.rs:403–405`, `zone/npc/mod.rs:410–419` | War spawn adapter, `spawn_initial_npcs`, `spawn_file_npcs` | Restore active war spawns with the existing file-spawn path. |
| `zone/npc/combat.rs:221`, `zone/npc/combat.rs:227–261`, `zone/npc/combat.rs:274` | `can_strike`, `hostile_player`, `hostile_strike_allowed`, `skill_hostile_player` | Require WAR-006 hostility and `strike_allowed` for PvP. |
| `zone/skills/checks.rs:409–419`, `zone/skills/checks.rs:434–436`, `zone/skills/effects.rs:315–317`, `zone/skills/effects.rs:396–398`, `zone/skills/effects.rs:570–578`, `zone/skills/effects.rs:658–666` | `affects`, `harmful_target_allowed`, `land_vitals`, `land_status`, `land_script`, `periodic_effect` | Enforce the PvP gate for hostile targeting, direct damage, harmful statuses, and periodic damage. |
| `zone/mod.rs:1533–1535`, `zone/mod.rs:1751–1753` | `refresh_rules`, `Zone::enter` | Evaluate `zone_flags` with the live character rule record before sending the provider's values. |
| `zone/rules.rs:319–325`, `zone/rules.rs:983`, `zone/rules.rs:1007–1008` | `entity_view`, `player_view` | Supply war, home and standing fields to live rules. |

The existing `check_trade_ask` call in `zone/inventory/trade.rs:181` uses the `trade_allowed` default in `zone/rules.rs:214`. The default reads both players' zone flags. The server currently forwards chat text as entered. Garbling happens on the client. The war provider supplies the effective flags to the zone sender. The game client uses the transmitted talk flag in its existing garble check.


## Replay setup

With the server's `test-hooks` feature, `Server::set_king_for_test(world, character, reported)` makes a
resident the ruler of their nation for that server run. It applies the configured `ruler.title` and the
specified report flag through the standing update path, which sends `EntityStanding` to the character
and its viewers. The board's ruler section stays empty until the ruler system is implemented.

`Server::set_command_rank_for_test(world, character)` appoints a resident clan chief to the lowest-ID
open war of their nation. It requires an external `war.commander_duty` and uses the normal commander
duty, publication, and restoration path. Replay setup can appoint an unranked chief.
