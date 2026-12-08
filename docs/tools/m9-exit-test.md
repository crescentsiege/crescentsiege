# M9 server exit test

Run T-SKS-16 headlessly with the synthetic package.

```sh
cargo test -p cs-server --features test-hooks --test acceptance t_sks_16_m9_exit_bot_session -- --nocapture
```

Two ordinary bots and one level-3 GM helper log in over loopback TLS to a disposable realm. Each repetition starts with a fresh temporary database and advances the zone at 20 Hz under manual control. The test loads a separate rule host from the same release, seeds an independent zone RNG, accounts for initial and GM spawn draws, and replays the profile's combat rules. Test hooks supply entity snapshots and rule arguments with live RNG handles removed. The bot replies are compared in delivery order at each tick on all three connections after world entry.

The synthetic fixture and Crescent's Bellwater zone use the WAR-006 default player hostility (`players = never`). The oracle applies that default when SKS-032 requires strike eligibility for an `enemies` effect between players. This excludes the opposite-nation GM helper from those effects. SKS-050 and WLD-082 apply immunity after a recipient qualifies under `affects`.

## Packaged profiles

Run the same command for each server-readable release. Compose it with a package builder from the engine revision under test so compiled table schemas match. The test runs the synthetic profile first. It reports the external session as skipped when `CS_M9_EXIT_RELEASE` is unset. For Crescent, source the published fixture and point the release variable at the composed store.

```sh
set -a
. /path/to/assets/exit/T-SKS-16.env
set +a
export CS_M9_EXIT_RELEASE=/path/to/composed/store
cargo test -p cs-server --features test-hooks --test acceptance t_sks_16_m9_exit_bot_session -- --nocapture
```

| Variable | Value |
| --- | --- |
| `CS_M9_EXIT_RELEASE` | Package store with `channels/live.release`, a `current` marker, or one channel manifest. For signed stores, `realm.toml` supplies verification keys and selects the manifest under `channels/`. The test opens that directory read-only. |
| `CS_M9_EXIT_ZONE` | Hosted zone ID. All actors start in this zone. |
| `CS_M9_EXIT_SEED` | Simulation seed, default 904016. |
| `CS_M9_EXIT_NATION`, `CS_M9_EXIT_LEVEL` | Shared nation and minimum bot level, defaults 1 and 2. |
| `CS_M9_EXIT_PLAYER_COUNT`, `CS_M9_EXIT_HELPER_GM` | Optional fixture assertions for two ordinary players and one GM at level 3. |
| `CS_M9_EXIT_MONSTER` | Attackable zone monster template to spawn. |
| `CS_M9_EXIT_MONSTER_XYZ` | Optional open ground in world metres. A starts just west of this point, with B nearby. Defaults to the trainer coordinates or zone start. |
| `CS_M9_EXIT_TRAINER`, `CS_M9_EXIT_TRAINER_XYZ` | Optional trainer template and fallback coordinates. The helper resets allocated pages between point-spend cases. |
| `CS_M9_EXIT_RANGED`, `CS_M9_EXIT_SPECIAL`, `CS_M9_EXIT_HEALER` | Template IDs for the three AI cases. Choose a special template A can wound without killing. `CS_M9_EXIT_HEALER` is optional: a profile with no `healer` template leaves it unset, and the healer case is skipped with a printed reason. |
| `CS_M9_EXIT_RANGED_SKILL`, `CS_M9_EXIT_SPECIAL_SKILL`, `CS_M9_EXIT_HEALER_SKILL` | Optional assertions for the skills assigned to the templates. |
| `CS_M9_EXIT_SPECIAL_STRIKES` | Optional assertion for the number of eligible strikes needed to reach a 99.9% chance of a special. Calculated from the template's `special_chance`. |
| `CS_M9_EXIT_KIND_SKILLS` | Optional comma-separated `kind:skill` assertions for the lowest learnable skill IDs. |
| `CS_M9_EXIT_CLASS_ITEMS` | Optional comma-separated `class:item` mapping for right-hand equipment. |
| `CS_M9_EXIT_PAGE_SPENDS` | Optional comma-separated `skill:page:points` assertions for casts gated by page points. |
| `CS_M9_EXIT_INSTANT`, `CS_M9_EXIT_TIMED`, `CS_M9_EXIT_AREA`, `CS_M9_EXIT_DEBUFF`, `CS_M9_EXIT_HEAL` | Optional extra probe skill IDs. |
| `CS_M9_EXIT_BUFF` | A friendly visible buff with a finite duration, aimed at B or at B's feet. |
| `CS_M9_EXIT_COOLDOWN_PROBE` | Bounded target skill with an effective cooldown of at least two seconds. |
| `CS_M9_EXIT_FAR_DISTANCE_M` | Distance east of A for the range refusal, default 16 m. Select walkable ground within interest range and farther than skill range plus tolerance plus one metre. |

The harness picks the lowest-ID learnable skill for each effect kind and deduplicates the selected casts. For SKS-031 step 7, the helper trains A to cast the lowest-ID learnable self-transform that grants a required form in the session zone. A casts the transform, then the helper trains A for the selected skill. After that cast, the helper ends the transform's status with `unstatus`. If no such transform is available, the harness prints the reason and tries the next-lowest learnable skill of that kind. `CS_M9_EXIT_KIND_SKILLS` checks the lowest IDs before this fallback. When a cast requires no form, the helper clears the caster's form statuses. The oracle replays the transform cast and uses the active form and modified stats to replay the selected cast.

The harness reports effect kinds skipped because their implementation or the GM casting command is unavailable. Familiar, summon and choice are outside T-SKS-16.
