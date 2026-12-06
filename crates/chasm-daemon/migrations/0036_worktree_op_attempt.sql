-- The action that started an operation's current or last run: the
-- operation's own, or a retry or continue of it. Unlike pending_action it
-- stays once the run ends, so a retry, continue, stop or dismiss can name
-- the run it was shown and be refused once another took its place.
ALTER TABLE worktree_ops ADD COLUMN attempt TEXT;
UPDATE worktree_ops SET attempt = op_id;
