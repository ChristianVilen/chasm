-- Where a run's out.bin stops having the child's stdout, if the shim's
-- spool broke: later output was dropped, so the spool is not the whole run.
ALTER TABLE runs ADD COLUMN spool_broken_at INTEGER;
