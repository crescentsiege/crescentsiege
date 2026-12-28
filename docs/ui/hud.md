# World HUD

The world HUD uses the M4 window registry, hit testing, progress controls and message boxes. Layouts come from
`profile/ui/windows.toml`. Behaviour settings and control mappings come from `profile/hud.toml`. Localize HUD
text in the profile's HUD string namespace.

## Windows and controls

The client selects the registry layouts for the local player's nation. On entry the HP bar, task bar, hotkeys,
chat and information windows are shown when their layouts exist. The minimap and other on-demand windows
start hidden. The front runtime handles the exit menu and message boxes. Whisper layouts are available as
templates for per-partner instances.

HUD-002 searches the direct children of each group in profile order. ID remaps apply to group and control
IDs. The task bar searches its selected variant when handling input and lays out both variants when resizing.
Missing windows and controls appear in the HUD binding diagnostics. Layout-authored hidden flags are kept for
controls whose behaviour is still pending, following Q-344.

The task bar uses its registry's vertical placement. The HP bar starts with the layout root's region
and switches to the HP area on the first minimap visibility change. When the location group returns, its
height is added to the area. The attached minimap follows HP-bar moves. The minimap can be shown only in a
zone with a map asset. The notice and target windows use their HUD-specific placement when shown.

A task bar made of parts sets `taskbar.rules` (HUD-031A). The rules then replace the stretch: they run in list order
whenever the bar is placed or the viewport changes, and each moves or stretches one control against another control or
the viewport. With `taskbar.states` set, the variants and `btn_change` are not used: the first state holds on
entering the world, `taskbar_state` buttons enter a state or go back one step, and `taskbar_control` buttons show or
hide a panel. `taskbar.exp_bars` and `taskbar.exp_texts` name every experience control, and `taskbar.hit` limits the
bar's mouse area to its shown parts, so a click between them reaches the world. A registry anchor with `to` places
a window against one control of the window it follows (LAY-040). `taskbar.notices` lists the ticker's regions: it runs
in the first one shown and stands still while none is (HUD-035).

`chat.buttons` gives further chat window buttons the task bar's actions; `none` keeps a button drawn that does
nothing (HUD-108A). A follow rule's `right_offset` moves the right edge it takes (HUD-108). `info.groups` and
`info.tabs` sort information lines by the string they were made from, each group with its own scrollback, and show
the chosen tab's groups (HUD-109).

## Session updates

`EnterWorld` seeds the HUD. `SelfStats` and `Respawn` update HP and MP through M4 progress controls. The
status refresh hook sets them immediately. The HUD uses the local session's entity ID to identify local
events and known player names for sourced damage lines. It leaves the session inbox available to the world.
System information lines follow the profile's `system` channel, using chat when the information layout is
missing.

Local level changes update the level and XP and publish a status and skill refresh event. Level increases
start the configured blink and publish a helper event. Level and bonus effects use the world effect runtime
and follow the subject's position. In the headless harness, the same events can be inspected before
presentation. Background alerts request platform attention and use the UI audio path for profile sound IDs.

Task-bar buttons can change posture or gait, send emotes, open and toggle registry windows and issue
localized commands. Delayed actions run from the client clock and discard pending clicks on a zone change.
Confirmation uses the M4 Yes/No box. Recognized commands for services whose session requests are still
pending resolve the optional unavailable string if the profile defines it.

### Zone hostility

WKC-060 uses the current zone's authored rules until a `ZoneRules` update arrives. Each update
for the active zone replaces those rules. `EnterWorld` and `ZoneChange` restore the authored
fallback. A null hostility ID selects the WAR-006 built-in row. Chat uses the effective
`talk_other_nations` flag (WKC-061).

WAR-006 evaluates the first event area at the local player's position with a `hostility_areas`
row, in file order (ZON-062). If the target is anywhere in an area with that code, the area
row's policies and `friendly_npc_types` apply. Otherwise the row's `outside` setting decides
whether to fall back to the zone. Q-967 makes an NPC or monster with `attackable = false` friendly
under every policy, including shared service NPCs of nation 0.

Targeting, basic attacks, NPC interaction and skills use this evaluation. Plate and minimap colour
rules can match the `hostile` mark alongside the nation-based HUD relations. The `opponent`
override has a lookup hook pending client tracking of `ClanRelations` (CSC-010).

Run `cargo test -p cs-client --test world_session hostility::` for the client cases of T-WAR-02
and T-WKC-05, including the shared merchant's right-press interaction (INP-065).

## Chat and information

