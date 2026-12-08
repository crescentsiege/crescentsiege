# M10 server exit sessions

Run T-NQS-17 and the server half of T-NQS-18 with the synthetic release.

```sh
cargo test -p cs-server --features test-hooks --test acceptance m10_exit -- --nocapture
```

Each test plays the script twice with the same seed, a fresh temporary SQLite realm, and two ordinary bots plus a level-3 GM helper over loopback TLS. The tests advance the zones by hand, check GM audit entries, compare both players’ scenario packets across runs, and reopen SQLite after shutdown to verify saved experience and quest state. Completion timestamps are checked for presence and excluded from the replay comparison.

T-NQS-17 covers invitation, quest acceptance, damage from both bots, one increment per bot per kill, the party XP split, hand-in, and leaving the party. T-NQS-18 covers both quests accepted through `NpcQuestChoose`, A as the sole attacker, party kill credit, per-kill XP, item readiness after `give`, NQS-047 hand-in reply order, and durable completion and XP. The bots accept through the viewer’s advertised choice and use the step NPC’s quest dialogue for completion. Each quest step pays literal money and XP read from the release’s quest tables, and the item step consumes the one granted stack.

For each kill, an independent instance of the server’s rule host evaluates the release’s `experience` rule with that kill’s captured inputs, including the bots’ current levels. The harness checks the XP and level replies and verifies the sum of the kill awards and quest rewards in storage, including carry across levels in `per_level` profiles. T-NQS-17 also checks the default split formula when the default rule is active. A packaged override skips that formula assertion with a printed reason and still checks the release’s rule.

Each synthetic monster awards 21 XP to the party. The default rule rounds each equal share up to 11 XP per bot. Two kills and the 56 XP kill quest reward give each bot 78 XP in T-NQS-17. The 54 XP item quest reward brings the T-NQS-18 total to 132 XP each.

In T-NQS-18 the server check for the tip is A’s kill quest `QuestUpdate` changing to `done`. The server sends the configured `StoryScene` to A alone. After the helper moves to the field and summons A, `TownReturn` must send `ZoneChange` before `TownResult { ok }` and land A inside the destination rectangle.

For packaged profiles, the harness searches the release for a done tip for a kill quest and an event NPC whose talk event leads to a self-targeted `story_scene`. Each check whose content is absent prints its own skip reason. If the release has a matching row, the harness requires its configuration and identifies the row in the failure. The synthetic and Crescent releases require every check.

The T-NQS-18 client half checks that A’s client shows the tip once and records it seen, that only A’s client starts the scene, and that the world-map note is drawn after the client restarts and logs in (HLP-072).

The bots wait for each quest transaction’s reply before moving on. After the final kill, they require `QuestCounter` before the `ready` update. A zone mailbox round trip can finish while the quest write is still pending.

## Packaged releases

The harness runs the synthetic sessions first. With `CS_M10_EXIT_RELEASE` set it also runs the selected sessions against that read-only package store. Compose the store with matching table schemas, host the referenced town and field zones, and include the cross-zone `town.points` row in the release profile. The ordinary same-zone town fallback fails the cross-zone check.

Include the row in `profile/world/helper.toml` in the package source. Assign the file the `server` role, set `profile_api = "1.20"` in `profile/profile.toml`, and add `helper_world` to `[parts].values`. Build and validate the package with `cs-pack`, then sign the release as usual.

```sh
set -a
. /path/to/assets/exit/T-NQS-18.env
set +a
export CS_M10_EXIT_RELEASE=/path/to/composed/store
cargo test -p cs-server --features test-hooks --test acceptance m10_exit -- --nocapture
```

