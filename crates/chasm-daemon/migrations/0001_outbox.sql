-- The controller epoch. chasmd raises it on every start and sends it in
-- every shim Hello, so a restarted chasmd fences its predecessor.
CREATE TABLE daemon (
  id    INTEGER PRIMARY KEY CHECK (id = 1),
  epoch INTEGER NOT NULL
);
INSERT INTO daemon (id, epoch) VALUES (1, 0);

-- Durable intents. Each row targets one run (one child process), so a
-- pending write is never carried into a later run of its session. A run is
-- identified by (session_id, run_id); run IDs are only unique per session.
CREATE TABLE outbox (
  intent_id  TEXT PRIMARY KEY,          -- dispatch:<session>:<run>:<prompt>, ...
  session_id TEXT NOT NULL,
  run_id     TEXT NOT NULL,
  req_id     BLOB NOT NULL UNIQUE CHECK (length(req_id) = 16),  -- derived from intent_id
  kind       TEXT NOT NULL,
  payload    BLOB NOT NULL,
  status     TEXT NOT NULL CHECK (status IN ('pending','written','uncertain','failed','unsent')),
  created_at INTEGER NOT NULL
);
CREATE INDEX outbox_pending ON outbox (session_id, run_id) WHERE status = 'pending';

-- Runs that have ended, as recovery found them. sealed_at stays NULL until
-- the run's files are archived; until then the live directory is kept.
CREATE TABLE runs (
  session_id  TEXT NOT NULL,
  run_id      TEXT NOT NULL,
  end_reason  TEXT NOT NULL CHECK (end_reason IN ('exited','shim_crash','host_restart','spawn_failed')),
  exit_status INTEGER,
  exit_signal INTEGER,
  ended_at    INTEGER NOT NULL,
  sealed_at   INTEGER,
  PRIMARY KEY (session_id, run_id)
);
