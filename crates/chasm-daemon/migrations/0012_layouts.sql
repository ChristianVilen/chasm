-- Each worktree's window layout, as published on the Workspace topic. A row
-- is never deleted: a worktree whose last window closed keeps its row with
-- body NULL, so the revision of the next layout it gets is still higher.
-- body is the layout's windows, active and previous window as JSON; the
-- key and revision are the columns. bytes is the length of the published
-- row, for the Workspace topic's size budget; 0 while body is NULL.
CREATE TABLE worktree_layouts (
  project_id TEXT NOT NULL,
  worktree   TEXT NOT NULL,             -- WorktreeRef path
  rev        INTEGER NOT NULL CHECK (rev > 0),
  body       TEXT,
  bytes      INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (project_id, worktree)
);

-- The channel's selected worktree, the Workspace topic's selection row.
CREATE TABLE workspace_selection (
  id         INTEGER PRIMARY KEY CHECK (id = 1),
  rev        INTEGER NOT NULL CHECK (rev > 0),
  project_id TEXT NOT NULL,
  worktree   TEXT NOT NULL
);
