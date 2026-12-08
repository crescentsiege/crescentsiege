# M12 server exit session

```sh
cargo test -p cs-server --all-features --test acceptance t_war_16 -- --nocapture
```

T-WAR-16 uses eight ordinary bots, four per nation, and one GM helper. Each replay starts a new headless TLS realm and temporary database. Both replays use the same simulation seed, manual war clock and scripted zone ticks. The test compares the packet IDs and encoded payloads of the session messages on each connection in order. The comparison covers war states, timers and notices, party setup, service replies, castle ownership, combat deaths and duel results, including transfers. Login, clock traffic and periodic position and vitals broadcasts are outside the comparison.

| Phase | Checks |
| --- | --- |
| War | Ranked clan chiefs, admission, two solo and two party kills, kill counts, release rule awards, ordered states and notices, commander duties, banishment, persisted results and the result board. |
| Ruler | Nomination, plan, votes and duplicate refusal, observer standing, tax purchase and treasury/fund split, and royal order. |
| Siege | Registration fee, challenger selection, monument capture or GM ownership, ownership broadcasts, and town tax collection. |
| Arena list | The `arenas` NPC opens the group arena list. |
| Duel | Same-nation challenge, acceptance, defeat, results and return to the two original positions with full HP. |

## Packaged releases

Set `CS_M12_EXIT_RELEASE` to a server-readable store. Use a store with `channels/live.release`, a `current` marker or a single channel manifest. For a signed release put the realm manifest and verification keys in `realm.toml`. The acceptance test reads the store directly. The synthetic profile still runs first.

Use `cs-pack build` on the asset package and `cs-pack release` to compose the channel. See `tools/playtest.sh` for key generation, the realm manifest and signing. Verify the signed channel with `cs-pack verify`.

```sh
(
    export CS_M12_EXIT_RELEASE=/path/to/store
    set -a
    source /path/to/assets/exit/T-WAR-16.env
    set +a
    cargo test -p cs-server --all-features --test acceptance t_war_16 -- --nocapture
)
```

For discovery, set only `CS_M12_EXIT_RELEASE`. The harness selects the first nation war and its first zone, the first castle, and the first duel arena. It looks for a placed NPC offering each service in the eligible zones in zone ID and spawn-file order. An NPC with a menu must offer the action through that menu, which can include submenus. With no menu, `Interact` opens the NPC's `feature` directly (WAR-007).

For the board, election, treasury, castle guard, castle administration and arena list, the harness looks for a matching template when no eligible placement exists. The GM takes the interacting bot to the fallback point and spawns the NPC there once per replay. The log identifies the step, template and zone. The default fallback point is the hosted zone's start. The fallback zone is the first nation’s home, except the arena clerk uses `ARENA_LOBBY_ZONE` when supplied. A step with no offering template is skipped with a reason. An invalid override, a failure to load or stage the release, or a failed check fails the test.

## Scenario variables

All suffixes have the `CS_M12_EXIT_` prefix. Only `RELEASE` is required. A comma separates IDs or the coordinates of one point. A colon separates points. Coordinates are in world metres. An NPC `XYZ` value matches a placed NPC's configured point within 0.25 m per axis. For a missing placement, the GM uses its X and Z in the fallback zone and the server sets the ground height.

