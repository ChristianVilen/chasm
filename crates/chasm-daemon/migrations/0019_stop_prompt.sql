-- For a prompt written to its agent whose turn the user stopped before it
-- started: the `StopPrompt` action that stopped it. chasmd interrupts the
-- prompt's turn once it starts, as that action.
ALTER TABLE prompts ADD COLUMN stop_action TEXT;
