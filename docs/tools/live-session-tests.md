# Live session tests

Run the headless client and real server integration tests with the developer loopback transport.

```sh
cargo test -p cs-client --features dev-plaintext --test net_session
```

The tests in `crates/cs-client/tests/net_session/` use an in-process server with a temporary database. The default run uses a synthetic release. The full-client harness supplies `NetSessionPort` to `FrontRuntime` and drives login, world selection, character selection and the loading handover through the front end. `step_until` advances client frames until the expected state arrives, with a wall-clock timeout. The scene host uses CPU animation controllers with synthetic clips and runs without a window or GPU.

- **T-ENT-16, M5 sequence.** Two full clients present each other's spawn, walk, run, turn, sit and stand. Returning to character selection removes the departing player from the peer's entity store and presentation.
- **T-SES-04 and ENG-031.** A full client walks through a server warp, then a GM summons it back while its window reports it is minimised. The test completes a blocking load at F3 and checks that the client sends one `ZoneReady` per transfer and receives `ZoneEntered`. The host counts F9 frames when the window system gives no minimisation or occlusion report, as on Xvfb without a window manager. It checks that peer movement updates the destination entity store and that frames resume after restoration. A second test delivers a summon with the preceding `ZoneEntered` while the client still shows Loading.
- **T-HUD-20 and T-ENT-16, M6 sequence.** The player logs in, walks into range, and selects a passive monster. The test checks initial vitals, coordinates, the target bar, and the selection and polling HP replies. The player trades blows, kills the monster, gains 150 XP, and reaches level 2. HUD assertions cover the HP and MP bars, damage lines and floating numbers, the XP bar, and the level-up blink and effect.
- A GM observer heals the player and spawns a strong caster. After the caster kills the player, the test checks the death line, the XP loss, and the plain OK box offered to a character without a resurrection item. Enter and Escape leave the box open. A mouse click sends one respawn request. The respawn closes the box, resets vitals and selection, and sets the `protected` bit until the server expires it. The player then sends Say and the observer checks the chat list and speech balloon.
- The two clients check the player swing and the monster special and ranged cast overlays, including the `EntityAction` mappings, the death clips and held corpse poses, the NPC corpse despawn, and the player's live presentation at the respawn point. The test uses entity and animation state. The scenario copies the zone start, monster roles, and protection settings from the [M6 server exit test](m6-exit-test.md) fixture, with fixed damage, a level threshold, and mapped monster actions for repeatable expectations. The live zone runs on real time and the harness steps until each condition arrives.

On Linux with Xvfb and a Vulkan adapter, run the native window check. It starts its own X server without a window manager and checks the production client's presentation counter.

```sh
cargo test -p cs-client --features dev-plaintext --test net_session t_eng_04_xvfb_without_window_manager_presents_frames -- --ignored
```

## Run T-HUD-20 on an external release

Use the same environment file as the [M6 server exit test](m6-exit-test.md). It supplies `CS_M6_EXIT_RELEASE`, `CS_M6_EXIT_ZONE`, `CS_M6_EXIT_MONSTER` and `CS_M6_EXIT_STRONG_MONSTER`. The external test reports `SKIPPED` when `CS_M6_EXIT_RELEASE` is unset.

```sh
source ./m6-exit.env
cargo test -p cs-client --features dev-plaintext --test net_session t_hud_20_live_external_release -- --nocapture
```

The server and client load the same packaged release. The client loads its profile, rules, terrain and HUD through the client asset view. ARCH-040 allows the profile manifest to declare value files and table schemas outside that view when the release marks them server-only. Declared client-visible files must still be present. The test verifies login, walking, a visible target bar with a name and HP, decreasing HP during combat, the death prompt, restored HUD state after respawn and a Say line in the chat HUD. This covers the packaged-profile half of T-HUD-20. The synthetic run checks exact strings, colours and animation expectations.

In-world reference captures and item-based resurrection remain outside this suite.

## World message mapping audit

These client-local messages in `session/messages.rs` have direct counterparts in `cs-proto` and are translated by `net/mapping.rs`. The wire `EnterWorld.self_state` maps to local `character`.

| Direction and area | Mapped messages |
|---|---|
| Client → server, world | `MoveInput`, `Interact`, `Emote`, `Posture`, `GmCommand` |
| Client → server, chat | `ChatSend`, `WhisperBlock` |
| Client → server, combat | `Target`, `AttackStart`, `AttackStop`, `RespawnRequest`, `TargetHpRequest` |
| Server → client, world | `EnterWorld`, `ZoneEntered`, `MoveCorrection`, `EntitySpawn`, `EntityDespawn`, `EntityMove`, `EntityState`, `ZoneChange`, `Teleport`, `TimeOfDay`, `SelfStats`, `EntityAction`, `LevelChange`, `EntityLooks`, `ExperienceBonus`, `GmResult` |
| Server → client, chat | `ChatReceive`, `ChatFail`, `Notice`, `SystemMessage` |
| Server → client, combat | `AttackResult`, `Death`, `Respawn`, `TargetHp` |