`hud.chat.channels` selects the send prefix, receive filters, colour and destination of each channel.
The client displays accepted sends when the server echoes them. The session server decides the
audience and range. Chat and information each keep a separate scrollback. The output wraps an entry
to two font cells, cuts the remainder and follows the newest row until scrolled. Tabs filter the chat
output. The filter panel can disable a channel for receiving and sending. The party channel's button
stays enabled outside a party and selects the channel, but a line typed in it is sent only in a party. The whisper toggle updates
`social.block_whispers` and sends the corresponding session request. `profile/blocks.toml` can
set `hide_chat = false` to display messages from names on the account block list.

Enter focuses the chat entry with the selected prefix, then submits and clears it. The entry releases
focus on the following frame. M4 handles clipboard input, composition and the UTF-8 byte limit.
Up and Down walk the configured input history. Right-click a named line while typing to fill the
whisper prefix and recipient. The `chat_insert_target` binding inserts a selected player's name.
`controls.chat_escape_closes` enables clearing and closing the entry with Escape.

The option button cycles the profile's views and remains available when the output is hidden.
Fading views age lines from arrival. The resize handle changes the top and outer edge in view 0.
The opposite lower corner stays fixed; the controls in `hud.chat.stretch` grow and the others keep their offsets
from that corner. `hud.chat.follow` and `hud.info.follow` then place controls from another control's edge, in list
order: each `{ control, to, edge, offset, keep_height, left }` puts the control's top on `to`'s `edge` (`"top"` or
`"bottom"`) plus `offset` px. With `keep_height` the control moves with its children; without it only its own top
moves and its children stay. With `left` the control's own left edge also moves to `to`'s left edge, its right and
its children staying; rows drawn in an output control use its rectangle after the rules. The rules run at the first layout and after every resize; a rule naming a control the
layout lacks is skipped with one warning. Move, size and lock are saved in `state.windows`, while
views and enable switches use the corresponding `interface.*` settings. A saved chat or information position
of exactly x = 0, y = 0 means the default place the registry gives, with the saved size and the same fixed corner
(Q-1773); other windows keep (0, 0) as a real place.

The chat filter matches Unicode case-folded words, ignoring spaces between letters. It masks the
original characters, preserving spaces. The client applies newline replacement, aliases and garbling
in receive order. Notice kinds with a chat or information destination use the same scrollback.
NPC shouts enter the configured channel when the NPC spawns and on each configured interval while alive.

Slash commands resolve localized words from `hud.cmd.list`. The client executes world and window
actions through the HUD dispatcher. GM templates use the current zone, target, arguments and the
profile's displayed coordinate sign. The world port has requests for chat, whisper blocking, posture,
emotes and GM commands. Later party, trade, clan and other service commands display
`hud.cmd.unavailable` when the profile supplies it. Whisper output uses the main chat window
until per-partner windows are available.

## Headless acceptance

`cs-testdata::hud` supplies the layouts, profile, strings and tables. Run
`cargo test -p cs-client --test hud_core` for T-HUD-01, T-HUD-02, T-HUD-04, T-HUD-07 to T-HUD-09,
T-HUD-13 to T-HUD-18 and T-HUD-21. Run `cargo test -p cs-client --lib t_hud_1` for notice timing
and minimap geometry, and `cargo test -p cs-render --test ui_render t_hud_15` for the synthetic GPU
minimap draw.

## World labels

Plates and balloons follow the current entity models. A sitting character uses the sampled root
height when the sitting action resolves to a clip and the model has a skeleton. Hostile characters
with the hidden bit and dead characters lose their labels. The world text pass clips at the camera's
near and far planes and draws from farthest to nearest without depth testing. It measures distance
from the camera eye to the entity position and draws the smaller entity ID first at equal distances.
World fonts, plate gaps and wrap widths follow `ui.scale`. World text shares the glyph atlas with
the windows and appears before them.

Each plate stacks its lines upward from its character's projected head with the configured
gap. Two characters can project to the same screen position and their plates can overlap
(HUD-014, HUD-071, HUD-072).

Name plates load and unload using three-dimensional distance from the local player. A second
camera-distance test applies the zone's player name distance and the profile's NPC distance.
Profile relation rules set name colours, looks can set `name_always`, and ranked marks can
remove the player distance limit in zones that enable it. NPC titles come from the template.
NPC and monster names carried as dotted string IDs resolve through the client string catalog
in the selected language, with the standard default-language and `[id]` fallbacks. Literal
names are displayed as sent. Player names continue to follow the alias rules (HUD-076).
GM information shows the entity ID and the NPC's flag byte (HUD-073, Q-1774). No message sets
that flag, so it shows 0 for every NPC; titles and other type rules still use the NPC's type.
The names action applies to other characters' name lines. Speech balloons remain eligible while names are off.

A chat line with a known nearby speaker in `ChatReceive.from_id` can replace that speaker's balloon.
The rendered line's UTF-8 byte length determines its lifetime. The configured width wraps at
character boundaries with the shared font metrics. NPCs and monsters with a shout for their template
type shout at each spawn and every interval while they remain spawned and alive.

