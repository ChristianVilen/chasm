-- The attachments a draft or prompt carries beside its text, as the
-- protocol's `Vec<Attachment>` in JSON. Their bytes are in the channel's
-- attachment store.
ALTER TABLE drafts ADD COLUMN attachments TEXT NOT NULL DEFAULT '[]';
ALTER TABLE prompts ADD COLUMN attachments TEXT NOT NULL DEFAULT '[]';
