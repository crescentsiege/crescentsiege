# cs-profile changelog

Format and public-interface changes (ARCH-012).

## Unreleased

- `room_events.room_event.stages` gains `opens` (i32, optional; ROM-024, Q-2672): when the stage fires, the room's
  living NPCs whose spawn row's `marks.stage` is that value get their `open` bit (a bridge is lowered, ZON-105).

- The `skills` table gains the column `projectile_aim` (enum `default`, `middle`, `joint`; default `default`) (FXR-105,
  FXR-106, Q-2698): what a projectile at an entity flies to. `middle` is the middle of the target's box as the hit test
  places it, `joint` the skill's `target_joint`, also for `homing` (over `effects.homing_joint`), and `default` keeps
  FXR-106's choice. This changes the table's compiled schema.

- `npc_menus.choices.action` gains `room_event` (ROM-012: `arg` = the event; the choice joins its sign-up), which
  changes the table's compiled schema; the rule `actions` list gains `room_event_join` (field `room_event`).

- New rule `room_event_reward(event, character, outcome, bracket, tally)` (ROM-031): asked at an event room's result
  once per player still in it; `event` is `{ id }`, `character` as `war_reward`'s, `outcome` `won`, `lost` or `draw`,
  `bracket` the index (0–7) of the player's bracket, `tally` `{ kills, deaths, score, seconds }`; returns `war_reward`'s
  `{ points, money, items }` plus `experience` (0 to 2^53 − 1), `experience_percent` (0–100, of the level's
  requirement) and `plain` (true: the experience skips `experience_gain`); default nothing.

- New rule `open_room_event(event, realm_time)` (ROM-011): asked once a minute for each event without an open
  sign-up, `{ open }` (default false) opens it; `event` is `{ id }`, `realm_time` as `open_war`'s.

- The `looks` table gains `open_lean` (f32, −180 – 180 degrees, default 0) and `lean_speed` (f32, 1 – 3,600
  degrees per second, default 45): an open character's lean and its speed (ENT-084, Q-2672); the server reads them
  for walkable surfaces (ZON-105, Q-2678).

- New keys `room_events.room_event` (ROM-010, Q-2653: the `[[room_event]]` array of tables, at most 32 rows: `id`,
  `name`, `zone`, `style` (`teams`, `squad`), `nations` (1–2), `brackets` (1–8 pairs), `decide` (1–4 of `boss`,
  `score`, `more_kills`, `cleared`) required; `team_min`, `team_max`, `rooms`, `sign_up_seconds`, `minutes`,
  `result_seconds`, `party`, `hostility`, `respawn_seconds`, `rejoin`, `only_rooms`, `boss`, `kill_score`, `npc_score`,
  `stages`, `cost_percent`, `notices`, `party_only`, `min_points`, `sign_up_ends_when_full`, `always_open` optional,
  their defaults applied by the server) and `room_events.schedule` (ROM-011: at most 128 `{ event, weekdays, start,
  warn }`), both in `profile/room_events.toml` (`engine::room_events::{EVENTS, SCHEDULE}`).
- New profile key `projectile.npc_lead` (f32, 1 to 10, default 1.2, in `profile/projectile.toml`) (FXR-094, FXR-121,
  Q-2673): monsters and NPCs are hit-tested against a projectile's frame segment made that many times as long from
  the same start; players, objects and the ground keep the plain segment. A profile without the key tests them
  against a segment 1.2 times as long.

- New profile keys (ROM-003, TST-041, Q-2651, Q-2652): `room_events.max` (1–250, default 60: event rooms open at once
  in a hosted world), `room_events.empty_seconds` (1–3,600, default 60: how long a room may stay empty during play) and
  `room_events.open_per_second` (1–60, default 4: rooms started per second), all in `profile/room_events.toml`
  (constants `engine::server::ROOM_EVENTS_MAX`, `ROOM_EVENTS_EMPTY_SECONDS`, `ROOM_EVENTS_OPEN_PER_SECOND`); and
  `check.damage_skip_zones` (at most 32 zone IDs, default none, in `profile/check.toml`: zones whose monsters
  check-content's damageability check leaves out; `engine::server::DAMAGE_SKIP_ZONES`).

- `skills.straight_shots` (bool, default false) and `skills.straight_wait` (seconds, 0 to 5, default 1) (SKS-038,
  SKC-053, Q-2650): with the switch on, a player's shot of motion `point` flies straight to where its target stood at
  the fire, can miss a target that moved, lands on any enemy it meets, and each projectile of a fan is a landing of its
  own; the server waits `straight_wait` after the landing for a projectile's report. A profile without the keys
  behaves as before.
- STR-005A kinds (Q-2628): `engine::hud::StringDescriptor` gains `kinds`, the kinds of value
  (`cs_formats::strings::ArgKind`: text, int, number with a fraction, or time in seconds) the client gives each of its
  `placeholders`, in the same order, with `StringDescriptor::kinds_of(name)`. Every HUD-199, IWN-100, MCH-080,
  IXC-080, SKC-090 and FAM-132 string declares them. New `engine::string_catalogues`: `catalogues()` lists every
  engine catalogue with its requirement, `SERVER_NOTICES` declares OPS-030A's server notice strings
  (`server.shutdown_countdown` with `{seconds}` as time, `report.new` with `{name}` and `{reporter}` as text), and
  `engine_string(id)` finds an ID's entry. Breaking: code that builds `StringDescriptor` with a struct literal must set
  `kinds`.

- The `quests` table's `giver` entries gain `portrait` (u32, nullable), and the table gains `guide_order` (u32,
  nullable, after `abandon`) (NQS-040, NQS-051, NQP-048, Q-2620). An automatic offer's summary, title and portrait,
  and those of a quest dialogue at an NPC, are those of the first giver entry, by `list_order`, that fits the
  character where it gives them, else the quest's own; the client's quest portrait follows that entry the same way,
  and its guide lists a quest whose fitting entry gives no `guide_order` (or that no entry fits) by the quest's own
  `guide_order`. A source without the fields compiles and behaves as before. The table's compiled schema, and so its
  bytes, change; a profile that restates the `quests` schema may add the fields (TBL-011).
- The `quests` table's `giver` entries gain `guide_order` (u32, nullable), `title`, `summary` and `description`
  (string IDs, nullable) and `location` (a `quest_locations` row, nullable) (NQS-040, NQP-048, Q-2617, Q-2618). The
  client's guide lists a quest by the `guide_order` of its first giver entry, by `list_order`, that fits the player,
  quests without one after the others in the table's order; that entry's title, summary, description and location,
  where it gives them, are the ones that player sees, else the quest's own. A source without the fields compiles and
  behaves as before. The table's compiled schema, and so its bytes, change; a profile that restates the `quests`
  schema may add the fields (TBL-011).
- `equipment_slots` gains the column `companions` (list of up to 8 records `{ part_slot string (max 32 bytes),
  offset u32 1 to 100,000 }`, default `[]`): further parts a worn costume brings, each the part of the item at the worn
  item's base + `offset` (ITM-030, ITM-090, Q-2609). Checks (ITM-031): only on `costume` rows, each naming a part slot of
  `looks.part_slots`, none twice nor the row's own `part_slot`. A list of records has no CSV form (TBL-021), so an
  `equipment_slots` table is now written in TOML; a CSV source is refused naming the column. The table's compiled
  schema, and so its bytes, change. New `items::slot_companions`, `items::MAX_COMPANIONS` and
  `items::MAX_COMPANION_OFFSET`; `cs_world::items::EquipmentSlot` gains the field `companions` (new
  `cs_world::items::SlotCompanion`). Breaking: an `equipment_slots` table authored in CSV must move to TOML, and code
  that builds `EquipmentSlot` with a struct literal must set the new field.
- `items.bag_confirm` is a required English item string while `iwn.inventory.bag_confirm` is true (IWN-022, Q-2606):
  a profile without it fails to load, naming the string file and the key. With the switch off it stays optional.
- `item_services.inputs[].material` (optional bool, unset by default): whether the role's inputs count as a recipe's
  materials; unset, every role but 0 (ISV-080, ISV-082, Q-2608).
- `tooltip.sections` (optional, unset by default) in `profile/ui/items.toml`: `item_info` drawn as a header and up to 8
  sections (IWN-058, Q-2596). Fields: `header = { heading, name, grade, kind, durability, durability_bar, icon }` (each an
  optional control path), `lines` (1 to 40 control paths), `bars` (up to 8 image paths, default none), `bar_after`
  (up to 8 section numbers, 1 to 8, default none), `width = { narrow, wide, chars }` (required), `root_extra` and
  `back_extra` (i32 px, default 0), `backs` (up to 8 image paths, default none), `bottom` (i32 px, default 3) and
  `compare = { key, heading }` (optional; `key` an INP-031 key code or modifier name, any case, default `ctrl`;
  `heading` a string ID; IWN-058A). Paths must be valid, and none repeated within `lines`, `bars` or `backs`. With it
  set, `item_info` binds the header texts, `durability_bar` (a progress control), `icon`, `lines` (texts), `bars` and
  `backs` (images) as required paths from the layout root, `mins` becomes optional and `string_0` to `string_39` are
  no longer looked up. `tooltip.lines` rows take `to` (`heading`, `name`, `grade`, `kind` or `durability`), `section`
  (1 to 8; required on a row without `to`, `extras` rows too, while `tooltip.sections` is set) and `wrap` (bool,
  default false); every item tooltip row, and `tooltip_extra`'s returned lines, take the alignment `right`. Rows
  take the condition `compare_with` (IWN-058A). Unset, nothing changes. New `items_ui::TooltipSections`,
  `TooltipHeader`, `TooltipWidth`, `TooltipCompare`, `SectionControl`, `HeaderField`, `TOOLTIP_SECTIONS`,
  `TOOLTIP_SECTION_LINES`, `TOOLTIP_SECTION_COUNT`, `COMPARE_KEY` and `compare_key_name`; new variant
  `Align::Right`; new fields `TooltipLine::to`, `::section` and `::wrap`. Breaking: code that builds `TooltipLine`
  with a struct literal must set the new fields, and an exhaustive `match` on `Align` needs the new variant.
