-- 1 once chasmd made the transcript's copy a clone of Claude's file, or found
-- that it can't be: the file is gone, says something else, or is on a file
-- system that doesn't share blocks. A new copy is cloned as it is made.
ALTER TABLE run_jsonl ADD COLUMN clone_tried INTEGER NOT NULL DEFAULT 0;
