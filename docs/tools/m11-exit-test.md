# M11 server exit session

```sh
cargo test -p cs-server --features test-hooks --test acceptance m11_exit -- --nocapture
```

T-CSS-20 runs each synthetic release twice with the same simulation seed and a fresh temporary SQLite realm. Two ordinary bots of one nation and a level-3 GM helper connect over loopback TLS. The test compares the ordered acceptance packets from the two runs. It checks ranking timestamps against the test clock and normalizes wall-clock fields for replay.

The first release opens clan creation through an NPC menu and checks A1R5G5B5 symbol normalization. The second opens creation through the headless equivalent of `social:clan_create` and uses RGBA8. That release withholds symbol registration until the helper grants a tier with `clan tier`. On revisions without the WAR-042 `points` GM command, B enters with the configured point stat already seeded in storage.

The session checks invite acceptance, donation, symbol registration and fetch, mail with coins and an item, and a locked room with traffic in both directions. It checks response order on each connection, live balances, the donation counter and clan points after each step, and the individual clan and mail log rows. It waits for the normal character save after the GM grants and checks both saved balances after shutdown. In the synthetic profiles, a 12-point donation takes 11 from B, adds 26 to the clan, and moves the clan to a tier without donation access. The donation receipt still reports the new balances. A letter with 19 coins and an item costs 11 coins in postage.

The interval ranking scores clan points. The midnight ranking scores member count and uses an older two-member clan to move the new clan from place 1 to place 2. The harness polls before the deadlines, advances the interval test clock, and uses `clock` to set the current game day to 23:59 before advancing the game clock across midnight. It checks the pages, saved places, and the tier, grade and rank marks seen by B at each computation. Tiers, grades and marks follow the profile. Place itself is carried by `ClanInfo` and `RankingPage`.

## Packaged releases

The synthetic sessions run first. Set `CS_M11_EXIT_RELEASE` to also run the session twice against a read-only package store.

```sh
export CS_M11_EXIT_RELEASE=/path/to/composed/store
export CS_M11_EXIT_ZONE=1
export CS_M11_EXIT_ITEM=501
# Set CS_M11_EXIT_NPC to the clerk template for profiles with clans.create_npc.
cargo test -p cs-server --features test-hooks --test acceptance m11_exit -- --nocapture
```

| Variable | Value |
| --- | --- |
| `CS_M11_EXIT_RELEASE` | Store with `channels/live.release`, a `current` marker, or one channel manifest. Include verification keys in `realm.toml` for a signed store. |
| `CS_M11_EXIT_ZONE` | Required hosted zone where clan creation, invitations and rooms are allowed. |
| `CS_M11_EXIT_ITEM` | Required full item number for one GM-grantable, mailable item that fits the bots’ bags. |
| `CS_M11_EXIT_NPC` | Spawned clerk template. Required with `clans.create_npc = true`. |
| `CS_M11_EXIT_NPC_CHOICE` | Optional zero-based menu choice. Defaults to the first `clan_create` action. |
| `CS_M11_EXIT_XYZ` | Optional anchor in world metres as `x,y,z`. Defaults to the clerk spawn or the zone start. The bots enter on adjacent walkable ground west of the anchor. |
| `CS_M11_EXIT_SEED`, `CS_M11_EXIT_NATION`, `CS_M11_EXIT_LEVEL` | Simulation seed, common nation, and A and B’s level. Default to 111020, 1, and `clans.create_level`. |
| `CS_M11_EXIT_POINTS` | B’s initial points. By default the harness uses the donation minimum (at least one) plus the nonnegative points floor and 40, capped at the profile’s point limit. |
| `CS_M11_EXIT_LETTER_MONEY`, `CS_M11_EXIT_POSTAGE_BUDGET` | Coins in the letter and additional coins the GM grants for its postage. Default to 19 and 100. The harness calculates actual postage from the release. |
| `CS_M11_EXIT_CLAN` | New clan name. Default is `ExitClan`. Use a name allowed by the profile. |

Supply at least one scheduled public ranking. The score and minimum of each scheduled row should admit the clan or at least one bot. The harness checks private rows through their persisted snapshots. A row with `every = 0` and no midnight schedule has no automatic computation to test. CSC-030’s windows and prompts belong to the client half of the exit.
