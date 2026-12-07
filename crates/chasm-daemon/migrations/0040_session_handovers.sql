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
