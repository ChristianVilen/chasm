-- The order intents were enqueued in, which dispatch follows. created_at is
-- wall-clock time and can go backwards.
ALTER TABLE outbox ADD COLUMN seq INTEGER;
UPDATE outbox SET seq = rowid;
CREATE UNIQUE INDEX outbox_seq ON outbox (seq);
