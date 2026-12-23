-- An operation also moves a session to its worktree: kind 'move' to one
-- that was there already, 'create' to a new one, with `moves` 'pending'
-- until the session has moved and 'moved' after. State 'waiting' is a move
-- that waits for its session's turn to end.
CREATE TABLE worktree_ops_next (
  op_id          TEXT PRIMARY KEY,
  kind           TEXT NOT NULL CHECK (kind IN ('create', 'restore', 'remove', 'move')),
  project_id     TEXT NOT NULL,
  state          TEXT NOT NULL CHECK (state IN ('waiting', 'running', 'failed', 'interrupted')),
  plan           TEXT NOT NULL,             -- JSON, chasm-worktree's plan
  request        TEXT NOT NULL,             -- JSON: prompt, agent, token, move
  step           INTEGER NOT NULL,
  log            TEXT NOT NULL DEFAULT '[]', -- JSON, the latest lines
  log_truncated  INTEGER NOT NULL DEFAULT 0,
  failure        TEXT,                      -- JSON WorktreeFailure, when failed
  pending_action TEXT,
  pending_hash   BLOB CHECK (pending_hash IS NULL OR length(pending_hash) = 32),
  hook_pid       INTEGER,
  hook_start_us  INTEGER,
  started_at     INTEGER NOT NULL,
  updated_at     INTEGER NOT NULL,
  -- The session a create made in its new worktree, or the one a move takes
  -- to its worktree, from its first step on. While the operation's row is
  -- there the session's queued prompts wait: no run starts for them until
  -- setup succeeds or is continued past its failed step.
  session_id     TEXT,
  -- The canonical path of the worktree an operation creates or removes, or
  -- a move goes to. While a removal's row is running, nothing new starts in
  -- that path: an action that would start or wake an agent or terminal
  -- there checks it in its own transaction.
  path           TEXT,
  -- The action that started an operation's current or last run: the
  -- operation's own, or a retry or continue of it. Unlike pending_action it
  -- stays once the run ends, so a retry, continue, stop or dismiss can name
  -- the run it was shown and be refused once another took its place.
  attempt        TEXT,
  placed         INTEGER NOT NULL DEFAULT 0,
  moves          TEXT CHECK (moves IS NULL OR moves IN ('pending', 'moved'))
);
INSERT INTO worktree_ops_next
  SELECT op_id, kind, project_id, state, plan, request, step, log, log_truncated, failure,
         pending_action, pending_hash, hook_pid, hook_start_us, started_at, updated_at,
         session_id, path, attempt, placed, NULL
  FROM worktree_ops;
DROP TABLE worktree_ops;
ALTER TABLE worktree_ops_next RENAME TO worktree_ops;
CREATE UNIQUE INDEX worktree_ops_pending ON worktree_ops (pending_action)
  WHERE pending_action IS NOT NULL;
CREATE UNIQUE INDEX worktree_ops_session ON worktree_ops (session_id)
  WHERE session_id IS NOT NULL;

-- Each move of a session to another worktree, which its timeline shows
-- between run `after_run`, its last before the move or '0' without one,
-- and the next.
CREATE TABLE session_moves (
  seq         INTEGER PRIMARY KEY AUTOINCREMENT,
  action_id   TEXT NOT NULL UNIQUE,
  session_id  TEXT NOT NULL,
  after_run   TEXT NOT NULL,
  from_name   TEXT NOT NULL,             -- a branch, or a directory's name
  from_path   TEXT NOT NULL,
  to_name     TEXT NOT NULL,
  to_path     TEXT NOT NULL,
  changes     INTEGER NOT NULL DEFAULT 0, -- files whose changes came along
  created_at  INTEGER NOT NULL
);
CREATE INDEX session_moves_session ON session_moves (session_id, seq);
