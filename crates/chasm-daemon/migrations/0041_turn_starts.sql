-- Set once the prompt went to the agent and started a turn: a checkpoint
-- is taken while the prompt is readied, which may then go differently or
-- not at all. A started prompt with no checkpoint gets a `failed` row, so
-- the turn before it still ends there. `evicted`: retention deleted the
-- checkpoint to keep the session's latest.
ALTER TABLE turn_checkpoints ADD COLUMN started INTEGER NOT NULL DEFAULT 0;
UPDATE turn_checkpoints SET started = 1;