The HUD reports misses and hits by the local player, retains the vital lines from `SelfStats`,
and prints cancelled logout countdowns in chat. `interface.damage_numbers` gates floating
numbers. Both modes anchor to the subject's current position plus height. Text numbers rise and
fade on the client clock. Effects-mode numbers use the profile's digit IDs and columns with a
camera-relative horizontal offset. A damaging block shows a number and counts as a hit. A self-hit
shows one taken number. Despawn or hiding removes text immediately and stops digit effects through
their normal shutdown.

Run `cargo test -p cs-client --test hud_core world_text` for the scripted world cases of T-HUD-07
through T-HUD-09. Run `cargo test -p cs-render --test world_text_gpu` for the synthetic font
and layout checks.
## Target bar and marker

The bar shows the living selection's name, level when the layout binds it, and HP. It is centred under
the top notice when that window is visible and at the top of the viewport otherwise. Name colours use
the target relation and optional level-difference bands. Objects with a matching profile row show a
localized name and a full bar.

The client requests HP when the selection changes and at the independently timed polling interval.
The first valid reply sets HP immediately. Later replies and enabled HP percentage events move the fill
at the configured rate. The information window receives healing lines and, in `target_hp` damage mode,
damage lines from the signed change.

With `hud.target.frame` the bar shows one of several frame controls (HUD-052A, Q-2433). A zone object
takes `object`. A template listed in the client table `target_frames` takes that row's frame, and any
other monster or NPC takes `monster` or `npc`. A player takes `object` in a plain zone, `king` when
their title is the ruler's, the first `players` row holding their rank mark, or else `unranked`. The
first `bars` row matching the frame and the kind takes the hp value and speed, the other rows'
controls and `pro_target` are hidden, and `cover` shows for the kinds in `cover_for`. A ranked
player's mark texture is drawn at its own size at the top left of the frame's `mark` area. The frame
is chosen again as the rank mark, title or zone changes. Without the key, `pro_target` alone is used.

The world renderer draws the optional profile shape at the selected entity or object's position.
The selected character's size class sets the marker scale. For a four-vertex ground ring, HUD-060
samples at the shape offsets multiplied by the vertical scale, as amended in Q-342. A class can
sample just the centre instead. Authored geometry is available as the fallback outside the ground query.

Run `cargo test -p cs-client --test world_session t_hud_05` for the scripted target bar and
`cargo test -p cs-render t_hud_06` for scale, slope sampling and the off-screen synthetic marker.

## Notices and banners

The HUD resolves `Notice` by `hud.notices`, with `system` as the fallback kind. Notice kinds choose a top
notice, centre scroller, task-bar ticker, banner, chat, information, or OK box. Sender formatting and word
filtering follow the notice kind and its channel. Literal notice text is displayed verbatim, with line breaks
flattened for single-line displays. A `SystemMessage` banner uses the same `system` kind.

Top notices use a bounded, priority-ordered queue. Each pass holds or scrolls according to the queue and the
measured text width. The window fades on first arrival and after the queue empties. Text is clipped to its
region, and the layout's end caps draw over it. Centre and ticker messages replace the previous message and
restart their scroll. Arrival and zone-area banners replace the current banner and use the authored fade
times. The zone can start the arrival timer at the transition or at the first world frame.

## Minimap

The minimap reads the texture from the zones table and the bounds from the loaded zone asset. It starts
hidden. `hud.minimap` and the maximize and minimize buttons change visibility, and the global-map button
toggles the world-map window. A zone change keeps a visible map open where the destination has a texture.
Zoom resets to the first matching class override or to the profile default. Zoom buttons act on press and
repeat at the profile interval while held.

The window draws the map and its background at the per-character `interface.minimap_alpha` setting.
Entity dots use the profile's name relations and minimap colour rules. The opaque heading arrow draws
between ordinary and `on_top` dots. The zoom, global-map, and alpha controls draw over the markers. Both
the map and the HP bar use the zone label and the HUD coordinate format.

## Death and respawn

On local death the HUD reports a known NPC or monster killer subject to the profile's line interval,
closes windows configured to hide on movement, and raises the death alert. The M6 OK prompt ignores Enter
and Escape. Clicking OK sends a single respawn request. Combat and movement requests stay blocked while
dead, and allowed session actions such as chat, GM commands, logout and return to character selection remain
available.

The server decides experience loss, placement, vitals and protection. `Respawn` closes the death prompt,
clears the target, applies the authoritative vitals and triggers the configured respawn effect and helper
event. A nation-bound effect uses nation minus one as the entry index. Zero and out-of-range nations use
the first entry.

The resurrection item list awaits inventory and skill data. Out-of-view party dots await party position
messages, and warp-list-only arrival banners await the warp-list transition marker.
