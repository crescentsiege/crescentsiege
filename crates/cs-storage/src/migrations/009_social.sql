ALTER TABLE characters ADD COLUMN whisper_block INTEGER NOT NULL DEFAULT 0
    CHECK (whisper_block IN (0, 1));

CREATE TABLE friends (
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    other INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    added INTEGER NOT NULL,
    PRIMARY KEY (character, other),
    CHECK (character <> other)
);

CREATE INDEX idx_friends_other ON friends (other);

CREATE TABLE letters (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    receiver INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    sender INTEGER REFERENCES characters(id) ON DELETE SET NULL,
    sender_name TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('player', 'system', 'notice', 'returned')),
    subject TEXT NOT NULL,
    text TEXT NOT NULL,
    money BLOB NOT NULL CHECK (length(money) = 8),
    serial INTEGER,
    item INTEGER,
    count INTEGER,
    durability INTEGER,
    state INTEGER,
    item_expires INTEGER,
    props BLOB,
    sent INTEGER NOT NULL,
    read INTEGER NOT NULL CHECK (read IN (0, 1)),
    expires INTEGER NOT NULL,
    returned INTEGER NOT NULL CHECK (returned IN (0, 1)),
    pending INTEGER NOT NULL DEFAULT 0 CHECK (pending IN (0, 1))
);

CREATE INDEX idx_letters_receiver ON letters (receiver, pending, sent, id);
CREATE INDEX idx_letters_expires ON letters (expires);
CREATE UNIQUE INDEX idx_letters_serial ON letters (serial) WHERE serial IS NOT NULL;

CREATE TABLE mail_daily (
    character INTEGER PRIMARY KEY REFERENCES characters(id) ON DELETE CASCADE,
    day INTEGER NOT NULL,
    sent INTEGER NOT NULL
);
