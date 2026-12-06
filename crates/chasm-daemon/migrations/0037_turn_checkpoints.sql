-- A session's files before each prompt that started a turn, for rewinding
-- to it: `ready` with the checkpoint under
-- `refs/chasm/checkpoints/<session>/<action>` in the repository of `top`,
-- the worktree's top; otherwise why there is none (`not_git`,
-- `conflicted`, `slow`, `failed`) and, in `detail`, what was found.
CREATE TABLE turn_checkpoints (
    session_id TEXT NOT NULL,
    action_id TEXT NOT NULL,
    status TEXT NOT NULL,
    detail TEXT,
    top TEXT,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (session_id, action_id)
) WITHOUT ROWID;