The audit found no dropped or approximated fields among messages with a wire counterpart. `AttackResult.target_hp_pct` now gets the same adapter bounds check as entity HP percentages.

| Direction | Client-local messages awaiting wire support |
|---|---|
| Server → client, zone rules | `ZoneRules` |
| Client → server, inventory and loot | `ItemMove`, `ItemDestroy`, `ItemUse`, `ItemDrop`, `MoneyMove`, `InventoryRequest`, `SealInfoRequest`, `LootOpen`, `LootTake` |
| Client → server, M8 NPC windows and services | `NpcMenuChoice`, `MallRequest`, `ShopBuy`, `ShopSell`, `Repair`, `NpcWindowClose`, `ServiceRequest`, `SpendStatPoint` |
| Client → server, M8 trade | `TradeAsk`, `TradeAnswer`, `TradeOffer`, `TradeDecide`, `TradeCancel` |
| Server → client, inventory and loot | `Inventory`, `InventoryUpdate`, `ItemResult`, `LootAvailable`, `LootContents`, `LootClosed`, `LootNotice` |
| Server → client, M8 NPC windows and services | `NpcMenu`, `ShopOpen`, `RepairOpen`, `NpcWindowClose`, `StorageOpen`, `ServiceOpen`, `ServiceResult` |
| Server → client, M8 trade | `TradeAsked`, `TradeState`, `TradeOffers` |
| Client → server, M9 Skills | `SkillCast`, `SkillCancel`, `ProjectileHit`, `StatusCancel`, `SkillPointSpend`, `SkillReset`, `ClassChangeQuery`, `ClassChange` |
| Server → client, M9 Skills | `SkillCastStart`, `SkillFire`, `SkillEffect`, `SkillFailed`, `SkillInterrupted`, `Cooldowns`, `StatusUpdate`, `EntityStatuses`, `SkillPoints`, `SkillResetResult`, `ClassChangeOffer`, `ClassChangeResult`, `ClassChanged` |
| Both directions, M10 dialogue | `NpcDialogClose` |
| Client → server, M10 dialogues and services | `NpcAnswer`, `NpcPromptAnswer`, `NpcQuestChoose`, `StatReset`, `WarpChoose`, `ObjectUse` |
| Server → client, M10 dialogues and services | `NpcDialog`, `NpcPrompt`, `NpcQuestList`, `StatResetResult`, `WarpList`, `WarpResult`, `ObjectResult` |
| Client → server, M10 quests | `QuestRequest` |
| Server → client, M10 quests | `QuestList`, `QuestUpdate`, `QuestCounter`, `QuestResult`, `QuestReward`, `QuestMapOpen` |
| Client → server, M10 parties | `PartyInvite`, `PartyAnswer`, `PartyLeave`, `PartyKick`, `PartyDisband`, `PartyPromote`, `PartyLoot` |
| Server → client, M10 parties | `PartyInvited`, `PartyRefused`, `PartyMember`, `PartyRemoved`, `PartyDisbanded`, `PartyLeader`, `PartyVitals`, `PartyMemberInfo`, `PartyStatus`, `PartyPositions`, `PartyInfo`, `PartyResult` |
| Client → server, M10 party board | `BoardQuery`, `BoardRegister`, `BoardRemove`, `BoardJoinAsk`, `BoardJoinAnswer` |
| Server → client, M10 party board | `BoardList`, `BoardResult`, `BoardJoinAsked`, `BoardJoinDeclined` |
| Client → server, M10 helper and events | `TownReturn`, `Recommend`, `EventJoin` |
| Server → client, M10 helper, events and scenes | `TownResult`, `MoneyBonus`, `StripItems`, `ServerClock`, `NoticeLines`, `EventJoinResult`, `StoryScene` |
| Client → server, M11 membership, duties, notice and transfer | `ClanCreate`, `ClanInvite`, `ClanInviteAnswer`, `ClanLeave`, `ClanRemove`, `ClanSetDuty`, `ClanDisband`, `ClanNoticeSet`, `ClanMembersRequest`, `ClanTransferCandidatesRequest`, `ClanTransfer` |
| Server → client, M11 membership, duties, notice and transfer | `ClanCreateOpen`, `ClanInvited`, `ClanMembers`, `ClanInfo`, `ClanEvent`, `ClanRelations`, `ClanTransferCandidates` |
| Client → server, M11 points | `ClanPointsRequest`, `ClanDonate`, `ClanMethodSet`, `ClanDonationsRequest` |
| Server → client, M11 points | `ClanPoints`, `ClanDonations` |
| Client → server, M11 alliances | `AllianceInvite`, `AllianceAnswer`, `AllianceRemove`, `AllianceLeave`, `AllianceListRequest` |
| Server → client, M11 alliances | `AllianceInvited`, `AllianceList` |
| Client → server, M11 symbols | `SymbolCheck`, `SymbolUpload`, `SymbolRequest` |
| Server → client, M11 symbols | `SymbolAllowed`, `ClanSymbol` |
| Client → server, M11 clan wars and battles | `ClanWarDeclare`, `ClanWarAnswer`, `ClanWarWithdraw`, `ClanWarSurrender` |
| Server → client, M11 clan wars and battles | `ClanWarChallenged`, `ClanWarState` |
| Server → client, M11 entity social tags | `EntitySocial` |
| Server → client, M11 shared social | `SocialResult`, `EntityName` |
| Client → server, M11 friends and blocks | `FriendListRequest`, `FriendAdd`, `FriendRemove`, `BlockAdd`, `BlockRemove` |
| Server → client, M11 friends and blocks | `FriendList`, `FriendStatus`, `BlockList` |
| Client → server, M11 letters | `MailListRequest`, `MailRead`, `MailTake`, `MailDelete`, `MailSend` |
| Server → client, M11 letters | `MailNotify`, `MailList`, `MailBody` |
| Client → server, M11 chat rooms | `RoomCreate`, `RoomEnter`, `RoomLeave`, `RoomSay`, `RoomSetPassword`, `RoomKick` |
| Server → client, M11 chat rooms | `RoomState`, `RoomEvent`, `RoomLine` |
| Client → server, M11 name changes | `NameChange` |
| Server → client, M11 name changes | `NameChangeOpen` |
| Client → server, M11 rankings | `RankingRequest` |
| Server → client, M11 rankings | `RankingPage` |
| Client → server, M12 war information (existing M10 request) | `WarInfoRequest` |
| Server → client, M12 war status, standing, marks and board | `WarState` (in-world), `WarObjectives`, `WarObjectiveChange`, `WarScore`, `WarCounts`, `Timer`, `EntityStanding`, `EventMarks`, `Board` |
| Client → server, M12 duels and arenas | `DuelChallenge`, `DuelAnswer`, `ArenaListRequest`, `ArenaCreate`, `ArenaJoin`, `LobbyAction`, `LobbyChat`, `LobbyBet` |
| Server → client, M12 duels and arenas | `DuelState`, `ArenaList`, `ArenaResult`, `Lobby`, `LobbyMembers`, `LobbyResult`, `LobbyChat`, `LobbyBets` |
| Client → server, M12 reports and questions | `Report`, `ReportListRequest`, `ReportVote`, `Question` |
| Server → client, M12 reports and questions | `ReportResult`, `Reported`, `ReportList`, `ReportVoteResult`, `Question` |
| Client → server, M12 rulers and map vote | `ElectionRequest`, `ImpeachRequest`, `RulerCommand`, `TreasuryRequest`, `MapVoteRequest` |
| Server → client, M12 rulers and map vote | `RulerOpen`, `ElectionReply`, `ImpeachReply`, `RulerCommandResult`, `TreasuryReply`, `MapVoteReply` |
| Client → server, M12 siege and cloaks | `SiegeRequest`, `CloakBuy` |
| Server → client, M12 siege and cloaks | `SiegeOpen`, `SiegeReply`, `CastleOwner`, `CloakList`, `CloakResult` |
| Client → server, M13 companions | `CompanionCommand`, `FamiliarFeed`, `FamiliarSpeak`, `FamiliarLootFilter` |
| Server → client, M13 companions | `FamiliarRecords`, `CompanionInfo`, `CompanionGone`, `CompanionVitals`, `FamiliarProgress`, `CompanionCommandResult`, `CompanionStanceChanged`, `CompanionTarget`, `FamiliarFeedResult`, `CompanionSpeech` |
| Client → server, M13 stalls | `StallOpen`, `StallAdd`, `StallRemove`, `StallStart`, `StallClose`, `StallBrowse`, `StallBuy`, `StallLeave` |
| Server → client, M13 stalls | `StallPlaces`, `StallSign`, `StallContents`, `StallSold` |
| Client → server, M13 mall (including the existing M8 request) | `MallRequest`, `MallBuy`, `MallClose` |
| Server → client, M13 mall | `MallOpen`, `MallBalance`, `MallClosed` |
| Both directions, M13 item extras | `FormChoiceClose`, `FortuneClose` |
| Client → server, M13 item extras (including the existing M8 seal info request) | `FormChoose`, `FortuneDraw`, `FortuneAccept`, `SealList`, `SealCharacter`, `UnsealCharacter`, `SealInfoRequest` |
| Server → client, M13 item extras | `FormChoiceOpen`, `FortuneOpen`, `FortuneCard`, `ItemShowcase`, `FeatureOpen`, `SealCandidates`, `SealInfo`, `SealRecords` |
| Client → server, M13 sale board | `SaleBoardQuery`, `SaleBoardRegister`, `SaleBoardRemove`, `SaleBoardTrade` |
| Server → client, M13 sale board | `SaleBoardList` |

The M13 rows cover the specs/32 catalogue entries. Shared messages such as `ItemResult`,
`InventoryUpdate` and `NpcWindowClose` are listed with the item ranges above.
