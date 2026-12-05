-- The command a terminal's run was started with, one `-c` argument to the
-- user's shell, and the name it was given; both NULL for a run of an
-- interactive shell. A later run of the same terminal never inherits them.
ALTER TABLE terminal_runs ADD COLUMN command TEXT;
ALTER TABLE terminal_runs ADD COLUMN command_name TEXT;
