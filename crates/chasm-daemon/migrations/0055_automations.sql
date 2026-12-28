-- 1 for a session that is the chat of an automation's run (`crate::role`),
-- which no list of chats has. Never a side chat's.
ALTER TABLE sessions ADD COLUMN automation_run INTEGER NOT NULL DEFAULT 0
  CHECK (automation_run = 0 OR (automation_run = 1 AND side_chat_of IS NULL));

-- 1 for the deleted chat of an automation's run, or a side chat of one. The
-- sessions it ran stay out of the history, also where their transcripts
-- can't be deleted.
ALTER TABLE deleted_sessions ADD COLUMN automation_run INTEGER NOT NULL DEFAULT 0;

-- A saved prompt with a schedule (`crate::automation`). Each time it falls
-- due starts a new chat.
CREATE TABLE automations (
  automation_id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  prompt TEXT NOT NULL,
  project_id TEXT NOT NULL,
  -- Where its runs work: the project's main checkout (or folder, or Home),
  -- or a new worktree for each run.
  place TEXT NOT NULL CHECK (place IN ('checkout', 'worktree')),
  -- JSON of `Repeat`; an interval counts from `anchor_ms`.
  repeat TEXT NOT NULL,
  anchor_ms INTEGER NOT NULL,
  -- When it next falls due; kept while paused, for nothing reads it then.
  next_ms INTEGER,
  harness TEXT NOT NULL,
  mode TEXT NOT NULL,
  model TEXT,
  effort TEXT,
  created_ms INTEGER NOT NULL,
  -- The action that last wrote what the user or an agent chose.
  rev TEXT NOT NULL,
  -- Why no run starts by itself, as JSON of `AutomationPause`.
  paused TEXT,
  -- The stable code its latest runs fail with, and since when.
  failing TEXT,
  failing_since_ms INTEGER,
  -- Grows with every change of one of its runs.
  runs_rev INTEGER NOT NULL DEFAULT 0,
  -- Hidden since then, and purged a little later unless undone.
  deleted_ms INTEGER,
  CHECK ((failing IS NULL) = (failing_since_ms IS NULL))
);

-- One start of an automation, from its claim on. `ended_ms` is when its work
-- was over and its outcome fixed; `released_ms` is when the next may start:
-- later for one that left changes in a worktree of its own, and NULL again
-- once the user restores that, if it did hold it up.
CREATE TABLE automation_runs (
  run_id TEXT PRIMARY KEY,
  automation_id TEXT NOT NULL,
  -- Which run of its automation it is, from 1.
  n INTEGER NOT NULL,
  -- What it runs with, as JSON of `Definition`: later changes of the
  -- automation are of later runs.
  definition TEXT NOT NULL,
  -- The time it fell due; NULL for one the user or an agent asked for.
  due_ms INTEGER,
  claimed_ms INTEGER NOT NULL,
  -- How often its start was begun: one a chasmd died in is begun again.
  attempts INTEGER NOT NULL DEFAULT 0,
  -- Why it started late, if it did.
  late TEXT CHECK (late IN ('asleep', 'down')),
  -- Its chat, set as that is made and kept once the chat is deleted.
  session_id TEXT UNIQUE,
  -- Due times that passed while it wasn't released, and the first of them.
  skipped INTEGER NOT NULL DEFAULT 0,
  overrun_ms INTEGER,
  -- What it waits for the user's answer to: the ID of the cause of attention.
  asks TEXT,
  -- What its agent last reported.
  report TEXT CHECK (report IN ('quiet', 'attention', 'unable')),
  report_text TEXT,
  report_ms INTEGER,
  outcome TEXT CHECK (outcome IN ('quiet', 'attention', 'unable', 'failed', 'stopped')),
  -- The stable code of a failure, and its words.
  code TEXT,
  detail TEXT,
  ended_ms INTEGER,
  released_ms INTEGER,
  -- When the user first wrote in its chat after it ended: a reply, which is
  -- no part of the run.
  replied_ms INTEGER,
  -- When the user opened it.
  seen_ms INTEGER,
  -- The worktree made for it alone (`crate::automation::tree`): its path,
  -- which no other run ever has, the branch made with it, and the branch
  -- and commit last seen checked out there.
  worktree TEXT,
  made_branch TEXT,
  branch TEXT,
  head TEXT,
  -- When it was made or last brought back, and since when it is gone.
  made_ms INTEGER,
  gone_ms INTEGER,
  -- What was there held up the next run when it went last.
  held INTEGER NOT NULL DEFAULT 0,
  -- What it left there, as JSON of `AutomationLeft`, kept once it is merged;
  -- and when that was last looked for.
  changes TEXT,
  looked_ms INTEGER,
  -- Those changes were merged.
  merged INTEGER NOT NULL DEFAULT 0,
  CHECK ((report IS NULL) = (report_ms IS NULL)),
  CHECK ((outcome IS NULL) = (ended_ms IS NULL)),
  CHECK (outcome <> 'failed' OR code IS NOT NULL),
  CHECK (released_ms IS NULL OR ended_ms IS NOT NULL),
  CHECK ((worktree IS NULL) = (made_branch IS NULL))
);
-- Runs of one automation never overlap, and a due time starts one at most.
-- Several may wait: a restore can bring back what an earlier one left.
CREATE UNIQUE INDEX automation_runs_going
  ON automation_runs (automation_id) WHERE ended_ms IS NULL;
CREATE INDEX automation_runs_open
  ON automation_runs (automation_id) WHERE released_ms IS NULL;
CREATE UNIQUE INDEX automation_runs_due
  ON automation_runs (automation_id, due_ms) WHERE due_ms IS NOT NULL;
CREATE UNIQUE INDEX automation_runs_n
  ON automation_runs (automation_id, n);
CREATE UNIQUE INDEX automation_runs_worktree
  ON automation_runs (worktree) WHERE worktree IS NOT NULL;

CREATE TRIGGER automation_run_added AFTER INSERT ON automation_runs
BEGIN
  UPDATE automations SET runs_rev = runs_rev + 1 WHERE automation_id = NEW.automation_id;
END;
CREATE TRIGGER automation_run_changed AFTER UPDATE ON automation_runs
BEGIN
  UPDATE automations SET runs_rev = runs_rev + 1 WHERE automation_id = NEW.automation_id;
END;

-- What the user is to be told of a run once (`crate::automation::notices`),
-- whether or not an app was there when it happened. One that no longer
-- matters goes untold.
CREATE TABLE automation_notices (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  automation_id TEXT NOT NULL,
  run_id TEXT NOT NULL,
  kind TEXT NOT NULL
    CHECK (kind IN ('finding', 'failed', 'changes', 'paused', 'asks', 'overrun')),
  -- What it is for, which is never told twice: 'ended:<run>',
  -- 'overrun:<run>', or the ID of the request's cause of attention.
  cause TEXT NOT NULL UNIQUE,
  -- When the app told of it, or the user saw it for themselves.
  told_ms INTEGER
);
CREATE INDEX automation_notices_untold
  ON automation_notices (automation_id, kind, seq) WHERE told_ms IS NULL;

-- The chat each automation was made in, which shows a card of it there. It
-- stays when the automation goes, and goes with the chat.
CREATE TABLE automation_cards (
  automation_id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL,
  -- What it is called, for once it is gone.
  name TEXT NOT NULL,
  made_ms INTEGER NOT NULL
);
CREATE INDEX automation_cards_session ON automation_cards (session_id, made_ms);