| Variable | Value |
| --- | --- |
| `CS_M10_EXIT_RELEASE` | Store with `channels/live.release`, a `current` marker, or a single channel manifest. For a signed store, supply its verification keys in `realm.toml`. |
| `CS_M10_EXIT_ZONE`, `CS_M10_EXIT_FIELD_ZONE`, `CS_M10_EXIT_TOWN_ZONE` | Starting zone, field zone, and expected town return zone. The return zone defaults to the starting zone. |
| `CS_M10_EXIT_TOWN_AREA` | Expected arrival rectangle as `min_x,min_z,max_x,max_z`, in world metres. |
| `CS_M10_EXIT_SEED`, `CS_M10_EXIT_NATION`, `CS_M10_EXIT_LEVEL` | Seed, shared nation and starting player level. Defaults are 104018, 1 and 6. |
| `CS_M10_EXIT_PLAYER_COUNT`, `CS_M10_EXIT_HELPER_GM` | Optional fixture assertions. Use 2 and 3. |
| `CS_M10_EXIT_GIVER`, `CS_M10_EXIT_KILL_HANDIN`, `CS_M10_EXIT_ITEM_HANDIN`, `CS_M10_EXIT_STORY_NPC` | Spawned NPC template IDs in the starting zone. The giver should have two eligible offers and keep listing the second after the first is accepted. |
| `CS_M10_EXIT_GIVER_XYZ`, `CS_M10_EXIT_KILL_HANDIN_XYZ`, `CS_M10_EXIT_ITEM_HANDIN_XYZ`, `CS_M10_EXIT_STORY_NPC_XYZ` | Optional spawn-location assertions as `x,y,z` in world metres. Place the giver and quest monster near open, walkable ground. |
| `CS_M10_EXIT_KILL_QUEST`, `CS_M10_EXIT_KILL_TEMPLATE`, `CS_M10_EXIT_KILL_COUNT` | Kill quest ID, target template and required kills. The monster must withstand hits by both bots in T-NQS-17. |
| `CS_M10_EXIT_WEAPON` | Optional full item number for a weapon the bots can equip at their configured level. Before questing the helper equips it on A in both tests and on B in T-NQS-17, preferring the right hand if the item fits either hand. The harness checks the bot's worn inventory update. Leave unset to fight unarmed. |
| `CS_M10_EXIT_ITEM_QUEST`, `CS_M10_EXIT_ITEM`, `CS_M10_EXIT_ITEM_COUNT` | Item quest ID, full item number and stack size required for hand-in. |
| `CS_M10_EXIT_PARTY_RANGE_M` | Optional assertion for `party.share_range`. |
| `CS_M10_EXIT_DIALOGUE`, `CS_M10_EXIT_SCENE_EVENT`, `CS_M10_EXIT_SCENE`, `CS_M10_EXIT_TIP` | Storyteller talk event, its scene action event, scene row and tip row IDs. The scene IDs and `STORY_NPC` can be omitted together if the release has no qualifying storyteller. `TIP` can be omitted if the release has no done tip for a kill quest. |
| `CS_M10_EXIT_CONTRACTS_LABEL`, `CS_M10_EXIT_SCENE_LABEL` | Optional string IDs for the storyteller’s hand-in and scene choices. Defaults are `exit.contracts` and `exit.scene`. |

The fixture’s `PARTY_CLERK`, `ROUTE_QUESTS`, `MAP_PAGE` and `NOTE_KIND` values describe supplemental party-board and story-route scenarios and the client’s map-note check. They can be exported along with the server inputs. The two acceptance sessions exercise the invitation and the independent kill and item quests.

## Client half

Run the headless client session against a composed release store. A and B log in
through the client runtime and the level-3 GM helper joins the same realm. A
completes the kill quest to trigger the tip, opens the story scene through NPC
interaction, and saves a note through world-map input. The test starts A again
with the same temporary settings directory and checks that the map draws the
note after login.

```sh
set -a
. /path/to/assets/exit/T-NQS-18.env
set +a
export CS_M10_EXIT_RELEASE=/path/to/composed/store
cargo test -p cs-client --features dev,dev-plaintext --test net_session t_nqs_18 -- --nocapture
```

| Variable | Value |
| --- | --- |
| `CS_M10_EXIT_RELEASE`, `CS_M10_EXIT_ZONE` | Composed store and starting zone. An unset release skips the whole session. Use `realm.toml` for a signed store. |
| `CS_M10_EXIT_SEED`, `CS_M10_EXIT_NATION`, `CS_M10_EXIT_LEVEL` | Optional simulation seed, nation and level. Defaults are 104018, 1 and 6. |
| `CS_M10_EXIT_PLAYER_COUNT`, `CS_M10_EXIT_HELPER_GM` | Optional fixture assertions. Use 2 and 3. |
| `CS_M10_EXIT_TIP` | Done tip ID. Leaving it unset skips the kill quest and tip check. |
| `CS_M10_EXIT_GIVER`, `CS_M10_EXIT_KILL_HANDIN`, `CS_M10_EXIT_KILL_QUEST`, `CS_M10_EXIT_KILL_TEMPLATE`, `CS_M10_EXIT_KILL_COUNT` | Giver and hand-in NPC templates, kill quest ID, monster template and number of kills. Required for the tip check. |
| `CS_M10_EXIT_GIVER_XYZ`, `CS_M10_EXIT_KILL_HANDIN_XYZ`, `CS_M10_EXIT_STORY_NPC_XYZ` | Optional spawn checks as `x,y,z` in metres. |
| `CS_M10_EXIT_WEAPON`, `CS_M10_EXIT_CONTRACTS_LABEL` | Optional weapon for A and the scripted hand-in menu label. Defaults are unarmed and `exit.contracts`. |
| `CS_M10_EXIT_STORY_NPC`, `CS_M10_EXIT_SCENE`, `CS_M10_EXIT_SCENE_LABEL` | Story NPC template, scene ID and optional menu label, defaulting to `exit.scene`. The story check skips if the NPC or scene ID is unset. |
| `CS_M10_EXIT_MAP_PAGE`, `CS_M10_EXIT_NOTE_KIND` | Optional existing scenario values. Defaults are the release's first listed regional map page and kind 0. The client places the note at the centre of the note area. |
