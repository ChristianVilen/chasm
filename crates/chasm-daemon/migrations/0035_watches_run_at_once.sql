-- A watch is active from when it is added: `state` is never 'draft'. A
-- draft here was never started, so it goes, as does one discarded.
DELETE FROM watch_items WHERE watch IN (SELECT id FROM watches WHERE state = 'draft');
DELETE FROM watches WHERE state = 'draft'
  OR (state = 'ended' AND json_extract(reason, '$.Discarded') IS NOT NULL);
-- A changed program is no reason to pause: a watch paused for one goes on,
-- its next check due at once.
UPDATE watches SET state = 'active', generation = generation + 1, reason = NULL,
  state_ms = CAST(strftime('%s', 'now') AS INTEGER) * 1000,
  failures = 0, inconclusive = 0, next_ms = 0
  WHERE state = 'paused' AND json_extract(reason, '$.ExecutableChanged') IS NOT NULL;
UPDATE watches SET reason = json_object('Other',
    json_object('detail', json_extract(reason, '$.Unsupported.detail')))
  WHERE state = 'paused' AND json_extract(reason, '$.Unsupported') IS NOT NULL;
-- `faults` counts checks that failed for a reason that doesn't pass by
-- itself, since the last complete one; `failures` counts every failed
-- check in a row. `trouble_ms` is when the first of those faults, or of the
-- scans `inconclusive` counts, happened, null after a conclusive scan.
-- `crashes` counts checks in a row chasmd died during.
ALTER TABLE watches ADD COLUMN faults INTEGER NOT NULL DEFAULT 0;
ALTER TABLE watches ADD COLUMN trouble_ms INTEGER;
ALTER TABLE watches ADD COLUMN crashes INTEGER NOT NULL DEFAULT 0;
