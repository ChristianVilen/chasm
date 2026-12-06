-- The model the user chose for the session's turns, one of its harness's
-- models (Claude Code's alias, such as `opus`); NULL leaves the agent's
-- default. `model_action` is the action that chose it: a run takes the
-- choice once, as the outbox intent that action names for the run.
ALTER TABLE sessions ADD COLUMN model TEXT;
ALTER TABLE sessions ADD COLUMN model_action TEXT;
