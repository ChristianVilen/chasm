-- The controller epoch. chasmd raises it on every start and sends it in
-- every shim Hello, so a restarted chasmd fences its predecessor.
-- receipts_pruned_before is the cutoff before which action IDs' receipts may
-- have been deleted by the retention pass (crate::prune); it never moves back.
CREATE TABLE daemon (
  id                     INTEGER PRIMARY KEY CHECK (id = 1),
  epoch                  INTEGER NOT NULL,
  receipts_pruned_before INTEGER NOT NULL DEFAULT 0
);
INSERT INTO daemon (id, epoch) VALUES (1, 0);

-- Durable intents. Each row targets one run (one child process), so a
-- pending write is never carried into a later run of its session. A run is
-- identified by (session_id, run_id); run IDs are only unique per session.
CREATE TABLE outbox (
  intent_id  TEXT PRIMARY KEY,          -- dispatch:<session>:<run>:<prompt>, ...
  session_id TEXT NOT NULL,
  run_id     TEXT NOT NULL,
  req_id     BLOB NOT NULL UNIQUE CHECK (length(req_id) = 16),  -- derived from intent_id
  kind       TEXT NOT NULL,
  payload    BLOB NOT NULL,
  status     TEXT NOT NULL CHECK (status IN ('pending','written','uncertain','failed','unsent')),
  created_at INTEGER NOT NULL,
  -- The order intents were enqueued in, which dispatch follows. created_at
  -- is wall-clock time and can go backwards.
  seq        INTEGER,
  -- The chasm action an intent carries out, when one does: what attributes a
  -- user message or an answered request to it. Raw writes have none.
  action_id  TEXT,
  -- Set by the Resend or Discard that retired an uncertain, failed or
  -- unsent prompt: it no longer offers either.
  retired_by TEXT
);
CREATE INDEX outbox_pending ON outbox (session_id, run_id) WHERE status = 'pending';
CREATE UNIQUE INDEX outbox_seq ON outbox (seq);
CREATE INDEX outbox_settled ON outbox (created_at) WHERE status <> 'pending';

-- Runs that have ended, as recovery found them. sealed_at stays NULL until
-- the run's files are archived; until then the live directory is kept.
CREATE TABLE runs (
  session_id  TEXT NOT NULL,
  run_id      TEXT NOT NULL,
  end_reason  TEXT NOT NULL CHECK (end_reason IN ('exited','shim_crash','host_restart','spawn_failed')),
  exit_status INTEGER,
  exit_signal INTEGER,
  ended_at    INTEGER NOT NULL,
  sealed_at   INTEGER,
  -- Where a run's out.bin stops having the child's stdout, if the shim's
  -- spool broke: later output was dropped, so the spool is not the whole run.
  spool_broken_at INTEGER,
  -- Why a run ended, in words, when chasmd knows more than its end_reason: a
  -- start that failed before its shim ran says what was missing.
  end_detail  TEXT,
  -- 1 for a run that ended in a stop chasm made to restart it in a new run
  -- (an approvals switch), as its stop intent said when the end was recorded.
  restarted    INTEGER NOT NULL DEFAULT 0,
  -- 1 for a run that ended in an idle stop, as its stop intent said when the
  -- end was recorded.
  idle_stopped INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (session_id, run_id)
);

-- Claude's session transcript as each agent run left it, copied into the
-- run's directory when the run ended. A resume checks the live transcript
-- against the latest copy before it continues the provider session.
CREATE TABLE run_jsonl (
  session_id          TEXT NOT NULL,
  run_id              TEXT NOT NULL,
  -- The provider session the transcript belongs to; NULL if none was known
  -- by the run's end.
  provider_session_id TEXT,
  -- 'copied': `copy` holds the transcript; 'linked': the run's directory
  -- links to Claude's file; 'missing': Claude's file wasn't found; 'none':
  -- no provider session to look for.
  state               TEXT NOT NULL CHECK (state IN ('copied','linked','missing','none')),
  source_path         TEXT,             -- where Claude keeps it
  copy_path           TEXT,             -- the copy in the run's directory
  len                 INTEGER,
  sha256              BLOB,
  recorded_at         INTEGER NOT NULL,
  PRIMARY KEY (session_id, run_id)
);

-- Every `resume` of an ended session, whether it started a run or was
-- blocked by the pre-resume check.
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
CREATE INDEX resume_attempts_session ON resume_attempts (session_id, attempt_id);
CREATE INDEX resume_attempts_created ON resume_attempts (created_at);

