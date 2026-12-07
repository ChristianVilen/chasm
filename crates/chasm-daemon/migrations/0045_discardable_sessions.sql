-- A session made as a blank tab, which goes when it is closed or settled
-- before it was ever sent anything or holds a draft. Sessions made before
-- this column have no record of how they were made, and count as blank
-- tabs.
ALTER TABLE sessions ADD COLUMN discardable INTEGER NOT NULL DEFAULT 0;
UPDATE sessions SET discardable = 1;
