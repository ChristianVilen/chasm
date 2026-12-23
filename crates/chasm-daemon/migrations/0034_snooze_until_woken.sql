-- 1 for a snooze only the user ends. Of the others, until_ms NULL snoozes
-- until an urgent cause arises.
ALTER TABLE dispositions ADD COLUMN until_woken INTEGER NOT NULL DEFAULT 0
  CHECK (until_woken = 0
    OR (until_woken = 1 AND kind = 'snoozed' AND until_ms IS NULL));
