-- Why a resume from before a compaction was blocked, which the chat shows
-- by its queued prompt, named the transcript's path and an entry in it. A
-- resume from there starts the agent afresh instead of being blocked.
UPDATE resume_attempts
SET detail = 'the conversation was compacted after the point it was rewound to. '
          || 'Send now starts the agent afresh with the conversation kept'
WHERE new_run IS NULL
  AND (detail LIKE '%.jsonl was compacted after entry %' OR detail LIKE '%.jsonl has no entry %')
  AND session_id IN (SELECT session_id FROM session_rewinds WHERE continued_by IS NULL);
