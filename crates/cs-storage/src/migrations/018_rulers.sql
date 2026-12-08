CREATE TABLE nation_state (
    world INTEGER NOT NULL,
    nation INTEGER NOT NULL CHECK (nation BETWEEN 1 AND 255),
    state TEXT NOT NULL,
    PRIMARY KEY (world, nation)
);

CREATE TABLE elections (
    world INTEGER NOT NULL,
    nation INTEGER NOT NULL,
    state TEXT NOT NULL,
    PRIMARY KEY (world, nation)
);

CREATE TABLE impeachments (
    world INTEGER NOT NULL,
    nation INTEGER NOT NULL,
    state TEXT NOT NULL,
    PRIMARY KEY (world, nation)
);

CREATE TABLE map_votes (
    world INTEGER NOT NULL,
    war INTEGER NOT NULL CHECK (war BETWEEN 1 AND 65535),
    state TEXT NOT NULL,
    PRIMARY KEY (world, war)
);
