-- The profile whose accounts a project's agents, shells, hooks and gh runs
-- use, by id; NULL while the user is yet to choose one for a project outside
-- every profile's roots. Rows from before profiles are the implicit
-- profile's.
ALTER TABLE projects ADD COLUMN profile_id TEXT DEFAULT 'default';

-- The profile the user chose for a directory that isn't a project's and is
-- outside every profile's roots, by its canonical path.
CREATE TABLE place_profiles (
  path        TEXT PRIMARY KEY,
  profile_id  TEXT NOT NULL,
  assigned_at INTEGER NOT NULL
);
