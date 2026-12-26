-- A queued prompt being edited, one per session (`crate::queue_edit`). The
-- prompt stays in `prompts` as it was until the edit is saved.
CREATE TABLE queue_edits (
  session_id  TEXT PRIMARY KEY,
  -- The EditQueued action that began it.
  edit_id     TEXT NOT NULL UNIQUE,
  -- The prompts.action_id of the prompt.
  prompt      TEXT NOT NULL,
  -- Grows with each change, as a draft's does.
  rev         INTEGER NOT NULL,
  text        TEXT NOT NULL,
  attachments TEXT NOT NULL DEFAULT '[]',
  -- 1 while it holds something other than the prompt does.
  changed     INTEGER NOT NULL DEFAULT 0,
  edited_at   INTEGER NOT NULL,
  -- Until when the prompt and those after it wait for the edit; NULL once
  -- they no longer do.
  held_until  INTEGER
);

-- A prompt that leaves the queue any way but by saving or cancelling its
-- edit ends the edit, whose text goes to the stashed drafts.
CREATE TRIGGER queue_edit_sent AFTER UPDATE OF status ON prompts
WHEN OLD.status = 'queued' AND NEW.status <> 'queued'
BEGIN
  INSERT INTO draft_stash (stash_id, session_id, text, attachments, stashed_at)
    SELECT edit_id, session_id, text, attachments, edited_at FROM queue_edits
    WHERE prompt = OLD.action_id AND changed = 1;
  DELETE FROM queue_edits WHERE prompt = OLD.action_id;
END;
CREATE TRIGGER queue_edit_removed AFTER DELETE ON prompts
WHEN OLD.status = 'queued'
BEGIN
  INSERT INTO draft_stash (stash_id, session_id, text, attachments, stashed_at)
    SELECT edit_id, session_id, text, attachments, edited_at FROM queue_edits
    WHERE prompt = OLD.action_id AND changed = 1;
  DELETE FROM queue_edits WHERE prompt = OLD.action_id;
END;

-- Prompts the user took off the queue, kept for a while to be put back.
-- Each column is that of `prompts`; `seq` is its place in the queue.
CREATE TABLE removed_prompts (
  action_id      TEXT PRIMARY KEY,
  seq            INTEGER NOT NULL,
  session_id     TEXT NOT NULL,
  text           TEXT NOT NULL,
  attachments    TEXT NOT NULL,
  mode           TEXT NOT NULL,
  queued_at      INTEGER NOT NULL,
  source         TEXT,
  catch_up       TEXT,
  goal           INTEGER NOT NULL,
  finding_cutoff INTEGER,
  removed_at     INTEGER NOT NULL
);
