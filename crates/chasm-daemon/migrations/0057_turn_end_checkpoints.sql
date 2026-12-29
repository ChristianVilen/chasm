-- End-of-turn git checkpoints and turn-level metadata for building the
-- changed-files card and Changes panel from git snapshots.
ALTER TABLE turn_checkpoints ADD COLUMN end_status TEXT;
ALTER TABLE turn_checkpoints ADD COLUMN end_detail TEXT;
ALTER TABLE turn_checkpoints ADD COLUMN end_top TEXT;
ALTER TABLE turn_checkpoints ADD COLUMN shared INTEGER NOT NULL DEFAULT 0;
ALTER TABLE turn_checkpoints ADD COLUMN authored_paths TEXT;
