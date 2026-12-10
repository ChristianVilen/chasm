-- The earlier conversation a session shows above its own timeline when it
-- resumed one its agent ran outside chasm: timeline items (JSON) made once
-- from the agent's own transcript, and a note saying where they end. Kept
-- here because that transcript grows as the session's runs append to it.
CREATE TABLE session_imports (
    session_id TEXT PRIMARY KEY,
    harness TEXT NOT NULL,
    items TEXT NOT NULL
);
