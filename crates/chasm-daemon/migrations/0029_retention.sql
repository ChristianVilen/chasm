-- The retention pass (crate::prune): indexes for receipts, outbox rows
-- past pending and resume attempts by age, and the cutoff before which
-- action IDs' receipts may have been deleted, which never moves back.
CREATE INDEX receipts_created ON receipts (created_at);
CREATE INDEX outbox_settled ON outbox (created_at) WHERE status <> 'pending';
CREATE INDEX resume_attempts_created ON resume_attempts (created_at);
ALTER TABLE daemon ADD COLUMN receipts_pruned_before INTEGER NOT NULL DEFAULT 0;
