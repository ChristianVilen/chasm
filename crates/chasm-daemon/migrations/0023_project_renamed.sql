-- Custom display-name override for projects, keeping `projects.name` derived
-- from the directory name for operational consumers.
ALTER TABLE projects ADD COLUMN renamed TEXT;
