-- For a prompt sent while the session's current run had ended: that run.
-- The prompt asks for the session to be resumed from it, which holds
-- across a restart until a resume is tried. A prompt queued while its run
-- still ran has none: it waits for that run, or a resume asked for by a
-- later prompt or by hand.
ALTER TABLE prompts ADD COLUMN resume_from TEXT;
