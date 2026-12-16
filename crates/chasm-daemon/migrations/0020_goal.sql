-- A queued goal uses the prompt queue for launch and resume, but only
-- a native goal request may deliver it, even on resend.
ALTER TABLE prompts ADD COLUMN goal INTEGER NOT NULL DEFAULT 0;
