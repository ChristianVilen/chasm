-- The GitHub issue each worktree was made for, by the worktree's path.
CREATE TABLE github_issue_worktrees (
    project_id TEXT NOT NULL,
    path       TEXT NOT NULL,
    number     INTEGER NOT NULL,
    PRIMARY KEY (project_id, path)
) WITHOUT ROWID;
