CREATE TABLE checkout_origins (
  session_id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL,
  path TEXT NOT NULL
);
CREATE INDEX checkout_by_path ON checkout_origins (project_id, path);
CREATE TABLE checkout_history (
  project_id TEXT NOT NULL,
  path TEXT NOT NULL,
  branch TEXT,
  removed INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (project_id, path)
);
