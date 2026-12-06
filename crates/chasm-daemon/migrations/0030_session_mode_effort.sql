-- The permission mode and reasoning effort the user chose for the
-- session's turns, as for `model` (0024): `mode` is a
-- `chasm_model::AgentMode` name such as `plan`, `effort` one of its
-- harness's efforts such as `high`; NULL leaves the agent's own. Each
-- `*_action` is the action that chose it, which names the outbox intent
-- a run takes it by.
ALTER TABLE sessions ADD COLUMN mode TEXT;
ALTER TABLE sessions ADD COLUMN mode_action TEXT;
ALTER TABLE sessions ADD COLUMN effort TEXT;
ALTER TABLE sessions ADD COLUMN effort_action TEXT;

-- The texts the user sent each session, for the composer to recall,
-- in the order sent (`seq`). A session keeps its latest few hundred,
-- each text once: retention leaves them, unlike `prompts`, which go
-- with their outbox rows.
CREATE TABLE prompt_history (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    text TEXT NOT NULL
);
CREATE INDEX prompt_history_session ON prompt_history (session_id, seq);
INSERT INTO prompt_history (session_id, text)
    SELECT session_id, text FROM prompts p
    WHERE trim(text) <> '' AND NOT EXISTS (SELECT 1 FROM prompts q
        WHERE q.session_id = p.session_id AND q.text = p.text
        AND (q.queued_at, q.seq) > (p.queued_at, p.seq))
    ORDER BY queued_at, seq;
