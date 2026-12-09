-- The session whose agent started this one (`chasm agent new` run inside it).
ALTER TABLE sessions ADD COLUMN parent_session TEXT;
