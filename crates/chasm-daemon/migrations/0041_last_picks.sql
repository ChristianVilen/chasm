-- The model and effort the user last picked in the app for a profile's
-- harness, which its next new chat starts with. No row, or a null model,
-- follows the harness's own settings.
CREATE TABLE last_picks (
    profile_id TEXT NOT NULL,
    harness    TEXT NOT NULL,
    model      TEXT,
    effort     TEXT,
    -- The model the effort was picked for.
    effort_of  TEXT,
    PRIMARY KEY (profile_id, harness)
) WITHOUT ROWID;
