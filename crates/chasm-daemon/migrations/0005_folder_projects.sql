-- Projects are git repositories, keyed by their canonical common git dir,
-- or folder projects: a directory outside every repository ('folder'), or
-- the home directory ('home'), which each profile has its own of. A folder
-- project has no git dir; it is keyed by its root, and Home by its root and
-- profile.
CREATE TABLE projects_next (
  project_id     TEXT PRIMARY KEY,           -- ULID
  kind           TEXT NOT NULL DEFAULT 'git'
                 CHECK (kind IN ('git','folder','home')),
  common_git_dir TEXT UNIQUE,
  root           TEXT NOT NULL,              -- the main worktree, or the folder
  name           TEXT NOT NULL,
  created_at     INTEGER NOT NULL,
  -- The harness of the session a project was last prompted in, the default
  -- of its next one.
  last_harness   TEXT,
  -- The profile whose accounts a project's agents, shells, hooks and gh runs
  -- use, by id; NULL while the user is yet to choose one for a project
  -- outside every profile's roots. Home always has one.
  profile_id     TEXT DEFAULT 'default',
  CHECK ((kind = 'git') = (common_git_dir IS NOT NULL)),
  CHECK (kind <> 'home' OR profile_id IS NOT NULL)
);
INSERT INTO projects_next (project_id, kind, common_git_dir, root, name,
                           created_at, last_harness, profile_id)
  SELECT project_id, 'git', common_git_dir, root, name, created_at,
         last_harness, profile_id
  FROM projects;
DROP TABLE projects;
ALTER TABLE projects_next RENAME TO projects;
CREATE UNIQUE INDEX projects_folder ON projects (root) WHERE kind = 'folder';
CREATE UNIQUE INDEX projects_home ON projects (profile_id) WHERE kind = 'home';
