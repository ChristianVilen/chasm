-- Checkpoint refs nothing needs any more, in the repository of the
-- worktree `top`: written in the transaction that lets go of them and
-- deleted once git has deleted them, so a crash in between leaves them
-- for the next prune pass.
CREATE TABLE dropped_refs (
    top TEXT NOT NULL,
    ref TEXT NOT NULL,
    PRIMARY KEY (top, ref)
) WITHOUT ROWID;
