-- What chasm calls a session besides its agent's own name for it: the
-- name the user gave it, which stands over every other, and the title
-- chasm generated after its first turn (`titles.generate`), which only its
-- first prompt stands under. `title_claimed` is 1 once a generation was
-- started, so each session is asked about at most once.
ALTER TABLE sessions ADD COLUMN renamed TEXT;
ALTER TABLE sessions ADD COLUMN generated_title TEXT;
ALTER TABLE sessions ADD COLUMN title_claimed INTEGER NOT NULL DEFAULT 0;
