-- A profile's global popup shell is a popup with `profile` set: it is in
-- no worktree, so its project_id is empty and its worktree is the home
-- directory it starts in. A worktree's terminals have no profile of their
-- own; they run with their project's.
ALTER TABLE terminals ADD COLUMN profile TEXT;
-- At most one popup per worktree, and one global popup per profile, is
-- open.
DROP INDEX terminals_popup;
CREATE UNIQUE INDEX terminals_popup ON terminals (project_id, worktree)
  WHERE kind = 'popup' AND profile IS NULL AND closed_at IS NULL;
CREATE UNIQUE INDEX terminals_global_popup ON terminals (profile)
  WHERE kind = 'popup' AND profile IS NOT NULL AND closed_at IS NULL;
