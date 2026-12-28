-- CSS-072A (Q-2447): the alliance's notice, kept on the leading clan's alliance row (the one whose clan is
-- the alliance), so that it goes when the alliance ends and its rows are deleted. Other rows keep ''; an
-- alliance stored before this version has none.
ALTER TABLE alliances ADD COLUMN notice TEXT NOT NULL DEFAULT '';
