-- Whether the session's agent asks the user before it runs a tool, for a
-- harness that can run tools without asking (agy's
-- --dangerously-skip-permissions when 0). Fixed when the session is
-- created.
ALTER TABLE sessions ADD COLUMN ask_approvals INTEGER NOT NULL DEFAULT 0;
