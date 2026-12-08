CREATE TABLE IF NOT EXISTS world_state (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
INSERT OR IGNORE INTO world_state (key, value)
    SELECT key, value FROM kv WHERE key GLOB 'world.*.clock';

CREATE TABLE IF NOT EXISTS character_quests (
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    quest INTEGER NOT NULL CHECK (quest BETWEEN 0 AND 4294967295),
    status TEXT NOT NULL CHECK (status IN ('available', 'active', 'done', 'ready')),
    step INTEGER NOT NULL CHECK (step BETWEEN 1 AND 32),
    variant INTEGER NOT NULL CHECK (variant BETWEEN 0 AND 15),
    counters TEXT NOT NULL,
    completions INTEGER NOT NULL CHECK (completions BETWEEN 0 AND 4294967295),
    started_at INTEGER,
    completed_at INTEGER,
    PRIMARY KEY (character, quest)
);
