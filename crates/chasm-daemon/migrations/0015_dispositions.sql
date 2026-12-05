-- What the user set a session aside as. No row is awake at generation 0.
-- A row is never deleted, so its generation only grows: every change of
-- disposition takes the next, and a change chasmd makes by itself (a
-- deadline, an urgent cause) applies only to the generation it read.
-- A snoozed row names the Snooze action that began it, for its undo, and
-- the urgent causes open then (baseline, a JSON array of cause IDs), which
-- don't wake it. until_ms NULL snoozes until an urgent cause arises.
CREATE TABLE dispositions (
  session_id TEXT PRIMARY KEY,
  generation INTEGER NOT NULL CHECK (generation > 0),
  kind       TEXT NOT NULL CHECK (kind IN ('awake', 'snoozed')),
  since_ms   INTEGER,
  until_ms   INTEGER,
  baseline   TEXT,
  action_id  TEXT,
  CHECK (
    (kind = 'awake' AND since_ms IS NULL AND until_ms IS NULL
      AND baseline IS NULL AND action_id IS NULL)
    OR (kind = 'snoozed' AND since_ms IS NOT NULL AND baseline IS NOT NULL
      AND action_id IS NOT NULL)
  )
);
