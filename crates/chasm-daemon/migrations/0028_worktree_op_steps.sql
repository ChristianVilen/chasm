-- Worktree operations run by chasmd itself as plans of steps: a create,
-- restore or removal, keyed by the action that started it. A row is
-- written before the first step runs and stays while the operation runs,
-- and after it fails or is interrupted until it is retried, continued or
-- dismissed; one that succeeds is deleted with its receipt.
--
-- `pending_action` is the action whose receipt waits for the current run:
-- the starting action, or a retry or continue. Other actions don't take
-- its ID. A running row found when chasmd starts is one it stopped during:
-- its hook's process group, if `hook_pid` still names the process that
-- started at `hook_start_us`, is stopped, and the row is interrupted.
DROP TABLE worktree_ops;
CREATE TABLE worktree_ops (
  op_id          TEXT PRIMARY KEY,
  kind           TEXT NOT NULL CHECK (kind IN ('create', 'restore', 'remove')),
  project_id     TEXT NOT NULL,
  state          TEXT NOT NULL CHECK (state IN ('running', 'failed', 'interrupted')),
  plan           TEXT NOT NULL,             -- JSON, chasm-worktree's plan
  request        TEXT NOT NULL,             -- JSON: prompt, agent, token
  step           INTEGER NOT NULL,
  log            TEXT NOT NULL DEFAULT '[]', -- JSON, the latest lines
  log_truncated  INTEGER NOT NULL DEFAULT 0,
  failure        TEXT,                      -- JSON WorktreeFailure, when failed
  pending_action TEXT,
  pending_hash   BLOB CHECK (pending_hash IS NULL OR length(pending_hash) = 32),
  hook_pid       INTEGER,
  hook_start_us  INTEGER,
  started_at     INTEGER NOT NULL,
  updated_at     INTEGER NOT NULL
);
CREATE UNIQUE INDEX worktree_ops_pending ON worktree_ops (pending_action)
  WHERE pending_action IS NOT NULL;
