CREATE TABLE ci_watches (
 url TEXT PRIMARY KEY COLLATE NOCASE,
 session TEXT NOT NULL UNIQUE REFERENCES sessions(session_id) ON DELETE CASCADE,
 generation TEXT NOT NULL UNIQUE,
 state TEXT NOT NULL
);
CREATE TABLE ci_notices (
 session TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
 at_ms INTEGER NOT NULL,
 text TEXT NOT NULL
);
CREATE INDEX ci_history ON ci_notices(session, at_ms);
