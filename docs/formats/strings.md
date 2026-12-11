# Localized strings

## Authoring and build

Put UTF-8 TOML sources at `strings/<lang>/<namespace>.toml`. Use a lower-case
BCP 47 tag of 2 to 35 bytes and a namespace of 1 to 64 ASCII lowercase letters,
digits or underscores. The namespace must be the first segment of each ID in
the file. Dotted keys, table paths and quoted keys all form full IDs. For
example, `strings/en/ui.toml` can contain the following.

```toml
ui.menu.quit = "Quit"
"ui.menu.quit.tip" = "Return to the main menu"

[ui.hud]
welcome = "Welcome, {name}"
remaining = "{count:plural:one=# task left|other=# tasks left}"
```

IDs contain nonempty dot-separated segments of ASCII lowercase letters, digits
and underscores, up to 128 bytes in total. Each value must be a string or an
argument declaration (below). Duplicate IDs, invalid IDs and IDs outside the
namespace fail the build.
Empty translations are valid. Text preserves the source value after TOML
escape decoding, including combining marks, markup and placeholders. The build
warns about malformed placeholders and publishes the text for literal rendering.

### Argument declarations (STR-005A)

A key whose text is filled from a message's positional arguments can declare
the order of those arguments. Write the entry as a table with exactly a `text`
string and an `args` list, beside plain-string entries:

```toml
war.capture = { text = "{clan} took {objective} for {nation}", args = ["war", "objective", "nation", "side", "clan"] }

[war.result]
text = "{winner} won {war}"
args = ["war", "winner"]
```

The first positional argument then fills the first declared name, the second
the second, and so on. A key without a declaration binds its arguments in the
order its placeholders first appear in its text. A table is a declaration only
when it holds an `args` list; any other table, including one with a `text`
string or a string `args`, is still a group of IDs.

`args` lists 1 to 8 distinct names. Each name follows the placeholder rule of
the formatter: an ASCII letter or underscore first, then ASCII letters, digits,
underscores and single dots (`war.name` is a name, `1st`, `a..b` and `a b` are
not). A missing or extra key in the table, a non-string text or name, an empty
or overlong list, an invalid name and a repeated name fail the build with the
file and the string ID.

A declaration belongs to the key, not to a language, because the sender fills
the positional arguments the same way whatever language the player reads. The
default language's source declares it. A translation may repeat the
declaration only unchanged, or leave it out; either way the key binds by the
default language's declaration in every language. The build fails, naming the
file, the string ID and the language, when a translation declares a key
differently from the default language, or declares a key the default language
does not declare:

```text
strings/de/war.toml: string war.result (de): declares args ["winner", "war"], but the default language (en) declares ["war", "winner"]; a translation may only repeat the key's declaration (STR-005A)
strings/de/war.toml: string war.lost (de): declares args ["side"], but the default language (en) declares none; only the default language declares a key's args (STR-005A)
```

This holds for source tables and for compiled tables a package supplies. A
package that depends on or overlays others checks a translation only when it
holds the default language's table of the same namespace; `cs-pack release`
checks every translation against the release's default language. At run time
`Catalog::args` returns the default language's declaration for a key and never
a translation's. A key the engine declares keeps the engine's order (see
Message arguments below).

Each file's declarations are also checked against its own texts.

The build warns, once per key and placeholder, when a declared key's text uses
a placeholder the declaration lacks. The asset is still built; at run time
that placeholder has no argument and shows as text (STR-013):

```text
warning: strings/en/war.toml: string war.result (en): placeholder {loser} is not among its declared args
```

`cs-pack build` emits one `strings/<lang>/<namespace>.csstr` asset per source
file. A package may also supply the compiled file directly at its embedded
language and namespace path. Supplying both forms for the same asset is a
build error. An overlay can replace a whole namespace or add a namespace.

## Compiled strings

