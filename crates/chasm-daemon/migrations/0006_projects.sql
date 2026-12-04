-- Projects in the sidebar: git repositories, keyed by their canonical
-- common git dir. Added by `chasm ctl project add` and found from session
-- working directories; their worktrees are read from git, not stored.
CREATE TABLE projects (
  project_id     TEXT PRIMARY KEY,           -- ULID
  common_git_dir TEXT NOT NULL UNIQUE,
  root           TEXT NOT NULL,              -- the main worktree
  name           TEXT NOT NULL,
  created_at     INTEGER NOT NULL
);

-- The app's UI state, one opaque blob chasmd keeps for it.
CREATE TABLE ui_state (
  id    INTEGER PRIMARY KEY CHECK (id = 1),
  blob  TEXT NOT NULL
);
