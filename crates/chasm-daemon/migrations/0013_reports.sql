-- What chasm reported to agents on the turns of other agents they prompted
-- (`crate::report`): one row per prompt reported on, keyed `end:<action>`
-- for its turn's end and `request:<run>:<request>:<action>` for a request
-- that turn waits on, so none is reported twice. `session_id` is the
-- session whose turn was reported.
CREATE TABLE reports (
  key        TEXT PRIMARY KEY,
  session_id TEXT NOT NULL,
  at_ms      INTEGER NOT NULL
);
