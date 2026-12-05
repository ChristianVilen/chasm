-- A session allocated before its first send has no run yet: current_run
-- is NULL until the scheduler launches run 1.
CREATE TABLE sessions_new (
  session_id  TEXT PRIMARY KEY,
  profile_id  TEXT NOT NULL,
  cwd         TEXT NOT NULL,
  current_run TEXT,
  created_at  INTEGER NOT NULL
);
INSERT INTO sessions_new (session_id, profile_id, cwd, current_run, created_at)
  SELECT session_id, profile_id, cwd, current_run, created_at FROM sessions;
DROP TABLE sessions;
ALTER TABLE sessions_new RENAME TO sessions;

-- The stored result of every action chasmd decided, by its client-chosen
-- ID. payload_hash is a SHA-256 of the action as chasmd encodes it, so a
-- retry with another payload under the same ID is told apart.
CREATE TABLE receipts (
  action_id    TEXT PRIMARY KEY,
  payload_hash BLOB NOT NULL CHECK (length(payload_hash) = 32),
  result       TEXT NOT NULL,            -- ActResult as JSON
  created_at   INTEGER NOT NULL
);

-- A session's composer draft. No row is revision 0 and empty.
CREATE TABLE drafts (
  session_id TEXT PRIMARY KEY,
  rev        INTEGER NOT NULL,
  text       TEXT NOT NULL
);

-- The latest turn the user has seen, per session; it only moves forward.
CREATE TABLE seen_marks (
  session_id TEXT PRIMARY KEY,
  run        INTEGER NOT NULL,
  turn       INTEGER NOT NULL
);

-- Prompts sent with Send or Resend. A prompt waits as 'queued' until the
-- scheduler moves it to the outbox as intent_id, for run, and marks it
-- 'dispatched' in the same transaction.
CREATE TABLE prompts (
  seq        INTEGER PRIMARY KEY AUTOINCREMENT,
  action_id  TEXT NOT NULL UNIQUE,
  session_id TEXT NOT NULL,
  text       TEXT NOT NULL,
  mode       TEXT NOT NULL CHECK (mode IN ('queue','steer')),
  status     TEXT NOT NULL CHECK (status IN ('queued','dispatched')),
  run        TEXT,
  intent_id  TEXT,
  -- For a prompt written while no turn ran: the session's latest turn then,
  -- as '<run>.<n>', or '' for none. Until a later turn starts, the prompt
  -- holds back the next one, so two prompts never share a turn.
  wait_turn  TEXT,
  queued_at  INTEGER NOT NULL
);
CREATE INDEX prompts_queued ON prompts (session_id, seq) WHERE status = 'queued';
CREATE INDEX prompts_dispatched ON prompts (session_id, run, seq) WHERE status = 'dispatched';
CREATE INDEX prompts_intent ON prompts (intent_id);

-- Set by the Resend or Discard that retired an uncertain, failed or unsent
-- prompt: it no longer offers either.
ALTER TABLE outbox ADD COLUMN retired_by TEXT;
