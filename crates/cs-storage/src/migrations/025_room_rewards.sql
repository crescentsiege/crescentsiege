-- ROM-031: the event-room rewards paid, one row per run and character, written in the reward's own transaction so
-- that a reward is never paid twice. A run's ID is unique across restarts.
CREATE TABLE room_rewards (
    world INTEGER NOT NULL CHECK (world BETWEEN 0 AND 65535),
    run INTEGER NOT NULL,
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    event INTEGER NOT NULL CHECK (event BETWEEN 0 AND 65535),
    paid_at INTEGER NOT NULL,
    PRIMARY KEY (world, run, character)
);
CREATE INDEX room_rewards_character ON room_rewards (character);
