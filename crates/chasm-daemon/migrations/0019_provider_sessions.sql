-- Which chasm session runs each provider (Claude) session, so search shows
-- a provider session chasm runs as that chasm session. A session that
-- resumes a provider session chasm didn't start records it when created;
-- every run records the provider session it reports.
CREATE TABLE provider_sessions (
  provider_session_id TEXT PRIMARY KEY,
  session_id          TEXT NOT NULL
);
CREATE INDEX provider_sessions_session ON provider_sessions (session_id);

-- The provider session a session's first run resumes; NULL for one that
-- starts afresh.
ALTER TABLE sessions ADD COLUMN resume_from TEXT;

INSERT OR REPLACE INTO provider_sessions (provider_session_id, session_id)
  SELECT provider_session_id, session_id FROM resume_attempts
  WHERE provider_session_id IS NOT NULL ORDER BY attempt_id;
INSERT OR REPLACE INTO provider_sessions (provider_session_id, session_id)
  SELECT provider_session_id, session_id FROM run_jsonl
  WHERE provider_session_id IS NOT NULL;
