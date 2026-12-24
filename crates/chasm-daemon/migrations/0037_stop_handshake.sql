-- 1 for a stop chasm made of a run whose handshake failed: nobody asked for
-- it, so the run's end draws attention as one that ended by itself does. A
-- stop the user asks for as well makes it theirs, and clears this.
ALTER TABLE stop_intents ADD COLUMN handshake INTEGER NOT NULL DEFAULT 0;
