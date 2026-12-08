CREATE TABLE castles (
    world INTEGER NOT NULL,
    castle INTEGER NOT NULL,
    owner INTEGER,
    rates TEXT NOT NULL,
    fee INTEGER NOT NULL,
    collected INTEGER NOT NULL,
    cutoff INTEGER,
    selected INTEGER NOT NULL,
    scheduled_start INTEGER,
    roster TEXT NOT NULL,
    PRIMARY KEY (world, castle)
);

CREATE TABLE siege_applicants (
    world INTEGER NOT NULL,
    castle INTEGER NOT NULL,
    application INTEGER NOT NULL,
    clan INTEGER NOT NULL,
    payer INTEGER NOT NULL,
    chosen INTEGER NOT NULL,
    fee INTEGER NOT NULL,
    PRIMARY KEY (world, castle, application),
    UNIQUE (world, castle, clan),
    FOREIGN KEY (world, castle) REFERENCES castles(world, castle) ON DELETE CASCADE
);

CREATE TABLE cloak_purchases (
    id INTEGER PRIMARY KEY,
    world INTEGER NOT NULL,
    clan INTEGER NOT NULL,
    buyer INTEGER NOT NULL,
    cloak INTEGER NOT NULL,
    colour INTEGER NOT NULL,
    money INTEGER NOT NULL,
    clan_points INTEGER NOT NULL,
    purchased INTEGER NOT NULL
);
