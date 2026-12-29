# Item window foundation

The client registers the item windows at world entry and refreshes their control bindings when
the selected layout changes. The modules under `cs_client::items` are the entry points for
inventory, status, tooltips, durability, NPCs, storage, trade, services, hotkeys and loot.
The shared mechanisms, inventory and player trade run through the world HUD.

## Authoring controls

Use the IWN-001 window names in `profile/ui/windows.toml`. The client and the viewer's LAY-060
layout report use the same resolver. A diagnostic identifies the registry window and the missing
canonical control. When the entire layout is unavailable, the runtime lists the window with an
empty control name.

```toml
[iwn.windows.inventory]
ids = { btn_close = "close_bag", base_cos = "extra_items" }
search = ["root", "base_cos"]

[[iwn.area_kinds]]
kind = "bag_cell"
role = "inv"
area = "bag"
window = "inventory"
count_offset = 20
```

The first matching search group wins. Each group search compares direct child IDs
case-insensitively and the last duplicate child wins. Cell numbers come from a decimal ID or
trailing digits. An offset adjusts the logical cell number. A worn row can map authored cell
numbers to equipment slots and restrict which numbers it covers. Text IDs are matched by cell
number plus the count offset. When more than one text has the same number, the cell's group gets
priority. Hotkey layouts can list slot, image, name and count IDs under `hotkeys.window.layouts`;
controls of different kinds can share an ID.

## Conditions and amounts

Condition strings compile through `cs_profile::items::condition`. It accepts `&` and `|` with
`&` binding first, comparisons, membership lists, flags with `has`, and the predicates available to
each rule. An empty expression holds. A context supplies combined columns, instance values,
player values and `ctx`. It distinguishes an absent value from a known null and supplies an
explicit Boolean for bare predicates. For example, `ctx = shop_sell & flags has no_trade` checks
the tooltip or window context and a profile flag.

Item-window conditions are available from `Profile::item_conditions()` by their source string.
An invalid condition reports its profile asset and key. Item service UI rules live in
`iwn.services.<key>`. The service inputs and NPC choices come from the shared ISV-080 and ISV-060
tables. Their compound-row integration depends on engine issue #9.

Money thresholds and the trade dialog's starting amount accept nonnegative TOML integers.
A quoted decimal allows the upper half of the unsigned 64-bit range. Use an omitted key or
an empty string for a nullable scalar. Money thresholds are listed in descending order, with
the first matching colour used.

Use [the scripted world stub](../tools/world-stub.md) to supply item messages and assert the
client's requests in headless tests.

## Shared item window API

The world HUD owns one `items::core::Core` per world session. Feed it typed server messages with
`Core::observe`. Read the authoritative state through `Core::copy` or the displayed item at a
`Source` through `Core::item`. The copy includes storage, trade offers and loot alongside carried
items. Use `Copy::revision` to detect server changes and rebuild a window's staged selections.
Store only a position and the expected serial when staging a carried item.

Resolve layout controls through `items::Windows`. Each window maps its bound cells to
`core::Cell` values with a window, control, optional count label, role and source. Use
`Core::refresh_cell` before painting and `Core::draw_cell` at that window's position in the draw
order. `Data` provides condition contexts, icon painting, localized amount formatting and item
sounds. Windows with separate staged views can paint a supplied instance with `Data::draw_icon`.
Use `Core::gesture` for left- and right-button transitions. Resolve a release by walking the
visible icon windows with `core::window_at`. That window decides whether to accept the held item.
Inventory checks the ordinary UI above the world before considering a ground drop.

Allocate a sequence with `Core::sequence` and register a lock with `Core::lock` after the host
accepts the request. The lock lists the windows involved and can include an inventory move preview
and a success sound. Move checks use the current authoritative copy and a planned final worn map.
Only the inventory move path supplies a preview. A server update wins for any place it supplies,
and a failed reply or timeout discards the remaining preview. `Core::expire` returns an
`InventoryRequest` when a reply has timed out.

Open the shared entry with `Core::open_count`, supplying its owner, available amount, starting
value, item icon if present and an optional placement override. Route UI events through
`Core::count_answer`. The dialog stays open for zero, overflow or a value above the available
amount. Escape, Cancel and hiding the owner return the held icon.

The inventory uses the built-in `auto_equip_slot` and `can_move` rules while client rule scripts
are unavailable. The `ground.player_drop` and `inventory.merge_on_move` hooks read their
registered values when available and use the ISV-150 defaults otherwise. The right-click hotkey
row supplies a position and serial to the item hotkey controller. Status and hotkey controllers
can read the inventory copy and its revision after each server update.

