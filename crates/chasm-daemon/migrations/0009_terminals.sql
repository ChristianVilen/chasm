-- Terminals chasmd started: shells and popup shells, each in a worktree of a
-- registered project. A terminal's ID is its shim session ID, so its runs
-- live in sessions/<terminal_id>/runs/<run>/ beside agent runs; it has no
-- sessions row. current_run is reserved in the transaction that stores the
-- creating action's receipt, before anything is spawned: a reserved run with
-- no directory is one chasmd stopped before starting.
CREATE TABLE terminals (
  terminal_id TEXT PRIMARY KEY,
  project_id  TEXT NOT NULL,
  worktree    TEXT NOT NULL,             -- WorktreeRef path, fixed
  kind        TEXT NOT NULL CHECK (kind IN ('shell','popup')),
  current_run TEXT NOT NULL,
  created_at  INTEGER NOT NULL,
  -- Set by CloseTerminal; the current run is ended through its shim.
  closed_at   INTEGER
);
-- At most one popup per worktree is open.
CREATE UNIQUE INDEX terminals_popup ON terminals (project_id, worktree)
  WHERE kind = 'popup' AND closed_at IS NULL;

-- Why a run ended, in words, when chasmd knows more than its end_reason: a
-- start that failed before its shim ran says what was missing.
ALTER TABLE runs ADD COLUMN end_detail TEXT;
