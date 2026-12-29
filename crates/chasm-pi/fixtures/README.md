# Pi RPC recordings

Real `pi --mode rpc` sessions (Pi 1.8.0, macOS), with the recording user's
own settings, extensions and skills loaded, as Chasm runs Pi. Each
`*.ndjson` file is one Pi process. Every line is one JSON object:

```json
{"t_ms": 4727, "dir": "in", "msg": {"id": "chasm-p1", "type": "prompt", "message": "…"}}
```

- `t_ms`: milliseconds since the process was spawned.
- `dir`: `in` is what the client wrote to Pi's stdin, `out` is Pi's
  stdout. Non-JSON stdout would be stored as `{"raw": "<line>"}`; none
  occurred.
- `msg`: the command, response or event.

The recordings were trimmed before they were committed, keeping the
order and shape of every line:

- The opening exchange is put in the order Chasm writes it
  (`get_available_models`, `get_commands`, then `get_state`), with the
  model list cut to four models and the command list to a few.
- The system prompt, the context an extension adds to each prompt, the
  messages repeated in `agent_end`, extensions' custom entries and their
  `setWidget` requests are replaced by short stand-ins or dropped, as are
  providers' message signatures. Home and scratch paths are replaced.
- An interrupt is written as Chasm writes it: `clear_queue`, then `abort`.

`dialogs` ran with a test extension that registers `/chasm-ask` (a
`select`, then an `input`), `/chasm-ping` (a `notify` only) and a
`tool_call` hook asking `confirm` before a bash command naming
`chasm-guarded`. The recorded sessions were deleted from Pi's session
directory afterwards.

| File | What it shows |
|---|---|
| `tool-run` | a prompt whose run calls `bash` (`cat a.txt`), then replies |
| `abort` | `abort` while text streams: the message ends `aborted`, then `agent_settled` with `aborted: true` |
| `steer-model` | `set_model` to deepseek-flash (with its `thinking_level_changed`), `set_thinking_level low`, a `set_model` Pi refuses, then a prompt steered mid-stream: `queued`, and a second inner turn in the same run; thinking and text blocks overlap |
| `dialogs` | extension commands answered `handled` after their dialogs, and a blocked tool call whose `confirm` is answered `false` |
| `subagent` | Pi 1.10.0 running chasm's `subagent` extension: spawns a child on `local/worker-model` (`low` thinking) that runs `read`, `edit` and `bash`, streams incremental `chasmSubagent` updates, and returns its final report |
