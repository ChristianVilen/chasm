-- The prompt from which a rewind's catch-up carries the conversation kept
-- (its action ID): set for a rewind to a prompt that joined a running
-- turn, which continues the agent's session before the turn and carries
-- that turn up to the prompt. NULL carries all of it.
ALTER TABLE session_rewinds ADD COLUMN carry_from TEXT;
