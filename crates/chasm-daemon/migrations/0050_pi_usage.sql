-- Pi's compactions, cache warming and tools' own model calls were left out of
-- `chat_usage`, and a price Pi doesn't know was taken for free. Its chats are
-- counted again from their first runs.
DELETE FROM chat_usage
  WHERE session_id IN (SELECT session_id FROM sessions WHERE harness = 'pi');
DELETE FROM chat_usage_read
  WHERE session_id IN (SELECT session_id FROM sessions WHERE harness = 'pi');
