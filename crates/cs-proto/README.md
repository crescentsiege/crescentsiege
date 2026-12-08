# cs-proto

`protocol/messages.toml` is the CS wire catalogue. `build.rs` validates it and generates
the message types, pre-decode metadata and codecs. The catalogue covers connection, login,
characters, world and entities, chat, combat, GM, items, skills, NPCs, quests,
parties, clans and social features, war, nations and siege, the helper and guide,
and story scenes.

Use `FrameReader` and `FrameWriter` with the direction and byte ceiling from
`FrameLimits::limit`. A reader consumes at most one frame per call and leaves subsequent
bytes in the input slice. After processing the login response, update the ceiling at the
frame boundary. The wire ceiling counts flags, ID and the encoded body. The decompressed
body has the same limit as a plain body, which is the wire ceiling minus the flags and ID.
A compressed body contains one standard zstd frame. The writer uses that representation
when its size, including the decompressed-length field, is smaller than the plain body.

Use `client_message_info` or `server_message_info` with the frame ID to look up the
message's states and rate-limit class before decoding its body. On the server,
`check_client_state` gives the state disposition before decoding. The caller owns
`left_world`. Set it when the server sends `CharacterList` after
`ReturnToCharacterSelect`, and clear it when the connection enters the world again.
While it is set in character selection, stale in-world requests are dropped and counted,
as they are in `zone_loading` and in `entering` (Q-1559).
For a state-starting server message, first apply the state from
`state_after_server_message`, then check the message against that state and send it
(MSG-003, SES-030). For example, the server moves to `character_select` before checking and
sending the `CharacterList` reply to `ReturnToCharacterSelect`. The client applies
the same order on receipt.

Combat codecs check the wire body. The server applies character liveness rules
after decoding (MSG-004, WLD-032). A dead character may send `RespawnRequest`.
`Target`, `AttackStart`, `AttackStop`, and `TargetHpRequest` are dropped while
the character is dead.

Item handlers can use `check_dead_item_request` at the ISV-030 liveness check.
Supply the profile's bag-area and item-use rules after resolving the places and serials.
The returned disposition provides the refusal message, drops a request without a reply,
or continues the usual checks (MSG-024).

Skill handlers can use `check_dead_skill_request` for the skills range's liveness
rules. Supply the current reset price, free points and class for refusal replies.
The cast handler still applies SKS-031, including the `usable_dead` and self-aim checks.

M10 handlers can use `check_dead_m10_request` for the rules in MSG-060 and MSG-140.
Dead players' quest starts and completions, object uses, and town returns get refusals.
The NPC session checks still apply to requests that continue to their handlers.

Clan and social handlers can use `dead_social_refusal` for CSS-144. `RoomCreate`
and `RoomEnter` refuse dead requesters, as does `MailSend` unless the profile allows it.
Other requests proceed to their usual checks. The M11 wave-0 dispatcher ignores admitted
requests. The live features own reply routing, ordering and per-action intervals.
Clan and social requests share the `social` bucket with M10. `RoomSay` uses `chat`
and `SymbolUpload` costs all 10 tokens of the default social burst (MSG-051, LIM-011).

Send `ClanInfo` then `ClanRelations` to the owner after `EnterWorld` and before
`ZoneEntered`. Send `EntitySocial` and `EntityName` to the entity's viewers, including
the entity itself. For any one change, send `ClanInfo` before `EntitySocial` and send
payment `InventoryUpdate` before `SocialResult`. Send `MailNotify` and enabled
`BlockList` after `ZoneEntered`. Send `RoomState` to the creating owner or entering
member and `RoomEvent` to the other members (MSG-053, MSG-054, CSS-081, CSS-101,
CSS-112 and CSS-130 to CSS-132).

Lists, rankings, letter bodies and symbol data go to the requester. Invite and
challenge prompts go to the target. The inviter receives the invitation outcome,
and the invitee receives its join result on acceptance. Membership and alliance changes
go to the affected online members. Active clan-war and clan-battle state goes to
the online members of both clans. Friend status goes to online characters who list
that friend, and mail arrival goes to the online recipient (CSS-030, CSS-031,
CSS-072, CSS-076, CSS-087, CSS-093, CSS-102 and CSS-111).

`reliable = false` permits dropping far `EntityMove` updates under queue pressure
(NET-032) and the superseded `PartyVitals` and `PartyPositions` updates (MSG-066). Every
other message is reliable, `RoomLine` included (Q-1244: not ordered with ordinary chat).

Pass the negotiated minor from `ProtocolVersion::negotiate` to the message encoder and
decoder. Use minor zero until the peer versions are known. The `Hello` and `HelloOk` codecs
always use minor zero, independently of the advertised versions or the codec argument.
A decode error carries the message ID and reason for the caller's protocol-error handling.

For a contiguous output frame, start a buffer with `FRAME_HEADER_LEN` bytes reserved for
the header, call `encode_into` to append the body, then call `FrameWriter::finish` with the
message ID and the buffer. A plain body stays in place.

The schema expresses `since` as a minor within its declared major. Enum discriminants are
explicit. An enum variant with `payload` carries that type immediately after its tag, as
in `Text`. A trailing option may end at EOF, and the encoder emits a zero tag for an absent
option when a following option is present. For `CharState.social`, the record ends just
before the fixed-width `EnterWorld` suffix. Named entity flags are in `entity_state_bits`.
For a bidirectional message, `server_states` can override `states` in the server-to-client
direction, as for `NpcWindowClose` under MSG-003. Its `class` applies to client requests.
The codecs reject unknown enum values even for extensible enums. `shared_extensions`
matches exact ASCII names and equal major versions, then selects the lower minor.

The catalogue incorporates these spec answers.

- spec#81 adds bounds of 32 extensions and 32 bytes per ASCII name to `Hello` and
  `HelloOk`. Both codecs reject duplicate names and always use minor zero. A
  change to either handshake layout requires a major version increase. VER-007
  limits extension use to the names and versions selected in `HelloOk`.
- spec#82 applies the destination state before validating a state-starting message.
  The `EnterWorld` and `ZoneEntered` metadata uses the states they start.
- spec#83 sets the original `EntityMove` drop rule and requires percentages to
  be in 0–100 on the wire. `EntitySpawn.standing` is player-only and
  `EntitySpawn.companion` is NPC-only. `CreateCharacterResult` uses the five
  SES-012 results in catalogue order, with a summary exactly on success.

Enable the optional `schema` feature for release tooling. The VER-006 test checks the
current schema against the latest snapshot under `protocol/released`. Synthetic fixtures
under `tests/fixtures` exercise compatible and incompatible edits before the first release.
To regenerate the checked-in test codecs, run the `generated_test_codecs_are_current` test
in `--test schema` with `CS_PROTO_UPDATE_FIXTURES=1`.

The test-only `proptest-strategies` feature adds `cs_proto::strategies`. The build script
generates its proptest strategies from the schema, one per enum, struct and message, plus
`client_message(id)` and `server_message(id)`. They yield only values the encoder accepts,
including the cross-field checks. `tests/round_trip.rs` round-trips every catalogue message
with them (T-MSG-01). A message added to the schema gets its strategy automatically. A new
message or field `check` kind needs its own strategy or fix-up (in `protocol/codegen.rs` and
`src/strategies.rs`), and the build script will not compile until it has one.