-- Projects in the sidebar: git repositories, keyed by their canonical
-- common git dir. Added by `chasm ctl project add` and found from session
-- working directories; their worktrees are read from git, not stored.
CREATE TABLE projects (
  project_id     TEXT PRIMARY KEY,           -- ULID
  common_git_dir TEXT NOT NULL UNIQUE,
  root           TEXT NOT NULL,              -- the main worktree
  name           TEXT NOT NULL,
  created_at     INTEGER NOT NULL,
  -- The harness of the session a project was last prompted in, the default
  -- of its next one.
  last_harness   TEXT
);

-- The app's UI state, one opaque blob chasmd keeps for it.
CREATE TABLE ui_state (
  id    INTEGER PRIMARY KEY CHECK (id = 1),
  blob  TEXT NOT NULL
);

-- Sessions chasmd started, and the run that is current for each. A session
-- allocated before its first send has no run yet: current_run is NULL until
-- the scheduler launches run 1.
CREATE TABLE sessions (
  session_id  TEXT PRIMARY KEY,
  profile_id  TEXT NOT NULL,           -- whose environment its runs get
  cwd         TEXT NOT NULL,
  current_run TEXT,
  created_at  INTEGER NOT NULL,
  -- The provider session the session's first run resumes; NULL for one that
  -- starts afresh.
  resume_from TEXT,
  -- The agent a session's runs run (chasm_model::Harness::as_str), fixed
  -- when the session is created.
  harness     TEXT NOT NULL DEFAULT 'claude',
  -- Whether the session's agent asks the user before it runs a tool, for a
  -- harness that can run tools without asking. Fixed when the session is
  -- created.
  ask_approvals INTEGER NOT NULL DEFAULT 0,
  -- The model the user chose for the session's turns, one of its harness's
  -- models; NULL leaves the agent's default. `model_action` is the action
  -- that chose it: a run takes the choice once, as the outbox intent that
  -- action names for the run.
  model       TEXT,
  model_action TEXT,
  -- The ask_approvals the session's current run was launched with, NULL
  -- before its first launch. When it differs from ask_approvals, the
  -- scheduler restarts the run once it is idle.
  run_ask_approvals INTEGER,
  -- The permission mode and reasoning effort the user chose for the
  -- session's turns, as for `model`: `mode` is a `chasm_model::AgentMode`
  -- name such as `plan`, `effort` one of its harness's efforts such as
  -- `high`; NULL leaves the agent's own. Each `*_action` is the action that
  -- chose it, which names the outbox intent a run takes it by.
  mode        TEXT,
  mode_action TEXT,
  effort      TEXT,
  effort_action TEXT,
  -- A session made as a blank tab, which goes when it is closed or settled
  -- before it was ever sent anything or holds a draft.
  discardable INTEGER NOT NULL DEFAULT 0,
  -- What chasm calls a session besides its agent's own name for it: the
  -- name the user gave it, which stands over every other, and the title
  -- chasm generated after its first turn (`titles.generate`), which only its
  -- first prompt stands under. `title_claimed` is 1 once a generation was
  -- started, so each session is asked about at most once.
  renamed     TEXT,
  generated_title TEXT,
  title_claimed INTEGER NOT NULL DEFAULT 0
);

-- The stored result of every action chasmd decided, by its client-chosen
-- ID. payload_hash is a SHA-256 of the action as chasmd encodes it, so a
-- retry with another payload under the same ID is told apart.
CREATE TABLE receipts (
  action_id    TEXT PRIMARY KEY,
  payload_hash BLOB NOT NULL CHECK (length(payload_hash) = 32),
  result       TEXT NOT NULL,            -- ActResult as JSON
  created_at   INTEGER NOT NULL
);
CREATE INDEX receipts_created ON receipts (created_at);

-- A session's composer draft. No row is revision 0 and empty. `attachments`
-- is the protocol's `Vec<Attachment>` in JSON; their bytes are in the
-- channel's attachment store.
CREATE TABLE drafts (
  session_id  TEXT PRIMARY KEY,
  rev         INTEGER NOT NULL,
  text        TEXT NOT NULL,
  attachments TEXT NOT NULL DEFAULT '[]'
);

