# M13 server exit sessions

```sh
cargo test -p cs-server --all-features --test acceptance m13_exit -- --nocapture
```

Each session starts a loopback TLS server with ordinary player bots, a GM helper and a fresh temporary SQLite database. The familiar session uses one player and the other sessions use two. The harness runs each synthetic session twice with the same simulation seed. It compares message IDs and encoded payload bytes, in order on each player connection, for the acceptance packets. Login and tick traffic are outside the replay stream. The fortune and mall checks use fixed UTC test clocks. If a service NPC offers quests first, the bot chooses More to reach its menu.

| Test | What it checks |
| --- | --- |
| T-MCS-09 | Partial stack sale, new buyer serial, listing remainder, lock release on close, signs, fees and item audit. Then it buys the lowest-ID mall offer and verifies delivery, state and expiry, balance, reply order and the buy audit. |
| T-IXS-09 | Form choice and the observing bot's appearance update, weighted fortune draw and UTC midnight rollover, then character seal, trade and release. Both accounts' character lists and the restored character's money and item place are checked. |
| T-BLS-09 | Sell post, publication, both fee debits and audit rows, and a complete item-for-coins trade between bots that stay in different zones. |
| T-FMS-12 | Hatch, equip, summon and feed a familiar. Check its loot pickup, experience and ordered dismissal. Summon a guard, check its duration and stance cycle, direct it to attack, then dismiss it. |

## Packaged releases

To run against the Crescent content, build a release from an assets checkout. Run `cs-pack build /path/to/assets/package --out /path/to/store`, then compose the live channel with `cs-pack release --out /path/to/store --realm crescent --channel live --number 21 --created 2026-12-05T00:00:00Z --package crescent.base@0.1.0`. Source the scenario files from the same assets revision. See `tools/playtest.sh` for signing. The server tests can read an existing server-only store as well.

Set `CS_M13_EXIT_RELEASE` to a server-readable package store with `channels/live.release`, a `current` marker or a single channel manifest. Build the store with a packer that uses the server's table schemas. For signed stores, put the realm manifest and verification keys in `realm.toml`. The synthetic replays run first. Each packaged session runs twice against a temporary PKG-043 overlay. A session whose setup the release can't stage fails with the reason (ids and categories only); an exit run never passes by skipping. The overlay adds a mall offer, seal bindings or a familiar loot supply condition only when required. For PKG-044, the temporary stack moves the resolved profile assets into the final package and keeps the base package names and dependency order. It links to the original read-only blobs.

If a packaged overlay fails to start, the harness prints the error category and any profile key or table name it can safely identify. For errors without a safely identifiable key or table, it prints only the first clause up to the first `:`. The server puts the category first.

```sh
CS_M13_EXIT_RELEASE=/path/to/composed/store \
    cargo test -p cs-server --all-features --test acceptance m13_exit -- --nocapture
```

## Scenario variables

Source a single asset fixture for each packaged invocation. The synthetic runs use their own fixtures and seeds. An unset packaged variable uses the scenario default or a value selected from the release's tables. The harness logs selected IDs. For an external store without scenario files, set only `CS_M13_EXIT_RELEASE`.

```sh
(
    export CS_M13_EXIT_RELEASE=/path/to/signed/crescent/store
    set -a
    source /path/to/assets/exit/T-MCS-09.env
    set +a
    cargo test -p cs-server --all-features --test acceptance t_mcs_09_m13_exit_bot_session -- --nocapture
)
```

For item extras, use `exit/T-IXS-09.env` and the filter `t_ixs_09_m13_exit_bot_session`. For familiars, use `exit/T-FMS-12.env` and `t_fms_12_m13_exit_bot_session`. For the board session, use `exit/T-BLS-09.env` and `t_bls_09_m13_exit_bot_session`.

All names below have the `CS_M13_EXIT_` prefix. An `XZ` coordinate is `x,z` in world metres. An `XYZ` coordinate is `x,y,z`.

### Shared variables

| Suffix | Meaning | Set by the asset files |
| --- | --- | --- |
| `RELEASE` | Packaged store. Export the desired store before sourcing the file, which defaults this to `out`. | All M13 files |
| `SEED`, `NATION` | Simulation seed and shared player nation. | All M13 files |
| `ZONE` | Session zone. For the board session, this is the seller's zone. | All M13 files |
| `LEVEL` | Bot level for the session. For item extras it must meet the selected form choice's level requirement. | All M13 files |
| `PLAYER_COUNT`, `HELPER_GM` | Expected number of ordinary bots and the helper's GM level. | All M13 files |

### T-MCS-09

`exit/T-MCS-09.env` sets the shared variables and every suffix below.

| Suffix | Meaning |
| --- | --- |
| `FACTOR`, `FACTOR_XYZ` | Factor template and anchor position for the helper. |
| `A_XZ`, `B_XZ` | Seller and buyer starting positions. |
| `STALL_ITEM`, `GIVE_COUNT`, `LIST_COUNT`, `BUY_COUNT` | Item and the quantities granted, listed, and purchased. |
| `UNIT_PRICE`, `TITLE` | Stall price per unit and sign title. |
| `STYLE`, `BOARD_PLACES` | Expected sign style and board capacity. |
| `A_COPPER`, `B_COPPER`, `FEE`, `SELLER_LEFT` | Starting carried balances, expected fee, and seller's expected remaining quantity. |
| `OFFER`, `POINTS` | Mall offer ID and account points grant. The grant must match the offer's price. |
| `MALL_ITEM`, `MALL_COUNT`, `MALL_LEFT`, `MALL_DELIVERY` | Expected item, quantity, purchases remaining and delivery mode. This exit requires `bag`. |

