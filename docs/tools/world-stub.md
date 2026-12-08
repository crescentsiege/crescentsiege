# Scripted world stub

Headless tests and developer hosts can add a Rust fixture to the existing front stub. Use the front stub TOML for the account, world list, character slots and loading answers. Attach the world fixture with `StubPort::with_world_script` before connecting.

```rust
use cs_client::front::stub::StubConfig;
use cs_client::session::{
    messages::{ClientMessage, ServerMessage},
    stub::WorldScript,
};

let script = WorldScript::new(10)
    .at(2, ServerMessage::EntityState { id: 11, hp_pct: 100, state: 0 })
    .on_send(
        ClientMessage::TargetHpRequest { target: 11 },
        [(0, ServerMessage::TargetHp { id: 11, hp: 20, hp_max: 20, change: 0 })],
    );
let port = StubConfig::parse(front_toml)?.into_port(3, "|")?.with_world_script(script);
let recording = port.world_recording();
```

The number passed to `WorldScript::new` is the player's entity ID. The front stub sends `EnterWorld` using the selected character's slot and starts the script at tick zero at that message's scheduled time. It sends `ZoneEntered` in response to the front end's usual `ZoneReady`. Place initial spawns at tick zero to deliver them before `ZoneEntered`.

- `at(tick, message)` schedules a server message at the given tick. The stub takes its clock from `SessionPort::advance`, at 30 ticks per second.
- `on_send(request, [(delay, message), ...])` matches the complete typed request. Each send consumes the first unused matching batch. Declare multiple batches for the same request to model repeated polls. Delays count from the tick of the send. A zero delay makes a reply immediately eligible.
- `SessionPort::poll` delivers eligible events by scheduled time. Ties preserve insertion order. Timeline events are inserted in builder order at entry and replies are inserted in batch order when a request matches.
- `recording.messages()` snapshots the tick and value of every accepted `send_world` request, including unmatched requests, in send order. The handle stays usable after the port moves into a host. Returning to character select or closing the world connection cancels pending world events. The next entry restarts the script and keeps the recording.

A host using `FrontRuntime` can poll world messages during loading and play. `FrontRuntime::send_world` starts accepting requests when the world screen is active. For a complete headless example, see `crates/cs-client/tests/world_session.rs`.

## Item fixtures

The Rust builder accepts every specs/32 Items message. To use a TOML fixture, load it with
`WorldScript::parse_items` and attach the result with `with_world_script`. The root `entity`
is the player's entity ID. Each `[[timeline]]` row contains an absolute `tick` and a server
`message`. Each `[[replies]]` row contains a client `request` and a `messages` array, whose
`tick` values are delays relative to the matching send. Builder calls can add other world
messages to the same script.

Use the specs/32 field names and a lower-snake-case `type` for the message name. Option fields
can be omitted. Write a decimal string for a `u64` that exceeds the TOML integer range.
The recording exposes the same typed requests regardless of how the fixture was built.

```toml
entity = 10

[[timeline]]
tick = 0
message = { type = "inventory", money = 250, weight = 0, capacity = 100, areas = [{ area = 1, size = 8 }], slots = [] }

[[replies]]
request = { type = "loot_open", bundle = 22 }
messages = [{ tick = 1, message = { type = "loot_contents", bundle = 22, money = 10, entries = [] } }]
```

The fixture supplies the server updates and results explicitly. This lets tests script
price changes, stale requests, dropped replies, trade partners and service outcomes at the
ticks they need. For an in-process example that exercises every message in the range, see
`crates/cs-client/tests/world_session.rs`.

T-IWN-09 uses a headless client with a scripted partner. Its trade fixture scripts both
invitation directions, cumulative offer snapshots, decisions, the committed inventory update
and terminal reasons. Run it with `cargo test -p cs-client --test world_session t_iwn_09`.

## Skill fixtures

`WorldScript::parse` accepts both the Items and Skills ranges in one fixture. Existing
callers can keep using `WorldScript::parse_items`. The Rust builder takes the same
`ClientMessage` and `ServerMessage` values exposed by the recording and poll APIs.

