-- A terminal's runs: where each started and the last directory its shell
-- reported (OSC 7), so a run that ended can be followed by one in the same
-- place. A row is written in the transaction that reserves its run. The
-- reported directory is a hint: a local absolute path, which may be gone.
CREATE TABLE terminal_runs (
  terminal_id  TEXT NOT NULL REFERENCES terminals (terminal_id),
  run_id       TEXT NOT NULL,
  launch_cwd   TEXT NOT NULL,
  reported_cwd TEXT,
  PRIMARY KEY (terminal_id, run_id)
);

-- Every run so far started in its terminal's worktree.
INSERT INTO terminal_runs (terminal_id, run_id, launch_cwd)
SELECT terminal_id, current_run, worktree FROM terminals
UNION
SELECT t.terminal_id, r.run_id, t.worktree
FROM terminals t JOIN runs r ON r.session_id = t.terminal_id;
