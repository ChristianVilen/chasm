-- A run's transcript the harness keeps where chasm can find it again, so it
-- is recorded rather than copied: 'linked', with `source_path` naming it
-- (agy's brain/<conversation> directory) and no copy, length or hash.
CREATE TABLE run_jsonl_new (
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
INSERT INTO run_jsonl_new SELECT session_id, run_id, provider_session_id, state,
  source_path, copy_path, len, sha256, recorded_at FROM run_jsonl;
DROP TABLE run_jsonl;
ALTER TABLE run_jsonl_new RENAME TO run_jsonl;