-- The latest turn the user has seen, per session; it only moves forward.
CREATE TABLE seen_marks (
  session_id TEXT PRIMARY KEY,
  run        INTEGER NOT NULL,
  turn       INTEGER NOT NULL
);

-- Prompts sent with Send or Resend. A prompt waits as 'queued' until the
-- scheduler moves it to the outbox as intent_id, for run, and marks it
-- 'dispatched' in the same transaction.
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
  queued_at  INTEGER NOT NULL,
  -- For a prompt sent while the session's current run had ended: that run.
  -- The prompt asks for the session to be resumed from it, which holds
  -- across a restart until a resume is tried. A prompt queued while its run
  -- still ran has none: it waits for that run, or a resume asked for by a
  -- later prompt or by hand.
  resume_from TEXT,
  attachments TEXT NOT NULL DEFAULT '[]',
  -- Who sent a prompt the user didn't, as JSON of `PromptSource`: another
  -- agent (`chasm agent send` from inside a run), or chasm itself (a rate
  -- limit's continuation, a heartbeat). NULL for the user's own prompts.
  source      TEXT,
  -- The rewind or handover action whose conversation the prompt carries.
  catch_up    TEXT,
  -- 1 for a prompt that carried stopped-job notes ahead of its text.
  notes       INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX prompts_queued ON prompts (session_id, seq) WHERE status = 'queued';
CREATE INDEX prompts_dispatched ON prompts (session_id, run, seq) WHERE status = 'dispatched';
CREATE INDEX prompts_intent ON prompts (intent_id);

-- A session's terminals chasmd started: shells and popup shells, each in a
-- worktree of a registered project. A terminal's ID is its shim session ID,
-- so its runs live in sessions/<terminal_id>/runs/<run>/ beside agent runs;
-- it has no sessions row. current_run is reserved in the transaction that
-- stores the creating action's receipt, before anything is spawned: a
-- reserved run with no directory is one chasmd stopped before starting.
CREATE TABLE terminals (
  terminal_id TEXT PRIMARY KEY,
  project_id  TEXT NOT NULL,
  worktree    TEXT NOT NULL,             -- WorktreeRef path, fixed
  kind        TEXT NOT NULL CHECK (kind IN ('shell','popup')),
  current_run TEXT NOT NULL,
  created_at  INTEGER NOT NULL,
  -- Set by CloseTerminal; the current run is ended through its shim.
  closed_at   INTEGER,
  -- A shell terminal that runs one command a configured popup asked for,
  -- over the window and in no layout. Its row is of kind 'shell' otherwise,
  -- so nothing that lists popups or shells adopts it.
  one_shot    INTEGER NOT NULL DEFAULT 0,
  -- A terminal whose pane stays after its process exits by itself, showing
  -- how it ended, as it was created to. Other terminals close then, unless
  -- the config's terminal.remain_on_exit keeps them.
  remain_on_exit INTEGER NOT NULL DEFAULT 0
);
-- At most one popup per worktree is open.
CREATE UNIQUE INDEX terminals_popup ON terminals (project_id, worktree)
  WHERE kind = 'popup' AND closed_at IS NULL;

-- A terminal's runs: where each started and the last directory its shell
-- reported (OSC 7), so a run that ended can be followed by one in the same
-- place. A row is written in the transaction that reserves its run. The
-- reported directory is a hint: a local absolute path, which may be gone.
CREATE TABLE terminal_runs (
  terminal_id  TEXT NOT NULL REFERENCES terminals (terminal_id),
  run_id       TEXT NOT NULL,
  launch_cwd   TEXT NOT NULL,
  reported_cwd TEXT,
  -- The command the run was started with, one `-c` argument to the user's
  -- shell, and the name it was given; both NULL for a run of an interactive
  -- shell. A later run of the same terminal never inherits them.
  command      TEXT,
  command_name TEXT,
  -- When the run last showed activity (output, a new run, its end), in ms
  -- since the epoch, so a live terminal keeps its place after chasmd starts
  -- again. NULL until first recorded.
  last_activity_at INTEGER,
  PRIMARY KEY (terminal_id, run_id)
);

-- Each worktree's window layout, as published on the Workspace topic. A row
-- is never deleted: a worktree whose last window closed keeps its row with
-- body NULL, so the revision of the next layout it gets is still higher.
-- body is the layout's windows, active and previous window as JSON; the
-- key and revision are the columns. bytes is the length of the published
-- row, for the Workspace topic's size budget; 0 while body is NULL.
CREATE TABLE worktree_layouts (
  project_id TEXT NOT NULL,
  worktree   TEXT NOT NULL,             -- WorktreeRef path
  rev        INTEGER NOT NULL CHECK (rev > 0),
  body       TEXT,
  bytes      INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (project_id, worktree)
);

-- The channel's selected worktree, the Workspace topic's selection row.
CREATE TABLE workspace_selection (
  id         INTEGER PRIMARY KEY CHECK (id = 1),
  rev        INTEGER NOT NULL CHECK (rev > 0),
  project_id TEXT NOT NULL,
  worktree   TEXT NOT NULL
);

-- Runs the user asked chasmd to stop, one row per exact run. A row is never
-- deleted: it is also the record that the run's end was asked for, which
-- draws no "run lost" attention. term_ms is when SIGTERM was first sent to
-- the run's agent through chasmd's controller connection; completed_ms when
-- the run's end was recorded and none of its processes were left. failed
-- describes why the stop hasn't completed, while chasmd keeps trying.
CREATE TABLE stop_intents (
  session_id   TEXT NOT NULL,
  run_id       TEXT NOT NULL,
  requested_ms INTEGER NOT NULL,
  term_ms      INTEGER,
  completed_ms INTEGER,
  failed       TEXT,
  -- 1 for a stop chasm made to restart the run in a new one (an approvals
  -- switch): once it completes, the session is resumed. A stop the user
  -- asks for, or a settle, clears it.
  restart      INTEGER NOT NULL DEFAULT 0,
  -- 1 for a stop chasm made of a run that waited too long for a prompt
  -- (`agents.idle_stop`): the session goes on, and its next prompt resumes
  -- it. A stop the user asks for, or a settle, clears it.
  idle         INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (session_id, run_id)
);
CREATE INDEX stop_intents_pending ON stop_intents (session_id)
  WHERE completed_ms IS NULL;

-- What the user set a session aside as. No row is awake at generation 0.
-- A row is never deleted, so its generation only grows: every change of
-- disposition takes the next, and a change chasmd makes by itself (a
-- deadline, an urgent cause) applies only to the generation it read.
-- A snoozed row names the Snooze action that began it, for its undo, and
-- the urgent causes open then (baseline, a JSON array of cause IDs), which
-- don't wake it. until_ms NULL snoozes until an urgent cause arises.
-- A session can be settled: archived, out of the Focus list and its
-- attention, with its run stopped, until it is restored. A settled row
-- names the Settle action that settled it, for its undo, and when.
CREATE TABLE dispositions (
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

-- Which chasm session runs each provider (Claude) session, so search shows
-- a provider session chasm runs as that chasm session. A session that
-- resumes a provider session chasm didn't start records it when created;
-- every run records the provider session it reports.
CREATE TABLE provider_sessions (
  provider_session_id TEXT PRIMARY KEY,
  session_id          TEXT NOT NULL
);
CREATE INDEX provider_sessions_session ON provider_sessions (session_id);

-- The pull request chasmd last read from GitHub for a branch: `head` is the
-- repository it pushes to (`owner/name`), `branch` its branch there and
-- `bases` the repositories searched, space-separated. `pr` is the
-- protocol's PullRequest as JSON, NULL for none. `oid` is the branch's
-- remote-tracking ref when it was read, NULL if it had none: a different
-- one now means a push since. A restart shows these before gh answers
-- again.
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

-- Worktree operations run by chasmd itself as plans of steps: a create,
-- restore or removal, keyed by the action that started it. A row is
-- written before the first step runs and stays while the operation runs,
-- and after it fails or is interrupted until it is retried, continued or
-- dismissed; one that succeeds is deleted with its receipt.
--
-- `pending_action` is the action whose receipt waits for the current run:
-- the starting action, or a retry or continue. Other actions don't take
-- its ID. A running row found when chasmd starts is one it stopped during:
-- its hook's process group, if `hook_pid` still names the process that
-- started at `hook_start_us`, is stopped, and the row is interrupted.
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
  updated_at     INTEGER NOT NULL,
  -- The session a create made in its new worktree once the checkout exists,
  -- before its files and hooks. While the operation's row is there,
  -- running, failed or interrupted, the session's queued prompts wait: no
  -- run starts for them until setup succeeds or is continued past its
  -- failed step.
  session_id     TEXT,
  -- The canonical path of the worktree an operation creates or removes.
  -- While a removal's row is running, nothing new starts in that path: an
  -- action that would start or wake an agent or terminal there checks it
  -- in its own transaction.
  path           TEXT,
  -- The action that started an operation's current or last run: the
  -- operation's own, or a retry or continue of it. Unlike pending_action it
  -- stays once the run ends, so a retry, continue, stop or dismiss can name
  -- the run it was shown and be refused once another took its place.
  attempt        TEXT
);
CREATE UNIQUE INDEX worktree_ops_pending ON worktree_ops (pending_action)
  WHERE pending_action IS NOT NULL;
CREATE UNIQUE INDEX worktree_ops_session ON worktree_ops (session_id)
  WHERE session_id IS NOT NULL;

-- The texts the user sent each session, for the composer to recall,
-- in the order sent (`seq`). A session keeps its latest few hundred,
-- each text once: retention leaves them, unlike `prompts`, which go
-- with their outbox rows.
CREATE TABLE prompt_history (
  seq        INTEGER PRIMARY KEY AUTOINCREMENT,
  session_id TEXT NOT NULL,
  text       TEXT NOT NULL
);
CREATE INDEX prompt_history_session ON prompt_history (session_id, seq);

-- A session forked from another's reply. Its first run resumes the
-- source's agent session (`sessions.resume_from`) forked at `resume_at`,
-- the agent's own position after the reply (Claude's transcript entry
-- uuid), which leaves that session as it was. `items` is the JSON array
-- of the timeline items the fork shows above its own: the source's
-- conversation up to the reply, and a note naming the source.
CREATE TABLE session_forks (
    session_id TEXT PRIMARY KEY,
    source_session TEXT NOT NULL,
    resume_at TEXT NOT NULL,
    items TEXT NOT NULL
);

