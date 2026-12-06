Excerpts of one agy conversation's `transcript_full.jsonl` and
`transcript.jsonl`, modelled on transcripts agy 1.5.25 wrote on a
developer machine: the same keys, value types, argument encodings and
truncation markers, with the text replaced. The short transcript writes
every tool argument as a JSON-encoded string and cuts long fields with
`\n<truncated N bytes>`; the full one keeps arguments as JSON values.

String `step_index` and token counts, and `tool_calls` written as one
Python-repr string, come from older agy builds that no transcript on that
machine still has; the tests derive those lines from these ones.
