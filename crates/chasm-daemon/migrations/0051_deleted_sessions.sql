-- Sessions the user deleted. What they used still counts: their rows of
-- `chat_usage` stay, and this says whose those and their logs' calls are. It
-- holds nothing of what a session was about.
CREATE TABLE deleted_sessions (
    session_id     TEXT PRIMARY KEY,
    harness        TEXT NOT NULL,
    profile_id     TEXT NOT NULL,
    cwd            TEXT NOT NULL,
    created_at     INTEGER NOT NULL,
    -- The session that started it, as a worker or side chat.
    parent_session TEXT,
    side           INTEGER NOT NULL,
    -- When each of its runs ended, by run: a JSON object.
    ended          TEXT NOT NULL,
    -- The harness's IDs of the sessions it ran: a JSON array.
    natives        TEXT NOT NULL
) WITHOUT ROWID;
