-- The ask_approvals the session's current run was launched with, NULL
-- before its first launch. When it differs from ask_approvals, the
-- scheduler restarts the run once it is idle.
ALTER TABLE sessions ADD COLUMN run_ask_approvals INTEGER;
UPDATE sessions SET run_ask_approvals = ask_approvals WHERE current_run IS NOT NULL;
-- 1 for a stop chasm made to restart the run in a new one (an approvals
-- switch): once it completes, the session is resumed. A stop the user asks
-- for, or a settle, clears it.
ALTER TABLE stop_intents ADD COLUMN restart INTEGER NOT NULL DEFAULT 0;
