-- ROM-005: a character moved into an event room, and the place it returns to. While a row exists, character
-- saves leave the stored location alone, so that it stays the return place; a server start deletes every row
-- of its world (a restart ends every run).
CREATE TABLE room_returns (
    world INTEGER NOT NULL CHECK (world BETWEEN 0 AND 65535),
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    run INTEGER NOT NULL,
    event INTEGER NOT NULL CHECK (event BETWEEN 0 AND 65535),
    room_zone INTEGER NOT NULL CHECK (room_zone BETWEEN 0 AND 65535),
    room INTEGER NOT NULL CHECK (room BETWEEN 1 AND 250),
    zone INTEGER NOT NULL CHECK (zone BETWEEN 0 AND 65535),
    pos_x REAL NOT NULL,
    pos_y REAL NOT NULL,
    pos_z REAL NOT NULL,
    heading REAL NOT NULL,
    PRIMARY KEY (world, character)
);
CREATE INDEX room_returns_character ON room_returns (character);
