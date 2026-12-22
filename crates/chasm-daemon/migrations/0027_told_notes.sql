-- What a note tells the agent ahead of its next prompt, for one of anything
-- but a command the user stopped (`crate::stop_job`). Such a note has pid 0
-- and the time of the action it is about as `start_us`.
ALTER TABLE stopped_jobs ADD COLUMN told TEXT;