## NPC item windows and loot

NPC menu choices use their zero-based index in the menu row, including hidden choices. A
submenu request leaves the previous menu visible until the replacement arrives. A menu, shop,
repair or storage close from the server cancels local staging and uses the item failure text.
Refused menus can show that text in an OK box through `iwn.menu.detail_box`.

Shop cells use the page and place in `ShopOpen`. A same-session refresh keeps the page, including
when the quote changes. Buying uses that exact unit price. The default sale quote uses the
combined item's price divided by four, with a minimum quote of one for positive prices. Money
and stack counts remain authoritative on the server. Only the inventory move path previews
changes to slots. Storage uses `StorageOpen.size / pages` cells per page and preserves the page
on a balance refresh. Shop and storage requests use the shared count dialog and sequence locks.

The client accepts loot contents for its current `LootOpen` selection. `LootAvailable` connects
the item entity to its corpse for world picking and presentation. Take All sends one request at
a time, starting with money and then occupied indices in increasing order. It waits for the
result and for the taken entry to disappear from the updated contents. A refusal, timeout or
close ends the sequence.

The headless world-session fixture covers T-IWN-08 and T-IWN-12. The menu fixture supplies
parallel choice columns pending the registered compound `npc_menus` table.

## Player trade

Bind the guarded `trade` action or use the HUD `server` action with argument `trade`. Both ask
the selected player. Include `trade` in `controls.blocking_windows` to block world handlers
while an invitation or trade is active. Use `iwn.trade.blocks` for window toggles to block during
the same states.

Bind the trade layout's bag and offer cells with the `inv`, `trade_own` and `trade_partner`
roles. Offer cells use the side's index from `TradeOffers`. The trade bag subtracts reserved
units by serial, and the carried-money label subtracts the current money offer. The inventory
copy receives the exchange through the server's `InventoryUpdate`.

The waiting prompt uses the message box's `cancel` control. The invitation and decision prompts
use `yes` and `no`. A server offer change clears both decisions when
`trade.change_clears_decision` is enabled. Until the typed engine #9 options are available, the
trade hooks use the ISV-150 defaults for range, offer limit and decision clearing.

## Character page

`iwn.status.tabs` binds the tab buttons to registered windows. Opening the frame selects
`status_page`. Status lines use localized templates such as `{stat.power.base}(+{stat.power.bonus})`.
The `stats` table names the stats and their optional bonus IDs. The unsuffixed placeholder adds
the base and bonus, and a value the server has yet to send is zero. Status conditions use the
class ID. The `{class}` placeholder displays the localized class label.

Both text and colour can use ordered conditions. A title's colour rule applies independently
of its hover text. Separate title tooltip lines with `|`. The raise buttons blink while the stat
selected by `stats.points_stat` has points. Each click requests one point and the buttons wait for
the matching reply. Status warnings display once per session.

## Item and repair tooltips

Each matching `tooltip.lines` row adds text from a string ID or an inline template. Use `split`
for text with `|` separators and `tail` for rows that need space after the body. `default` provides
a fallback colour. Integer masks can use a condition such as `player.title overlaps required_title`
when the profile supplies the two values. The condition holds when they share a set bit.
`tooltip.body_limit` can cap the body differently in priced and plain contexts.

A row with `extras = true` adds no line. It marks where rows added by other rules go: a sealed
character's rows (`ixc.seal.tooltip.rows`) and a familiar's rows (`fam.tooltip.rows`). Without
such a row they follow every other row.

A row with `rule = true` uses `tooltip_extra(item, ctx)`. The context supplies the window kind,
the viewer and equipment keyed by slot, the item's local position when known, and the values
supplied by that window. The worn flag identifies the viewer's actual equipped instance.
Each returned line supplies a string ID, named numeric or string arguments, ARGB colour, style
and alignment. The client resolves and formats each line in the viewer's language. The built-in
rule returns an empty list until client-side Luau runs.

Shop purchase tooltips use the unit quote in `ShopOpen`. Sale and repair use the ISV-140 default
arithmetic until the shared price projection is available to the client. The tooltip source
reads the inventory messages directly. The shared item core can provide the same
authoritative places and window data when it is integrated.

## Durability warning

Each worn slot lights the first matching part in `iwn.durability.parts` whose condition holds
and whose item's durability ratio is strictly below `iwn.durability.warn_below`. Newly lit
parts restart their image animations. The window is passive and hides when no parts are lit.

The IWN-101 release benchmark rebuilds a 40-line tooltip with the live layout and font engine.

