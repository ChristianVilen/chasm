-- A session can be settled: archived, out of the Focus list and its
-- attention, with its run stopped, until it is restored. A settled row
-- names the Settle action that settled it, for its undo, and when.
CREATE TABLE dispositions_new (
  session_id TEXT PRIMARY KEY,
  generation INTEGER NOT NULL CHECK (generation > 0),
  kind       TEXT NOT NULL CHECK (kind IN ('awake', 'snoozed', 'settled')),
  since_ms   INTEGER,
  until_ms   INTEGER,
  baseline   TEXT,
  action_id  TEXT,
  CHECK (
    (kind = 'awake' AND since_ms IS NULL AND until_ms IS NULL
      AND baseline IS NULL AND action_id IS NULL)
    OR (kind = 'snoozed' AND since_ms IS NOT NULL AND baseline IS NOT NULL
      AND action_id IS NOT NULL)
    OR (kind = 'settled' AND since_ms IS NOT NULL AND until_ms IS NULL
      AND baseline IS NULL AND action_id IS NOT NULL)
  )
);
INSERT INTO dispositions_new
  (session_id, generation, kind, since_ms, until_ms, baseline, action_id)
  SELECT session_id, generation, kind, since_ms, until_ms, baseline, action_id
  FROM dispositions;
DROP TABLE dispositions;
ALTER TABLE dispositions_new RENAME TO dispositions;