```toml
entity = 10

[[timeline]]
tick = 0
message = { type = "skill_points", reason = "enter", free = 3, pages = [{ page = 1, points = 2 }] }

[[replies]]
request = { type = "skill_cast", seq = 1, skill = 30, target = 11 }
messages = [
    { tick = 0, message = { type = "skill_fire", caster = 10, cast = 40, skill = 30, target = 11, landing = 0, seq = 1, cooldown = 5 } },
    { tick = 0, message = { type = "skill_effect", cast = 40, skill = 30, caster = 10, blocked = false, entries = [{ target = 11, result = "hit", hp = -5, mp = 0, hp_pct = 75 }] } },
]

[[replies]]
request = { type = "skill_reset", npc = 12, query = true, price = 0 }
messages = [{ tick = 0, message = { type = "skill_reset_result", query = true, code = "ok", price = 20, free = 3 } }]
```

Use the catalogue field names, including `npc` in both skill reset requests. Omitting an
optional field preserves its absence. For example, `familiar = false` and an omitted
`familiar` are distinct fixtures because a reply matches the complete request. The
parser checks the Skills list lengths, time and point ranges, and point-spend bounds.
Scripts supply status changes, interruptions, late replies and class changes explicitly.

The client-local T-MSG-15 coverage exercises the Rust and TOML paths.
`cargo test -p cs-client --test world_session t_msg_15` runs those tests.

## M10 fixtures

Use `WorldScript::parse` or the Rust builder to mix M10 with existing requests and messages.
Both request catalogues use the same reply matching and scheduler. Send new requests with
`SessionPort::send_m10` and use `SessionPort::send_world` for existing requests such as
`Interact`, `StatReset` and `ObjectUse`. Inspect `recording.requests()` for both catalogues in
send order. The existing `recording.messages()` API lists the `send_world` requests.

```toml
entity = 10

[[timeline]]
tick = 0
message = { type = "time_of_day", time = 36000, year = 1, month = 2, day = 3, weather = 4, intensity = 25 }

[[replies]]
request = { type = "interact", target = 12 }
messages = [{ tick = 0, message = { type = "npc_dialog", npc = 12, token = 21, style = "talk", text = "fixture.greeting", args = [], portrait = 0, choices = [{ label = "fixture.yes", args = [] }] } }]

[[replies]]
request = { type = "npc_answer", token = 21, choice = 0 }
messages = [{ tick = 0, message = { type = "npc_dialog_close", token = 21, reason = "closed" } }]

[[timeline]]
tick = 30
message = { type = "strip_items", op = "set", items = [
    { key = "fixture.event", style = 0, order = 1, label = { kind = "str", id = "fixture.event.title", args = [] }, text = { kind = "literal", text = "Practice starts soon." }, minutes = 5 },
] }

[[timeline]]
tick = 60
message = { type = "story_scene", scene = 7 }

[[map_notes]]
page = 2
kind = 0
u = 0.25
v = 0.75
text = "Water"
```

Omit optional fields and unused `strip_items` lists. For `u64` values above the TOML integer
range, write decimal strings. The parser checks M10 fixture field types and bounds. The script
author supplies sequences and outcomes, including initial quest lists, party snapshots, and
teleport or zone-change messages before a successful town return.

`[[map_notes]]` and `WorldScript::with_map_note` seed synthetic saved-note data for a fixture
host, which reads it with `WorldScript::map_notes`. Notes have no world message. The HLP-070
restart test creates a note through the editor and reloads it through the character settings store.

Run the M10 fixture and registration coverage with
`cargo test -p cs-client --test world_session m10`.

## M11 clan and social fixtures

Use `WorldScript::parse` and the existing Rust builder for the specs/32 clan and social
catalogue. Schedule `session::messages::ServerMessage` responses with `at` and
`on_send`. Pass `session::m11::ClientMessage` requests to `on_send` and send them via
`SessionPort::send_m11`. The stub records each accepted request as `WorldRequest::M11`
in `recording.requests()`, alongside earlier catalogues and in send order.

