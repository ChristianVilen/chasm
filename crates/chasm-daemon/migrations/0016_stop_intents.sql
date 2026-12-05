-- Runs the user asked chasmd to stop, one row per exact run. A row is never
-- deleted: it is also the record that the run's end was asked for, which
-- draws no "run lost" attention. term_ms is when SIGTERM was first sent to
-- the run's agent through chasmd's controller connection; completed_ms when
-- the run's end was recorded and none of its processes were left. failed
-- describes why the stop hasn't completed, while chasmd keeps trying.
CREATE TABLE stop_intents (
  session_id   TEXT NOT NULL,
  run_id       TEXT NOT NULL,
  requested_ms INTEGER NOT NULL,
  term_ms      INTEGER,
  completed_ms INTEGER,
  failed       TEXT,
  PRIMARY KEY (session_id, run_id)
);
CREATE INDEX stop_intents_pending ON stop_intents (session_id)
  WHERE completed_ms IS NULL;
