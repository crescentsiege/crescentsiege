# M8 server exit test

Run the headless T-ISV-16 session with the synthetic release.

```sh
cargo test -p cs-server --features test-hooks --test acceptance t_isv_16_m8_exit_bot_session -- --nocapture
```

Two non-GM bots and a GM helper log in over loopback TLS to a real server with a temporary SQLite database. The test checks carried money, weight and item places after each action, storage snapshots during storage operations, and the item audit rows after shutdown. It reads each of the 200 deaths' bundles over the wire, including checking for absent bundles, and empties the first five that have both items and money. The test calculates the expected drops from the loaded tables and the fixed seed and compares the encoded bundle replies across two fresh runs.

## Run with a packaged release

Set the variables below and run the same command for each packaged profile. With `CS_M8_EXIT_RELEASE` unset, the test prints that the external run was skipped.

| Variable | Value |
| --- | --- |
| `CS_M8_EXIT_RELEASE` | Server-readable package store with `channels/live.release`, a `current` marker, or one channel manifest. If present, `realm.toml` supplies verification keys. |
| `CS_M8_EXIT_ZONE` | Hosted zone ID for the session. The helper spawns any configured NPC missing from the zone beside A. |
| `CS_M8_EXIT_SHOP_NPC` | Template ID of the NPC that sells the stack and buys one unit back for carried money. |
| `CS_M8_EXIT_SINGLE_SHOP_NPC` | Optional template ID of the NPC that sells the single item. Defaults to `CS_M8_EXIT_SHOP_NPC`. |
| `CS_M8_EXIT_REPAIR_NPC` | Template ID of the NPC with a repair menu. |
| `CS_M8_EXIT_STORAGE_NPC` | Template ID of the NPC with a storage menu. |
| `CS_M8_EXIT_SERVICE_NPC` | Template ID of the NPC that opens the first `item_services` row by ID. |
| `CS_M8_EXIT_MONSTER` | Attackable monster template ID with a top-level drop entry of chance or weight at least 500,000. The helper spawns copies. Select a monster with enough eligible drops and money to fill five bundles. |
| `CS_M8_EXIT_EQUIPMENT` | Full number of the durable equipment item the helper gives A. |
| `CS_M8_EXIT_SHOP_STACK` | Full number of an item the shop sells in a stack of two and buys back one at a time. The remaining item must be storable and tradable. |
| `CS_M8_EXIT_SHOP_SINGLE` | Full number of the non-stackable item A can buy, equip and repair. |
| `CS_M8_EXIT_TRADE_ITEM` | Full number of the tradable item the helper gives B for the exchange. |
| `CS_M8_EXIT_SERVICE_ITEM` | Full number of the item accepted in role 0 of the first service. |
| `CS_M8_EXIT_MATERIALS` | Comma-separated `role:item:count` inputs with full item numbers. Leave unset for a recipe without materials. |
| `CS_M8_EXIT_RECIPE` | Optional expected recipe ID. The server selects the lowest matching recipe based on the inputs, materials and character requirements. |
| `CS_M8_EXIT_SERVICE_TEXT` | Optional text for the service request. |
| `CS_M8_EXIT_NATION` | Nation of all three characters, default 1. Select a nation that can use the NPCs and attack the monster. |
| `CS_M8_EXIT_CLASS` | Optional starting class for A. With a class specified, the harness selects a matching race in the nation and uses the profile's starting base stats. With it unset, the fixture starts with class 1 and no allocated stats. |
| `CS_M8_EXIT_LEVEL` | Optional minimum level for A. Before shopping, the helper raises A as needed for the single item, service inputs and recipe, and monster. |
| `CS_M8_EXIT_STRIKE_DRAWS` | Optional raw zone RNG draws per resolved player strike. Leave unset to replay the packaged profile's hit and damage rules with the calculator's RNG. Set a count only to override that replay. |
| `CS_M8_EXIT_DROP_RATE` | Effective constant rate for this monster and owner when the profile does not bind `drop_rate`, default 1. A bound rule must yield a constant rate for the binomial check. |

Use permanent items and carried-money service recipes. The placement check applies the profile's inventory area and per-place conditions, distinct values, and extra-area capacity. The calculator evaluates bound shop tax, buy, sell, repair, storage opening, trade eligibility, carrying capacity, wear, service outcome, loot owner, drop money, drop rate and production rules through an independent script host. It reads the service fee from the selected recipe and walks the drop tables using its own seeded stream.

The external run uses the normal strike resolver under manual zone control. Test hooks supply the rule arguments for replay, with RNG arguments removed so the calculator supplies its own stream. The synthetic run drives combat with the bot's `AttackStart` requests and manual ticks. Both runs use the release read-only.
