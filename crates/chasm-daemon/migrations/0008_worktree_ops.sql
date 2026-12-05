-- A CreateWorktree whose workmux run has started and whose result isn't
-- stored yet. The row is written before workmux runs and deleted in the
-- transaction that stores the action's receipt, so a row found on start
-- is an operation chasmd stopped during; it is concluded from the worktrees
-- git lists then, never run again. Other actions don't take its ID.
CREATE TABLE worktree_ops (
  action_id    TEXT PRIMARY KEY,
  payload_hash BLOB NOT NULL CHECK (length(payload_hash) = 32),
  root         TEXT NOT NULL,            -- where workmux ran
  git_dir      TEXT NOT NULL,            -- the project's common git dir
  branch       TEXT NOT NULL,
  started_at   INTEGER NOT NULL
);