### T-IXS-09

`exit/T-IXS-09.env` sets the shared variables and every suffix below.

| Suffix | Meaning |
| --- | --- |
| `PILOT`, `PILOT_XYZ` | Fortune NPC template and interaction anchor. |
| `CHOICE_SKILL`, `CHOICE_LIST`, `CHOICE_ROW`, `FORM_SKILL` | Opener, list, row and selected transformation skill IDs. |
| `FORM`, `FORM_S` | Expected observed form ID and the transformation duration in seconds. |
| `CLOCK`, `NEXT_DAY` | RFC 3339 timestamps for the first draw and the reopening on the next UTC date. |
| `CARDS`, `PICK`, `PER_DAY` | Expected card count, zero-based pick and daily draw limit. This exit requires a limit of one. |
| `FORTUNE_WEIGHTS` | Expected comma-separated `fortune:weight:skill` rows. Use skill ID zero for a row without a skill. |
| `FACTOR`, `FACTOR_XYZ` | Seal factor template and arrival point after the fortune phase. |
| `BLANK_SEAL`, `BOUND_SEAL`, `SEAL_COST` | Blank seal, expected bound item and sealing charge. |
| `A2_SLOT`, `A2_LEVEL`, `A2_COPPER`, `A2_ITEM`, `A2_ITEM_COUNT` | Offline character's source slot, level, money, item and quantity. |
| `B_FREE_SLOT` | Empty character slot on the releasing account. |

If the chosen opener requires an active form, the bot casts a compatible prerequisite form. The GM clears it after the list opens so the bot can choose a row under IXS-003. If the required form ends on transfer, both bots complete the choice in the prerequisite zone before visiting the fortune NPC.

### T-BLS-09

The board session selects two eligible zones and a tradeable item from the release. `exit/T-BLS-09.env` sets the shared variables and can use the suffixes below.

| Suffix | Meaning |
| --- | --- |
| `B_ZONE` | Buyer's zone, distinct from `ZONE`. |
| `A_XZ`, `B_XZ` | Seller and buyer starting positions in their respective zones. |
| `ITEM`, `TITLE`, `PRICE` | Item to exchange, board title and price in carried coins. |
| `A_COPPER`, `B_COPPER`, `SELL_FEE`, `TRADE_FEE` | Starting balances and expected posting and remote trade fees. |

### T-FMS-12

`exit/T-FMS-12.env` sets the shared variables and every suffix below. The harness first looks for a placed NPC in a zone allowed by `familiars.zones` that opens an item service with a hatch recipe through a menu choice or a direct service binding. If no placed keeper qualifies, the GM helper spawns the lowest-ID matching NPC template at A's position in the lowest allowed entry zone. A starts at the zone entry point by default in this case.

The harness chooses the first reachable hatch recipe in service and recipe ID order, respecting the configured keeper, service and recipe filters. It then picks the lowest-numbered egg that the service and recipe accept and whose `familiar_kind` names a kind with an `item`. The log includes the `placed` or `gm_spawn` keeper path, the `menu` or `direct` binding, and the zone, keeper, service, recipe and egg IDs. Synthetic replays cover both bindings for both keeper paths and include a lower-numbered egg accepted only by a later recipe. A packaged release without a matching template, an eligible egg for the chosen recipe or qualifying loot fails at setup.

By default the GM spawns the lowest-ID monster whose drop table has an entry of any kind with a chance of at least 500,000 parts per million. A kills up to 20 spawned monsters until one leaves a bundle, then opens it to read its contents. The harness checks the money and each entry selected by the familiar's loot rule against A's pickup updates. Rejected entries must stay in the bundle. The direct keeper fixtures exercise produced items, a scripted loot filter, timed casts and per-level experience rollover.

| Suffix | Meaning |
| --- | --- |
| `KEEPER`, `KEEPER_XYZ`, `A_XZ` | Keeper template filter, expected position of a placed keeper, and player starting position. |
| `SERVICE`, `RECIPE`, `EGG`, `HATCH_COPPER`, `NAME` | Service and recipe ID filters, expected selected egg ID, expected hatch fee, and familiar name. |
| `HARNESS`, `WORN_SLOT`, `FAMILIAR_KIND`, `FAMILIAR_TEMPLATE`, `START_STANCE` | Recorded item, equipment slot, familiar kind and template, and the summon stance. |
| `SUMMON`, `DISMISS` | Familiar summon and dismissal skill IDs. |
| `START_SATIETY`, `SET_SATIETY_PERCENT`, `FEED`, `FEED_GAIN`, `AFTER_FEED` | Hatch satiety, GM-set percentage, feed item, and expected feed gain and resulting satiety. |
| `PANNIER`, `COMPANION_AREA`, `LOOT_STANCE` | Loot supply item, companion inventory area, and loot stance. |
| `MONSTER`, `MONSTER_XZ` | Monster template filter and GM spawn position. |
| `LOOT_ITEM` | Optional item ID. When set, require a qualifying direct `item` drop for this ID and keep killing until a bundle contains it. |
| `LOOT_CHANCE` | Optional expectation for the chance of the first qualifying entry in drop-table order, in parts per million. |
| `OWNER_XP`, `COMPANION_XP` | Expected owner's kill award from the `experience` rule and the familiar's reported gain per kill. |
| `GUARD_SKILL`, `GUARD_KIND`, `GUARD_TEMPLATE`, `GUARD_DURATION_S` | Guard summon skill, kind, template, and duration in seconds. |
| `GUARD_STANCES`, `ATTACK_STANCE` | Comma-separated stance cycle and the stance for the directed attack. |
