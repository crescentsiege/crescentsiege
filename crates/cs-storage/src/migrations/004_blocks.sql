CREATE TABLE blocks (
    character INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    other INTEGER NOT NULL REFERENCES characters(id) ON DELETE CASCADE,
    added INTEGER NOT NULL,
    PRIMARY KEY (character, other),
    CHECK (character <> other)
);

CREATE INDEX idx_blocks_other ON blocks (other);
