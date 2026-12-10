-- 1 for a stop chasm made of what a crashed run left: the run's end is
-- recorded, its processes were sent SIGTERM, and the stop worker kills what
-- is still left after the grace. It draws no stop of its own: the run's end
-- still draws attention, and the stop shows only once it has failed. A
-- resume from a run waits for its stop, of either kind, to complete.
ALTER TABLE stop_intents ADD COLUMN cleanup INTEGER NOT NULL DEFAULT 0;
