-- Copies of uncommitted changes the git tool took out of a worktree's
-- files: a discard's, or those a rebase set aside. Each is kept under refs
-- named by `action_id`.
CREATE TABLE git_ops (
    action_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    top TEXT NOT NULL,
    git_dir TEXT NOT NULL,
    state TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    -- The action writing to the worktree now and the step it is at; what a
    -- chasmd that ended meanwhile left is finished from them.
    running TEXT
);
CREATE INDEX git_ops_top ON git_ops (top);