- `iwn.trade.log = { list, text }` (optional, unset by default) in `profile/ui/items.toml`: the `trade` window's list
  of what the partner put in (IWN-083A, Q-2597). `list` is a control path, refused when invalid; `text` a string ID
  whose text has `{item}`. Set, `trade` binds `list` as a required list control. Unset, nothing changes. New
  `items_ui::TradeLog` and `items_ui::TRADE_LOG`.
- `hud.windows.<window>.rows.<list>` in `profile/hud.toml` takes `below` (optional control path, default none): a
  control of the window that follows the rows, moved with all it holds to the left and the bottom of the last shown
  row on every fill, to row 0's top with no row shown (UIS-035A, Q-2578). An empty path is none; an invalid one is
  refused. `ui_bindings::hud::row_list_controls` lists it as a required control of any kind. New field
  `hud::ListRows::below`. Breaking: code that builds `ListRows` with a struct literal must set the new field.
- `aim.follow` (`frame` or `cursor`, default `frame`) in `profile/skills.toml`: with `cursor` the ground-aim point is
  picked only on a frame whose cursor position differs from the frame before, and an aim begins at the last aim's
  point in the zone (INP-066, Q-2580). New enum `skills_ui::AimFollow`, function `skills_ui::aim_follow` and field
  `Options::aim_follow`. Breaking: code that builds `skills_ui::Options` with a struct literal must set the new field.
- `iwn.shop.basket.counts` (optional list of up to 28 control paths, unset by default) in `profile/ui/items.toml`: the
  text controls that show each basket cell's count, as many as `cells`, each path valid and none repeated; the shop
  binds them as required texts (IWN-063A, Q-2583). Unset, the basket shows no counts. New field
  `ShopBasket::counts`. Breaking: code that builds `items_ui::ShopBasket` with a struct literal must set it.
- `skills.whole_point` (server, bool, default false) in `profile/skills.toml`: the x and z of an accepted aim point lose
  their fraction, toward 0 (SKS-050, Q-2570).
- `fam.preview` (optional, unset by default) in `profile/ui/companions.toml`: `iwn.preview`'s keys and checks for the
  familiar pages' model areas, in place of `iwn.preview`, with two more optional keys in `light`: `by_height` (float,
  default 0: this many times the model's drawn height is added to `position`'s y) and `support` (bool, default false:
  the world's support light lights the model too) (FAM-032A, Q-2567). Unset, the familiar pages take `iwn.preview` as
  it is. New `items_ui::FAMILIAR_PREVIEW`, `items_ui::FamiliarPreview` and `items_ui::FamiliarLight`.
- `skills.sight_ground` (bool, default true) and `aim.cast_clears_target` (bool, default false) in
  `profile/skills.toml`: with the first false a ground cast has no SKC-043 sight test, only its range test (SKC-043,
  Q-2563); with the second true the start of a ground skill's cast with a cast time clears the target and stops
  auto-attack (INP-066, Q-2564). New fields `Settings::sight_ground` and `Settings::aim_cast_clears_target`. Breaking:
  code that builds `skills_ui::Settings` with a struct literal must set the new fields.
- `wkc.report.page_text` and `wkc.report.pages_text` (optional string IDs, unset by default) in `profile/wkc.toml`:
  `report_check`'s `text_cur_page` shows the first with `{page}` and `text_total_page` the second with `{pages}`
  (WKC-081, Q-2555). Unset, each shows the bare number.
- `iwn.services.<key>.run` in `profile/ui/items.toml` takes `fade` (optional, 0 to 20, default 0): the steps, one every
  `iwn.service_frame`, in which the run's `cover` goes from clear to full before the second frame shows and back to
  clear after the last, the run's clock then starting on sending (IWN-089A, Q-2544, Q-2547). New field
  `ServiceRun::fade` and the constant `MAX_RUN_FADE`. Breaking: code that builds `ServiceRun` with a struct literal
  must set the new field.
- `quest_tracker` binds `btn_line_open`, `btn_line_close`, `btn_line_quest`, `bar_page`, `btn_page_prev`,
  `btn_page_next`, `text_page`, `btn_back` and `img_back` as optional controls, and `btn_line_title` is now optional
  too (NQP-049A, Q-2545); they are listed in `ui_bindings::foundation::TRACKER_OPTIONAL`. New keys in
  `profile/ui/quests_party.toml`: `nqp.tracker.starts_folded` (bool, default true), `nqp.tracker.row_gap` (optional
  integer 0 to 16, unset by default) and `nqp.tracker.per_page` (integer 0 to 16, default 0 = no pages).
  `nqp.tracker.max` now takes 1 to 100; above 16 it is refused unless `nqp.tracker.per_page` is above 0.
- `inventory` binds `btn_search` (a button) as an optional control, its ID mapped by `iwn.windows.inventory.ids` in
  `profile/ui/items.toml`; a layout without it still binds. `iwn.inventory.search_text` and
  `iwn.inventory.search_title` (optional string IDs, unset by default: empty) in `profile/ui/items.toml` are the text
  and title of the box it posts. The inventory search marks with `iwn.found.*` (IWN-021A, Q-2538).
- A row of `hud.windows.<window>.rows.<list>` in `profile/hud.toml` takes `marks` (optional, default none, at most 8
  entries `{ <state> = <control path> }`): the controls inside the row's `group` of which the row shows only its
  entry's state's (UIS-035A, Q-2482). A mark outside the row's group, or on a row without one, is refused; an empty
  path is no mark. `ui_bindings::hud::row_list_controls` lists the marks as required controls of any kind. New field
  `hud::ListRow::marks` and the constant `hud::MAX_ROW_MARKS`; `ListRow` now derives `Default`. Breaking: code that
  builds `ListRow` with a struct literal must set the new field.
- `wkc.report.reported` (optional string ID, unset by default) in `profile/wkc.toml`: the text of the box a reported
  player gets, with `{reporter}`, `{charge}` and `{date}` (WKC-080, Q-2533). Unset, the box shows the bare charge.
- `stall_setup` binds the optional texts `text_total` and `text_money` (MCH-001, Q-2472): the sum of price ×
  count over the filled stall places and the player's money. A layout without them still binds.
- A `slider` control binding in `profile/ui/settings.toml` takes `max_none` (optional bool, default false): its last
  position sets 0 and 0 shows there (SET-053, Q-2459). It is refused unless the setting is an integer range that also
  takes 0, and on any other kind.
- `helper` binds the guide's `text_hint` (a text) as an optional control when the layout has it (NQP-048, Q-2525);
  a missing one is reported as optional under NQP-048. It is in `ui_bindings::foundation::GUIDE_SEARCH`.
- `hud.target.frame` in `profile/hud.toml` takes `nation_marks` (optional, default empty, at most 8 rows
  `{ nation = u8, texture = asset ID }`): the texture drawn in the frame's `mark` area for a player without a rank
  mark and for a king (HUD-052A, Q-2518). New `hud::TargetNationMark`, the field `TargetFrame::nation_marks` and
  `TargetFrame::nation_mark`. Breaking: code that builds `TargetFrame` with a struct literal must set the new field.
- `hud.target.trail_rate` in `profile/hud.toml` (f32, default 40, above 0 up to 10,000): the rate per second, in
  the bar's percentage units, at which a target bar's trail (UIS-036) follows its value (HUD-056, Q-2514). New field
  `hud::HudSettings::target_trail_rate`.
- Profile API 3.0: `wkc.report.votes` takes `"text"`, and `wkc.report.votes_text` (a string ID with `{yes}` and
  `{no}`, unset by default) in `profile/wkc.toml`: with `"text"`, `text_yesno` shows the selected report's consents
  and objections (0 and 0 with no row selected), and `report_check` binds `text_yesno` and only `text_user{n}` for
  its rows (WKC-081A, Q-2519).
- The `mail` window binds the received group's optional letter search, `group_receive_item/edit_search` (an entry)
  and `group_receive_item/btn_search` (a button) (CSC-132, Q-2495), and the send group's optional hint
  `group_mailsend/str_warning` (CSC-135); `mail_alarm` binds the optional group `group_arrived` (CSC-131, Q-2486).
  A layout without them still binds.
- `profile/social.toml`: `menu.close_gaps` (bool, default false): the fixed player menu entries with `shown = false`
  leave no gap; the rows below move up and the window shrinks (CSC-102, Q-2500).
- `profile/ui/quests_party.toml`: `nqp.board.class_icon_trim` (0 to 32 px, default 6) is taken from the row's height
  for the party board's class icons, at least 1 px (NQP-071, Q-2496).
- In `wkc.cloak.mode` `"grid"`, `cloak_shop` binds `btn_pattern_prev`, `btn_pattern_next` (buttons) and
  `text_pattern_page` (a text) as optional controls, their IDs mapped by `wkc.windows.cloak_shop.ids` in
  `profile/wkc.toml`: the pattern pages (WKC-110, Q-2499).
- `wkc.cloak.black_refused` (optional string ID, unset by default: no box) in `profile/wkc.toml`: the `ok` box that
  `cloak_palette`'s `apply` shows for the colour 0, 0, 0 (WKC-108A, Q-2497).
- `storage` binds `edit_search` (an entry) and `btn_search` (a button) as optional controls, their IDs mapped by
  `iwn.windows.storage.ids` in `profile/ui/items.toml`: the storage search (IWN-070A, Q-2499).
- In `profile/ui/items.toml`, `iwn.found.frames` (at most 32 asset IDs, default `[]`), `iwn.found.frame_time` (seconds
  above 0, default 0.1), `iwn.found.uv` (four fractions, default `[0, 0, 1, 1]`) and `iwn.found.tint` (u32, default
  0x46FFFF80): the picture over the icons a storage search marks (IWN-070A, Q-2499).
- Declare the client table `warp_looks` (`name` string key, the string ID of a warp's name; `picture` texture asset,
  nullable; `levels` `[low, high]` u16, nullable; at most 1,024 rows): a warp destination's picture and level range
  (NQP-032A, Q-2488). A key that is not a string ID is refused.
- Profile API 3.0: `nqp.warp.row_colours` (`{ chosen, open, too_low }`, each an ARGB colour, all three required;
  unset by default) in `profile/ui/quests_party.toml`: the warp list's row colours by the player's level (NQP-032A,
  Q-2488). Unset, the rows keep the list's own colours.
- `warp_list` binds `img_picture` (an image) and `txt_levels` (a text) as optional controls (NQP-032A, Q-2488).
- `helper` binds the guide's search controls when the layout has them, all optional (NQP-048, Q-2501):
  `btn_modes_open`, `btn_modes_close`, `group_modes`, `btn_mode_level`, `btn_mode_place`, `btn_mode_name`,
  `group_matches`, `list_matches` and `edit_page`; a missing one is reported as optional under NQP-048. As a list
  binding of `helper`, `list_matches` adds `hud.windows.helper.rows` (UIS-035A), whose rows are refused for now. New
  `ui_bindings::foundation::GUIDE_SEARCH`.
- `profile/ui/items.toml`: `iwn.services.<key>.text_needed` (a string ID, default `items.service.text_needed`) is the
  line the service prints when its `required` or `secret` text is empty, so each service can have its own (IWN-088,
  Q-2506). New field `items_ui::Service::text_needed`.
- `wkc.duel.own_answer_text` in `profile/wkc.toml` and `clans.war.own_answer_text` in `profile/social.toml` (bool,
  default true): false keeps the player's own refusal or withdrawal of a challenge silent; one that comes without an
  own answer still shows (WKC-071, CSC-056, Q-2505).
- `profile/war.toml`: `duel.mode` and `clan_battle.mode` (`fight` | `move`, default `fight`) and
  `clan_battle.places` (optional, two rectangles `[x, z, end_x, end_z]` in metres, as `duel.areas`) and
  `clan_battle.members_place` (optional, one such rectangle) (WAR-081, WAR-082, Q-2490, Q-2508).
- `skills.ground_flight_hits` (`aim` | `first`, default `aim`; SKS-038, Q-2464) and the `skill_cost` output
  `at_landing` (optional bool, default false; SKS-036, Q-2465).
- A chat channel's `requires` (`hud.chat.channels`) takes any HUD-011 mark or an HLP-020 state; anything else is
  refused with "unknown HUD mark or state" (HUD-100, Q-2483). The marks and the states are now one public list shared
  with the client: new `hud::{HUD_MARKS, HUD_NUMBERED_MARKS, hud_mark, SHOW_WHEN_STATES, show_when_state,
  channel_requirement}`.
- Profile API 3.0: `clans.window` in `profile/social.toml` (optional, default unset: the clan pages alone) =
  `{ rows, tabs, class_pictures, online_text, last_text, notice, note }` shows the clan in the window `clan_window`
  in place of the `clan` and `clan_alt` pages (CSC-025, Q-2425): `rows` 1 to 32 `{ group, select, duty, name, level,
  note, last, picture }` (control paths; `note`, `last` and the picture prefix `picture` optional), `tabs` at most 16
  window buttons each naming a `status` tab control, `class_pictures` at most 64 `{ classes = [], nations = [], suffix
  }`, `online_text` a string ID, `last_text` `{ online, hours, days, unknown }` string IDs, and the editors `notice`
  and `note`, each `{ button, group, entry, count, ok, cancel }` (`count` optional). With it `clan_window` is a social
  window whose rows, tabs and editors are required and whose page fields and buttons are optional. New
  `ui_bindings::social::{CLAN_WINDOW, ClanWindow, ClanRow, ClassPicture, LastText, ClanEditor, clan_window}`.
- `nation_image_{nation}` of `vote_board` may be any control, a text standing for the nation's picture (WKC-001,
  Q-2427); the other windows' stay images. New `ui_bindings::world::nation_image_kind`.
