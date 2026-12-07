-- Who sent a prompt the user didn't, as JSON of `PromptSource`: another
-- agent (`chasm agent send` from inside a run), or chasm itself (a rate
-- limit's continuation, a heartbeat). NULL for the user's own prompts.
ALTER TABLE prompts RENAME COLUMN from_session TO source;
UPDATE prompts SET source = '{"Chasm":{"reason":{"RateLimit":{}}}}' WHERE source = 'chasm';
UPDATE prompts SET source = '{"Agent":{"session":"' || source || '"}}'
  WHERE source IS NOT NULL AND source NOT LIKE '{%';
