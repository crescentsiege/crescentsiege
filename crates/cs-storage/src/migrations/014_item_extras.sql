ALTER TABLE characters ADD COLUMN sealed_in INTEGER
    CHECK (sealed_in IS NULL OR (account_id IS NULL AND slot IS NULL AND deleted_at IS NULL));

CREATE UNIQUE INDEX characters_sealed_in ON characters (sealed_in)
    WHERE sealed_in IS NOT NULL;

-- Retain the character link even after the item is removed.
CREATE TABLE sealed_items (
    serial INTEGER PRIMARY KEY,
    character INTEGER NOT NULL UNIQUE REFERENCES characters(id) ON DELETE RESTRICT
);

CREATE TABLE fortune_draws (
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    day INTEGER NOT NULL,
    count INTEGER NOT NULL CHECK (count > 0),
    last_fortune INTEGER NOT NULL CHECK (last_fortune BETWEEN 0 AND 65535),
    last_draw INTEGER NOT NULL,
    PRIMARY KEY (character, day)
);
CREATE INDEX fortune_draws_day ON fortune_draws (day);