-- A session's files before each prompt that started a turn, for rewinding
-- to it: `ready` with the checkpoint under
-- `refs/chasm/checkpoints/<session>/<action>` in the repository of `top`,
-- the worktree's top; otherwise why there is none (`not_git`,
-- `conflicted`, `slow`, `failed`) and, in `detail`, what was found.
CREATE TABLE turn_checkpoints (
    session_id TEXT NOT NULL,
    action_id TEXT NOT NULL,
    status TEXT NOT NULL,
    detail TEXT,
    top TEXT,
    created_at INTEGER NOT NULL,
    -- Set once the prompt went to the agent and started a turn: a checkpoint
    -- is taken while the prompt is readied, which may then go differently or
    -- not at all. A started prompt with no checkpoint gets a `failed` row, so
    -- the turn before it still ends there. `evicted`: retention deleted the
    -- checkpoint to keep the session's latest.
    started INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (session_id, action_id)
) WITHOUT ROWID;

-- A session's rewinds, oldest first: rewind `action_id` took the session
-- back to before its prompt `prompt_action` (`prompt_text`, cut short).
-- The projection keeps the evidence of run `cut_run` before `obs_seq`
-- `cut_seq` and none of the later runs up to `after_run`, the run then
-- current. The agent goes on from `provider`, its session at the cut, at
-- `resume_at` (afresh with none) until a later run names a session of its
-- own: `continued_by`. `files` is the rewind's `RewoundFiles` as JSON, and
-- `undo_ref` the checkpoint of the files it found, under the worktree `top`.
-- An agent that starts afresh with earlier conversation kept is owed it
-- (`catch_up`): the next prompt carries it, and names the rewind in
-- `prompts.catch_up`. `discarded` lists, as JSON, the prompts it took out
-- of the conversation, whose checkpoints go once it can't be undone.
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
CREATE INDEX session_rewinds_session ON session_rewinds (session_id, seq);

