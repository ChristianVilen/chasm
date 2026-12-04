-- Sessions chasmd started, and the run that is current for each. Runs are
-- still found by their directories; a session started some other way has
-- no row.
CREATE TABLE sessions (
  session_id  TEXT PRIMARY KEY,
  profile_id  TEXT NOT NULL,           -- whose environment its runs get
  cwd         TEXT NOT NULL,
  current_run TEXT NOT NULL,
  created_at  INTEGER NOT NULL
);
