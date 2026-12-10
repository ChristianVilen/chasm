-- The session this one is a side chat of: a session of its own shown beside
-- that one, unlike `parent_session`'s.
ALTER TABLE sessions ADD COLUMN side_chat_of TEXT;
CREATE INDEX sessions_side_chat_of ON sessions (side_chat_of)
  WHERE side_chat_of IS NOT NULL;
