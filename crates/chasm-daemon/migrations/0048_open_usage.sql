-- Also counts what agents used in turns they never reported a total for.
-- `open` is 1 for the tokens of model calls that no total has covered yet:
-- each count writes these rows anew, by the last such call's place, while
-- the others stay as they were added. The tables are emptied, so each
-- session is counted from its first run when it is next opened.
DROP TABLE chat_usage;
CREATE TABLE chat_usage (
    session_id  TEXT NOT NULL,
    run         INTEGER NOT NULL,
    out_offset  INTEGER NOT NULL,
    -- '' where the report doesn't name it.
    model       TEXT NOT NULL,
    open        INTEGER NOT NULL,
    at_ms       INTEGER NOT NULL,
    -- Input that was neither read from the cache nor written to it.
    input       INTEGER NOT NULL,
    cache_read  INTEGER NOT NULL,
    cache_write INTEGER NOT NULL,
    output      INTEGER NOT NULL,
    cost_usd    REAL,
    PRIMARY KEY (session_id, run, out_offset, model, open)
) WITHOUT ROWID;
DELETE FROM chat_usage_read;
