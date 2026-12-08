-- A chasm.sqlite as the migrations 0001_schema.sql replaced left it at
-- version 53, the second to last of them (applied one by one, as chasmd built
-- from b98d55f does), holding a project and two sessions. Load it and set
-- user_version to 53.
PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
CREATE TABLE daemon (
  id    INTEGER PRIMARY KEY CHECK (id = 1),
  epoch INTEGER NOT NULL
, layouts_since INTEGER, layouts_adopted_at INTEGER, receipts_pruned_before INTEGER NOT NULL DEFAULT 0);
INSERT INTO daemon VALUES(1,7,1700000000000,1700000000500,0);
CREATE TABLE outbox (
  intent_id  TEXT PRIMARY KEY,          -- dispatch:<session>:<run>:<prompt>, ...
  session_id TEXT NOT NULL,
  run_id     TEXT NOT NULL,
  req_id     BLOB NOT NULL UNIQUE CHECK (length(req_id) = 16),  -- derived from intent_id
  kind       TEXT NOT NULL,
  payload    BLOB NOT NULL,
  status     TEXT NOT NULL CHECK (status IN ('pending','written','uncertain','failed','unsent')),
  created_at INTEGER NOT NULL
, seq INTEGER, action_id TEXT, retired_by TEXT);
CREATE TABLE runs (
  session_id  TEXT NOT NULL,
  run_id      TEXT NOT NULL,
  end_reason  TEXT NOT NULL CHECK (end_reason IN ('exited','shim_crash','host_restart','spawn_failed')),
  exit_status INTEGER,
  exit_signal INTEGER,
  ended_at    INTEGER NOT NULL,
  sealed_at   INTEGER, spool_broken_at INTEGER, end_detail TEXT, restarted INTEGER NOT NULL DEFAULT 0, idle_stopped INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (session_id, run_id)
);
CREATE TABLE resume_attempts (
  attempt_id          INTEGER PRIMARY KEY,
  session_id          TEXT NOT NULL,
  from_run            TEXT NOT NULL,
  -- The run it started; NULL when blocked.
  new_run             TEXT,
  provider_session_id TEXT,
  -- 'match': the transcript is as the last run left it; 'restored': it was
  -- missing and was put back from the copy; 'diverged': something else
  -- changed it; 'unavailable': there is nothing to check it against.
  check_result        TEXT NOT NULL
                      CHECK (check_result IN ('match','restored','diverged','unavailable')),
  detail              TEXT NOT NULL DEFAULT '',
  live_len            INTEGER,
  created_at          INTEGER NOT NULL
);
CREATE TABLE projects (
  project_id     TEXT PRIMARY KEY,           -- ULID
  common_git_dir TEXT NOT NULL UNIQUE,
  root           TEXT NOT NULL,              -- the main worktree
  name           TEXT NOT NULL,
  created_at     INTEGER NOT NULL
, last_harness TEXT);
INSERT INTO projects VALUES('01JPROJECT0000000000000000','/src/app/.git','/src/app','app',1700000000000,NULL);
CREATE TABLE ui_state (
  id    INTEGER PRIMARY KEY CHECK (id = 1),
  blob  TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS "sessions" (
  session_id  TEXT PRIMARY KEY,
  profile_id  TEXT NOT NULL,
  cwd         TEXT NOT NULL,
  current_run TEXT,
  created_at  INTEGER NOT NULL
, resume_from TEXT, harness TEXT NOT NULL DEFAULT 'claude', ask_approvals INTEGER NOT NULL DEFAULT 0, model TEXT, model_action TEXT, run_ask_approvals INTEGER, mode TEXT, mode_action TEXT, effort TEXT, effort_action TEXT, discardable INTEGER NOT NULL DEFAULT 0, renamed TEXT, generated_title TEXT, title_claimed INTEGER NOT NULL DEFAULT 0);
INSERT INTO sessions VALUES('01JSESSIONA000000000000000','default','/src/app',NULL,1700000001000,NULL,'claude',0,NULL,NULL,NULL,NULL,NULL,NULL,NULL,0,'first',NULL,0);
INSERT INTO sessions VALUES('01JSESSIONB000000000000000','default','/src/app',NULL,1700000002000,NULL,'codex',0,NULL,NULL,NULL,NULL,NULL,NULL,NULL,0,NULL,NULL,0);
CREATE TABLE receipts (
  action_id    TEXT PRIMARY KEY,
  payload_hash BLOB NOT NULL CHECK (length(payload_hash) = 32),
  result       TEXT NOT NULL,            -- ActResult as JSON
  created_at   INTEGER NOT NULL
);
CREATE TABLE drafts (
  session_id TEXT PRIMARY KEY,
  rev        INTEGER NOT NULL,
  text       TEXT NOT NULL
, attachments TEXT NOT NULL DEFAULT '[]');
CREATE TABLE seen_marks (
  session_id TEXT PRIMARY KEY,
  run        INTEGER NOT NULL,
  turn       INTEGER NOT NULL
);
CREATE TABLE prompts (
  seq        INTEGER PRIMARY KEY AUTOINCREMENT,
  action_id  TEXT NOT NULL UNIQUE,
  session_id TEXT NOT NULL,
  text       TEXT NOT NULL,
  mode       TEXT NOT NULL CHECK (mode IN ('queue','steer')),
  status     TEXT NOT NULL CHECK (status IN ('queued','dispatched')),
  run        TEXT,
  intent_id  TEXT,
  -- For a prompt written while no turn ran: the session's latest turn then,
  -- as '<run>.<n>', or '' for none. Until a later turn starts, the prompt
  -- holds back the next one, so two prompts never share a turn.
  wait_turn  TEXT,
  queued_at  INTEGER NOT NULL
, resume_from TEXT, attachments TEXT NOT NULL DEFAULT '[]', source TEXT, catch_up TEXT, notes INTEGER NOT NULL DEFAULT 0);
CREATE TABLE terminals (
  terminal_id TEXT PRIMARY KEY,
  project_id  TEXT NOT NULL,
  worktree    TEXT NOT NULL,             -- WorktreeRef path, fixed
  kind        TEXT NOT NULL CHECK (kind IN ('shell','popup')),
  current_run TEXT NOT NULL,
  created_at  INTEGER NOT NULL,
  -- Set by CloseTerminal; the current run is ended through its shim.
  closed_at   INTEGER
, one_shot INTEGER NOT NULL DEFAULT 0, remain_on_exit INTEGER NOT NULL DEFAULT 0);
CREATE TABLE terminal_runs (
  terminal_id  TEXT NOT NULL REFERENCES terminals (terminal_id),
  run_id       TEXT NOT NULL,
  launch_cwd   TEXT NOT NULL,
  reported_cwd TEXT, command TEXT, command_name TEXT, last_activity_at INTEGER,
  PRIMARY KEY (terminal_id, run_id)
);
CREATE TABLE worktree_layouts (
  project_id TEXT NOT NULL,
  worktree   TEXT NOT NULL,             -- WorktreeRef path
  rev        INTEGER NOT NULL CHECK (rev > 0),
  body       TEXT,
  bytes      INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (project_id, worktree)
);
CREATE TABLE workspace_selection (
  id         INTEGER PRIMARY KEY CHECK (id = 1),
  rev        INTEGER NOT NULL CHECK (rev > 0),
  project_id TEXT NOT NULL,
  worktree   TEXT NOT NULL
);
CREATE TABLE stop_intents (
  session_id   TEXT NOT NULL,
  run_id       TEXT NOT NULL,
  requested_ms INTEGER NOT NULL,
  term_ms      INTEGER,
  completed_ms INTEGER,
  failed       TEXT, restart INTEGER NOT NULL DEFAULT 0, idle INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (session_id, run_id)
);
CREATE TABLE IF NOT EXISTS "dispositions" (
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
CREATE TABLE provider_sessions (
  provider_session_id TEXT PRIMARY KEY,
  session_id          TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS "run_jsonl" (
  session_id          TEXT NOT NULL,
  run_id              TEXT NOT NULL,
  provider_session_id TEXT,
  state               TEXT NOT NULL
                      CHECK (state IN ('copied','linked','missing','none')),
  source_path         TEXT,
  copy_path           TEXT,
  len                 INTEGER,
  sha256              BLOB,
  recorded_at         INTEGER NOT NULL,
  PRIMARY KEY (session_id, run_id)
);
CREATE TABLE pull_requests (
    project_id TEXT NOT NULL,
    head TEXT NOT NULL,
    branch TEXT NOT NULL,
    bases TEXT NOT NULL,
    pr TEXT,
    oid TEXT,
    checked_at INTEGER NOT NULL,
    PRIMARY KEY (project_id, head, branch, bases)
);
CREATE TABLE worktree_ops (
  op_id          TEXT PRIMARY KEY,
  kind           TEXT NOT NULL CHECK (kind IN ('create', 'restore', 'remove')),
  project_id     TEXT NOT NULL,
  state          TEXT NOT NULL CHECK (state IN ('running', 'failed', 'interrupted')),
  plan           TEXT NOT NULL,             -- JSON, chasm-worktree's plan
  request        TEXT NOT NULL,             -- JSON: prompt, agent, token
  step           INTEGER NOT NULL,
  log            TEXT NOT NULL DEFAULT '[]', -- JSON, the latest lines
  log_truncated  INTEGER NOT NULL DEFAULT 0,
  failure        TEXT,                      -- JSON WorktreeFailure, when failed
  pending_action TEXT,
  pending_hash   BLOB CHECK (pending_hash IS NULL OR length(pending_hash) = 32),
  hook_pid       INTEGER,
  hook_start_us  INTEGER,
  started_at     INTEGER NOT NULL,
  updated_at     INTEGER NOT NULL
, session_id TEXT, path TEXT, attempt TEXT);
CREATE TABLE prompt_history (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    text TEXT NOT NULL
);
CREATE TABLE session_forks (
    session_id TEXT PRIMARY KEY,
    source_session TEXT NOT NULL,
    resume_at TEXT NOT NULL,
    items TEXT NOT NULL
);
CREATE TABLE turn_checkpoints (
    session_id TEXT NOT NULL,
    action_id TEXT NOT NULL,
    status TEXT NOT NULL,
    detail TEXT,
    top TEXT,
    created_at INTEGER NOT NULL, started INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (session_id, action_id)
) WITHOUT ROWID;
CREATE TABLE session_rewinds (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    action_id TEXT NOT NULL UNIQUE,
    session_id TEXT NOT NULL,
    prompt_action TEXT NOT NULL,
    prompt_text TEXT NOT NULL,
    cut_run TEXT NOT NULL,
    cut_seq INTEGER NOT NULL,
    after_run TEXT NOT NULL,
    provider TEXT,
    resume_at TEXT,
    continued_by TEXT,
    files TEXT NOT NULL,
    top TEXT,
    undo_ref TEXT,
    catch_up INTEGER NOT NULL DEFAULT 0,
    discarded TEXT NOT NULL DEFAULT '[]',
    created_at INTEGER NOT NULL
);
CREATE TABLE rewind_files (
    action_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('rewind', 'undo')),
    session_id TEXT NOT NULL,
    rewind TEXT NOT NULL,
    top TEXT NOT NULL,
    target TEXT NOT NULL,
    keep TEXT NOT NULL,
    plan TEXT,
    started_at INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE session_handovers (
    session_id TEXT PRIMARY KEY,
    action_id TEXT NOT NULL UNIQUE,
    source_session TEXT NOT NULL,
    source_harness TEXT NOT NULL,
    items TEXT NOT NULL
);
CREATE TABLE dropped_refs (
    top TEXT NOT NULL,
    ref TEXT NOT NULL,
    PRIMARY KEY (top, ref)
) WITHOUT ROWID;
CREATE TABLE draft_stash (
  seq         INTEGER PRIMARY KEY AUTOINCREMENT,
  stash_id    TEXT NOT NULL UNIQUE,
  session_id  TEXT NOT NULL,
  text        TEXT NOT NULL,
  attachments TEXT NOT NULL DEFAULT '[]',
  stashed_at  INTEGER NOT NULL
);
CREATE TABLE auto_continues (
  cause_id   TEXT PRIMARY KEY,
  session_id TEXT NOT NULL,
  action_id  TEXT NOT NULL,
  at_ms      INTEGER NOT NULL
);
CREATE TABLE schedules (
  id                TEXT PRIMARY KEY,
  kind              TEXT NOT NULL,
  name              TEXT,
  session_id        TEXT,
  prompt            TEXT NOT NULL,
  -- JSON of `HeartbeatCadence`.
  cadence           TEXT NOT NULL,
  created_by        TEXT,
  created_ms        INTEGER NOT NULL,
  anchor_ms         INTEGER NOT NULL,
  expires_ms        INTEGER,
  max_runs          INTEGER,
  -- Wakes admitted.
  runs              INTEGER NOT NULL DEFAULT 0,
  next_ms           INTEGER,
  pending_ms        INTEGER,
  last_coalesced_ms INTEGER,
  -- Why it ended: fired, removed, expired, max_runs or settled.
  ended             TEXT,
  ended_ms          INTEGER
);
CREATE TABLE stopped_jobs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    pid INTEGER NOT NULL,
    start_us INTEGER NOT NULL,
    command TEXT NOT NULL,
    stopped_at INTEGER NOT NULL,
    carried_by TEXT,
    UNIQUE (session_id, pid, start_us)
);
CREATE TABLE claude_configs (
  session_id  TEXT NOT NULL,
  run_id      TEXT NOT NULL,
  config_dir  TEXT,
  recorded_at INTEGER NOT NULL,
  PRIMARY KEY (session_id, run_id)
);
INSERT INTO sqlite_sequence VALUES('prompt_history',0);
CREATE INDEX outbox_pending ON outbox (session_id, run_id) WHERE status = 'pending';
CREATE UNIQUE INDEX outbox_seq ON outbox (seq);
CREATE INDEX resume_attempts_session ON resume_attempts (session_id, attempt_id);
CREATE INDEX prompts_queued ON prompts (session_id, seq) WHERE status = 'queued';
CREATE INDEX prompts_dispatched ON prompts (session_id, run, seq) WHERE status = 'dispatched';
CREATE INDEX prompts_intent ON prompts (intent_id);
CREATE UNIQUE INDEX terminals_popup ON terminals (project_id, worktree)
  WHERE kind = 'popup' AND closed_at IS NULL;
CREATE INDEX stop_intents_pending ON stop_intents (session_id)
  WHERE completed_ms IS NULL;
CREATE INDEX provider_sessions_session ON provider_sessions (session_id);
CREATE UNIQUE INDEX worktree_ops_pending ON worktree_ops (pending_action)
  WHERE pending_action IS NOT NULL;
CREATE INDEX receipts_created ON receipts (created_at);
CREATE INDEX outbox_settled ON outbox (created_at) WHERE status <> 'pending';
CREATE INDEX resume_attempts_created ON resume_attempts (created_at);
CREATE INDEX prompt_history_session ON prompt_history (session_id, seq);
CREATE UNIQUE INDEX worktree_ops_session ON worktree_ops (session_id)
  WHERE session_id IS NOT NULL;
CREATE INDEX session_rewinds_session ON session_rewinds (session_id, seq);
CREATE INDEX draft_stash_session ON draft_stash (session_id, seq);
CREATE INDEX schedules_session ON schedules (session_id);
CREATE UNIQUE INDEX schedules_live_name ON schedules (session_id, name)
  WHERE name IS NOT NULL AND ended IS NULL;
CREATE INDEX stopped_jobs_session ON stopped_jobs (session_id, carried_by);
CREATE INDEX claude_configs_dir ON claude_configs (config_dir);
COMMIT;
