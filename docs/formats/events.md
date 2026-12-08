# Event sets

See [table sources](table-sources.md) for the quest, clan and war table schemas.

An event set is a version 1 TOML asset with extension `.csevt`, kind `events`, and role `server` (NQS-020).
The global set has asset ID `events/global.csevt`. A server zone can name its own set with `events` in its
`.cszsrv` file. Event IDs are local to each set. A reference searches the zone set before the global set.

```toml
format = 1

[[event]]
id = 1
when = [{ op = "level", min = 2 }]
do = [{ op = "say", text = "demo.greeting" }]
else = 2

[[event]]
id = 2
```

Each set has at most 65,536 events, and each event has at most 32 conditions and 64 actions.
Omitting `when` or `do` gives an empty list. An empty set can use `event = []`.
Operations are tables with an `op` field and the parameters listed in NQS-021 and NQS-022.
The reader caps input at 16 MiB and rejects unknown fields, duplicate event IDs, and invalid operation parameters.
