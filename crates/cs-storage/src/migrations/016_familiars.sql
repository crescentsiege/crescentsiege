CREATE TABLE familiars (
    serial INTEGER PRIMARY KEY CHECK (serial <> 0),
    kind INTEGER NOT NULL CHECK (kind BETWEEN 1 AND 65535),
    name TEXT NOT NULL CHECK (length(CAST(name AS BLOB)) BETWEEN 1 AND 32),
    name_key TEXT NOT NULL,
    level INTEGER NOT NULL CHECK (level BETWEEN 1 AND 1000),
    experience INTEGER NOT NULL,
    satiety INTEGER NOT NULL CHECK (satiety BETWEEN 0 AND 10000),
    hp INTEGER NOT NULL CHECK (hp BETWEEN 0 AND 4294967295),
    mp INTEGER NOT NULL CHECK (mp BETWEEN 0 AND 4294967295),
    stance TEXT,
    holder INTEGER REFERENCES characters(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    died_at INTEGER,
    summon_at_login INTEGER NOT NULL DEFAULT 0 CHECK (summon_at_login IN (0, 1))
);
CREATE INDEX familiars_holder ON familiars (holder);
CREATE INDEX familiars_name_key ON familiars (name_key);

CREATE TABLE familiar_items (
    serial INTEGER NOT NULL REFERENCES familiars(serial) ON DELETE CASCADE,
    "index" INTEGER NOT NULL CHECK ("index" BETWEEN 0 AND 1023),
    item_serial INTEGER NOT NULL UNIQUE CHECK (item_serial <> 0),
    item INTEGER NOT NULL CHECK (item BETWEEN 1 AND 4294967295),
    count INTEGER NOT NULL CHECK (count BETWEEN 1 AND 2147483647),
    durability INTEGER NOT NULL CHECK (durability BETWEEN 0 AND 4294967295),
    state INTEGER NOT NULL CHECK (state BETWEEN 0 AND 255),
    expires INTEGER,
    props BLOB NOT NULL CHECK (length(props) <= 320),
    PRIMARY KEY (serial, "index")
);

CREATE TRIGGER familiar_inventory_holder AFTER INSERT ON inventory
BEGIN
    UPDATE familiars SET holder = NEW.character WHERE serial = NEW.serial;
END;

CREATE TRIGGER familiar_mail_holder_insert AFTER INSERT ON letters WHEN NEW.serial IS NOT NULL
BEGIN
    UPDATE familiars SET holder = NEW.receiver WHERE serial = NEW.serial;
END;

CREATE TRIGGER familiar_mail_holder_update AFTER UPDATE OF receiver ON letters WHEN NEW.serial IS NOT NULL
BEGIN
    UPDATE familiars SET holder = NEW.receiver WHERE serial = NEW.serial;
END;

CREATE TRIGGER familiar_mail_delete AFTER DELETE ON letters WHEN OLD.serial IS NOT NULL
BEGIN
    DELETE FROM familiars WHERE serial = OLD.serial
        AND NOT EXISTS (SELECT 1 FROM inventory WHERE inventory.serial = OLD.serial);
END;
