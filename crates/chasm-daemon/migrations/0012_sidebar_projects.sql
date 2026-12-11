-- The projects the app's sidebar lists, in the order the user keeps them,
-- whether or not they have live work. A project joins when the app first
-- sees it with live work and leaves when the user closes it; `position`
-- only orders, and is renumbered by each move.
CREATE TABLE sidebar_projects (
    project_id TEXT PRIMARY KEY,
    position   INTEGER NOT NULL
);

CREATE TRIGGER sidebar_projects_project_gone AFTER DELETE ON projects
BEGIN
    DELETE FROM sidebar_projects WHERE project_id = old.project_id;
END;