- Profile API 3.0: `alliances.window` in `profile/social.toml` (optional, default unset: the alliance pages alone) =
  `{ tabs, clan_tab, clans, count, count_text, notice_text, notice, remove_confirm }` shows the alliance in the window
  `alliance_window` in place of the `alliance_leader` and `alliance_member` pages (CSC-052, Q-2447): `clans` 1 to 16
  `{ group, select, name, officers }` with `officers` at most 8 `{ group, duty, name }`, `tabs` as `clans.window`'s,
  `clan_tab`, `count` and `notice_text` control paths, `count_text` a string ID, `notice` an editor as
  `clans.window`'s and `remove_confirm` `{ group, text, message, ok, cancel }` (`message` a string ID); only `clans`
  is required. Its window is a social window whose named controls are required and whose `alliance_leader` fields,
  `btn_close` and `scrollbar_notice` are optional. New `ui_bindings::social::{ALLIANCE_WINDOW, ALLIANCE_FIELDS,
  AllianceWindow, AllianceRow, OfficerRow, RemoveConfirm, alliance_window}`.
- Profile API 3.0: `rankings.board` in `profile/social.toml` (optional, default unset: no such window) = `{ window,
  titles, top, places, rows, own, own_none, change, arrows, scroll, chooser }` is one window for several rankings
  (CSC-090A, Q-2432): `titles` 1 to 16 `{ ranking, title, info }` (`info` at most 3 string IDs), `top` and `arrows`
  3 control paths each, `rows` and `places` 1 to 32 each and as many, `own` `{ control, text }`, `own_none` a string
  ID, `change` and `scroll` control paths, `chooser` `{ button, group, list, current }`. Its window is a social
  window whose named controls are required and whose `btn_close` and `information_0` to `_2` are optional. New
  `ui_bindings::social::{RankingBoard, BoardTitle, BoardOwn, BoardChooser, BOARD_INFORMATION, ranking_board,
  board_window}`.
- Profile API 3.0: `windows.<window>.rows` in `profile/hud.toml` (default `{}`) for every window with a list binding,
  wherever its ids live, binds that list to ready row controls: `{ rows = [{ label, button, group }], select }`, 1 to
  32 rows of control paths, `button`, `group` and `select` optional (UIS-035A, Q-2408). A list so bound needs the
  rows' controls instead of its list node. Rows are shown so far for `resurrection` `List_item`, `warp_list`
  `list_warps` and `friends` `List_Friends` and `List_Blocked` (`hud::ROW_LISTS`); rows for another list binding are
  refused by name, and a binding that is not a list is refused. New `hud::ListRows`, `hud::ListRow`,
  `hud::list_rows`, `hud::ROW_LISTS`, `hud::MAX_LIST_ROWS`, `ui_bindings::list_bindings` and
  `ui_bindings::hud::row_list_controls`.
- Profile API 3.0: `nqp.viewer.sections` in `profile/ui/quests_party.toml` (optional, default unset): `{ needs,
  rewards }`, each `{ heading, groups, per_group }` (1 to 16 group paths, `per_group` 1 to 8), the quest viewer's
  requirements and rewards in stacked sections of their own (NQP-044A, Q-2409). The sections' headings, groups and
  entry controls are required instead of the shared `group_N` rows. New `ui_bindings::foundation::ViewerSections`,
  `ViewerSection`, `viewer_sections`, `VIEWER_NEED_CONTROLS` and `VIEWER_REWARD_CONTROLS`.
