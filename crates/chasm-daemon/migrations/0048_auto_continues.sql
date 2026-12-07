-- The prompts chasm sent to continue a turn a rate limit failed, once the
-- limit reset (`agents.auto_continue`): one per rejection episode, keyed
-- by its attention cause id.
CREATE TABLE auto_continues (
  cause_id   TEXT PRIMARY KEY,
  session_id TEXT NOT NULL,
  action_id  TEXT NOT NULL,
  at_ms      INTEGER NOT NULL
);
