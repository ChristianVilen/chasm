-- Whether a create's worktree is listed and doesn't have its files yet.
ALTER TABLE worktree_ops ADD COLUMN placed INTEGER NOT NULL DEFAULT 0;
-- Terminals made in a worktree while the create `op_id` sets it up, which
-- start once it has its files ('files') or once setup ends ('setup').
CREATE TABLE held_terminals (
    terminal_id TEXT PRIMARY KEY,
    op_id TEXT NOT NULL,
    until TEXT NOT NULL
);
