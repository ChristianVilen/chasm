-- The app's UI state and selected worktree are each profile's own, by
-- profile id; the rows from before are the implicit profile's.
CREATE TABLE ui_state_by_profile (
  profile_id TEXT PRIMARY KEY,
  blob       TEXT NOT NULL
);
INSERT INTO ui_state_by_profile (profile_id, blob)
  SELECT 'default', blob FROM ui_state;
DROP TABLE ui_state;
ALTER TABLE ui_state_by_profile RENAME TO ui_state;

CREATE TABLE workspace_selection_by_profile (
  profile_id TEXT PRIMARY KEY,
  rev        INTEGER NOT NULL CHECK (rev > 0),
  project_id TEXT NOT NULL,
  worktree   TEXT NOT NULL
);
INSERT INTO workspace_selection_by_profile (profile_id, rev, project_id, worktree)
  SELECT 'default', rev, project_id, worktree FROM workspace_selection;
DROP TABLE workspace_selection;
ALTER TABLE workspace_selection_by_profile RENAME TO workspace_selection;

-- The profile the app shows, by id; a profile config.yaml no longer sets
-- is kept, the default profile shown meanwhile.
CREATE TABLE active_profile (
  id         INTEGER PRIMARY KEY CHECK (id = 1),
  profile_id TEXT NOT NULL
);
