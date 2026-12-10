-- The bytes each profile's UI state and selection take in a Workspace
-- snapshot, as worktree_layouts keeps its layouts', so an edit's budget check
-- sums them in SQL. chasmd writes them as it encodes the rows; these are what
-- SQLite's JSON encoding of the stored values takes.
ALTER TABLE ui_state ADD COLUMN bytes INTEGER NOT NULL DEFAULT 0;
UPDATE ui_state SET bytes = length(CAST(json_quote(blob) AS BLOB));
ALTER TABLE workspace_selection ADD COLUMN bytes INTEGER NOT NULL DEFAULT 0;
UPDATE workspace_selection SET bytes = 1 + length(CAST(json_object(
  'WorkspaceSelection', json_object(
    'rev', rev,
    'worktree', json_object('project', project_id, 'path', worktree))) AS BLOB));
