-- What a side chat's first prompt carries ahead of the question, made when
-- the side chat started (`carry_text`), and the action that started it,
-- which names the prompt that carries it in `prompts.catch_up`. NULL for
-- any other session's fork.
ALTER TABLE session_forks ADD COLUMN carry_action TEXT;
ALTER TABLE session_forks ADD COLUMN carry_text TEXT;