```sh
cargo test --release -p cs-client --lib iwn_101_40_line_tooltip_rebuild -- --ignored --nocapture
```

## Item services and item hotkeys

A service projects its inputs and outcomes from the effective `item_services` row.
The role controls in `iwn.services.<key>.cells` determine where staged items appear.
A role keyed `result` supplies the result cells. If there is no such input role,
the first UI-only role supplies them, with role 0 as the final fallback. Staged
quantities are subtracted from the service's displayed bag. The inventory copy
changes through server messages. The engine #9 adapter also reads the synthetic
parallel columns used by the headless fixture.

A service with text shows `edit_name` and `str_label` once an item is staged, or
when its `text_when` rows say so. When staging shows `edit_name`, the entry takes
the text focus without a click, so a sealing password can be typed at once. The
focus is given only when the entry goes from hidden to shown, so a player who
moves the focus elsewhere keeps that choice. While the window is open, a click
elsewhere in it, `str_label` included, leaves the focus where it is (IWN-086,
Q-1893).

A service's `confirm` box is the shared message box, centred on the screen. With
`iwn.services.<key>.confirm_at = "window"` it is instead a box of the service
window's own: built from the message-box layout of nation
`confirm_layout_nation` (default: the player's), centred on the service window
and kept centred as the window moves, with its entry left as the layout authors
it. Its answers work as the shared box's do (IWN-088, Q-2021).

Playback uses elapsed time from the receipt frame. Authored frame controls run in
index order for one `iwn.service_frame` each, followed by `iwn.cover_steps` intervals
of `iwn.cover_step`. At the first cover interval both covers lose a tenth of their
height. Later intervals remove another tenth, with the geometry and texture
coordinates cropped together. Roulette displays its first draw on Start and
advances every `iwn.roulette_step`.

A service with `iwn.services.<key>.run = { frames, group, cover, fade }` plays one
run of frames for a success and a failure alike instead (IWN-089A, Q-2414). A frame
is any control, usually a group of pictures, looked up in `group` when it is set;
missing frames are skipped. The group and its frames stay hidden outside a run.
Sending shows the group and the cover; a perform reply whose outcome has an
animation shows the frames one at a time, each for one `iwn.service_frame`, then
hides everything and shows the result. There are no cover steps, so without a fade
the window's lock ends with the last frame. Any other reply hides the group at once.

With a run the whole outcome waits for its last frame (IWN-089A, Q-2544). Until
then the inputs stay in their cells under the cover, the copy cells show the bag as
it was when the request was sent (even when the reply's inventory update has already
changed it), and the result cell is empty under `img_result`. When the last frame's
time is over, on one frame, the inputs leave their cells, the result shows with its
overlay, the outcome's text prints, its sound plays and the prompt changes. Closing
the window during a run ends it: the text and the sound come at once. Without a run
the text and the sound come when the reply arrives, as before.

`fade` (0 to 20, default 0) is the number of steps N, one every
`iwn.service_frame`, in which the cover goes from clear to full and back. With 0 the
cover is full from sending and gone with the last frame, and the frames start with
the reply. With N > 0 the run's clock starts on sending (Q-2547): the first frame
shows at once with the cover clear, and after each of the next N frame times the
cover is 1/N fuller. One frame time after that the second frame shows, so the first
stands N + 1 frame times; without the reply by then, the first frame stays until it
comes and the second shows with it. When the last frame's time is over the full cover
stands alone for one more frame time; then the outcome comes, on the frame of the
first step back (1 − 1/N), and the cover clears a step each frame time. The step at
which it is clear still holds the lock; one frame time later the run is over. A reply
without an animation ends the run at once, whatever the cover shows. For example,
with a fade of 5 and 31 frames: frame 1 at 0.0 s, the cover full at 0.5 s, frame 2
at 0.6 s, frame 31 at 3.5 s, the cover alone at 3.6 s, the outcome at 3.7 s, the
cover clear at 4.1 s and the run over at 4.2 s.

The HUD hotkey window uses the slot controls in `hotkeys.window.layouts`. An
inventory right-click configured with the `hotkey` action uses the first free
authored slot on the current page and layout. Item assignments are saved under
`state.hotkeys`. The saved item number identifies the source for restoring an
item-granted skill reference without taking over saved skill slots. Both modes
are exercised through the world stub. Item-granted skills currently reach the
server through `ItemUse`, including fixed ground-aim points. The full skill cast
checks and status picker depend on the M9 skill runtime. Familiar-level checks
and result names need the authoritative familiar records from FMS-102.
