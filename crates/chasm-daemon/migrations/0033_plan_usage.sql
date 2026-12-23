-- The last plan usage read for a profile's harness, shown after a restart
-- until it can be read again.
CREATE TABLE plan_usage (
    profile_id TEXT NOT NULL,
    harness    TEXT NOT NULL,
    -- The email address of the account it is of.
    account    TEXT NOT NULL,
    -- chasm_model::PlanUsage as JSON.
    usage      TEXT NOT NULL,
    PRIMARY KEY (profile_id, harness)
) WITHOUT ROWID;
