-- The session a create made in its new worktree once the checkout exists,
-- before its files and hooks. While the operation's row is there, running,
-- failed or interrupted, the session's queued prompts wait: no run starts
-- for them until setup succeeds or is continued past its failed step.
ALTER TABLE worktree_ops ADD COLUMN session_id TEXT;
CREATE UNIQUE INDEX worktree_ops_session ON worktree_ops (session_id)
  WHERE session_id IS NOT NULL;
