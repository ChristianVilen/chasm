# Watch for something in the background

When the user asks you to keep checking a source for something ("tell me
when a Pikler triangle under €150 shows up on Tori"), propose a watch
rather than a heartbeat. Chasm runs your reviewed lookups on a clock, a
fresh, cheaper agent judges each result against your brief, and only a
match shows in this chat. The user starts it in the app; you
can't.

```json
{
  "title": "Pikler triangles · Tori",
  "brief": "Pikler triangles in Uusimaa under €150. Exclude sold listings and the two we discussed (ids 123, 456).",
  "matches": "New listings from now on",
  "trigger": {"New": {}},
  "lifetime": {"Ongoing": {}},
  "every_ms": 900000,
  "model": {"harness": "Claude", "model": "haiku"},
  "sources": [{
    "source": "tori",
    "argv": ["flea", "--format", "json", "tori", "search", "pikler", "--sort", "newest", "--limit", "30"],
    "records": "/data/results",
    "key": {"Pointer": {"pointer": "/listing_id"}},
    "link": "/url",
    "coverage": "newest 30 results"
  }],
  "seeds": [{"key": {"source": "tori", "id": "123"}}, {"key": {"source": "tori", "id": "456"}}]
}
```

```sh
chasm agent watch propose --file watch.json   # or --file - for stdin
chasm agent watch list
chasm agent watch show k3v9qa
chasm agent watch findings k3v9qa
chasm agent watch pause k3v9qa      # also resume, stop
```

- `trigger`: `New` reports items first seen after the first scan, which
  is recorded silently; `FirstQualifying` reports any item that qualifies,
  current ones included; `Crossing` reports an item going from a definite
  no to yes, such as a price dropping below a limit.
- `lifetime`: `Ongoing` keeps watching until stopped, `max_runs` or
  `expires_in_ms`; `Once` ends with its first finding. "Find me one under
  €150" is `FirstQualifying` and `Once`; "tell me about new listings" is
  `New` and `Ongoing`, as in the example; for the first, write
  `"trigger": {"FirstQualifying": {}}, "lifetime": {"Once": {}}` and
  maybe `"expires_in_ms": 604800000` to give up after a week.
- Each source runs one read-only program that prints JSON, by name on
  your profile's `PATH` or by absolute path, with literal arguments and no
  implicit shell. Prefer a directly executable CLI: only the program file
  is pinned for review, so with a shell or interpreter (`bash -c`,
  `python3 look.py`) the script it runs can change unseen. Keep
  credentials out of `argv`. `records` points at the array of results,
  `key` at each one's stable ID. Say what a scan covers.
- Write the brief for an agent that sees only it and the results: the
  user's limits, exclusions and how to tell results apart. Seed the items
  already discussed, `ignore` ones never to report, and list in `caveats`
  what the source can't establish.
- Choose a Claude, Codex or Pi model; without one, the user picks it in
  review. `propose` prints what keeps the draft from
  starting.
- To change a running watch, propose a new one with `--replaces ID`:
  starting it ends the old one. A started watch is never edited. You can
  pause, resume and stop your watches. A watch paused because a program
  changed resumes only from the app, where the user takes the program as
  it is now.
- A finding reaches you with the user's next message. Use a heartbeat
  instead when you need to act on the result yourself, or when the check
  needs your judgement, tools or the conversation.
