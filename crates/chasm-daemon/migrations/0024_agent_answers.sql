-- The answers agents gave other agents' requests (`chasm agent answer`,
-- `approve`, `deny`), by the action that gave them: a request answered by
-- any other action, or by none, the user answered (`crate::report`).
-- `session_id` is the session whose request it answered, `from_session`
-- the agent that answered it.
CREATE TABLE agent_answers (
  action_id    TEXT PRIMARY KEY,
  session_id   TEXT NOT NULL,
  from_session TEXT NOT NULL,
  at_ms        INTEGER NOT NULL
);
