-- The agent a session's runs run (chasm_model::Harness::as_str), fixed
-- when the session is created.
ALTER TABLE sessions ADD COLUMN harness TEXT NOT NULL DEFAULT 'claude';
