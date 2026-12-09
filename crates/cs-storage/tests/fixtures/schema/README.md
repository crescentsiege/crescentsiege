# Released schema fixtures

Each `release-N.sql` is a text `sqlite3 .dump` of a realm database written by released server N. Two tests rebuild a fresh database file from every `*.sql` here and upgrade it to the current schema:

- `crates/cs-storage/tests/schema_fixtures.rs` runs the current migrations as `cs-server migrate` does, then opens the file as `cs-server run` does. It checks that every table keeps its rows, that every value the release stored is unchanged, and that `PRAGMA integrity_check` and `foreign_key_check` are clean. A column that a later migration adds to an existing table fails the test until it is listed in `ADDED_COLUMNS` with how its value is derived. Renames go in `RENAMED_TABLES` and `RENAMED_COLUMNS`.
- `crates/cs-server/tests/unit_server/upgrade.rs` starts the current server in process on the upgraded file. It logs in as characters of the fixture, enters the world, and checks their inventory, money, clan duty and skill page points. Then each character walks a step, logs out, and the test checks the saved position and points. Its `PLAYERS` table holds each fixture's characters and the passwords the fixture kept; for an account whose password was not kept, the test first sets one as `cs-server account password` does.

When a new release ships, add its dump here as `release-N.sql` and its characters to `PLAYERS`. Nothing else changes.

## release-1.sql

- **Commit:** `327a483e0`, schema version 20.
- **Content:** the synthetic test package with the additions in `crates/cs-server/tests/unit_server/upgrade_content.rs`. It has three nations, a race for each, two classes, starting equipment, a stackable potion, an expiring lantern, the social settings and one war on zone 1. The upgrade test loads the same content, so every item, class and zone the rows name exists. The three skill pages there (1 and 2 for class 1, 3 for class 2) were added after release 1 was made; see "Ashen's and Fern's skill points" below.
- **How it was made:** `make_schema_fixture.rs`, beside this file, built at `327a483e0` as its header says. That release's own `cs-server` binary ran the realm on loopback:
  - `migrate` created the database.
  - `account create` and `set-gm` added six accounts, each with a password generated for this fixture.
  - Two `run`s served bots of that release's `cs-bot` over TLS.
  - With the server stopped, `character rename` and `account ban` ran.

  Between the two runs, while the server was stopped, the release's own storage writers added the items, storage, skill points, quest records, war standing and the event state the protocol reaches only with more content. They are the same writers its server calls.
- **The dump:** `sqlite3 realm.sqlite .dump`, with `PRAGMA user_version=20;` added before the final `COMMIT`. `.dump` does not write the user version, and the server refuses a database whose user version disagrees with `schema_migrations`.
- **Passwords:** the dump holds only the Argon2id hashes the release stored (19 MiB, one pass). The generated passwords of the two accounts the test plays are in `upgrade.rs`. The other accounts' passwords were not kept.

What it holds:

| Area | Rows |
|---|---|
| accounts | Warden (GM level 3), Ashfall, Fernhill, Birchway, Cedarly, Exile (banned with a reason); all with a last login and address |
| characters | seven, in nations 1, 2 and 3 and classes 1 and 2, levels 2 to 30, with money, positions (see "Positions" below), and one renamed (Ashling to Ashlyn, with its name hold and name change) |
| items | starting equipment on every character, 12 potions and a lantern expiring in 2100 for Ashen, 20 potions for Fern, 5 potions and 2,500 money in Ashfall's account storage, and the item log of all of it |
| progress | skill points for Birchwood (page 1: 3) and Cedarine (page 3: 6), a quest done and one in progress, a character variable, a bind point, a world variable and a script log row for Ashen, and Ashen's war points, monthly points and title |
| social | the clan Lanterns (chief Ashen, Fern at duty 2, a notice), three friendships, one block, two letters (one with 75 money and 3 potions attached) and the daily mail counts |
| war | one war opened and ended by the GM: its instance, its result and the month row |
| settings | the stored per-character setting, `whisper_block` (on for Fern) |

What release 1 could not store, or the session did not reach:

- **Party:** release 1 keeps parties in memory only, and its schema has no party table. The session's invitation was refused by the party level rule.
- **Hotbars and client settings:** the client keeps them, so the server stores none.
- **Arena records:** release 1 stores only arena stakes held in escrow while a match runs, and none was running.
- **Not reached:** alliances, clan wars, rankings, familiars, mall purchases, sealed characters, fortunes, castles, rulers, reports and detentions. Their tables are empty here, but the upgrade test still checks their schema.
- **Ashen's and Fern's skill points:** written while the server was stopped (Ashen page 1: 4, Fern page 2: 2), then dropped when they entered the world in the second run. Release 1's content had no `skill_pages` rows, and a page without a row holds 0 (SKS-021): the server drops such points when the character enters, and the next save leaves them out. Birchwood's and Cedarine's points stayed, because those characters did not log in again. The current server does the same, so the content now has pages for every page the fixture writes, and a fixture made from it keeps them. The upgrade test plays Birchwood and Cedarine (their passwords set by the operator command) and checks that their points survive a login on the current server.

### Positions

Zone 1 is war 9's zone, and a character entering the world in a war zone with no open war is sent home before it enters (WAR-022): here, to the zone's start at (7, 7), heading 0. So:

- Ashlyn, Birchwood, Cedarine and Outcast hold where their first-run walk ended.
- Warden, Ashen and Fern were sent to the start when they entered in the second run, which replaced their first-run walks. Ashen and Fern then walked from the start; Warden did not walk in that run, so it holds the start itself.
- In the upgrade test every character enters at the start for the same reason, and the test checks that.