-- A rewind's or an undo's change to a worktree's files while it is under
-- way, written before git touches them and deleted in the transaction
-- that records the outcome. `kind` 'rewind': the files of the worktree
-- `top` go to checkpoint `target`, keeping what they were in `keep`, and
-- then rewind `action_id` is recorded as `plan` (JSON) says. `kind`
-- 'undo': undo `action_id` of rewind `rewind` puts the files back to
-- `target`, the copy the rewind kept, keeping what it replaces in `keep`.
-- While the row is there nothing starts in `top`. One found when chasmd
-- starts is finished (a rewind, already acknowledged) or rolled back (an
-- undo, which is acknowledged once its transaction commits).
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

-- A session handed over from another, of another harness, by `action_id`.
-- It runs in the source's directory and starts its agent afresh; its
-- first prompt carries the conversation (`prompts.catch_up` names the
-- action). `items` is the JSON array of the timeline items it shows above
-- its own: the source's conversation and a note naming the source, whose
-- agent ran `source_harness`.
CREATE TABLE session_handovers (
    session_id TEXT PRIMARY KEY,
    action_id TEXT NOT NULL UNIQUE,
    source_session TEXT NOT NULL,
    source_harness TEXT NOT NULL,
    items TEXT NOT NULL
);

-- Checkpoint refs nothing needs any more, in the repository of the
-- worktree `top`: written in the transaction that lets go of them and
-- deleted once git has deleted them, so a crash in between leaves them
-- for the next prune pass.
CREATE TABLE dropped_refs (
    top TEXT NOT NULL,
    ref TEXT NOT NULL,
    PRIMARY KEY (top, ref)
) WITHOUT ROWID;

