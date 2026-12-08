-- The configuration directory each Claude run reported it uses, which
-- History lists sessions of and a new session's defaults are read from.
-- NULL for a run that ended without reporting one.
CREATE TABLE claude_configs (
  session_id  TEXT NOT NULL,
  run_id      TEXT NOT NULL,
  config_dir  TEXT,
  recorded_at INTEGER NOT NULL,
  PRIMARY KEY (session_id, run_id)
);
CREATE INDEX claude_configs_dir ON claude_configs (config_dir);
