-- Drafts set aside from a session's composer, to restore later. Each is
-- named by the action that stashed it; the newest has the highest seq.
CREATE TABLE draft_stash (
  seq         INTEGER PRIMARY KEY AUTOINCREMENT,
  stash_id    TEXT NOT NULL UNIQUE,
  session_id  TEXT NOT NULL,
  text        TEXT NOT NULL,
  attachments TEXT NOT NULL DEFAULT '[]',
  stashed_at  INTEGER NOT NULL
);
CREATE INDEX draft_stash_session ON draft_stash (session_id, seq);
