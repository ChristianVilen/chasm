-- Background watches (`crate::watches`): recurring checks of reviewed
-- sources whose matches show in the session that owns the watch.
--
-- `spec` is the JSON of the watch's revision (`WatchSpec`). Its proposal
-- is fixed once the watch leaves `draft`; the user resuming it may pin its
-- programs again, at the same revision. `generation` grows on every
-- pause, resume and end, so a check claimed before one can't commit after
-- it. `reason` is JSON of why it is paused (`WatchPause`) or ended
-- (`WatchEnd`), since `state_ms`. `expires_ms` is fixed when it starts.
-- `failures` counts checks in a row that failed, `inconclusive` complete
-- scans in a row that found only uncertain candidates.
CREATE TABLE watches (
  id TEXT PRIMARY KEY,
  session TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
  spec TEXT NOT NULL,
  state TEXT NOT NULL CHECK(state IN ('draft','active','paused','ended')),
  generation INTEGER NOT NULL DEFAULT 0,
  created_ms INTEGER NOT NULL,
  state_ms INTEGER,
  anchor_ms INTEGER,
  next_ms INTEGER,
  expires_ms INTEGER,
  baseline_done INTEGER NOT NULL DEFAULT 0,
  attempts INTEGER NOT NULL DEFAULT 0,
  failures INTEGER NOT NULL DEFAULT 0,
  inconclusive INTEGER NOT NULL DEFAULT 0,
  last_ok_ms INTEGER,
  reason TEXT
);
CREATE INDEX watches_due ON watches(next_ms) WHERE state='active';
CREATE INDEX watches_owner ON watches(session, state);
-- What a watch remembers of each item, by its key as JSON `[source, id]`.
-- `seen_run` is the run whose scan last held the item, 0 for a seed never
-- scanned; the least recently seen are forgotten beyond a watch's cap.
-- `content` is a hash of the item's judged content when it was last
-- judged, kept only by a watch that reports changes.
CREATE TABLE watch_items (
  watch TEXT NOT NULL REFERENCES watches(id) ON DELETE CASCADE,
  item_key TEXT NOT NULL,
  last_yes INTEGER,
  reported INTEGER NOT NULL DEFAULT 0,
  pending_new INTEGER NOT NULL DEFAULT 0,
  seen_run INTEGER NOT NULL DEFAULT 0,
  content INTEGER,
  PRIMARY KEY(watch, item_key)
);
CREATE INDEX watch_items_seen ON watch_items(watch, seen_run);
-- A watch's recent checks. `result` is JSON of `WatchRunOutcome`; one
-- without `ended_ms` is the watch's open claim.
CREATE TABLE watch_runs (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  watch TEXT NOT NULL REFERENCES watches(id) ON DELETE CASCADE,
  generation INTEGER NOT NULL,
  started_ms INTEGER NOT NULL,
  ended_ms INTEGER,
  result TEXT
);
CREATE UNIQUE INDEX watch_running ON watch_runs(watch) WHERE ended_ms IS NULL;
CREATE INDEX watch_recent ON watch_runs(watch, id);
-- One finding batch per run, kept with the session after its run summary
-- is pruned. `body` is JSON of the card; `carried_by` the prompt that
-- carried it to the session's agent.
CREATE TABLE watch_findings (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  watch TEXT NOT NULL REFERENCES watches(id) ON DELETE CASCADE,
  run_id INTEGER NOT NULL UNIQUE,
  at_ms INTEGER NOT NULL,
  body TEXT NOT NULL,
  carried_by TEXT
);
CREATE INDEX watch_cards ON watch_findings(watch, id);
-- The newest finding the prompt carries findings up to: the newest when the
-- user sent it, or for chasm's prompt about new findings when the latest
-- arrived; null for prompts that carry no findings.
ALTER TABLE prompts ADD COLUMN finding_cutoff INTEGER;
