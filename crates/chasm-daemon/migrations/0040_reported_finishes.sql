-- What became of each session's latest finish that was other agents' to act
-- on (`crate::finish`), which draws no attention while its report is on its
-- way or has arrived. `run` and `turn` name the turn that completed.
CREATE TABLE reported_finishes (
  session_id TEXT PRIMARY KEY,
  run        INTEGER NOT NULL,
  turn       INTEGER NOT NULL,
  -- sent: queued for the agents that prompted the turn; taken: they have it;
  -- failed: one never got it; unread: the user marked the finish unread.
  state      TEXT NOT NULL CHECK (state IN ('sent','taken','failed','unread')),
  -- For `sent`, the prompts that carry the report, JSON: each one's action
  -- and the session it went to.
  prompts    TEXT NOT NULL DEFAULT '[]'
);
