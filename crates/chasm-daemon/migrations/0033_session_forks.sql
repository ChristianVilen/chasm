-- A session forked from another's reply. Its first run resumes the
-- source's agent session (`sessions.resume_from`) forked at `resume_at`,
-- the agent's own position after the reply (Claude's transcript entry
-- uuid), which leaves that session as it was. `items` is the JSON array
-- of the timeline items the fork shows above its own: the source's
-- conversation up to the reply, and a note naming the source.
CREATE TABLE session_forks (
    session_id TEXT PRIMARY KEY,
    source_session TEXT NOT NULL,
    resume_at TEXT NOT NULL,
    items TEXT NOT NULL
);