| Suffix | Meaning |
| --- | --- |
| `RELEASE` | Packaged store path. Export before sourcing the asset file, which defaults to `out`. |
| `SEED`, `LEVEL`, `NATIONS`, `PLAYERS_PER_NATION`, `HELPER_GM` | Simulation seed, starting bot level, two nation IDs in bot order, expected bots per nation (four), and numeric GM privilege level for the helper. |
| `WAR`, `ZONE`, `ENTRY_LEVEL`, `CAP_PER_NATION`, `PROTECTION_S`, `ELIGIBLE_S` | Nation war selector, zone selector within that war, expected `min_level`, expected `cap` per nation, arrival protection in seconds and minimum seconds of reward participation. |
| `MUSTER_XZ`, `HOME_ZONES` | Two war rally points and two hosted home zone IDs in nation order. Home zones set the bots' initial zones and the expected banishment destinations. |
| `MONUMENT_INDICES`, `MONUMENT_XZ` | Nation-war monument indexes and one XZ point inside the configured area of each listed monument, in index-list order. |
| `CLAN_RANKING`, `CLAN_POINTS`, `COMMANDER_DUTY`, `TIMER_KIND`, `TIMER_SLOT` | Clan ranking ID to compute for war commanders, points to seed per clan, expected commander duty ID, and expected war timer kind and slot. The harness also computes the profile's `ruler.senator_ranking` when set. |
| `BAILIFF`, `BAILIFF_XYZ`, `BOARD_SECTIONS` | Board-opening NPC template ID, one XYZ point, and expected board section IDs in hero-then-kill order. |
| `ELECTION_NPC`, `VOTE_LEVEL`, `RULER_TITLE`, `RULER_ITEM` | Election-opening NPC template ID and expected `ruler.vote_min_level`, `ruler.title` and `ruler.item`. The election uses the first nation. |
| `TREASURY_NPCS`, `TREASURY_XYZ`, `NATIONAL_VENDOR_NPCS`, `NATIONAL_SHOPS`, `TAX_ZONES` | In nation order, treasury-opening NPC template IDs, treasury XYZ points, vendor template IDs, shop IDs and hosted zone IDs with the corresponding `tax_nation`. The treasury and purchase checks use the first entry of each list. |
| `SHOPPER_COINS`, `TAX_RATE`, `FUND_SHARE` | Opening carried money per bot, national tax percent to request, and expected percentage of the tax sent to the fund. |
| `CASTLE`, `SIEGE`, `SIEGE_FEE`, `SIEGE_OBJECTIVE`, `CASTLE_FEE_STEP`, `SIEGE_MINUTES` | Castle ID selector, expected siege war ID, application fee, monument objective index, entry-fee step, and `max_minutes` of the siege war. |
| `CASTLE_GUARD_NPC`, `CASTLE_GUARD_XYZ` | Castle guard template ID and one XYZ point for the registration NPC. |
| `CASTLE_ADMIN_NPC`, `CASTLE_ADMIN_XYZ`, `CASTLE_ADMIN_MENU` | Castle administration template ID, one XYZ point, and optional menu ID that the administration menu route must pass through. Leave the menu variable unset for a direct feature. |
| `CASTLE_TOWN`, `CASTLE_SHOP` | Zero-based index into the selected castle's `towns` array and shop ID offered by a vendor in one of that town's zones. |
| `DUEL_FROM_ZONE`, `DUEL_FROM_XZ`, `DUEL_ZONE` | Hosted duel origin zone ID, two ordered XZ starting positions in that zone, and a destination zone ID from `duel.arenas`. |
| `DUEL_ANSWER_S`, `DUEL_MAX_S` | Expected `duel.answer_time` and `duel.max_seconds`, both in seconds. |
| `WAVE_WAR`, `WAVE_ZONE`, `GATHER_S`, `WAVE_START_S`, `WAVES` | Event war ID, its first zone ID, expected `at` seconds of its `gather` and `waves` steps, and comma-separated `second:template:count:x:z` rows in `war_waves` table order. These check the event definition when `WAVE_WAR` is set. The event may also open for access to a service or duel origin. |
| `ARENA_LOBBY_ZONE`, `ARENA_CLERK`, `ARENA_CLERK_XYZ`, `ARENA_ZONE` | Hosted zone ID to use for the group arena list, clerk template ID offering `arenas`, one XYZ point for the clerk, and a zone ID to check against `arena.stadium_zones`. The list check does not stage a group match. |

If a profile requires a clan charter NPC and supplies no reachable charter action, the harness seeds one founder per clan. The GM still adds the other member and appoints the chief. Some profiles place services or the duel origin inside a war zone. The GM opens that zone's nation or event war to admit the bots and clears overlapping war zones before the scripted siege.

Tax checks replay the profile's bound `shop_tax` and `buy_price` rules in the expectation host. The expected deposit is the taxed price less the price with zero tax, multiplied by the purchased quantity.
