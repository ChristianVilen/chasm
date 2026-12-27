-- The tokens each session's agent reported using, and their cost where it
-- reported one: a row per report and model, by the report's place in the
-- session's runs. A rewind takes none back, as they were used. `model` is
-- '' where the report doesn't name it.
CREATE TABLE chat_usage (
    session_id  TEXT NOT NULL,
    run         INTEGER NOT NULL,
    out_offset  INTEGER NOT NULL,
    model       TEXT NOT NULL,
    at_ms       INTEGER NOT NULL,
    -- Input that was neither read from the cache nor written to it.
    input       INTEGER NOT NULL,
    cache_read  INTEGER NOT NULL,
    cache_write INTEGER NOT NULL,
    output      INTEGER NOT NULL,
    cost_usd    REAL,
    PRIMARY KEY (session_id, run, out_offset, model)
) WITHOUT ROWID;

-- How far each session's runs are read for `chat_usage`, written in the
-- transaction that adds the rows. `state` is what later reports are told
-- apart from earlier ones by, as JSON.
CREATE TABLE chat_usage_read (
    session_id TEXT PRIMARY KEY,
    run        INTEGER NOT NULL,
    out_offset INTEGER NOT NULL,
    state      TEXT NOT NULL
) WITHOUT ROWID;
