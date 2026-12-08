Two session files written by Claude Code 2.1.325, cut to the lines the
adapter reads: the queue operations, the user and assistant lines. The
lines Claude Code writes for its own bookkeeping (account and organization
IDs, system prompt snapshots, API request records, costs) are dropped.

- `single.jsonl`: one prompt and its text reply.
- `fork.jsonl`: a `--fork-session` file. Its first prompt starts a Bash
  call that the fork never saw finish, and a second prompt follows it.
