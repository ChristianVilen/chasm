-- Heartbeats: prompts chasm sends a session on a clock. A wake that falls
-- due waits as `pending_ms` until the session can take it, so it never
-- queues behind a long turn or ahead of what the user typed.
CREATE TABLE schedules (
  id                TEXT PRIMARY KEY,
  kind              TEXT NOT NULL,
  name              TEXT,
  session_id        TEXT,
  prompt            TEXT NOT NULL,
  -- JSON of `HeartbeatCadence`.
  cadence           TEXT NOT NULL,
  created_by        TEXT,
  created_ms        INTEGER NOT NULL,
  anchor_ms         INTEGER NOT NULL,
  expires_ms        INTEGER,
  max_runs          INTEGER,
  -- Wakes admitted.
  runs              INTEGER NOT NULL DEFAULT 0,
  next_ms           INTEGER,
  pending_ms        INTEGER,
  last_coalesced_ms INTEGER,
  -- Why it ended: fired, removed, expired, max_runs or settled.
  ended             TEXT,
  ended_ms          INTEGER
);
CREATE INDEX schedules_session ON schedules (session_id);
CREATE UNIQUE INDEX schedules_live_name ON schedules (session_id, name)
  WHERE name IS NOT NULL AND ended IS NULL;
