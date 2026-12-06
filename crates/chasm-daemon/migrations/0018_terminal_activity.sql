-- When a terminal's run last showed activity (output, a new run, its end),
-- in ms since the epoch, so a live terminal keeps its place after chasmd
-- starts again. NULL until first recorded.
ALTER TABLE terminal_runs ADD COLUMN last_activity_at INTEGER;
