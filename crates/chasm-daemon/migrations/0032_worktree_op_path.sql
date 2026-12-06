-- The canonical path of the worktree an operation creates or removes.
-- While a removal's row is running, nothing new starts in that path: an
-- action that would start or wake an agent or terminal there checks it
-- in its own transaction.
ALTER TABLE worktree_ops ADD COLUMN path TEXT;
