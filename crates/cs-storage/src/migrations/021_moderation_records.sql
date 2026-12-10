-- GM-010, GM-012 (Q-1700): stored mutes, the ban history, who detained a character and when,
-- closed reports, and per-character time indexes on the item log for dispute lookups.

-- A mute survives a restart and may name an offline character. `until` is UTC seconds.
CREATE TABLE mutes (
    character INTEGER PRIMARY KEY REFERENCES characters(id) ON DELETE CASCADE,
    world INTEGER NOT NULL,
    since INTEGER NOT NULL,
    until INTEGER NOT NULL,
    author TEXT NOT NULL,
    reason TEXT
);
CREATE INDEX mutes_world_until ON mutes(world, until);

-- Every ban and unban with its time, author and reason. Accounts are kept (OPS-033), so the
-- history is too. A ban stored before the history was kept has no time or author.
CREATE TABLE ban_history (
    id INTEGER PRIMARY KEY,
    account INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    action TEXT NOT NULL CHECK (action IN ('ban', 'unban')),
    time INTEGER,
    until INTEGER,
    author TEXT,
    reason TEXT
);
CREATE INDEX ban_history_account ON ban_history(account, id);
INSERT INTO ban_history(account, action, time, until, author, reason)
    SELECT id, 'ban', NULL, ban_until, NULL, ban_reason FROM accounts WHERE banned = 1 ORDER BY id;

-- Detentions made before this version have neither.
ALTER TABLE detentions ADD COLUMN since INTEGER;
ALTER TABLE detentions ADD COLUMN author TEXT;

-- A closed report leaves the open list and takes no more votes.
ALTER TABLE reports ADD COLUMN closed INTEGER;
ALTER TABLE reports ADD COLUMN closed_by TEXT;
ALTER TABLE reports ADD COLUMN close_reason TEXT;

-- A character's rows from a time read the index, never the table.
CREATE INDEX item_log_from_time ON item_log(from_character, time);
CREATE INDEX item_log_to_time ON item_log(to_character, time);
DROP INDEX item_log_from;
DROP INDEX item_log_to;