- Profile API 3.0: in `profile/hud.toml`, `taskbar.rules` (at most 64 `{ control, left, right, top, bottom, centre }`,
  each edge `{ to, edge, offset = 0 }` with `to` a control path or `"viewport"`), `taskbar.states` (at most 8
  `{ name, show = [], inert = [] }`), `taskbar.exp_bars` (default `["progress_exp"]`), `taskbar.exp_texts` (default
  `["str_exp"]`) and `taskbar.hit` (default `[]`): a task bar made of parts, its states and the controls that take
  the mouse (HUD-031A, Q-2400). `taskbar.buttons` takes the actions `taskbar_state` (arg a state's name) and
  `taskbar_control` (arg a control path); no other action table takes them. New `hud::Action::TaskbarState`,
  `hud::Action::TaskbarControl`, `TaskbarRule`, `RulePlace`, `RuleEdge`, `TaskbarStateRow`. Defaults keep the
  stretched bar.
- Profile API 3.0: `iwn.services.<key>.run` (`{ frames, group, cover }`, `frames` 1 to 64 control paths, `group` and
  `cover` optional control paths; absent by default) in `profile/ui/items.toml`: one run of frames that a perform reply
  plays for a success and a failure alike, in place of the covers and frame rows (IWN-089A, Q-2414). New
  `ServiceRun` and field `Service::run`, so code building `Service` with a struct literal must set it. The run's
  controls bind as optional controls of the service's window.
- Profile API 3.0: `fam.model_area` (`{ familiar_state, familiar_items }` each an area's control path, default `{}`)
  in `profile/ui/companions.toml`: the area of a familiar page in which the own familiar's model stands (FAM-032A,
  Q-2416). A named area is a required binding of its page, and `img_familiar` is then optional on the state page.
  New `familiar_profile::model_area` and `familiar_profile::MODEL_PAGES`.
- Profile API 3.0: `nqp.npc_names` (`{ <window>: <text control> }`, at most 32, default `{}`) in
  `profile/ui/quests_party.toml`: the text of each window that shows the name of the NPC that opened it (NQP-020A,
  Q-2420). Each value must be a control path.
- Profile API 3.0: `wkc.report.votes` (`"rows"` or `"selected"`, default `"rows"`) in `profile/wkc.toml`: with
  `"selected"`, `text_agree0` and `text_opposite0` show the selected report's votes, and `report_check` binds only
  `text_user{n}` for its rows (WKC-081A, Q-2421).
- `cloak_palette` binds `edit_r`, `edit_g`, `edit_b` (entries) and `apply` (a button) as optional controls: a colour
  by numbers (WKC-108A, Q-2422).
- Profile API 3.0: `friends.count_text` (a string ID, unset by default) in `profile/social.toml`: the count of
  friends, with `{count}` and `{max}`, written into the friends page's `str_num`, which binds as an optional control
  while the text is set (CSC-110A, Q-2424).
- Profile API 3.0: `hud.target.frame` (`{ frames, object, npc, monster, unranked, king, players, plain_zones, mark,
  bars, cover, cover_for }`, unset by default) in `profile/hud.toml`: the target bar's frames by what is selected,
  a bar control for each, the rank mark's area and a cover (HUD-052A, Q-2433). Set, it binds the frames, bars and
  cover and makes `pro_target` optional. New `hud::TargetFrame`, `TargetPlayerFrame`, `TargetFrameBar`,
  `TargetKind` and `hud::target_frame`. Declare the client table `target_frames` (`template` u32 key, `frame` u8, at
  most 65,536 rows).
- Profile API 3.0: `info.groups` (`{ name, strings }`, default `[]`) and `info.tabs` (at most 8 `{ button, groups =
  [] }`, default `[]`) in `profile/hud.toml`: the information box's line groups and tabs (HUD-109, Q-2401). New
  `InfoGroup`, `InfoTab`, `SYSTEM_GROUP`.
- Profile API 3.0: `chat.buttons` (at most 16 `{ control, action, arg, show_when }`, default `[]`) binds further chat
  window buttons with the task bar's actions, `none` included (HUD-108A, Q-2405); `chat.follow` and `info.follow`
  rules take `right_offset` (px, default 0) added to the right edge with `right` (HUD-108, Q-2406): new field
  `FollowRule::right_offset`, so code building `FollowRule` with a struct literal must set it; `taskbar.notices`
  (at most 8 control paths, default `["str_usernotice"]`) lists the ticker's regions (HUD-035, Q-2407).

- Profile API 3.0: `fam.bar.start_layout` (u8, 0–1, default 0), `fam.bar.start_dock` (`above`, `below`, `left` or
  `right`, optional, default unset: undocked), `fam.bar.layout_sides` (at most 2 lists of distinct sides, default
  `[]`: every side for each layout) and `fam.bar.turn_with_hotkeys` (bool, default false), all in
  `profile/ui/companions.toml` `[fam.bar]`: the familiar bar's layout and dock without a saved row, the hotkey-bar
  sides each layout docks to, and whether a docked bar turns when the hotkey bar changes its layout (FAM-051,
  Q-2246).
- Profile API 3.0: `familiars.entity_name` (enum `record` or `template`, default `record`;
  `profile/world/companions.toml` `[familiars]`), the name a familiar's `EntitySpawn` carries: the record's name,
  or with `template` none, so the client shows its template's name. The familiar's window keeps the record's
  name (FMS-030, FMS-150, Q-2243).
- Profile API 3.0: the `quests` table's `giver` entries gain `list_order` (u32, nullable) and `text` (string ID,
  nullable). A quest sorts in an NPC's list by the `list_order` of its first giver entry for that NPC that fits the
  character, else by the quest's own (Q-2200); the list's greeting is the first listed quest's first fitting entry's
  `text`, else another listed quest's, else the template's `quest_text` (Q-2201) (NQS-005). A profile that restates
  the `quests` schema may add the fields (TBL-011).
- Profile API 3.0: `nqp.reset.money_text` (string, MSG format, default `{money:int}`; `profile/ui/quests_party.toml`
  `[nqp.reset]`), the format of the price both reset bills show in `string_gold`, with the price as `{money}`; the
  default draws it ungrouped (NQP-031, SKC-018, Q-2199). `iwn.money_text` no longer formats it.
- Profile API 3.0: `clans.symbol.cost_line` (optional string ID, `profile/social.toml` `[clans]`), the line a
  symbol registration's `ok` result prints with the fee it reports as `{amount}` when that is above 0 (CSC-084,
  Q-2176).
- Profile API 3.0: the engine columns of `zones` gain `guard_npc_targets` (enum `other_nation` or `nation_zero`,
  default `other_nation`) and `guard_players` (bool, default true), read by the server only: per zone, a guard's NPC
  candidates are only NPCs of nation 0 with `nation_zero`, and guards take no player candidates when
  `guard_players` is false (WLD-062, ZON-010, Q-2087). A profile that restates the `zones` schema must add both
  columns (TBL-011).
- Profile API 3.0: `war.start_last_winner` (u8, 0–255, default 0; `profile/war.toml` `[war]`), the realm's last war
  winner, a nation ID or 0 for none, while no war has finished in the world (SES-011, Q-2066).
  `server::WAR_START_LAST_WINNER` names it.
- Profile API 3.0: HUD command actions (`hud.cmd.list`, `hud.taskbar.buttons`, `hlp.subbar.buttons`) gain `input`,
  whose `arg` names an INP-030 action (for example `auto_attack`, `next_view`); the client runs it as one press of
  that action's key, behind the action's own gate. A missing or unknown action name is refused when the profile
  loads (HUD-118, Q-2057). New `hud::Action::Input`. Task-bar `show_when` accepts `running`, `walking`,
  `party_invite_shown` and `party_button_shown` (HLP-020, Q-2057).
- Profile API 3.0: an `iwn.area_kinds` row's `count_offset` also takes the string `"none"`: the row's cells have no
  count string, never draw or write a count, and need no count text (IWN-002, Q-2059). `items_ui::AreaKind::count_offset`
  is now `Option<i32>` (`None` for `"none"`; an absent field is still `Some(0)`).
- Profile API 3.0: `iwn.status.titles` rows gain `show` (bool, default false), and their `tooltip` and `colour`
  become optional. A `show` row recolours nothing: its control is drawn only while `when` holds and is hidden
  otherwise, tooltip included; a row without `tooltip` shows none (IWN-032, Q-2056). `items_ui::Title::colour` is
  now `Option<u32>`.
- Profile API 3.0: the engine columns of `items` gain `server_durability` (u32, nullable, no default; ITM-010,
  Q-2024), after `durability_max`: the durability the server gives a new instance, which may exceed the maximum;
  null gives `durability_max`. An instance's durability may reach the larger of the two (ISV-012); `durability_max`
  stays the maximum that tooltips show, repair restores and wear measures. A profile that restates the `items`
  schema must add the column (TBL-011). The shared rule `repair_price` now returns a signed exact integer
  (−(2^53 − 1) to 2^53 − 1), negative when the durability exceeds the maximum, and `tooltip_extra`'s
  `ctx.repair_price` is signed to match (ISV-140, IWN-057, Q-2025).
  Adding an engine column is a major change (TBL-011, Q-126): 2.x profiles no longer load, and profiles state
  `profile_api = "3.0"`.
