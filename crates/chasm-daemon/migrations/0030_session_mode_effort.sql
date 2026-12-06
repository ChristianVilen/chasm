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

-- Recalling a session's prompts, the latest queued first.
CREATE INDEX prompts_session_queued ON prompts (session_id, queued_at);
