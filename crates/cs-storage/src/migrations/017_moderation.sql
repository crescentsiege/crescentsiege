CREATE TABLE reports (
    id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (id BETWEEN 1 AND 4294967295),
    world INTEGER NOT NULL,
    target INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    reporter INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    charge TEXT NOT NULL,
    filed INTEGER NOT NULL,
    cancelled INTEGER NOT NULL DEFAULT 0,
    flag_until INTEGER
);
CREATE INDEX reports_world_filed ON reports(world, filed DESC, id DESC);
CREATE TABLE report_cooldowns (
    world INTEGER NOT NULL,
    target INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    reporter INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    filed INTEGER NOT NULL,
    PRIMARY KEY (world, reporter, target)
);
CREATE INDEX report_cooldowns_expiry ON report_cooldowns(world, filed);

CREATE TABLE report_votes (
    report INTEGER NOT NULL REFERENCES reports(id) ON DELETE CASCADE,
    voter INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    consent INTEGER NOT NULL CHECK (consent IN (0, 1)),
    PRIMARY KEY (report, voter)
);

-- Flags can outlive their report. Retain expired entries so state saves from
-- zones that have yet to see the expiry cannot restore the flag.
CREATE TABLE report_flags (
    character INTEGER PRIMARY KEY REFERENCES characters(id) ON DELETE CASCADE,
    world INTEGER NOT NULL,
    until INTEGER
);
CREATE INDEX report_flags_expiry ON report_flags(world, until);

CREATE TABLE detentions (
    character INTEGER PRIMARY KEY REFERENCES characters(id) ON DELETE CASCADE,
    world INTEGER NOT NULL,
    zone INTEGER NOT NULL,
    x REAL NOT NULL,
    y REAL NOT NULL,
    z REAL NOT NULL,
    heading REAL NOT NULL
);
CREATE INDEX detentions_world ON detentions(world);

CREATE TABLE arena_escrow (
    world INTEGER NOT NULL,
    room INTEGER NOT NULL,
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    slot INTEGER NOT NULL,
    money INTEGER NOT NULL,
    serial INTEGER UNIQUE,
    item TEXT,
    PRIMARY KEY (world, room, character, slot),
    CHECK ((slot = -1 AND money > 0 AND item IS NULL AND serial IS NULL)
        OR (slot BETWEEN 0 AND 3 AND money = 0 AND item IS NOT NULL AND serial IS NOT NULL))
);
CREATE UNIQUE INDEX arena_bet_slot ON arena_escrow(world, room, slot) WHERE slot >= 0;
