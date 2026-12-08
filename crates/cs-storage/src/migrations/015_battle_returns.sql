CREATE TABLE battle_returns (
    world INTEGER NOT NULL CHECK (world BETWEEN 0 AND 65535),
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    conflict INTEGER NOT NULL,
    arena_zone INTEGER NOT NULL CHECK (arena_zone BETWEEN 0 AND 65535),
    origin_zone INTEGER NOT NULL CHECK (origin_zone BETWEEN 0 AND 65535),
    pos_x REAL NOT NULL,
    pos_y REAL NOT NULL,
    pos_z REAL NOT NULL,
    heading REAL NOT NULL,
    PRIMARY KEY (world, character)
);
