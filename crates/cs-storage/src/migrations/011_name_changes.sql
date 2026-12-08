CREATE TABLE name_changes (
    id INTEGER PRIMARY KEY,
    world INTEGER NOT NULL CHECK (world BETWEEN 0 AND 65535),
    kind TEXT NOT NULL CHECK (kind IN ('character', 'clan')),
    subject_id INTEGER NOT NULL CHECK (subject_id > 0),
    old_name TEXT NOT NULL,
    new_name TEXT NOT NULL,
    time INTEGER NOT NULL,
    source TEXT NOT NULL CHECK (source IN ('item', 'gm', 'service', 'administrator')),
    actor INTEGER CHECK (actor > 0),
    item_serial INTEGER,
    CHECK ((source = 'administrator') = (actor IS NULL)),
    CHECK ((source = 'item') = (item_serial IS NOT NULL))
);

CREATE INDEX name_changes_subject
    ON name_changes (world, kind, subject_id, id DESC);
