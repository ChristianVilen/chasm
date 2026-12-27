-- 1 once chasmd compressed the run's output (`out.bin` to `out.bin.zst`), or
-- found it too short to. A chasmd that doesn't know the compressed file takes
-- such a run for one without output, and must not open this database.
ALTER TABLE runs ADD COLUMN packed INTEGER NOT NULL DEFAULT 0;
