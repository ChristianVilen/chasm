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
ALTER TABLE prompts ADD COLUMN catch_up TEXT;
CREATE INDEX session_rewinds_session ON session_rewinds (session_id, seq);
