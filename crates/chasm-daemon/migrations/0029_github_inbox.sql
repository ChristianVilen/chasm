-- NULL follows github.show_new.
ALTER TABLE projects ADD COLUMN github_level TEXT;

-- What a project's items are compared with. since_ms is when the newest item
-- was opened as Everything came into force; NULL under For me.
CREATE TABLE github_inbox (
    project_id TEXT PRIMARY KEY,
    repo       TEXT NOT NULL,
    viewer     TEXT NOT NULL,
    since_ms   INTEGER
);

-- Items the user has seen. involved: seen while it involved them.
CREATE TABLE github_seen (
    project_id TEXT NOT NULL,
    number     INTEGER NOT NULL,
    involved   INTEGER NOT NULL,
    PRIMARY KEY (project_id, number)
) WITHOUT ROWID;
