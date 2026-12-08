-- Commands of an agent the user stopped with a signal, which the agent is
-- told of ahead of its next prompt (`crate::stop_job`). `carried_by` is
-- the action of the prompt that told it, NULL until one did; a prompt
-- whose write failed leaves them to be told again. A process is noted
-- once, by its pid and start.
CREATE TABLE stopped_jobs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    pid INTEGER NOT NULL,
    start_us INTEGER NOT NULL,
    command TEXT NOT NULL,
    stopped_at INTEGER NOT NULL,
    carried_by TEXT,
    UNIQUE (session_id, pid, start_us)
);
CREATE INDEX stopped_jobs_session ON stopped_jobs (session_id, carried_by);
-- 1 for a prompt that carried such notes ahead of its text.
ALTER TABLE prompts ADD COLUMN notes INTEGER NOT NULL DEFAULT 0;
