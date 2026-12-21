-- The icon the user chose for a project, as JSON; NULL while it follows the
-- repository's images.
ALTER TABLE projects ADD COLUMN icon TEXT;
