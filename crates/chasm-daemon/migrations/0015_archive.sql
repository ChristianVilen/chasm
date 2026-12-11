CREATE TABLE dispositions_new (
  session_id TEXT PRIMARY KEY,
  generation INTEGER NOT NULL CHECK (generation > 0),
  kind       TEXT NOT NULL CHECK (kind IN ('awake', 'snoozed', 'archived')),
  since_ms   INTEGER,
  until_ms   INTEGER,
  baseline   TEXT,
  action_id  TEXT,
  CHECK (
    (kind = 'awake' AND since_ms IS NULL AND until_ms IS NULL
      AND baseline IS NULL AND action_id IS NULL)
    OR (kind = 'snoozed' AND since_ms IS NOT NULL AND baseline IS NOT NULL
      AND action_id IS NOT NULL)
    OR (kind = 'archived' AND since_ms IS NOT NULL AND until_ms IS NULL
      AND baseline IS NULL AND action_id IS NOT NULL)
  )
);
INSERT INTO dispositions_new
  SELECT session_id, generation, CASE kind WHEN 'settled' THEN 'archived' ELSE kind END,
         since_ms, until_ms, baseline, action_id
  FROM dispositions;
DROP TABLE dispositions;
ALTER TABLE dispositions_new RENAME TO dispositions;

UPDATE schedules SET ended = 'archived' WHERE ended = 'settled';

-- Receipts store ActResult as JSON. Only the rejection tag names the
-- disposition. The payload hash identifies the original request.
UPDATE receipts
  SET result = json_set(result, '$.Rejected.reason', json('{"Archived":{}}'))
  WHERE json_valid(result) AND json_type(result, '$.Rejected.reason.Settled') = 'object';
