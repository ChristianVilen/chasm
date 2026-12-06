-- The harness of the session a project was last prompted in, the default
-- of its next one.
ALTER TABLE projects ADD COLUMN last_harness TEXT;
