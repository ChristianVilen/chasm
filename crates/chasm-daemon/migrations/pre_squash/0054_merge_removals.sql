-- Worktrees to remove when their pull request merges: armed by an open
-- pull request in a project `worktree.remove_on_merge` names, waiting
-- once it merged, removing while chasmd's removal runs, then removed,
-- gave_up (held for a day, or the removal failed) or ended (the checkout
-- went or changed first). A row for a pull request and branch is never
-- armed again, so a restored worktree stays.
CREATE TABLE merge_removals (
  id               INTEGER PRIMARY KEY,
  project          TEXT NOT NULL,
  worktree_path    TEXT NOT NULL,
  branch           TEXT NOT NULL,
  -- The checkout's identity: its `.git` file's device and inode.
  checkout         TEXT NOT NULL,
  pr_number        INTEGER NOT NULL,
  pr_url           TEXT NOT NULL,
  state            TEXT NOT NULL,
  merged_seen_ms   INTEGER,
  -- The merged pull request's head: the checkout's HEAD must be it.
  merged_head      TEXT,
  next_check_ms    INTEGER,
  backoff          INTEGER NOT NULL DEFAULT 0,
  hold             TEXT,
  op_id            TEXT,
  removing_since   INTEGER,
  snapshot         TEXT,
  UNIQUE (project, pr_url, branch)
);
