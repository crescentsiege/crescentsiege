CREATE TABLE rankings_state (
    world INTEGER NOT NULL CHECK (world BETWEEN 0 AND 65535),
    ranking INTEGER NOT NULL CHECK (ranking BETWEEN 0 AND 255),
    computed INTEGER NOT NULL,
    PRIMARY KEY (world, ranking)
);

CREATE TABLE ranking_entries (
    world INTEGER NOT NULL,
    ranking INTEGER NOT NULL,
    partition INTEGER NOT NULL CHECK (partition BETWEEN 0 AND 255),
    place INTEGER NOT NULL CHECK (place BETWEEN 1 AND 1000),
    subject INTEGER NOT NULL CHECK (subject > 0),
    name TEXT NOT NULL,
    nation INTEGER NOT NULL CHECK (nation BETWEEN 0 AND 255),
    clan INTEGER NOT NULL CHECK (clan BETWEEN 0 AND 4294967295),
    score INTEGER NOT NULL,
    change INTEGER NOT NULL,
    PRIMARY KEY (world, ranking, partition, place),
    FOREIGN KEY (world, ranking) REFERENCES rankings_state(world, ranking) ON DELETE CASCADE
);
