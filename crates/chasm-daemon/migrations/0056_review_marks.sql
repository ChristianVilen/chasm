-- What the user did with the review threads of a pull request, the last row
-- of a thread counting: chose it ('in'), left it out ('out'), or sent it.
-- Apart from those, how far it was looked at ('seen'), once for a thread. Kept
-- under the pull request, whichever worktree it was seen from.
CREATE TABLE review_marks (
    seq        INTEGER PRIMARY KEY AUTOINCREMENT,
    host       TEXT NOT NULL,
    owner      TEXT NOT NULL,
    name       TEXT NOT NULL,
    number     INTEGER NOT NULL,
    -- GitHub's id of the thread; empty for a pull request that had none when
    -- it was looked at.
    thread     TEXT NOT NULL,
    kind       TEXT NOT NULL CHECK (kind IN ('in', 'out', 'sent', 'seen')),
    -- GitHub's id of the thread's last comment then.
    upto       TEXT NOT NULL,
    at         INTEGER NOT NULL,
    -- Of a sent one: the `review_sends` it went with.
    action_id  TEXT
);
CREATE INDEX review_marks_by_pull ON review_marks (host, owner, name, number);
CREATE INDEX review_marks_by_action ON review_marks (action_id) WHERE action_id IS NOT NULL;

-- The prompts that review threads went in, and what became of each. They
-- outlive the prompt's own rows and its session.
CREATE TABLE review_sends (
    seq        INTEGER PRIMARY KEY AUTOINCREMENT,
    -- The prompt's.
    action_id  TEXT NOT NULL UNIQUE,
    session_id TEXT NOT NULL,
    intent_id  TEXT,
    -- 'taken' off the queue, or 'failed' to reach the agent, it didn't go;
    -- a failed one that the chat no longer offers to send again is 'taken'.
    -- 'drafted' when it left the queue as the user had changed it, for the
    -- draft or the stashed drafts.
    state      TEXT NOT NULL
        CHECK (state IN ('queued', 'sent', 'taken', 'failed', 'drafted')),
    -- 1 once the user changed the prompt in the queue.
    edited     INTEGER NOT NULL DEFAULT 0,
    at         INTEGER NOT NULL
);
CREATE INDEX review_sends_by_intent ON review_sends (intent_id) WHERE intent_id IS NOT NULL;

-- A send is where its prompt is, whichever way that goes. A prompt that went
-- out may be deleted later, which changes nothing here.
CREATE TRIGGER review_sends_dispatched AFTER UPDATE OF status ON prompts
WHEN NEW.status = 'dispatched' AND OLD.status = 'queued'
BEGIN
  UPDATE review_sends SET state = 'sent', intent_id = NEW.intent_id,
      at = CAST(unixepoch('subsec') * 1000 AS INTEGER)
    WHERE action_id = NEW.action_id;
END;
CREATE TRIGGER review_sends_back_in_queue AFTER UPDATE OF status ON prompts
WHEN NEW.status = 'queued' AND OLD.status = 'dispatched'
BEGIN
  UPDATE review_sends SET state = 'queued', intent_id = NULL
    WHERE action_id = NEW.action_id;
END;
-- Before `queue_edit_removed` ends the edit.
CREATE TRIGGER review_sends_taken BEFORE DELETE ON prompts
WHEN OLD.status = 'queued'
BEGIN
  UPDATE review_sends SET
      state = CASE WHEN edited = 1 OR EXISTS (SELECT 1 FROM queue_edits
          WHERE prompt = OLD.action_id AND changed = 1)
        THEN 'drafted' ELSE 'taken' END,
      at = CAST(unixepoch('subsec') * 1000 AS INTEGER)
    WHERE action_id = OLD.action_id;
END;
CREATE TRIGGER review_sends_put_back AFTER INSERT ON prompts
WHEN NEW.status = 'queued'
BEGIN
  UPDATE review_sends SET state = 'queued' WHERE action_id = NEW.action_id;
END;
CREATE TRIGGER review_sends_edited AFTER UPDATE OF text, attachments ON prompts
WHEN NEW.status = 'queued'
  AND (NEW.text <> OLD.text OR NEW.attachments <> OLD.attachments)
BEGIN
  UPDATE review_sends SET edited = 1 WHERE action_id = NEW.action_id;
END;
CREATE TRIGGER review_sends_failed AFTER UPDATE OF status ON outbox
WHEN NEW.status IN ('failed', 'unsent')
BEGIN
  UPDATE review_sends SET state = 'failed' WHERE intent_id = NEW.intent_id;
END;
-- Discarded, sent again in another prompt, or some of its threads were.
CREATE TRIGGER review_sends_retired AFTER UPDATE OF retired_by ON outbox
WHEN NEW.retired_by IS NOT NULL
BEGIN
  UPDATE review_sends SET state = 'taken'
    WHERE intent_id = NEW.intent_id AND state = 'failed';
END;
