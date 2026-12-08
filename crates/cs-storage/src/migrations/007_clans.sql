CREATE TABLE clans (
    id INTEGER PRIMARY KEY AUTOINCREMENT CHECK (id BETWEEN 1 AND 4294967295),
    world INTEGER NOT NULL,
    nation INTEGER NOT NULL,
    name TEXT NOT NULL,
    name_folded TEXT NOT NULL,
    chief INTEGER NOT NULL,
    tier INTEGER NOT NULL,
    grade INTEGER NOT NULL,
    ranking INTEGER NOT NULL DEFAULT 0,
    points BLOB NOT NULL DEFAULT X'0000000000000000' CHECK (length(points) = 8),
    method INTEGER NOT NULL DEFAULT 0 CHECK (method IN (0, 1)),
    created INTEGER NOT NULL,
    notice TEXT NOT NULL DEFAULT '',
    notice_setter INTEGER,
    notice_time INTEGER,
    symbol_version INTEGER NOT NULL DEFAULT 0,
    symbol_width INTEGER NOT NULL DEFAULT 0,
    symbol_height INTEGER NOT NULL DEFAULT 0,
    symbol_pixels BLOB NOT NULL DEFAULT X'',
    symbol_setter INTEGER,
    symbol_time INTEGER,
    alliance INTEGER NOT NULL DEFAULT 0,
    cloak INTEGER NOT NULL DEFAULT 0,
    cloak_colour INTEGER NOT NULL DEFAULT 0 CHECK (cloak_colour BETWEEN 0 AND 16777215),
    wins INTEGER NOT NULL DEFAULT 0,
    losses INTEGER NOT NULL DEFAULT 0,
    last_transfer INTEGER,
    disbanded INTEGER
);
CREATE UNIQUE INDEX clans_active_name ON clans(world, name_folded) WHERE disbanded IS NULL;

CREATE TABLE clan_members (
    character INTEGER PRIMARY KEY REFERENCES characters(id) ON DELETE CASCADE,
    clan INTEGER NOT NULL REFERENCES clans(id),
    duty INTEGER NOT NULL CHECK (duty BETWEEN 1 AND 254),
    joined INTEGER NOT NULL,
    donated BLOB NOT NULL DEFAULT X'0000000000000000' CHECK (length(donated) = 8),
    last_online INTEGER NOT NULL
);
CREATE INDEX clan_members_by_clan ON clan_members(clan, character);

CREATE TABLE clan_name_holds (
    world INTEGER NOT NULL,
    name_folded TEXT NOT NULL,
    held_until INTEGER NOT NULL,
    PRIMARY KEY (world, name_folded)
);

CREATE TABLE alliances (
    clan INTEGER PRIMARY KEY REFERENCES clans(id),
    alliance INTEGER NOT NULL REFERENCES clans(id),
    joined INTEGER NOT NULL
);
CREATE INDEX alliances_by_leader ON alliances(alliance);

CREATE TABLE clan_wars (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind INTEGER NOT NULL,
    clan_a INTEGER NOT NULL,
    clan_b INTEGER NOT NULL,
    started INTEGER NOT NULL,
    ended INTEGER,
    result INTEGER,
    by_surrender INTEGER NOT NULL DEFAULT 0,
    CHECK (clan_a <> clan_b)
);

CREATE TABLE social_pending (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('clan_removed', 'clan_disbanded', 'clan_chief')),
    clan_name TEXT NOT NULL,
    time INTEGER NOT NULL
);
CREATE INDEX social_pending_by_character ON social_pending(character, id);
