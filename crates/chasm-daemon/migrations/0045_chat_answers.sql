-- The answers the user gave a session's requests in another session's chat,
-- by the action that gave them: `chat` is the session whose chat it was.
-- An answer in neither this nor `agent_answers` was given in the asking
-- session's own chat, or outside chasm.
CREATE TABLE chat_answers (
  action_id  TEXT PRIMARY KEY,
  session_id TEXT NOT NULL,
  chat       TEXT NOT NULL
);
CREATE INDEX chat_answers_by_session ON chat_answers (session_id);
CREATE INDEX agent_answers_by_session ON agent_answers (session_id);
