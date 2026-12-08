ALTER TABLE accounts ADD COLUMN mall_points INTEGER NOT NULL DEFAULT 0;
ALTER TABLE accounts ADD COLUMN mall_play_day INTEGER NOT NULL DEFAULT 0;
ALTER TABLE accounts ADD COLUMN mall_play_today INTEGER NOT NULL DEFAULT 0;
ALTER TABLE characters ADD COLUMN mall_play_minutes INTEGER NOT NULL DEFAULT 0;

CREATE TABLE mall_purchases (
    account INTEGER NOT NULL REFERENCES accounts(id),
    offer INTEGER NOT NULL,
    count INTEGER NOT NULL CHECK (count > 0),
    PRIMARY KEY (account, offer)
);

CREATE TABLE mall_log (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    time INTEGER NOT NULL,
    account INTEGER NOT NULL REFERENCES accounts(id),
    character INTEGER REFERENCES characters(id) ON DELETE SET NULL,
    kind TEXT NOT NULL CHECK (kind IN ('buy', 'grant', 'take', 'set', 'play', 'refund')),
    amount INTEGER NOT NULL,
    balance INTEGER NOT NULL,
    offer INTEGER,
    serials TEXT NOT NULL,
    "by" TEXT NOT NULL,
    reason TEXT NOT NULL
);

CREATE INDEX mall_log_time ON mall_log(time);
