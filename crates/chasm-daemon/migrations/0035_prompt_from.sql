-- The chasm session whose agent sent a prompt (`chasm agent send` from
-- inside a run chasm started), as `Action::Send`'s `from` names it; NULL
-- for the user's own prompts.
ALTER TABLE prompts ADD COLUMN from_session TEXT;
