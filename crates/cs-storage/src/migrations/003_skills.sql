-- Use the signed INTEGER's bits to store the full u64 loss.
ALTER TABLE characters ADD COLUMN last_death_loss INTEGER NOT NULL DEFAULT 0;
ALTER TABLE characters ADD COLUMN last_killer_player INTEGER NOT NULL DEFAULT 0
    CHECK (last_killer_player IN (0, 1));

CREATE TABLE skill_points (
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    page INTEGER NOT NULL CHECK (page BETWEEN 1 AND 15),
    points INTEGER NOT NULL CHECK (points BETWEEN 0 AND 65535),
    PRIMARY KEY (character, page)
) WITHOUT ROWID;

CREATE TABLE statuses (
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    status INTEGER NOT NULL CHECK (status BETWEEN 1 AND 1023),
    skill INTEGER CHECK (skill BETWEEN 0 AND 4294967295),
    item INTEGER CHECK (item BETWEEN 0 AND 4294967295),
    beneficial INTEGER NOT NULL CHECK (beneficial IN (0, 1)),
    remaining_ms INTEGER CHECK (remaining_ms BETWEEN 0 AND 604800000),
    end_utc INTEGER,
    mods BLOB NOT NULL,
    form INTEGER CHECK (form BETWEEN 0 AND 4294967295),
    source_name TEXT,
    extended INTEGER NOT NULL CHECK (extended IN (0, 1)),
    CHECK (remaining_ms IS NULL OR end_utc IS NULL),
    PRIMARY KEY (character, ordinal)
) WITHOUT ROWID;

CREATE TABLE cooldowns (
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    ordinal INTEGER NOT NULL,
    kind INTEGER NOT NULL CHECK (kind IN (0, 1)),
    id INTEGER NOT NULL CHECK (id BETWEEN 0 AND 4294967295 AND (kind = 0 OR id BETWEEN 1 AND 65535)),
    end_utc INTEGER NOT NULL,
    PRIMARY KEY (character, ordinal),
    UNIQUE (character, kind, id)
) WITHOUT ROWID;