-- Drafts set aside from a session's composer, to restore later. Each is
-- named by the action that stashed it; the newest has the highest seq.
CREATE TABLE draft_stash (
  seq         INTEGER PRIMARY KEY AUTOINCREMENT,
  stash_id    TEXT NOT NULL UNIQUE,
  session_id  TEXT NOT NULL,
  text        TEXT NOT NULL,
  attachments TEXT NOT NULL DEFAULT '[]',
  stashed_at  INTEGER NOT NULL
);
CREATE INDEX draft_stash_session ON draft_stash (session_id, seq);

-- The prompts chasm sent to continue a turn a rate limit failed, once the
-- limit reset (`agents.auto_continue`): one per rejection episode, keyed
-- by its attention cause id.
CREATE TABLE auto_continues (
  cause_id   TEXT PRIMARY KEY,
  session_id TEXT NOT NULL,
  action_id  TEXT NOT NULL,
  at_ms      INTEGER NOT NULL
);

-- Heartbeats: prompts chasm sends a session on a clock. A wake that falls
-- due waits as `pending_ms` until the session can take it, so it never
-- queues behind a long turn or ahead of what the user typed.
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
CREATE INDEX schedules_session ON schedules (session_id);
CREATE UNIQUE INDEX schedules_live_name ON schedules (session_id, name)
  WHERE name IS NOT NULL AND ended IS NULL;

-- Commands of an agent the user stopped with a signal, which the agent is
-- told of ahead of its next prompt (`crate::stop_job`). `carried_by` is
-- the action of the prompt that told it, NULL until one did; a prompt
-- whose write failed leaves them to be told again. A process is noted
-- once, by its pid and start.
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
CREATE INDEX stopped_jobs_session ON stopped_jobs (session_id, carried_by);

-- The configuration directory each Claude run reported it uses, which
-- History lists sessions of and a new session's defaults are read from.
-- NULL for a run that ended without reporting one.
CREATE TABLE claude_configs (
  session_id  TEXT NOT NULL,
  run_id      TEXT NOT NULL,
  config_dir  TEXT,
  recorded_at INTEGER NOT NULL,
  PRIMARY KEY (session_id, run_id)
);
CREATE INDEX claude_configs_dir ON claude_configs (config_dir);

-- Worktrees to remove when their pull request merges: armed by an open
-- pull request in a project `worktree.remove_on_merge` names, waiting
-- once it merged, removing while chasmd's removal runs, then removed,
-- gave_up (held for a day, or the removal failed) or ended (the checkout
-- went or changed first). A row for a pull request and branch is never
-- armed again, so a restored worktree stays.
CREATE TABLE merge_removals (
  id               INTEGER PRIMARY KEY,
  project          TEXT NOT NULL,
  worktree_path    TEXT NOT NULL,
  branch           TEXT NOT NULL,
  -- The checkout's identity: its `.git` file's device and inode.
  checkout         TEXT NOT NULL,
  pr_number        INTEGER NOT NULL,
  pr_url           TEXT NOT NULL,
  state            TEXT NOT NULL,
  merged_seen_ms   INTEGER,
  -- The merged pull request's head: the checkout's HEAD must be it.
  merged_head      TEXT,
  next_check_ms    INTEGER,
  backoff          INTEGER NOT NULL DEFAULT 0,
  hold             TEXT,
  op_id            TEXT,
  removing_since   INTEGER,
  snapshot         TEXT,
  UNIQUE (project, pr_url, branch)
);