```toml
entity = 10

[[timeline]]
tick = 0
message = { type = "clan_create_open" }

[[replies]]
request = { type = "clan_create", name = "Harbor" }
messages = [
    { tick = 0, message = { type = "inventory_update", reason = "clan", changes = [], money = 50 } },
    { tick = 0, message = { type = "social_result", action = "clan_create", code = "ok", ids = [] } },
]

[[replies]]
request = { type = "mail_send", to = "Scout", subject = "Supplies", text = "", money = 0, item = { pos = { area = 1, index = 3 }, count = 2 }, postage = 12 }
messages = [
    { tick = 0, message = { type = "inventory_update", reason = "mail", changes = [{ pos = { area = 1, index = 3 } }], money = 38 } },
    { tick = 0, message = { type = "social_result", action = "mail_send", code = "ok", ids = [] } },
]

[[replies]]
request = { type = "room_enter", owner = 11, password = "" }
messages = [
    { tick = 0, message = { type = "room_state", room = 7, name = "Practice", owner = "Scout", owner_id = 11, limit = 4, locked = false, members = ["Scout", "Player"] } },
    { tick = 0, message = { type = "social_result", action = "room_enter", code = "ok", ids = [] } },
]
```

Use lower-snake-case message and enum names, byte arrays for symbol pixels, and omit
absent optional fields. `u64` fields, including IDs inside lists, accept decimal
strings for values above the TOML integer range. Supply empty lists explicitly
where required, for example `ids = []` in a non-mail `social_result`.
The parser checks the specified field bounds. Fixtures supply every reply, push
and delay explicitly, including drops, refusals and the order of updates.

For a social UI script, supply `FriendList` in response to the first
`FriendListRequest`. Set `BlockList` and `FriendStatus` as pushes. Drive
mail notifications with `MailNotify` and respond to `MailListRequest` and
`MailRead` with `MailList` and `MailBody`. Send `ServerClock` when a
fixture checks days remaining, as this makes the UTC clock deterministic.
A successful mail deletion includes the deleted letter IDs. Send
`EntitySocial` with a room tag to advertise an owner, then reply to
`RoomEnter` with `RoomState` before `SocialResult`. To exercise name
changes, deliver `NameChangeOpen` with a ticket and send `EntityName`
before the success result. Chat receives and failures use the Rust script
builder and the existing chat messages.

Run the M11 catalogue and social window fixtures with
`cargo test -p cs-client --test world_session m11`. The tests drive the
windows and compare their rows, text and outbound requests with the
scripted exchanges.

### Tip, story, and event strip fixtures

Script `QuestUpdate` with the new quest status to trigger a tip. For the client side of
T-NQS-18, deliver `StoryScene { scene }` in the reply to the event NPC interaction on the
intended recipient's port. This represents the server's `story_scene` action output.

Headless scene hosts can use `pending_story_backdrop` and `story_backdrop_state` to
deliver synthetic texture readiness and dimensions on a chosen frame. They can call
`play_scene_music` with a synthetic `SoundAssets` provider before the mixer advances.
The rendered client uses these same entry points.

Use `StripItems` set, remove, and clear messages to drive the strip. Add a typed
`EventJoin` request and an `EventJoinResult` reply to record joins and leaves with a
known war ID. Quest notices enter the same strip through `QuestUpdate`.

Party and recruitment acceptance fixtures drive the authored controls and inspect
`recording.requests()` for decisions, queries, and mutations. To model a party
forming, send `PartyInfo` followed by a `PartyMember` per character. Use
`PartyVitals`, `PartyStatus`, and `PartyPositions` for remote updates and
`SelfStats` and `StatusUpdate` for the local row. A shared quest kill can send
`QuestCounter` and `SelfStats` to each client with its awarded credit and experience.
The script supplies these awards.

### Clan window fixtures

