-- A rewind's or an undo's change to a worktree's files while it is under
-- way, written before git touches them and deleted in the transaction
-- that records the outcome. `kind` 'rewind': the files of the worktree
-- `top` go to checkpoint `target`, keeping what they were in `keep`, and
-- then rewind `action_id` is recorded as `plan` (JSON) says. `kind`
-- 'undo': undo `action_id` of rewind `rewind` puts the files back to
-- `target`, the copy the rewind kept, keeping what it replaces in `keep`.
-- While the row is there nothing starts in `top`. One found when chasmd
-- starts is finished (a rewind, already acknowledged) or rolled back (an
-- undo, which is acknowledged once its transaction commits).
CREATE TABLE rewind_files (
    action_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('rewind', 'undo')),
    session_id TEXT NOT NULL,
    rewind TEXT NOT NULL,
    top TEXT NOT NULL,
    target TEXT NOT NULL,
    keep TEXT NOT NULL,
    plan TEXT,
    started_at INTEGER NOT NULL
) WITHOUT ROWID;
