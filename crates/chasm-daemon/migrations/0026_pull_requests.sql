-- The pull request chasmd last read from GitHub for a branch: `head` is the
-- repository it pushes to (`owner/name`), `branch` its branch there and
-- `bases` the repositories searched, space-separated. `pr` is the
-- protocol's PullRequest as JSON, NULL for none. `oid` is the branch's
-- remote-tracking ref when it was read, NULL if it had none: a different
-- one now means a push since. A restart shows these before gh answers
-- again.
CREATE TABLE pull_requests (
    project_id TEXT NOT NULL,
    head TEXT NOT NULL,
    branch TEXT NOT NULL,
    bases TEXT NOT NULL,
    pr TEXT,
    oid TEXT,
    checked_at INTEGER NOT NULL,
    PRIMARY KEY (project_id, head, branch, bases)
);