- Profile API 3.0: `iwn.services.<key>` gains `confirm_at` (`screen` or `window`, default `screen`) and
  `confirm_layout_nation` (u8, optional, default the player's nation). With `window` the service's `confirm` box is the
  window's own: drawn from that nation's message-box layout, centred on the service window and moving with it, its
  entry left as the layout authors it (IWN-088, Q-2021). New `items_ui::ConfirmAt`.
- Profile API 3.0: `hotkeys.slot_tooltip` (`none`, the default, or `name_description`) and
  `hotkeys.slot_tooltip_colour` (u32, default 0xFF8080FF). With `name_description` every filled skill slot of the
  hotkey bar, an item's use-skill included, carries the UIS-040 tooltip `[name] description` in that colour, as
  well as its name text (SKC-032, Q-2022).

- Profile API 2.3: `blc.tips.effect` (a HUD-004 text effect, default `none`) draws the level and quest tips' title
  and lines with that effect, for example `outline` for contrast over bright scenes (BLC-033, Q-2020).

- Profile API 2.2: `tooltip.lines` rows gain `extras` (bool, default false). Such a row adds no line and marks where
  the sealed character's and the familiar's tooltip rows go; without one they follow every row (IWN-051, Q-2019).
  Number formats such as `ixc.seal.progress_format` also take `{value:W.N}`, padded to W characters (STR-010).

- Profile API 2.1: the `hud.chat.follow` and `hud.info.follow` rules gain `left` (bool, default false). With it the
  control's left edge also becomes the followed control's left edge, its right staying (HUD-108, Q-2018).

- Declare `nqp.viewer.dialogue_close` (bool, default false): a viewer dialogue of one choice also shows
  `group_bottom/btn_close`, which closes as `btn_hide` (NQP-044, Q-1939).

- The engine columns of `npc_combat` gain `quest_portrait` (u32, default 0 = none; NQS-005, Q-1938): the portrait sent
  with the NPC's quest list (`NpcQuestList.portrait`, NQP-027). A profile that restates the `npc_combat` schema must add
  the column (TBL-011).

- Declare `iwn.money_lines` in `profile/ui/items.toml` (IWN-097, Q-1932): `reasons` (a list of at most 16
  `InventoryUpdate` reason names, `items_ui::INVENTORY_REASONS`, default `[]`), `gain_colour` and `loss_colour` (u32,
  default 0xFFFFFFFF), and the optional strings `items.money.gained` and `items.money.lost` (`{amount}`). New
  `Options::money_line_reasons`, `Settings::money_line_gain_colour` and `Settings::money_line_loss_colour`.

- The engine columns of `items` and `item_variants` gain `effect_plug_left` (nullable asset, kind `effect`, a
  `.csfxplug`; ITM-081, Q-1878): the effect plug an item uses instead of `effect_plug` while worn in a slot that is or
  covers the left hand. The item table checks refuse a value that is not a `.csfxplug`, as for `effect_plug`. A
  profile that restates the `items` or `item_variants` schema must add the column (TBL-011).

- Load warnings are values (ENG-164). New: `LoadWarning` (`file`, `at`, `message`; it displays as the line a load
  prints), `Profile::warnings` and `collect_warnings(|| ...)`, which runs a closure with every profile load it makes on
  the calling thread handing its warnings back instead of printing them. `Profile::load` and
  `Profile::load_with_rule_exports` outside it print each warning to standard error as before, with the same text
  (`tables/quests.cstbl row 7: quest has no step 1`).

- Declare `entities.quest_state_bits = [{ bit, quest, status }]` (default `[]`, at most 16 rows, `bit` 16–31, `quest` u32, `status` a quest status name as `quests.offer_requires.status` takes it: `available`, `active`, `ready`, `done`): a player's entity state bit held while the player's record of `quest` has `status`. Loading refuses a bit used by two rows (NQS-070, MSG-010, Q-1667, Q-1669).
- `clans.title_symbols` rows may name `state_bit` (0–31, an MSG-010 entity state bit) in place of `title`; a row names exactly one of them (CSC-012, Q-1667).
- Declare `move.stall_allowance` (seconds, 0 to 10, default 2): the most server time a stalled tick may count toward one move (WLD-010, Q-1668).
- `mch.stall.browse_failures` rows take `text = ""` like `mch.stall.refusals` and `.add_failures`; in all three lists a non-empty `text` must be a string ID (2J, Q-1620).
- Declare `iwn.trade.asking_colour` (u32, default 0xFFFFFFFF) and the optional string `items.trade.asking` (`{self}`, `{other}`), printed on sending `TradeAsk` (IWN-081, Q-1621).

- `iwn.status.warnings` rows gain the optional `box` flag (default false): the warning opens an OK message box instead of printing a line (IWN-033, Q-1600).

- Add `ItemProfile::load_with_rule_exports` to load structured item options and validate rule exports (ARCH-055, issue #12).

- Resolve front-end string references against the default language's compiled namespace assets (STR-004, STR-005, Q-290).

- Load the front-end, controls, and settings profile files. Register creation and form tables, validate camera paths, and expose the player settings schema (GST-012/013, GST-083, GST-110–113, GST-180–182, GST-190, INP-031/072/160–162, SET-001/005/006/040/041).
- Store audio profile defaults under `audio.defaults.*` to distinguish them from player settings. Existing top-level keys in `profile/audio.toml` still load.

- Register localization and player-text limits, the blocked-name word table, and the optional font role file with profile API 1.0 (STR-004, STR-020, STR-030, STR-031).

- Add registrar hooks for UI, fonts, front end, controls and settings (ARCH-040, TBL-010, SET-041).
- Register UI defaults and validate the optional `profile/ui/windows.toml` descriptor (LAY-040, LAY-041, UIS).
- Register `ui.text.wrap` with `plain` as the default and `carry` as an opt-in (UIS-033, Q-319).

### Profile API 2.0

- The engine columns of `items` gain `carry_weight` (u32, nullable, no default; ITM-010, Q-2009), after `weight`: the
  weight the server counts toward carried weight (ISV-020); null counts `weight`, which stays the weight tooltips show
  and the client checks. Adding a column to an engine table is a major profile-API change (TBL-011, Q-126), so
  `PROFILE_API` goes from 1.28 to 2.0: an engine at 2.0 refuses profiles that target 1.x and package manifests whose
  `profile_api` is 1, and packages built before it must be rebuilt. A profile that restates the `items` schema must add
  the column (TBL-011). `ApiVersion`'s documentation now lists a column added to an engine table under the major
  version.

### Profile API 1.28

- Declare `client.window_icon` in `profile/client.toml`, an optional texture asset ID (unset by default): the window icon, RGBA, square, each side at most 256 px. Unset means no icon. `engine::window::load_icon` decodes and checks it; the decoder shared with hardware cursors is `engine::cursors::decode_rgba` (PLAT-013, Q-1567).

### Profile API 1.27

- Declare the nullable NPC template column `reach_radius` (f32, m, 0–100, no default): the radius players' strikes measure to (WLD-080), sent as `EntitySpawn.reach_radius`. When null, `body_radius` is used (SVD-001, Q-1561).

### Profile API 1.26

- `iwn.money_text` and `iwn.weight_text` are string IDs (STR-002), not literal templates. They default to the built-in strings `items.money_text` (`{money:int:grouped}`) and `items.weight_text` (`{weight} / {capacity}`). The named string is looked up in the player's language, then the default language, then the built-in English text, and is formatted as before (IWN-008, Q-1556).

### Profile API 1.25

- `items.worn_out`, `items.broken` and `items.expired` take the placeholder `{item}`, which the client already supplies (IWN-100, engine#57).
- Declare `wkc.cloak.grade`, an optional string with argument `{grade}` that wraps CSC-014's grade line in the cloak shop's `text_grade`. When unset, the bare line shows (WKC-109, WKC-110, Q-1550).

### Profile API 1.24

- Add `place = { scaled = { fonts = false } }` in `profile/ui/windows.toml` to stretch windows from their design size to the viewport, with optional font scaling (LAY-041, Q-1537).
- Declare `hotkeys.shared_slots` and `hotkeys.window.frame_over_slots`, both defaulting to false (INP-034, SKC-032, Q-1538).
- Declare `entities.own_swing` (`on_result` by default, or `predicted`) to time own swings using the server's attack interval (ENT-060, Q-1539).
- Declare `controls.chase_after_swing` (false by default) to wait for the own swing interval before turning and chasing (INP-085, Q-1541).

### Profile API 1.23

- Replace `blc.tips.font` with `blc.tips.role` and interpret level-tip sizes in points (BLC-033).
- Declare party and familiar text effects and use the drop shadow for hotkey counts (NQP-060, FAM-130, SKC-032).
- Declare name visibility, character-pass world text, report style and banner line gap settings (HUD-014, HUD-070, HUD-081, HUD-139).
- Declare the unknown markup and shadowed multiline text switches (UIS-033, UIS-063).
- Add `entities.shadow.lod_max`, `mask_frame`, `large_raster`, `angle_rule`, `fold_keep`, `mask_fill`
  and `pass` (ENT-114, ENT-130). Old profiles use the existing shadow modes.
- Add `cull.shape_sphere_scale` to select the axis scale for the shape frustum sphere (MESH-045).

### Profile API 1.22

- Declare `preview.npcs` in `profile/world/item_extras.toml` to open the merchant preview for listed NPC templates (MAP-854, Q-988).
- Apply `iwn.area_kinds` overrides per window, preserving defaults for windows with no applicable row (IWN-002, Q-988, MAP-783).

### Profile API 1.21

- Expose ordered `{ control }` records in `menu_allowed`'s `menu.choices` (MCS-081).
- Declare optional `bag_free` (u16) on character and player views (WLD-110).

### Profile API 1.20

- Declare the server-role `profile/world/helper.toml` file and its `helper_world` value group (PKG-034).
- Declare the town return switches, cooldown, zone lists and minimum HP percentage (HLS-001).
- Declare the town point records and ordered fallback sources (HLS-002).
- Declare the recommendation cooldown (HLS-010).

### Profile API 1.19

- `fam.lines.<name>`, `fam.texts.<name>` and `fam.stance_lines.<stance>` accept a `{ text, colour }` record (u32 ARGB) besides the string ID; `colour` overrides the default colour (FAM-024, FAM-130, Q-976).
- Declare `profile/ui/companions.toml` (PKG-034).
- Declare `fam.windows.<w>.ids` (FAM-001).
- Declare `fam.windows.<w>.search` (FAM-001).
- Declare `fam.tooltip.rows` (FAM-011).
- Declare `fam.tooltip.progress_format` (FAM-011).
- Declare `fam.tooltip.satiety_format` (FAM-011).
- Declare `fam.tooltip.name` (FAM-011).
- Declare `fam.tooltip.level` (FAM-011).
- Declare `fam.tooltip.progress` (FAM-011).
- Declare `fam.tooltip.satiety` (FAM-011).
- Declare `fam.entity.owner_line` (FAM-020).
- Declare `fam.gone_lines.<reason>` (FAM-023).
- Declare `fam.lines.hp_lost` (FAM-024).
- Declare `fam.lines.hp_gained` (FAM-024).
- Declare `fam.lines.mp_spent` (FAM-024).
- Declare `fam.lines.mp_gained` (FAM-024).
- Declare `fam.lines.hit` (FAM-024).
- Declare `fam.lines.healed` (FAM-024).
- Declare `fam.lines.experience` (FAM-024).
- Declare `fam.lines.experience_lost` (FAM-024).
- Declare `fam.lines.<name>.enabled` (FAM-024).
- Declare `fam.lines.colour` (FAM-024).
- Declare `fam.lines.lost_colour` (FAM-024).
- Declare `fam.lines.gained_colour` (FAM-024).
- Declare `fam.texts.none` (FAM-030).
- Declare `fam.window.blocked_by` (FAM-030).
- Declare `fam.window.close_only_by` (FAM-030).
- Declare `fam.window.closes` (FAM-030).
- Declare `fam.window.page_offset` (FAM-031).
- Declare `fam.vitals.value` (FAM-032).
- Declare `fam.lines.fed` (FAM-034).
- Declare `fam.skills.per_page` (FAM-035).
- Declare `fam.skills.locked_icon` (FAM-035).
- Declare `fam.skills.auto` (FAM-035).
- Declare `fam.skills.no_auto` (FAM-035).
- Declare `skills.tooltip.no_mp` (FAM-035).
- Declare `skills.tooltip.mp` (FAM-035).
- Declare `skills.tooltip.level` (FAM-035).
- Declare `fam.bar.slots` (FAM-050).
- Declare `fam.texts.not_familiar_skill` (FAM-050).
- Declare `fam.bar.snap` (FAM-051).
- Declare `fam.skills.aim_at_target` (FAM-052).
- Declare `fam.bar.flash` (FAM-053).
- Declare `fam.bar.auto_interval` (FAM-053).
- Declare `fam.bar.stance_cycle` (FAM-054).
- Declare `fam.bar.keys` (FAM-055).
- Declare `fam.stance_lines.<stance>` (FAM-056).
- Declare `fam.stance_colour` (FAM-056).
- Declare `fam.quiet_reasons` (FAM-056).
- Declare `fam.codes.<code>` (FAM-056).
- Declare `fam.box_codes` (FAM-056).
- Declare `fam.vitals.anchor` (FAM-060).
- Declare `fam.vitals.delay` (FAM-060).
- Declare `fam.vitals.rate` (FAM-060).
- Declare `fam.vitals.satiety` (FAM-060).
- Declare `fam.vitals.status_size` (FAM-061).
- Declare `fam.hp_low` (FAM-062).
- Declare `fam.commands.roles` (FAM-070).
- Declare `fam.commands.only_without_familiar` (FAM-070).
- Declare `fam.commands.show_values` (FAM-070).
- Declare `fam.commands.mode` (FAM-070).
- Declare `fam.commands.list` (FAM-070).
- Declare `fam.stance_names.<stance>` (FAM-070).
- Declare `fam.speech.timeout` (FAM-090).
- Declare `fam.helper.events` (FAM-090).
- Declare `fam.balloon.offset` (FAM-091).
- Declare `fam.balloon.time` (FAM-091).
- Declare `fam.balloon.fade` (FAM-091).
- Declare `fam.idle_time` (FAM-093).
- Declare `fam.percent_format` (FAM-130).
- Declare `fam.commands.dismiss` (FAM-130).
- Bind `fam.tooltip.name` with built-in English text (FAM-132).
- Bind `fam.tooltip.level` with built-in English text (FAM-132).
- Bind `fam.tooltip.progress` with built-in English text (FAM-132).
- Bind `fam.tooltip.satiety` with built-in English text (FAM-132).
- Bind `fam.lines.hp_lost` with built-in English text (FAM-132).
- Bind `fam.lines.hp_gained` with built-in English text (FAM-132).
- Bind `fam.lines.mp_spent` with built-in English text (FAM-132).
- Bind `fam.lines.mp_gained` with built-in English text (FAM-132).
- Bind `fam.lines.hit` with built-in English text (FAM-132).
- Bind `fam.lines.healed` with built-in English text (FAM-132).
- Bind `fam.lines.experience` with built-in English text (FAM-132).
- Bind `fam.lines.experience_lost` with built-in English text (FAM-132).
- Bind `fam.texts.none` with built-in English text (FAM-132).
- Bind `fam.lines.fed` with built-in English text (FAM-132).
- Bind `fam.skills.auto` with built-in English text (FAM-132).
- Bind `fam.skills.no_auto` with built-in English text (FAM-132).
- Bind `skills.tooltip.no_mp` with built-in English text (FAM-132).
- Bind `skills.tooltip.mp` with built-in English text (FAM-132).
- Bind `skills.tooltip.level` with built-in English text (FAM-132).
- Bind `fam.texts.not_familiar_skill` with built-in English text (FAM-132).
- Bind `fam.stance_lines.assist` with built-in English text (FAM-132).
- Bind `fam.stance_lines.protect` with built-in English text (FAM-132).
- Bind `fam.stance_lines.loot` with built-in English text (FAM-132).
- Bind `fam.stance_lines.hide` with built-in English text (FAM-132).
- Bind `fam.stance_lines.guard` with built-in English text (FAM-132).
- Bind `fam.stance_lines.hold` with built-in English text (FAM-132).
- Bind `fam.stance_lines.watch` with built-in English text (FAM-132).
- Bind `fam.stance_lines.formation` with built-in English text (FAM-132).
- Bind `fam.stance_lines.rest` with built-in English text (FAM-132).
- Bind `fam.codes.ok` with built-in English text (FAM-132).
- Bind `fam.codes.none` with built-in English text (FAM-132).
- Bind `fam.codes.limit` with built-in English text (FAM-132).
- Bind `fam.codes.too_far` with built-in English text (FAM-132).
- Bind `fam.codes.not_allowed` with built-in English text (FAM-132).
- Bind `fam.codes.stance` with built-in English text (FAM-132).
- Bind `fam.codes.no_supply` with built-in English text (FAM-132).
- Bind `fam.codes.dead` with built-in English text (FAM-132).
- Bind `fam.codes.busy` with built-in English text (FAM-132).
- Bind `fam.codes.hungry` with built-in English text (FAM-132).
- Bind `fam.codes.no_target` with built-in English text (FAM-132).
- Bind `fam.codes.other` with built-in English text (FAM-132).
- Bind `fam.stance_names.assist` with built-in English text (FAM-132).
- Bind `fam.stance_names.protect` with built-in English text (FAM-132).
- Bind `fam.stance_names.loot` with built-in English text (FAM-132).
- Bind `fam.stance_names.hide` with built-in English text (FAM-132).
- Bind `fam.stance_names.guard` with built-in English text (FAM-132).
- Bind `fam.stance_names.hold` with built-in English text (FAM-132).
- Bind `fam.stance_names.watch` with built-in English text (FAM-132).
- Bind `fam.stance_names.formation` with built-in English text (FAM-132).
- Bind `fam.stance_names.rest` with built-in English text (FAM-132).
- Bind `fam.stance_names.unknown` with built-in English text (FAM-132).
- Bind `fam.commands.mode` with built-in English text (FAM-132).
- Bind `fam.commands.dismiss` with built-in English text (FAM-132).

### Profile API 1.18

- Bound u64 TOML profile values to non-negative signed 64-bit integers (PKG-034, Q-975).

- Move server-only item-extras keys to `profile/world/item_extras.toml` with package role `server` (PKG-034, IXS-080, Q-975).

- Move server-only stalls keys to `profile/world/stalls.toml` with package role `server` (PKG-034, MCS-110, Q-975).

- Declare `stall.enabled` (MCS-110).
- Declare `stall.places` (MCS-110).
- Declare `stall.title_max` (MCS-110).
- Declare `stall.price_max` (MCS-110).
- Declare `stall.forbidden_zones` (MCS-110).
- Declare `stall.spacing` (MCS-110).
- Declare `stall.move_tolerance` (MCS-110).
- Declare `stall.close_when_empty` (MCS-110).
- Declare `stall.setup_timeout` (MCS-110).
- Declare `stall.range` (MCS-110).
- Declare `stall.browsers_max` (MCS-110).
- Declare `stall.advert_scope` (MCS-110).
- Declare `stall.styles` (MCS-110).
- Declare `mall.enabled` (MCS-110).
- Declare `mall.balance_max` (MCS-110).
- Declare `mall.deliver` (MCS-110).
- Declare `mall.play_points` (MCS-110).
- Declare `mall.play_minutes` (MCS-110).
- Declare `mall.play_daily_max` (MCS-110).
- Declare `mall.log_days` (MCS-110).
- Declare `form_choice.timeout` (IXS-080).
- Declare `showcase.delay` (IXS-080).
- Declare `char_seal.enabled` (IXS-080).
- Declare `char_seal.seal_items` (IXS-080).
- Declare `char_seal.sealed_items` (IXS-080).
- Declare `char_seal.result` (IXS-080).
- Declare `char_seal.result_state` (IXS-080).
- Declare `char_seal.cost` (IXS-080).
- Declare `char_seal.min_level` (IXS-080).
- Declare `char_seal.code_service` (IXS-080).
- Declare `fortune.enabled` (IXS-080).
- Declare `fortune.cards` (IXS-080).
- Declare `fortune.per_day` (IXS-080).
- Declare `fortune.timeout` (IXS-080).
- Declare `fortune.cast_on_end` (IXS-080).
- Declare `mch.notice_colour` (MCH-080).
- Declare `mch.stall.notice_colour` (MCH-080).
- Declare `mch.stall.blocked_by` (MCH-080).
- Declare `mch.stall.silent_codes` (MCH-080).
- Declare `mch.stall.refusals` (MCH-080).
- Declare `mch.stall.price_digits` (MCH-080).
- Declare `mch.stall.add_failures` (MCH-080).
- Declare `mch.stall.browse_failures` (MCH-080).
- Declare `mch.stall.refused_windows` (MCH-080).
- Declare `mch.stall.advert_interval` (MCH-080).
- Declare `mch.stall.styles` (MCH-080).
- Declare `mch.stall.board_range` (MCH-080).
- Declare `mch.stall.board_when` (MCH-080).
- Declare `mch.stall.board_raise` (MCH-080).
- Declare `mch.stall.plate` (MCH-080).
- Declare `mch.stall.browse_idle` (MCH-080).
- Declare `mch.mall.blocked_by` (MCH-080).
- Declare `mch.mall.confirm` (MCH-080).
- Declare `mch.mall.box_codes` (MCH-080).
- Declare `mch.mall.deliver_bag` (MCH-080).
- Declare `ixc.form.empty_groups` (IXC-080).
- Declare `ixc.form.group_text` (IXC-080).
- Declare `ixc.form.group_colour` (IXC-080).
- Declare `ixc.form.group_colour_low` (IXC-080).
- Declare `ixc.form.row_colour` (IXC-080).
- Declare `ixc.form.focus_colour` (IXC-080).
- Declare `ixc.form.focus_margin` (IXC-080).
- Declare `ixc.form.in_form_text` (IXC-080).
- Declare `ixc.form.level_text` (IXC-080).
- Declare `ixc.form.confirm` (IXC-080).
- Declare `ixc.preview.tab_layout` (IXC-080).
- Declare `ixc.preview.tabs` (IXC-080).
- Declare `ixc.preview.tab_marker` (IXC-080).
- Declare `ixc.preview.subtab_label_controls` (IXC-080).
- Declare `ixc.preview.page_format` (IXC-080).
- Declare `ixc.preview.start_angle` (IXC-080).
- Declare `ixc.preview.turn_speed` (IXC-080).
- Declare `ixc.preview.height` (IXC-080).
- Declare `ixc.preview.light` (IXC-080).
- Declare `ixc.preview.store_action` (IXC-080).
- Declare `ixc.showcase.name_controls` (IXC-080).
- Declare `ixc.showcase.fade_in` (IXC-080).
- Declare `ixc.showcase.hold` (IXC-080).
- Declare `ixc.showcase.fade_out` (IXC-080).
- Declare `ixc.seal.intro` (IXC-080).
- Declare `ixc.seal.money_format` (IXC-080).
- Declare `ixc.seal.refused_states` (IXC-080).
- Declare `ixc.seal.confirm_seal` (IXC-080).
- Declare `ixc.seal.confirm_unseal` (IXC-080).
- Declare `ixc.seal.slot_format` (IXC-080).
- Declare `ixc.seal.slot_empty` (IXC-080).
- Declare `ixc.seal.code_max` (IXC-080).
- Declare `ixc.seal.code_cancellable` (IXC-080).
- Declare `ixc.seal.code_missing` (IXC-080).
- Declare `ixc.seal.no_slot` (IXC-080).
- Declare `ixc.seal.sealed` (IXC-080).
- Declare `ixc.seal.released` (IXC-080).
- Declare `ixc.seal.seal_failed` (IXC-080).
- Declare `ixc.seal.release_failed` (IXC-080).
- Declare `ixc.seal.info_failed` (IXC-080).
- Declare `ixc.seal.ok_colour` (IXC-080).
- Declare `ixc.seal.error_colour` (IXC-080).
- Declare `ixc.seal.sound` (IXC-080).
- Declare `ixc.seal.tooltip.rows` (IXC-080).
- Declare `ixc.seal.progress_format` (IXC-080).
- Declare `ixc.seal.tooltip.replace` (IXC-080).
- Declare `ixc.seal.info_interval` (IXC-080).
- Declare `ixc.seal.info.strings` (IXC-080).
- Declare `ixc.seal.info.page_labels` (IXC-080).
- Declare `ixc.fortune.greeting` (IXC-080).
- Declare `ixc.fortune.rate` (IXC-080).
- Declare `ixc.fortune.fade_strings.pick` (IXC-080).
- Declare `ixc.fortune.fade_strings.card` (IXC-080).
- Declare `ixc.fortune.fade_strings.result` (IXC-080).
- Declare `ixc.fortune.pick_offset` (IXC-080).
- Declare `ixc.fortune.light` (IXC-080).
- Declare `ixc.fortune.loops` (IXC-080).
- Declare `ixc.fortune.cycle` (IXC-080).
- Declare `ixc.fortune.final` (IXC-080).
- Declare `ixc.fortune.final_hold` (IXC-080).
- Declare `ixc.fortune.escape` (IXC-080).
- Declare `mch.windows.<window>.ids` (MCH-080).
- Declare `mch.windows.<window>.search` (MCH-080).
- Declare `mch.cells.<window>` (MCH-080).
- Declare `ixc.windows.<window>.ids` (IXC-080).
- Declare `ixc.windows.<window>.search` (IXC-080).
- Declare `ixc.cells.<window>` (IXC-080).
- Declare the `mall_offers` table (MCS-051).
- Declare the `preview_items` table (IXC-022).
- Declare the `fortunes` table (IXS-010).
- Declare the `fortune_weights` table (IXS-010).
- Declare the `fortune_cards` table (IXS-010).
- Declare the `items.trade.block.on` string binding (MCH-010).
- Declare the `items.trade.block.off` string binding (MCH-010).
- Declare the `items.stall.cannot` string binding (MCH-080).
- Declare the `items.stall.full` string binding (MCH-022).
- Declare the `items.stall.count_prompt` string binding (MCH-022).
- Declare the `items.stall.price_prompt` string binding (MCH-080).
- Declare the `items.stall.confirm_price` string binding (MCH-022).
- Declare the `items.stall.confirm_buy` string binding (MCH-042).
- Declare the `items.stall.quit_confirm` string binding (MCH-080).
- Declare the `items.stall.opened` string binding (MCH-025).
- Declare the `items.stall.closed` string binding (MCH-025).
- Declare the `items.stall.advert_location` string binding (MCH-026).
- Declare the `items.stall.bought` string binding (MCH-042).
- Declare the `items.stall.sold` string binding (MCH-044).
- Declare the `items.mall.balance` string binding (MCH-051).
- Declare the `items.mall.confirm` string binding (MCH-052).
- Declare the `items.mall.bought` string binding (MCH-052).
- Declare the `ixc.form.group` string binding (IXC-011).
- Declare the `ixc.form.in_form` string binding (IXC-080).
- Declare the `ixc.form.too_low` string binding (IXC-080).
- Declare the `ixc.form.confirm_text` string binding (IXC-080).
- Declare the `ixc.preview.all` string binding (IXC-080).
- Declare the `ixc.preview.page` string binding (IXC-022).
- Declare the `ixc.seal.intro_text` string binding (IXC-080).
- Declare the `ixc.seal.money` string binding (IXC-042).
- Declare the `ixc.seal.confirm_seal_text` string binding (IXC-080).
- Declare the `ixc.seal.confirm_unseal_text` string binding (IXC-080).
- Declare the `ixc.seal.slot` string binding (IXC-044).
- Declare the `ixc.seal.empty` string binding (IXC-080).
- Declare the `ixc.seal.text.code_missing` string binding (IXC-080).
- Declare the `ixc.seal.text.no_slot` string binding (IXC-080).
- Declare the `ixc.seal.text.sealed` string binding (IXC-080).
- Declare the `ixc.seal.text.released` string binding (IXC-080).
- Declare the `ixc.seal.text.seal_failed` string binding (IXC-080).
- Declare the `ixc.seal.text.release_failed` string binding (IXC-080).
- Declare the `ixc.seal.text.info_failed` string binding (IXC-080).
- Declare the `ixc.fortune.greeting_text` string binding (IXC-060).

### Profile API 1.17

- Declare the shared `companion_kinds` table and validate its NPC template and familiar item back-reference. Require 1–16 explicit stances and resolve a null summon stance to the first accepted stance (FMS-001, Q-974).
- Validate that item kind references resolve in `companion_kinds` (FMS-002).
- Validate accepted and initial stances against the companion role (FMS-040).
- Validate summon effects against guard rows in `companion_kinds` and register `guards.limit` (FMS-110).
- Register shared familiar slot and loot supply keys in `profile/companions.toml` and the server keys in `profile/world/companions.toml` (FMS-150, Q-974).
- Declare `familiar_experience_next` and `familiar_loot_wanted` (FMS-140).
- Declare `stall_allowed`, `stall_item_allowed`, `stall_style`, `stall_board`, `stall_fee`, `stall_buy_allowed`, `menu_allowed` and `mall_open_allowed`. Pass `stall_board` one optional item instance, count and price record per stall place (MCS-100, Q-974).
- Declare `form_choice_allowed`, `item_gained`, `seal_code_check`, `seal_allowed`, `unseal_allowed` and `fortune_draw` (IXS-070).
- Declare English defaults for the server familiar and guard bindings (FAM-132).
- Register `familiars.none_worn` (FMS-020).
- Register `familiars.none` and `familiars.not_familiar_skill` (FMS-052).
- Register `familiars.loot_too_far` (FMS-081).
- Register `familiars.limit` and `familiars.cannot_hatch` (FMS-100).
- Register `familiars.name_invalid` and `familiars.name_taken` (FMS-101).
- Register the mall purchase refusal IDs `items.mall.limit` and `items.mall.no_points` (MCS-061).
- Register the mall storage delivery detail `items.mall.to_storage` (MCS-062).
- Register `items.form.too_low` and `items.form.in_form` (IXS-003).
- Register `items.fortune.used` (IXS-011).
- Register `items.seal.nation` (IXS-043).
- Register `items.seal.leader`, `items.seal.office` and `items.seal.level` (IXS-044).

### Profile API 1.16

- Add the HUD command action `wkc.ruler`. It matches the command row's `word` string ID against `wkc.ruler.commands` (WKC-096, engine issue #44).
- Register `wkc.ruler.exp_rates_text`, `wkc.ruler.coin_rates_text`, `wkc.ruler.same_weather` and `wkc.ruler.clear_only` for local ruler-command validation (WKC-096, WKC-120).
- Register optional `wkc.siege.fee_prompt` for the `request:set_fee` entry box (WKC-105, Q-973).
- Register optional `wkc.siege.fee_changed` for the confirmed fee, formatted with digit grouping (WKC-105, Q-973).

### Profile API 1.15

- Register the `wkc.arena.leave` HUD command (WKC-075) and optional duel text bindings (WKC-070, WKC-071, WKC-120).

### Profile API 1.14

- `iwn.status.warnings` rows gain the optional `zone_rule_not` flag, which keeps a warning silent in zones whose current hostility row is in `wkc.zone_rule_not` (WKC-030).
- Add the `npc_menus` choice action `party_board`, which opens the party board on the client like HUD-118's `server` `board` command (ISV-060, Q-970).

### Profile API 1.13

- Declare map-vote page views (WKC-086, engine issue #44).
  Profiles targeting 1.13 or later must give each map-vote page a distinct named view.
  Profiles targeting 1.12 or earlier can still omit it.
- Register `clans.no_clan`, `clans.member_count` (CSC-021).
- Register `clans.remove_confirm` (CSC-023).
- Register `clans.create.prompt`, `clans.create.taken`, `clans.create.confirm`, `clans.create.in_clan`, `clans.create.cost_line` (CSC-030 to CSC-032).
- Register `clans.invite.question` (CSC-035).
- Register `clans.leave.confirm`, `clans.leave.chief_confirm`, `clans.disband.confirm` (CSC-036).
- Register `clans.event.online`, `clans.event.offline`, `clans.event.joined`, `clans.event.left`, `clans.event.removed`, `clans.event.removed_self`, `clans.event.duty`, `clans.event.chief`, `clans.event.disbanded`, `clans.event.notice`, `clans.event.tier`, `clans.event.points_used`, `clans.event.symbol` (CSC-037).
- Register `clans.points.too_low_text`, `clans.points.too_high_text` (CSC-041).
- Register `clans.points.method_text.auto`, `clans.points.method_text.free` (CSC-042).
- Register `clans.transfer.info`, `clans.transfer.none` (CSC-045).
- Register `alliances.invite.question` (CSC-051).
- Register `clans.war.war.question`, `clans.war.battle.question`, `clans.war.war.waiting`, `clans.war.battle.waiting` (CSC-056).
- Register `mail.date_text`, `mail.history_date_text`, `mail.notice_subject`, `mail.reply_subject` (CSC-132 to CSC-134).
- Register `rooms.count_text`, `rooms.event.joined`, `rooms.event.left`, `rooms.event.kicked`, `rooms.event.password_set`, `rooms.event.password_cleared`, `rooms.spam_text`, `rooms.owner_only`, `rooms.too_far`, `rooms.no_move`, `rooms.no_zone` (CSC-150 to CSC-154).
- Register `wkc.arena.kind.clan`, `wkc.arena.kind.single`, `wkc.arena.state.waiting`, `wkc.arena.state.playing`, `wkc.arena.visit`, `wkc.arena.password_prompt` (WKC-072).
- Register `wkc.arena.not_manager` (WKC-075).
- Register `wkc.arena.count_prompt` (WKC-076).
- Register `wkc.report.prompt`, `wkc.report.empty`, `wkc.report.too_long`, `wkc.question.prompt` (WKC-080).
- Register `wkc.question.asked`, `wkc.question.answered`, `wkc.question.no_answer`, `wkc.question.detained`, `wkc.question.remaining` (WKC-082).
- Register `wkc.election.no_ruler` (WKC-091).
- Register `wkc.election.nominate_text`, `wkc.election.no_schedule`, `wkc.election.enter_name`, `wkc.election.bad_name` (WKC-093).
- Register `wkc.election.no_clan` (WKC-094).
- Register `wkc.treasury.amount`, `wkc.treasury.have_item`, `wkc.treasury.check` (WKC-097).
- Register `wkc.introduction.default`, `wkc.introduction.too_long`, `wkc.introduction.saved`, `wkc.introduction.failed` (WKC-099).
- Register `wkc.siege.dates`, `wkc.siege.dates_none`, `wkc.siege.cancel_confirm`, `wkc.siege.no_nation` (WKC-101).
- Register `wkc.siege.applicants_text`, `wkc.siege.chosen_text`, `wkc.siege.fee_text` (WKC-102).
- Register `wkc.siege.no_tax`, `wkc.siege.collect_text` (WKC-104).
- Register `wkc.cloak.confirm` (WKC-108 and WKC-110).

### Profile API 1.12

- Register shared `item_props`, `item_states` and `currencies` tables (ISV-015, ISV-016, ISV-023).
  Profiles with their own declarations for these tables must migrate to the engine schemas and recompile.
- Register `social.gates.friend_remove` (2F §13) and the `enter_window` choice of `rooms.title_centre` (2F §16).

### Profile API 1.11

- Use zero-based category indices in `hud.cmd.list` (HUD-117, HLP-041, spec#123). Convert old category string IDs to ordered `hud.cmd.categories` rows and use their indices in command rows. The category table and notice line gap also load from the HUD profile file.
- Allow typed window bindings to use explicit root paths and disable individual controls. Add service result areas and prompts, the trade money icon reference, and active status tab controls (HUD-002, IWN-015, IWN-030, IWN-089, SKC-100).

### Profile API 1.10

- Declare the C6 client quest, social, war, helper and board profile keys and tables
  (NQP-013, NQP-024, NQP-040, NQP-052/053, NQP-090, CSC-170, WKC-020, WKC-041,
  WKC-130, HLP-030, HLP-060, HLP-067, BLC-030, BLC-040, BLC-050, issue #18).

### Profile API 1.9

- Declare quest, clan and war tables, profile keys and rule signatures (NQS-140, CSS-150, WAR-120, issue #18).

### Profile API 1.8

- Register `inventory_areas`, `item_services`, `npc_menus` and `form_choices` as shared tables.
  Validate inventory places, menu arguments and service records, and cache table conditions at profile
  load (ISV-010, ISV-060, ISV-080, ISV-081, IXS-001, TBL-022).

### Profile API 1.6

- Register the WLD-110 character, entity and realm war views, and WLD-111's optional attacker HP loss.
- Register shared move and item-condition checks, candidate equip slot IDs, shared death snapshots,
  tagged loot owners, pickup membership and listing currency (ITM-040, ISV-031, ISV-140).
- Register item and skill tooltip context and named arguments, client skill inputs, and server skill
  inputs for repeat policy, overtime RNG, resurrection and home warp (IWN-051, SKC-016/040/101,
  SKS-054/056/061/062/110, WAR-121).

### Profile API 1.5

- Register skill and status tables, profile settings, and rule signatures (SKS-001–010, SKS-110, SKS-120).
- `hit_chance` and `damage` take action kind `skill`, whose action number is the skill ID (WLD-111, SKS-052, Q-800).
- Register the six SVD-005 server item tables, the ISV-150 values in `profile/items.toml`,
  and the ISV-140 rule signatures and defaults.

### Profile API 1.4

- Load client item-window settings, styles, control ID maps and search paths from
  `profile/ui/items.toml`. Expose typed item settings and IWN-100 string descriptors, and require
  the marked English strings for profiles that supply the file (IWN-001, IWN-002, IWN-100).
- Expose the ISV-081 condition parser and evaluator. Cache compiled item-window conditions at profile load.

### Profile API 1.3

- Register the M6 world and combat keys and server rule signatures through `warp_allowed`
  (WLD-033, WLD-050–099, WLD-110, WLD-111, WLD-120). Expose result-shape checks for `npc_action`
  and `warp_allowed`.
- `respawn_redirect` and WLD-111's later fields: `damage.defence_wear_amount`, `death_penalty`'s `cause`,
  `respawn_vitals.protect_seconds`. Optional outputs default to `RuleDefault::Absent`.
- `time.start`, the world clock's first date and hour (NQS-110), checked against `time.month_max` and
  `time.day_max`.
- `respawn.sources` names are distinct (WLD-120, Q-374).

### Profile API 1.2

- Register HUD values, window roles, HUD string IDs and placeholders, the NPC shout table, and the HUD's
  skill icon column. Expose typed chat, notice, minimap and other HUD settings (HUD-001–199).
- Register the client entity settings and validate `profile/entities/bindings.toml`. Expose typed bindings,
  entity settings, LOD tables, and shared NPC and emote action numbers (ENT-050–059, ENT-130–132, CHR-051,
  WLD-022, WLD-073).
- Support optional values, nested lists, checked maps and alternative types in profile entries.

### Profile API 1.1

- Add character lifecycle, start placement, combat logout, movement validation, interest and chat declarations (SES-013, SES-015, CHA-003, CHA-004, CHA-011, WLD-002, WLD-010–013, WLD-040, WLD-120). The existing `move.report_interval` also serves the server (INP-095).
- Register the `stats` table and optional `creation_stat_limits` table. Check stat names, row limits and references, and apply allocation bounds alongside `creation.points` (CHA-007, CHA-010, GST-110, GST-112).
- Expose serde rule signatures and fallback data for `derive_stats` and client-side `weapon_visuals`. The profile loader can verify names exported by the rule sandbox and refuses unknown and duplicate bindings (ARCH-051, ARCH-054, ARCH-055, WLD-111, FXR-086, ITM-080).

### Environment profile declarations

Added the game clock and weather entries in `engine::environment` (ENV-001 to ENV-005 and ENV-072).
See `docs/world/environment.md`.

### Profile API 1.0: profile schema, loader and table extension

First version of the profile format and the `cs_profile` API, documented in `docs/formats/profile.md`.

- Profile API version `major.minor`, current `PROFILE_API` = 1.0. Profiles of the engine's major version and a
  minor version not newer than the engine's load; others are refused with both versions named (ARCH-043). The
  package manifest's integer `profile_api` is the major version (`ApiVersion::check_package_major`).
- Layout: manifest `profile/profile.toml` (`name`, `version`, `profile_api`, `[parts]` with `values`, `tables`
  and the reserved `rules`); value files `profile/<group>.toml`; table schema files
  `profile/tables/<name>.schema.toml`; reserved `profile/rules/`. Unknown keys and files are errors.
- `ProfileSchema` registry of constants, switches and bindings: dotted names, types `bool`, `int`, `float`,
  `string`, `enum`, asset ID, `duration` and `list`, each with its range, a neutral default and a description;
  `Registrar` functions for engine crates; `ProfileSchema::dump` (ARCH-040, ARCH-042). No entries registered.
- `Profile::load` through the `ProfileSource` trait (`FolderSource`, `MemorySource`): strict checks with every
  problem naming the file and key (ARCH-040); unset entries take their defaults, and a manifest-only profile
  loads with every default (ARCH-041). `Profile::defaults` for running without a profile.
- `EngineTables` (engine table declarations, `TableRegistrar`) and `EffectiveTables`: a profile may add tables
  and add columns to engine tables, but not remove an engine column or change its type, key or nullability
  (TBL-010, TBL-011); effective schema hashes, and `EffectiveTables::open`/`open_from` refuse compiled tables
  built with another schema (TBL-012). No engine tables declared.

### Terrain and water settings

Registered the query and water animation defaults from spec 16. `TerrainSettings` and
`WaterSettings` resolve the engine profile values for the CPU queries and simulation.

### Profile API 1.7

- Register the SKC-100 client skill and hotkey keys and three window control maps. Register the SKC-090
  string descriptors and require `skills.class.offer` in the default language for complete client
  profiles targeting 1.7 and supplying `profile/skills.toml` (SKC-001, SKC-002, SKC-090, SKC-100).
