-- 1 for a stop chasm made of a run that waited too long for a prompt
-- (`agents.idle_stop`): the session goes on, and its next prompt resumes
-- it. A stop the user asks for, or a settle, clears it.
ALTER TABLE stop_intents ADD COLUMN idle INTEGER NOT NULL DEFAULT 0;
-- 1 for a run that ended in such a stop, as its stop intent said when the
-- end was recorded.
ALTER TABLE runs ADD COLUMN idle_stopped INTEGER NOT NULL DEFAULT 0;
