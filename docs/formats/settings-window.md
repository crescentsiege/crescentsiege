# Settings window format

The optional `profile/ui/settings.toml` binds settings and pages to windows in the
[window registry](layout.md#window-registry-lay-040-lay-041). Each `[[window]]` entry names the registry window.
Its `root` is the group containing settings page groups. An empty or omitted `root` uses the
whole window. A hosted window can name a `tab` button and use `hide` to hide the groups of
other tabs when the settings page opens.

## Pages

A window can define up to 16 pages. Each page has an `id` and a `group` path under the settings
root. The selected page's group is shown and the other page groups are hidden.

| `selector` | Behaviour |
|---|---|
| `{ button = "pages/graphics" }` | The button selects the page. The current page's toggle is checked. |
| `{ tree = "pages", entry = 0 }` | The window fills the tree in entry order with the pages' `title` strings. Entries range from 0 to 15. |
| `{ template = "menu/sample", origin = [3, 4], step = [0, 24], entry = 0, mark = "chosen" }` | A copy of the template button selects the page. Entries range from 0 to 15. |

The paths in all three selector forms are relative to the registry window's layout root,
as are `tab` and `hide`. All template selectors in a window share one template. The template stays hidden. On each show, the window inserts one copy
of the entire template subtree per template page, immediately after the template under the same
parent. A copy's top-left is `origin + entry × step` in the parent's authored pixel coordinates.
Each text control displays the page's `title` string ID using the template's text rectangle.
Captions cut at the last whole character that fits on one line (UIS-033). The window removes the
copies when its settings root is hidden.

When a hosted settings tab shares the template menu with a help topic tree, opening the tab clears
the topic rows before laying out page selectors (HLP-014).

`mark = "current"` is the default and checks the current page's copy. With `mark = "chosen"`,
all copies start unchecked and a click checks that copy. Programmatic page changes preserve
the last clicked copy.

The first showing opens the first page. `reopen = "last"` remembers the last page for the
rest of the session and is the default. With `reopen = "first"`, subsequent showings start
on the first page.

## Toggle availability

A toggle whose `on` or `off` value is unavailable displays its draft value and uses
the disabled button image. When the registry provides no cursor layout, a stored
`interface.cursor = "image"` reads as `"system"`. A toggle with `on = "system"`
and `off = "image"` then appears checked and disabled (SET-051).

## Help menu

In `profile/nqp.toml`, `[helper]` can set
`help_menu = { template = "menu/sample", origin = [3, 4], step = [0, 24] }`
and declare `tabs` entries with `tab`, `button` and `groups` (HLP-015).
Paths start at the helper layout root. Coordinates are signed 16-bit integers.
The `help_topics` client table supplies `id`, nullable `parent`, `kind` (`menu`,
`page` or `faq`), `title`, nullable `body` and `order`. Titles and bodies are
string IDs. Use the `[helper]` section of `profile/ui/screens.toml` to override
the paths for `tree_help`, `txt_help`, `edit_find` and `txt_back`.

The help tab copies the template for up to 16 parentless topics in order.
All copies start unchecked and the first topic's children are listed. Choosing a
copy checks it and opens that topic. Navigation stays within the selected topic.
Changing tabs removes the copies.

## Buff row width

A slider bound to `interface.buffs_per_row` stores the range `0` through `hud.buffs.per_row`.
The HUD interprets a stored `0` as the profile's full row width (HUD-041).