The package manifest records compiled strings at format version 1, as STR-005
states, and the PKG-100 file header uses magic `CSBS`, binary version 1 and
zero flags. The admitted versions come from `cs_formats::admitted::ADMITTED`,
the table the packer and every reader share (spec#60). The provisional
per-language layout (magic `CSBL`) was never released; such a file is refused
by its magic, so rebuild it.

The file contains the following sections in order, each starting on an 8-byte
boundary with zero padding. `HEAD`, `KEYS` and `TEXT` are required. `ARGS` is
optional and comes last. Numbers are little-endian. A CSB string is a `u16`
byte length followed by the UTF-8 bytes.

| Section | Contents |
| --- | --- |
| `HEAD` | Entry count `N` as `u32` (0 to 1,048,576), zero flags as `u32`, language as a CSB string and namespace as a CSB string. |
| `KEYS` | `N + 1` offsets as `u32`, followed by the concatenated ID bytes in strictly increasing byte order. |
| `TEXT` | `N + 1` offsets as `u32`, followed by the concatenated UTF-8 texts in the same order as the IDs. |
| `ARGS` | Optional (STR-005A). One record per ID, in ID order: a `u8` count of declared names (0 for none, at most 8), followed by that many names as CSB strings. |

Offsets are relative to the byte immediately after the offset array. The
first offset in each array is zero and the last is the exact length of the
concatenated bytes. Each entry spans the bytes between two successive
offsets. Key offsets strictly increase. Text offsets can repeat for empty
translations. Texts are at most 65,535 bytes and contain no NUL. The engine
limits the file to 256 MiB, subject to the configured package asset limit.
Readers validate the entire file and the path before lookup. Runtime lookup
binary-searches the stored IDs.

Writers emit `ARGS` only when at least one ID declares arguments, so a table
without declarations has exactly the bytes it had before declarations
existed. The format version and the `HEAD` flags stay 1 and 0. Readers refuse
an `ARGS` section in which no ID declares, a count above 8, names that break
the placeholder rule or repeat, and any bytes after the last record.
`CompiledTable::args(id)` returns an ID's declared names in order, or `None`.
Readers built before `ARGS` existed (engine releases before 0.1.3) refuse a
file that has one, since the format version stays 1: a package with
declarations needs engine 0.1.3 or later.

## Default language and fallback

Set `default_language` in `profile/strings.toml` and list `strings` in
`parts.values` in the profile manifest. The profile key
`strings.default_language` defaults to `en`. Language tags in the profile and
player settings compare case-insensitively. If the resolved release contains
strings, `cs-pack release` requires at least one asset for its default
language.

`cs_formats::strings::Catalog` checks the player's language, then the default
language, then produces `[the.id]`. An empty language selection uses the
default directly. The catalog logs fallback once per ID and returns the
template's language for its plural rules.

## Formatting and markup

Argument names use ASCII letters, digits and underscores, starting with a letter
or underscore. Double braces `{{` and `}}` write literal braces. Missing or
incompatible arguments leave the placeholder visible and log a warning.
Malformed fragments render as literal text.

| Form | Argument and output |
| --- | --- |
| `{name}` | Text, a number or a duration in its default display form. |
| `{n:int}`, `{n:int:grouped}` | Signed or unsigned integer with localized digits. The grouped variant also uses the locale's grouping rules. |
| `{n:float:N}` | Number rounded to exactly `N` decimal places with a localized decimal symbol. `N` ranges from 0 to 18. |
| `{d:time}` | Duration or nonnegative whole seconds. Uses CLDR's digital minutes-seconds pattern below an hour and its hours-minutes-seconds pattern from one hour. Subsecond parts are discarded. |
| `{n:plural:one=# item\|other=# items}` | CLDR cardinal category in the template's language. Categories are `zero`, `one`, `two`, `few`, `many` and required `other`. Each may appear once. A branch can include doubled braces and `#` for the localized count. The pipe is reserved as the branch separator. |

When a control enables markup, `Formatter::format_markup` returns styled
runs. Content tags are `<b>` and `</b>`, `<c=#rrggbb>` and `</c>`,
`<font color=#rrggbb>` and `</font>`, `<br>` for a line break and paragraph
tags `<p>` and `</p>` which are ignored. Closing a colour tag restores the
draw's initial colour. Unknown tags appear literally. Substitutions, including
player text, remain literal even inside styled spans. Use `Formatter::format`
for plain controls and pass unformatted player text directly to the renderer.

## Message arguments (STR-012)

A server message that names a string sends its placeholder values as a list,
by position. A value starting with `@` is a string ID the client shows in the
player's language; `@@` stands for a literal leading `@`. The client gives the
i-th value the i-th argument name the string's key declares, so a translation
may write the placeholders in any order.

A key's declaration comes from the first of these that has one:

1. The engine, for the keys below. These are the order the server sends, so
   they stand even when the package's strings declare the key differently.
2. The package's strings (STR-005A): the default language's `args` for the
   key, whatever the player's language.
3. None: the values bind by first appearance (below).

The engine declares:

- `server.shutdown_countdown`: `seconds`;
- `report.new`: `name`, `reporter`;
- a string a war's `notices` entry names: `war`, then the announcement's
  placeholders as the war specification lists them (`victory`: `winner`,
  `killed`, `lost`; `capture`: `nation`, `objective`, `count`, `clan`; and so
  on). A string an `announce` step names directly, or a notice the engine does
  not announce itself, declares `war` alone. A string two announcements with
  different arguments share has no declaration, from the engine or from the
  package.

With a declaration, a placeholder the key does not declare, or a declared name
past the values sent, stays visible and logs a warning; values past the
declaration are unused. A key with no declaration gives the values to its
placeholders in their order of first appearance in the shown text. NPC
dialogue arguments are always named `{arg0}` to `{arg7}` in wire order.

## Player text (STR-030 to STR-032)

`TextLimits` removes Unicode control characters and disallowed line
breaks, normalizes to NFC, and retains a prefix within both the UTF-8 byte limit
and the extended grapheme limit. Enabled line breaks are normalized to LF.
The `[chat]` and `[notes]` sections of `profile/strings.toml` each accept
`max_bytes`, `max_graphemes` and `allow_line_breaks`. Chat defaults to 512
bytes and graphemes without line breaks. Notes default to 4,096 bytes and
graphemes with line breaks.

The optional `[name]` section accepts `min_bytes`, `max_bytes`,
`min_graphemes`, `max_graphemes`, `chars`, `scripts`, `ascii_digits` and
`forbidden`. The default is 1 to 20 bytes and graphemes with `ascii_alnum`
characters. Set `chars = "scripts"` with a list of Unicode script names or
four-letter ISO 15924 codes to permit names in those scripts. Each name must
share one allowed script across its letters and marks. `ascii_digits` defaults
to true in this mode. `forbidden` lists individual disallowed characters.

The character name rule returns the NFC spelling of successful names.
The client runs the checks in `front.create.checks` order.

The optional `name_filter` and `chat_filter` tables each have a single
string key `word` with a 64-byte limit. Absent tables contribute no words.
The default in `profile/strings.toml` is

```toml
name_filter = { chat = true, case = "fold", uses = ["character", "clan", "room", "familiar"] }
```

The filter always reads `name_filter` and also reads `chat_filter` when
`chat` is enabled. Each word is normalized to NFC, stripped of U+0020
spaces and ignored if empty. Names are cleaned per STR-030 and stripped
of U+0020 spaces. A name is blocked if a word occurs anywhere in the
result as consecutive code points. The default `fold` uses full Unicode
case folding. `exact` uses the code points directly. Each use may appear
once. Omitted uses bypass the filter, and `character` covers creation and
renames. By default, the creation check `name_blocked` follows
`name_forbidden` and posts the `create.name_blocked` role.
