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
-- Filled from `prompts` as `crate::prompts::remember` would have, in the
-- order they were queued: no text that is only whitespace (Unicode's, as
-- Rust's `trim`) or over 1 MiB, each text at its latest sending, a
-- session's latest 200.
INSERT INTO prompt_history (session_id, text)
    SELECT session_id, text FROM (
        SELECT session_id, text, seq, row_number() OVER (
            PARTITION BY session_id ORDER BY seq DESC) AS latest
        FROM (
            SELECT session_id, text, seq, row_number() OVER (
                PARTITION BY session_id, text ORDER BY seq DESC) AS sent
            FROM prompts
            WHERE trim(text, char(9, 10, 11, 12, 13, 32, 133, 160, 5760, 8192, 8193,
                8194, 8195, 8196, 8197, 8198, 8199, 8200, 8201, 8202, 8232, 8233, 8239,
                8287, 12288)) <> ''
            AND length(CAST(text AS BLOB)) <= 1048576)
        WHERE sent = 1)
    WHERE latest <= 200
    ORDER BY seq;
