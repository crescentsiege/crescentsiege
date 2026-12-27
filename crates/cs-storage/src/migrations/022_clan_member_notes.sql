-- CSS-050A (Q-2425): a member's own note, kept on the membership row so that it goes with the
-- membership. A member stored before this version has none.
ALTER TABLE clan_members ADD COLUMN note TEXT NOT NULL DEFAULT '';
