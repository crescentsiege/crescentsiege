ALTER TABLE war_instances ADD COLUMN progress TEXT NOT NULL DEFAULT '{}';

ALTER TABLE characters ADD COLUMN points_month_period INTEGER NOT NULL DEFAULT 0;

CREATE TABLE war_months (
    world INTEGER PRIMARY KEY,
    period INTEGER NOT NULL
);