Run the scripted clan window coverage with
`cargo test -p cs-client --test world_session t_csc`. The test layouts and tables
are synthetic. They exercise ID remaps, clan and alliance tabs, list replacement
and scrolling, name entry and retry, donations, transfer candidates, war states,
and tag-driven plate and cloak changes. `WorldRecording::requests` exposes the
exact requests and ticks for gate, confirmation and timeout assertions.

Put `ClanInfo` before the corresponding successful `SocialResult` when the
server changes clan state. Push `ClanRelations` independently of the clan
record. Use `EntitySocial` to change only an existing entity's social tag and
`EntityStanding` to change its title and flags.
Reply with an empty `ClanMembers.members`, `AllianceList.clans`, or
`ClanTransferCandidates.names` to exercise removal of previous rows.

### Symbol and ranking fixtures

Run the wave C headless scenarios with
`cargo test -p cs-client --test world_session symbols_rankings`. Use
`FrontRuntime::install_symbol_directories` with temporary realm roots to test
PNG cache contents and local registration files. For successful registration,
script `SymbolAllowed` for `SymbolCheck`. After `SymbolUpload`, deliver the
new version in `ClanInfo` before the successful `SocialResult`.

Ranking windows and periodic top-clan requests both send
`RankingRequest { ranking, nation: 0, page: 0 }`. Reply with page 0 and include
the entries for all partitions. Use `ClanSymbol` responses to supply a row or
flag's image. An empty top-clan page hides the configured emblem slots.

## M12 war, nation and siege fixtures

The Rust builder accepts requests from `session::war::ClientMessage` in
`WorldScript::on_send`. Use `SessionPort::send_m12` to send them through the
stub and `WorldRecording::requests` to inspect their ticks and
`WorldRequest::M12` values. Replies and timeline messages use the common
`session::messages::ServerMessage` catalogue. `WarInfoRequest` and
`EventJoin` use `send_m10` and `WorldRequest::M10`. NPC menu and close requests
use `send_world`.

`WorldScript::parse` takes the same snake-case `type` tags in either direction.
Use field names from specs/32, omit absent options, and provide required lists,
including `[]` for an empty list. Unsigned 64-bit fields accept a nonnegative
TOML integer or a quoted decimal for the full range. Extensible result codes use
the named values or `{ unknown = 240 }` for an extension byte.

```toml
entity = 10

[[timeline]]
tick = 0
message = { type = "war_state", war = 2, state = "open", zones = [14], seconds = 600 }

[[timeline]]
tick = 1
message = { type = "self_stats", hp = 20, hp_max = 20, mp = 10, mp_max = 10, stats = [{ id = 31, value = 4 }], experience = 42 }

[[replies]]
request = { type = "war_info_request", war = 2 }
messages = [
  { tick = 1, message = { type = "war_objectives", war = 2, owners = [{ index = 0, owner = 1 }] } },
  { tick = 1, message = { type = "war_score", war = 2, scores = [{ nation = 1, score = 4 }] } },
]

[[replies]]
request = { type = "map_vote_request", npc = 11, op = "vote", zone = 14 }
messages = [
  { tick = 1, message = { type = "map_vote_reply", npc = 11, op = "vote", code = "ok", zones = [], voted = 14 } },
]
```

Use `timeline` for unsolicited updates such as `EntityStanding`,
`EventMarks` or `CastleOwner`. `SelfStats.stats` carries the national and
monthly points under the profile's selected stat IDs. Use `replies` for an
NPC interaction followed by `Board`, a challenge followed by `DuelState`, or
any other request-driven exchange. `LobbyChat` has no client `from` field
value. `Question.code` is optional and belongs to server `status` copies.
TOML decoding checks field types, payload bounds and those direction-specific
fields. The script supplies the game outcomes and the timing, including
requests with `messages = []` and multi-message replies.

Run the synthetic M12 exchanges and layout checks with
`cargo test -p cs-client --test world_session m12::`.

### Wave A acceptance

