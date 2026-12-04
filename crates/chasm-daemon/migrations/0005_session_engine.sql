-- The chasm action an intent carries out, when one does: what attributes a
-- user message or an answered request to it. Raw writes have none.
ALTER TABLE outbox ADD COLUMN action_id TEXT;

-- Claude's session transcript as each agent run left it, copied into the
-- run's directory when the run ended. A resume checks the live transcript
-- against the latest copy before it continues the provider session.
CREATE TABLE run_jsonl (
  session_id          TEXT NOT NULL,
  run_id              TEXT NOT NULL,
  -- The provider session the transcript belongs to; NULL if none was known
  -- by the run's end.
  provider_session_id TEXT,
  -- 'copied': `copy` holds the transcript; 'missing': Claude's file wasn't
  -- found; 'none': no provider session to look for.
  state               TEXT NOT NULL CHECK (state IN ('copied','missing','none')),
  source_path         TEXT,             -- where Claude keeps it
  copy_path           TEXT,             -- the copy in the run's directory
  len                 INTEGER,
  sha256              BLOB,
  recorded_at         INTEGER NOT NULL,
  PRIMARY KEY (session_id, run_id)
);

-- Every `resume` of an ended session, whether it started a run or was
-- blocked by the pre-resume check.
CREATE TABLE resume_attempts (
  attempt_id          INTEGER PRIMARY KEY,
  session_id          TEXT NOT NULL,
  from_run            TEXT NOT NULL,
  -- The run it started; NULL when blocked.
  new_run             TEXT,
  provider_session_id TEXT,
  -- 'match': the transcript is as the last run left it; 'restored': it was
  -- missing and was put back from the copy; 'diverged': something else
  -- changed it; 'unavailable': there is nothing to check it against.
  check_result        TEXT NOT NULL
                      CHECK (check_result IN ('match','restored','diverged','unavailable')),
  detail              TEXT NOT NULL DEFAULT '',
  live_len            INTEGER,
  created_at          INTEGER NOT NULL
);
CREATE INDEX resume_attempts_session ON resume_attempts (session_id, attempt_id);
