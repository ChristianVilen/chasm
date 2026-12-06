-- 1 for a run that ended in a stop chasm made to restart it in a new run
-- (an approvals switch), as its stop intent said when the end was recorded.
ALTER TABLE runs ADD COLUMN restarted INTEGER NOT NULL DEFAULT 0;
