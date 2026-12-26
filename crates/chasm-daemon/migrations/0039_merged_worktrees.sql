-- The removal of the worktree an agent merged and works in, until that
-- agent is done.
CREATE TABLE merged_worktrees (
  session_id TEXT PRIMARY KEY,
  removal    TEXT NOT NULL               -- JSON, the RemoveWorktree action
);