Run `cargo test -p cs-client --test world_session t_wkc_` for the scripted
war windows and `cargo test -p cs-client --test world_session t_war_02` for
the hostility vectors. The timer tests advance the client clock directly after
setting slots through the stub. The map tests inspect control contents and the
draw list. Put `WarObjectives` before `WarScore` in a successful map reply.
A request with no scripted reply exercises the timeout. An empty owners
snapshot clears owner images and flag overrides while preserving the score.

Send `WarState` for the destination before `ZoneChange` to exercise loading
variants. Supply `ServerClock` in the strip fixture for deterministic clock
text. Use `ClanRelations` snapshots and matching entity clan tags to exercise
the opponent override and its removal.

### Wave B acceptance

Run `cargo test -p cs-client --test world_session m12::wave_b` for the duel,
arena, report, question and map-vote walks. The tests use synthetic layouts,
typed stub replies, and real UI input. Inspect `WorldRecording::requests` to
check both accepted requests and controls that leave the recording unchanged.

An arena admission typically sends `ArenaResult` and `Lobby` together. Supply
`LobbyMembers` with the local player marked first in their group to exercise
bets, and seed an `Inventory` with the bag positions and serials the fixture
expects. `LobbyBets` is the replacement snapshot even on a bet refusal. For
spectating, reply with `ArenaResult { spectate }` and script `LobbyResult
{ leave }` or an unsolicited `ArenaResult { leave }` to end the view.

Use `Question { answered }` without text to exercise the GM's no-answer box.
Server `status` messages cover the delivery acknowledgement and outcomes.
For map voting, send `open` for the NPC first, then answer the client's
`time`, `maps` and `vote` requests. Include a row with zero votes and clear it
in a later snapshot to check that the renderer distinguishes those cases.

## M13 familiars, stalls, mall, item extras and sale board

Pass the new `session::m13::ClientMessage` variants to
`WorldScript::on_send` and send them through `SessionPort::send_m13`.
`WorldRecording::requests` includes these requests as `WorldRequest::M13`
with their script ticks. Use `send_world` for the existing `MallRequest`,
`SealInfoRequest`, `NpcMenuChoice` and stall adverts
(`ChatSend { channel: Stall, … }`). These are recorded as `WorldRequest::World`
and also appear in `WorldRecording::messages`.

Schedule pushes such as `FamiliarRecords`, `StallSign`, `ItemShowcase` and
`FeatureOpen` with `WorldScript::at` or `[[timeline]]`. Schedule replies
such as `CompanionCommandResult`, `MallOpen`, `SealCandidates` and
`SaleBoardList` through the common `ServerMessage` catalogue. Include the
existing `ItemResult` when the sequence has one. The script sets reply order,
outcomes and delays. An unsolicited showcase or feature window sends no
automatic reply in the wave-0 client.

```toml
entity = 10

[[timeline]]
tick = 0
message = { type = "fortune_open", token = 12, cards = 4 }

[[replies]]
request = { type = "fortune_draw", seq = 1, token = 12, pick = 2 }
messages = [
  { tick = 1, message = { type = "fortune_card", token = 12, fortune = 7 } },
  { tick = 1, message = { type = "item_result", seq = 1, code = "ok" } },
]

[[replies]]
request = { type = "fortune_close", token = 12, reason = "closed" }
messages = []
```

Use the specs/32 field names and snake-case `type` tags. Omit absent options and
provide required lists, including empty lists. A `u64` can be a nonnegative
TOML integer or a quoted decimal, including in nested fields and serial lists.
Extensible enums accept their named values or a fixture value such as
`{ unknown = 240 }` where allowed. Use only `closed` for client
`FormChoiceClose` and `FortuneClose` requests. The TOML parser checks catalogue
bounds, including list lengths, string byte lengths and the range of showcase
delays.

Run the M13 round trips, scripted exchanges and layout checks with
`cargo test -p cs-client --test world_session m13::`. See the
[window catalogue](../ui/m13.md) and [live mapping audit](live-session-tests.md).
