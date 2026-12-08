ALTER TABLE characters ADD COLUMN points INTEGER NOT NULL DEFAULT 0;
ALTER TABLE characters ADD COLUMN points_month INTEGER NOT NULL DEFAULT 0;
ALTER TABLE characters ADD COLUMN title INTEGER NOT NULL DEFAULT 0 CHECK (title BETWEEN 0 AND 65535);
ALTER TABLE characters ADD COLUMN standing_flags INTEGER NOT NULL DEFAULT 0 CHECK (standing_flags BETWEEN 0 AND 255);

CREATE TABLE war_instances (
    world INTEGER NOT NULL,
    war INTEGER NOT NULL CHECK (war BETWEEN 1 AND 65535),
    state TEXT NOT NULL CHECK (state IN ('closed', 'open', 'closing')),
    opened INTEGER NOT NULL,
    scheduled_end INTEGER,
    closing_started INTEGER,
    next_step INTEGER NOT NULL CHECK (next_step BETWEEN 0 AND 32),
    winner INTEGER,
    counts TEXT NOT NULL,
    owners TEXT NOT NULL,
    captures TEXT NOT NULL,
    commanders TEXT NOT NULL DEFAULT '{}',
    tallies TEXT NOT NULL,
    PRIMARY KEY (world, war)
);

CREATE TABLE war_results (
    id INTEGER PRIMARY KEY,
    world INTEGER NOT NULL,
    war INTEGER NOT NULL CHECK (war BETWEEN 1 AND 65535),
    opened INTEGER NOT NULL,
    closed INTEGER NOT NULL,
    winner INTEGER,
    cleared INTEGER NOT NULL CHECK (cleared IN (0, 1)),
    counts TEXT NOT NULL,
    captures TEXT NOT NULL,
    scores TEXT NOT NULL,
    top_three TEXT NOT NULL,
    tallies TEXT NOT NULL
);

CREATE INDEX idx_war_results_history ON war_results (world, war, id DESC);
