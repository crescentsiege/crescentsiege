ALTER TABLE characters ADD COLUMN bind_zone INTEGER CHECK (bind_zone BETWEEN 0 AND 65535);
ALTER TABLE characters ADD COLUMN bind_id INTEGER CHECK (bind_id BETWEEN 0 AND 65535);
CREATE TABLE character_vars (
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    value INTEGER NOT NULL,
    PRIMARY KEY (character, name)
);
CREATE TABLE world_vars (
    world INTEGER NOT NULL CHECK (world BETWEEN 0 AND 65535),
    name TEXT NOT NULL,
    value INTEGER NOT NULL,
    PRIMARY KEY (world, name)
);
CREATE TABLE script_log (
    id INTEGER PRIMARY KEY,
    time INTEGER NOT NULL,
    character INTEGER NOT NULL,
    event INTEGER NOT NULL,
    tag TEXT NOT NULL,
    "values" TEXT NOT NULL
);
CREATE INDEX idx_script_log_time ON script_log(time);
