-- The user hid the line saying which .env files the project's new worktrees
-- start without.
ALTER TABLE projects ADD COLUMN env_hint_hidden INTEGER NOT NULL DEFAULT 0;
