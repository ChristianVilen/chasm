-- Persistent store identity, durable remote launch ledger, remote activity
-- log for reconnect summaries, and outstanding report obligations for newly
-- enrolled remote work.

-- store_id identifies this database across controller epochs and restarts.
-- activity_pruned_through is the highest remote_activity.seq removed by
-- retention so clients can detect partial history even when the table is empty.
ALTER TABLE daemon ADD COLUMN store_id TEXT NOT NULL DEFAULT '';
ALTER TABLE daemon ADD COLUMN activity_pruned_through INTEGER NOT NULL DEFAULT 0;

UPDATE daemon
SET store_id = lower(hex(randomblob(16)))
WHERE id = 1 AND store_id = '';

-- Durable idempotent remote launch state, independent of expiring action receipts.
-- digest is NULL only for a pre-submission cancellation tombstone.
CREATE TABLE launch_requests (
  request_id       TEXT PRIMARY KEY NOT NULL,
  digest           TEXT,
  state            TEXT NOT NULL CHECK (
    state IN ('preparing', 'setting_up', 'accepted', 'refused', 'canceled')
  ),
  project_id       TEXT,
  branch           TEXT,
  worktree_path    TEXT,
  request_json     TEXT,
  reservation_json TEXT,
  setup_step       TEXT,
  session_id       TEXT,
  prompt_action_id TEXT,
  error            TEXT,
  created_at       INTEGER NOT NULL,
  updated_at       INTEGER NOT NULL,

  CHECK (state = 'canceled' OR digest IS NOT NULL),
  CHECK (
    state NOT IN ('preparing', 'setting_up')
    OR request_json IS NOT NULL
  ),
  CHECK (
    (state = 'accepted'
      AND session_id IS NOT NULL
      AND prompt_action_id IS NOT NULL
      AND project_id IS NOT NULL
      AND worktree_path IS NOT NULL)
    OR
    (state <> 'accepted'
      AND session_id IS NULL
      AND prompt_action_id IS NULL)
  ),
  CHECK (state <> 'refused' OR error IS NOT NULL)
);

CREATE INDEX launch_requests_pending
ON launch_requests (updated_at)
WHERE state IN ('preparing', 'setting_up');

CREATE UNIQUE INDEX launch_requests_branch
ON launch_requests (project_id, branch)
WHERE state IN ('preparing', 'setting_up')
  AND project_id IS NOT NULL AND branch IS NOT NULL;

CREATE UNIQUE INDEX launch_requests_path
ON launch_requests (worktree_path)
WHERE state IN ('preparing', 'setting_up')
  AND worktree_path IS NOT NULL;

-- Durable event log for "While away" reconnect summaries.
-- cause deduplicates repeated publication during recovery.
CREATE TABLE remote_activity (
  seq               INTEGER PRIMARY KEY AUTOINCREMENT,
  cause             TEXT NOT NULL UNIQUE,
  kind              TEXT NOT NULL CHECK (
    kind IN ('worker_started', 'worker_completed', 'worker_merged')
  ),
  session_id        TEXT NOT NULL,
  parent_session_id TEXT,
  worktree          TEXT,
  project_id        TEXT,
  summary           TEXT,
  created_at        INTEGER NOT NULL
);

-- Durable outstanding report obligations for newly enrolled remote work.
-- Never backfilled from existing local sessions during migration.
CREATE TABLE report_obligations (
  obligation_id     TEXT PRIMARY KEY NOT NULL,
  worker_session_id TEXT NOT NULL,
  parent_session_id TEXT NOT NULL,
  action_id         TEXT,
  kind              TEXT NOT NULL CHECK (kind IN ('turn', 'merge')),
  payload           TEXT,
  settled_at        INTEGER,
  created_at        INTEGER NOT NULL
);

CREATE INDEX report_obligations_open
ON report_obligations (worker_session_id)
WHERE settled_at IS NULL;

-- Durable repository pairings and optional file-copy transfer records.
-- Keeps transfer identity, staging state, departure_tip, and reservation
-- details across daemon restarts and independent of expiring action receipts.

CREATE TABLE repo_pairings (
  pairing_id          TEXT PRIMARY KEY NOT NULL,
  source_store_id     TEXT NOT NULL,
  source_project_id   TEXT NOT NULL,
  dest_store_id       TEXT NOT NULL,
  dest_channel        TEXT NOT NULL,
  dest_project_id     TEXT NOT NULL,
  dest_main_root      TEXT NOT NULL,
  dest_common_git_dir TEXT NOT NULL DEFAULT '',
  origin_url          TEXT,
  created_at          INTEGER NOT NULL,
  updated_at          INTEGER NOT NULL,

  UNIQUE (
    source_store_id,
    source_project_id,
    dest_store_id,
    dest_channel,
    dest_project_id
  )
);

CREATE INDEX repo_pairings_origin
ON repo_pairings (origin_url)
WHERE origin_url IS NOT NULL;

CREATE TABLE transfers (
  transfer_id           TEXT PRIMARY KEY NOT NULL,
  direction             TEXT NOT NULL CHECK (
    direction IN ('incoming', 'outgoing', 'seed', 'return')
  ),
  state                 TEXT NOT NULL CHECK (
    state IN (
      'preparing',
      'receiving',
      'staged',
      'importing',
      'imported',
      'reserved',
      'setting_up',
      'completed',
      'failed',
      'canceled'
    )
  ),
  project_id            TEXT NOT NULL,
  pairing_id            TEXT,
  branch                TEXT,
  worktree_path         TEXT,
  departure_transfer_id TEXT,
  departure_tip         TEXT,
  source_head           TEXT,
  transport_tip         TEXT,
  result_head           TEXT,
  work_tree             TEXT,
  is_wip                INTEGER NOT NULL DEFAULT 0 CHECK (is_wip IN (0, 1)),
  object_format         TEXT NOT NULL DEFAULT 'sha1',
  expected_sha256       TEXT,
  expected_bytes        INTEGER NOT NULL DEFAULT 0 CHECK (expected_bytes >= 0),
  received_bytes        INTEGER NOT NULL DEFAULT 0 CHECK (received_bytes >= 0),
  staging_path          TEXT,
  ref_name              TEXT,
  setup_step            TEXT,
  reservation_json      TEXT,
  manifest_json         TEXT,
  manifest_digest       TEXT,
  launch_request_id     TEXT UNIQUE,
  error_code            TEXT,
  error                 TEXT,
  expires_at            INTEGER,
  created_at            INTEGER NOT NULL,
  updated_at            INTEGER NOT NULL,

  CHECK (received_bytes <= expected_bytes OR expected_bytes = 0)
);

CREATE INDEX transfers_cleanup
ON transfers (expires_at)
WHERE staging_path IS NOT NULL;

CREATE INDEX transfers_departure
ON transfers (departure_transfer_id)
WHERE departure_transfer_id IS NOT NULL;

CREATE UNIQUE INDEX transfers_pending_branch
ON transfers (project_id, branch)
WHERE state IN ('reserved', 'setting_up')
  AND branch IS NOT NULL;

CREATE UNIQUE INDEX transfers_pending_path
ON transfers (worktree_path)
WHERE state IN ('reserved', 'setting_up')
  AND worktree_path IS NOT NULL;
