ALTER TABLE characters ADD COLUMN item_revision INTEGER NOT NULL DEFAULT 0 CHECK (item_revision >= 0);

CREATE TABLE inventory (
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    area INTEGER NOT NULL CHECK (area BETWEEN 0 AND 15),
    "index" INTEGER NOT NULL CHECK ("index" BETWEEN 0 AND 1023),
    serial INTEGER NOT NULL,
    item INTEGER NOT NULL CHECK (item BETWEEN 1 AND 4294967295),
    count INTEGER NOT NULL CHECK (count BETWEEN 1 AND 2147483647),
    durability INTEGER NOT NULL CHECK (durability BETWEEN 0 AND 4294967295),
    state INTEGER NOT NULL CHECK (state BETWEEN 0 AND 255),
    expires INTEGER,
    props BLOB NOT NULL CHECK (length(props) <= 320),
    PRIMARY KEY (character, area, "index")
);
CREATE UNIQUE INDEX inventory_serial ON inventory (serial);

CREATE TABLE storage (
    owner_kind INTEGER NOT NULL,
    world INTEGER NOT NULL,
    owner INTEGER NOT NULL,
    "index" INTEGER NOT NULL CHECK ("index" BETWEEN 0 AND 1023),
    serial INTEGER NOT NULL,
    item INTEGER NOT NULL CHECK (item BETWEEN 1 AND 4294967295),
    count INTEGER NOT NULL CHECK (count BETWEEN 1 AND 2147483647),
    durability INTEGER NOT NULL CHECK (durability BETWEEN 0 AND 4294967295),
    state INTEGER NOT NULL CHECK (state BETWEEN 0 AND 255),
    expires INTEGER,
    props BLOB NOT NULL CHECK (length(props) <= 320),
    PRIMARY KEY (owner_kind, world, owner, "index")
);
CREATE UNIQUE INDEX storage_serial ON storage (serial);

CREATE TABLE storage_money (
    owner_kind INTEGER NOT NULL,
    world INTEGER NOT NULL,
    owner INTEGER NOT NULL,
    money INTEGER NOT NULL CHECK (money BETWEEN 0 AND 9007199254740991),
    revision INTEGER NOT NULL CHECK (revision > 0),
    PRIMARY KEY (owner_kind, world, owner)
);

CREATE TABLE service_secrets (
    account INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    service_key TEXT NOT NULL,
    hash TEXT NOT NULL,
    PRIMARY KEY (account, service_key)
);

CREATE TABLE item_log (
    id INTEGER PRIMARY KEY,
    time INTEGER NOT NULL,
    kind TEXT NOT NULL,
    serial INTEGER,
    related_serial INTEGER,
    item INTEGER,
    count INTEGER,
    durability INTEGER,
    state INTEGER,
    from_character INTEGER,
    from_name TEXT,
    from_context TEXT,
    to_character INTEGER,
    to_name TEXT,
    to_context TEXT,
    zone INTEGER NOT NULL,
    money INTEGER NOT NULL CHECK (money >= 0)
);
CREATE INDEX item_log_time ON item_log (time);
CREATE INDEX item_log_serial ON item_log (serial);
CREATE INDEX item_log_from ON item_log (from_character);
CREATE INDEX item_log_to ON item_log (to_character);
CREATE UNIQUE INDEX item_log_expiry ON item_log (from_character, serial) WHERE kind = 'expire';
