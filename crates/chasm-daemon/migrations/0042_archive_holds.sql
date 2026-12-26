-- What archiving a session ended, so that a restore brings back that and
-- nothing else.
--
-- When a heartbeat the archive ended was due; null for any other.
ALTER TABLE schedules ADD COLUMN held_ms INTEGER;
-- What a watch the archive ended was before, as JSON: `state` ('active' or
-- 'paused'), `reason` and `state_ms`; null for any other. Such a watch
-- keeps its `watch_items`.
ALTER TABLE watches ADD COLUMN held TEXT;
-- The CI watch the archive ended, its `state` as in `ci_watches`.
CREATE TABLE ci_held (
  session TEXT PRIMARY KEY REFERENCES sessions(session_id) ON DELETE CASCADE,
  state TEXT NOT NULL
);
