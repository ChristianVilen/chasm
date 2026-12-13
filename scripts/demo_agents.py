"""Sets up and plays `scripts/demo-app --scenario agents`: a lead Claude
session that hands work to background subagents, as the native subagents
prototype shows it.

Run by demo-app inside the demo's isolated environment (HOME is the
fixture's own):

    demo_agents.py setup FIXTURE ROOT STORY   # set up, play to the first moment
    demo_agents.py advance FIXTURE MOMENT     # play on to MOMENT
    demo_agents.py moments [STORY]            # list the stories' moments
    demo_agents.py proto HTML OUTDIR [SCENE...]   # the prototype in each scene's state

The fixture is the prototype's: a `chasm` project with the worktrees main,
ui-dialog-redesign, memory-hover and phased-chasm-speed, a finished session
in main and memory-hover, one working in phased-chasm-speed, and in
ui-dialog-redesign the story's lead session, "Redesign question cards", on
Fable 5.2, beside a zsh terminal.

A story is the prototype's scenario as a timeline in seconds from the
lead's first prompt, which is 14:20:00 on the demo clock. Its lead session
is a fake-claude script cut into steps, one per second at which something
happens; each step waits for `go-N` in the fake's directory and ends by
writing `done-N`. `advance` plays the steps up to a moment one at a time,
setting the demo clock to each step's second first, so every time chasm
stamps is the prototype's, then leaves the clock at the moment. A prompt,
an approval or a stop the story takes is sent through `chasm ctl act` as
the user would, at its second. Everything is written from fixed content,
so two fixtures differ only in their paths.

The stories and their moments (seconds in brackets):

- one: Sonnet 5.5 implements the question cards and reports back.
  lead-idle (60), follow-up (103), report-back (end).
- fail: the same agent fails 3m 54s in. failed (end).
- stop: the same agent, stopped by the user. stopped (150).
- three: three agents at once; the second asks to run its tests.
  fan-out (19), needs-approval (150), all-reported (end, allowed at 150).
- many: six agents at once: one with a long title, one that names no
  model, one with a tape of over 21 steps. six (100).
"""

import calendar
import json
import os
import shlex
import subprocess
import sys
import time
from pathlib import Path

MIN = 60_000
HOUR = 60 * MIN
# The prototype's 14:20:00, when the lead's first prompt is sent.
T0 = calendar.timegm((2026, 12, 12, 14, 20, 0)) * 1000
LEAD_MODEL = "claude-fable-5-2"
MODELS = {"sonnet": "claude-sonnet-5-5", "haiku": "claude-haiku-5-5", "opus": "claude-opus-5-5"}
C = "crates/chasm-app/src/chat/"
# How long chasmd takes, at most, to take in what a step printed, so the
# next step's clock doesn't date it.
SETTLE = 0.3

# --- the prototype's agents ---------------------------------------------
# A step is (kind, arg, seconds, note, failed) or, for an edit,
# (kind, path, seconds, added, removed). Kinds: say, read, grep, edit, run.

CARDS = {
    "id": "a7f3c1e09b2d4", "title": "Implement redesigned question cards", "model": "sonnet",
    "kind": "general-purpose", "launch": 16, "warm": 5, "relay": 11, "tok0": 14200, "rate": 148,
    "brief": f"""Implement the redesigned question cards in chasm-app.

Spec: history/2026-12-12-question-dialogs.html. Read it first; build the section named "Chosen".

Change
- {C}async_questions.rs: the open card. Options become full-width rows, key cap leading, description under the label.
- {C}dock.rs: the dock entry for a pending question.

Keep
- An answered question folds to one receipt line. Don't touch that path.
- Text goes through style::ty roles; colours and radii come from chasm_ui::tokens.

Done when `just check` and the question tests pass. Report what you changed, anything that departs from the spec, and anything you left.""",
    "steps": [
        ("say", "I'll read the spec first, then the two files it names.", 2),
        ("read", "history/2026-12-12-question-dialogs.html", 6), ("read", C + "async_questions.rs", 7),
        ("read", C + "dock.rs", 5),
        ("grep", '"QuestionCard" in crates/chasm-app/src', 4, "9 matches in 4 files"),
        ("read", "crates/chasm-ui/src/tokens.rs", 5), ("read", "docs/ui.md", 4),
        ("say", "The card builds every option in `option_row`. I'll restructure that first, then the dock entry.", 3),
        ("edit", C + "async_questions.rs", 14, 38, 21), ("edit", C + "async_questions.rs", 12, 27, 9),
        ("run", "cargo check -p chasm-app", 22, "E0308 mismatched types", 1),
        ("edit", C + "async_questions.rs", 8, 4, 4),
        ("run", "cargo check -p chasm-app", 19, "ok"), ("read", C + "rows.rs", 6),
        ("edit", C + "async_questions.rs", 13, 31, 12), ("edit", C + "dock.rs", 11, 22, 14),
        ("run", "scripts/check-text-roles", 5, "ok"),
        ("say", "The open card is restructured. Next: the key cap column and the description line, then tests.", 2),
        ("edit", C + "async_questions.rs", 10, 19, 6), ("grep", '"key_cap" in crates/chasm-app/src', 3, "6 matches"),
        ("read", "crates/chasm-app/src/tooltip.rs", 5),
        ("edit", C + "async_questions.rs", 9, 12, 3), ("run", "cargo check -p chasm-app", 18, "ok"),
        ("read", C + "async_questions/tests.rs", 6), ("edit", C + "async_questions/tests.rs", 15, 44, 0),
        ("run", "cargo nextest run -p chasm-app question", 31, "11 passed, 1 failed", 1),
        ("edit", C + "async_questions.rs", 9, 6, 2),
        ("run", "cargo nextest run -p chasm-app question", 29, "12 passed"),
        ("edit", C + "async_questions/tests.rs", 10, 21, 0),
        ("run", "cargo nextest run -p chasm-app question", 28, "14 passed"), ("edit", C + "dock.rs", 8, 9, 4),
        ("run", "just check", 30, "ok"), ("run", "git diff --stat", 2, "3 files"),
        ("say", "Everything passes. Writing the report.", 6),
    ],
    "fail": (234, "The API stayed overloaded through 3 retries."),
    "report": """Implemented the redesigned open question card and its dock entry.

**Changed**
- `async_questions.rs`: options are full-width rows; the key cap leads and the description sits under the label. `option_row` is split into `option_row` and `option_cap`.
- `dock.rs`: the pending entry shows the question and its position, "2 of 3".
- `async_questions/tests.rs`: 3 new tests for row layout, cap order and the receipt fold.

**Departs from the spec**
- The card's maximum width is 560 px, not 520. "Always allow for this worktree" clipped at 520.

**Left alone**
- The answered receipt path, as instructed.

`just check` passes. `cargo nextest run -p chasm-app question`: 14 passed.""",
}

TESTS = {
    "id": "b19d04c7e5a61", "title": "Port the question dock tests", "model": "sonnet",
    "kind": "general-purpose", "launch": 15, "warm": 6, "relay": 9, "tok0": 12800, "rate": 131,
    "brief": f"""Port the question dock's tests to the new harness in chasm-app.

The old tests are in {C}dock/tests_legacy.rs. Write their replacements in {C}dock/tests.rs against the dock as it is today; another agent is changing the open card, so assert on the dock entry only.

Done when the new tests pass. Report the count, and which tests will need a touch once the new card lands.""",
    "steps": [
        ("say", "Reading the legacy tests to see what they cover.", 2),
        ("read", C + "dock/tests_legacy.rs", 7), ("read", C + "dock.rs", 6), ("read", C + "dock/tests.rs", 4),
        ("grep", '"fn question_" in crates/chasm-app/src/chat/dock', 3, "9 matches"),
        ("read", "crates/chasm-app/src/test_support.rs", 6),
        ("say", "Nine legacy tests. Five port directly; four build the card by hand and need the fixture instead.", 3),
        ("edit", C + "dock/tests.rs", 16, 58, 0), ("edit", C + "dock/tests.rs", 14, 47, 3),
        ("run", "cargo check -p chasm-app --tests", 24, "ok"),
        ("edit", C + "dock/tests.rs", 13, 39, 6), ("edit", "crates/chasm-app/src/test_support.rs", 8, 12, 0),
    ],
    # The step that asks, and what follows once it is allowed.
    "hold": ("run", "cargo nextest run -p chasm-app question_dock", 27, "8 passed, 1 failed", 1),
    "allow": [
        ("edit", C + "dock/tests.rs", 9, 5, 3), ("run", "cargo nextest run -p chasm-app question_dock", 25, "9 passed"),
        ("edit", C + "dock/tests_legacy.rs", 5, 0, 212), ("run", "cargo check -p chasm-app --tests", 17, "ok"),
        ("say", "All nine pass. Writing the report.", 5),
    ],
    "report": """Ported the question dock tests to the new harness.

**Result**
- 9 tests in `dock/tests.rs`, all passing. `dock/tests_legacy.rs` is removed.
- 4 of them use a new `pending_question` fixture in `test_support.rs`.

**Will need a touch**
- `question_entry_shows_position` and `question_entry_truncates` assert on the entry's text. Both change by one line when the new card lands.""",
}

CALLERS = {
    "id": "c52e8f10a93b7", "title": "Find callers of the old question card", "model": "haiku",
    "kind": "Explore", "launch": 15, "warm": 3, "relay": 8, "tok0": 9100, "rate": 96,
    "brief": """Find every place that builds or renders the old QuestionCard in this repository.

Search the whole workspace, not only crates/chasm-app/src/chat. For each caller give the file, the line and whether it goes through async_questions::card or builds the card itself. Read-only: don't change anything.""",
    "steps": [
        ("grep", '"QuestionCard" in crates', 3, "14 matches in 6 files"), ("read", C + "async_questions.rs", 4),
        ("grep", '"async_questions::card"', 3, "5 matches"), ("read", "crates/chasm-app/src/sidebar/workers.rs", 5),
        ("read", "crates/chasm-app/src/palette.rs", 5), ("grep", '"question_card(" in crates', 3, "2 matches"),
        ("read", C + "recall.rs", 4), ("read", C + "dock.rs", 4),
        ("grep", '"QuestionCard" in prototype docs', 3, "no matches"),
        ("say", "Seven callers. Writing them up.", 4),
    ],
    "report": """Seven callers of the old card, in four files.

**Through `async_questions::card`**
- `chat/dock.rs`: lines 219, 248 and 301.
- `chat/recall.rs`: lines 77 and 134.

**Build the card themselves**
- `sidebar/workers.rs:412`: a compact card for a worker's pending question.
- `palette.rs:562`: the preview row.

Nothing in the prototype or docs refers to it by name.""",
}


def relay_cards(el, failed, multi):
    if failed:
        return (f"Sonnet 5.5 failed {dur(el)} in: the API stayed overloaded through three retries.\n\n"
                "It had restructured the open card and the dock entry and written the first tests, but the test "
                "run never finished, so none of it is verified. The edits are on disk: 3 files, uncommitted.\n\n"
                "I can finish from here myself or start a fresh agent on what's left. Which do you want?")
    text = (f"Sonnet 5.5 finished the question cards in {dur(el)}.\n\n"
            "- Open cards use full-width option rows with the key cap leading, as the spec has it.\n"
            "- Answered questions still fold to one receipt line.\n"
            "- `just check` passes and 14 question tests pass, 3 of them new.\n\n"
            "One thing for you to decide: it made the card 560 px wide where the spec says 520, because the "
            "longest option label clipped. Keep 560, or have long labels wrap?")
    if multi:
        text += "\n\nThe two callers Haiku found outside `chat/` still build the old card. I'll update those next."
    return text


RELAYS = {
    CARDS["id"]: relay_cards,
    TESTS["id"]: lambda el, failed, multi: (
        f"The tests agent ported all nine dock tests in {dur(el)} and they pass against today's dock. Two assert "
        "on text that the new card changes; it named them, and I'll update both when the card lands."),
    CALLERS["id"]: lambda el, failed, multi: (
        f"Haiku 5.5 found seven callers in four files, in {dur(el)}.\n\nFive go through `async_questions::card` "
        "and are covered by the cards agent's brief. Two build the card themselves, outside `chat/`: "
        "`sidebar/workers.rs` and `palette.rs`. Neither agent has those, so I'll update them once the new card "
        "is in."),
}


def display(agent):
    """The agent's model as the app names it."""
    return {"sonnet": "Sonnet 5.5", "haiku": "Haiku 5.5", "opus": "Opus 5.5"}.get(agent["model"], "the agent")


def dur(s):
    s = int(s)
    return f"{s // 60}m {s % 60}s" if s >= 60 else f"{s}s"


# Agents of the `many` story beyond the prototype's three.
def sweep_steps():
    """Quick reads and edits, so the tape passes 21 steps early."""
    files = ["rows.rs", "dock.rs", "composer.rs", "model.rs", "async_questions.rs", "recall.rs", "side_chat.rs"]
    steps = [("say", "Checking every text role in chat/ against docs/ui.md.", 2)]
    for i in range(40):
        f = C + files[i % len(files)]
        if i % 5 == 4:
            steps.append(("edit", f, 3, 2, 2))
        elif i % 7 == 6:
            steps.append(("run", "scripts/check-text-roles", 4, "1 violation" if i % 14 == 13 else "ok", i % 14 == 13))
        else:
            steps.append(("read", f, 2))
    return steps


SWEEP = {
    "id": "d0b6e2a47f913", "title": "Sweep text roles in chat", "model": "haiku", "kind": "general-purpose",
    "launch": 15, "warm": 3, "relay": 8, "tok0": 8800, "rate": 90,
    "brief": "Check that every piece of text under crates/chasm-app/src/chat goes through a style::ty role. "
             "Fix what doesn't; run scripts/check-text-roles after each file.",
    "steps": sweep_steps(),
    "report": "All text in chat/ goes through a role now.",
}

LONG = {
    "id": "e8c3a91d5b027",
    "title": "Make every question, approval and plan card in the transcript, the dock and the side chat keyboard "
             "reachable with visible focus rings and screen reader labels",
    "model": "opus", "kind": "general-purpose", "launch": 16, "warm": 4, "relay": 10, "tok0": 15100, "rate": 160,
    "brief": "Give every card that asks the user something a focus order, a visible focus ring from chasm_ui::tokens "
             "and an accessible label. Start with the question card, then approvals, then plan cards.",
    "steps": [
        ("say", "Starting with the question card's focus order.", 3),
        ("read", C + "async_questions.rs", 6), ("read", "crates/chasm-ui/src/focus.rs", 5),
        ("grep", '"track_focus" in crates/chasm-app/src', 4, "31 matches in 12 files"),
        ("read", C + "dock.rs", 6), ("edit", C + "async_questions.rs", 18, 24, 7),
        ("run", "cargo check -p chasm-app", 21, "ok"), ("read", C + "side_chat.rs", 7),
        ("edit", C + "dock.rs", 14, 16, 5), ("run", "cargo check -p chasm-app", 20, "ok"),
        ("read", C + "plan_card.rs", 6), ("edit", C + "plan_card.rs", 15, 19, 8),
    ],
    "report": "Focus rings and labels are in on all three cards.",
}

NO_MODEL = {
    "id": "f4a17c0e93d58", "title": "Check the dock's empty states", "model": None, "kind": "general-purpose",
    "launch": 17, "warm": 5, "relay": 9, "tok0": 10400, "rate": 110,
    "brief": "List every state the dock can be in with nothing to show, and what it draws in each.",
    "steps": [
        ("read", C + "dock.rs", 6), ("grep", '"is_empty()" in crates/chasm-app/src/chat/dock.rs', 3, "7 matches"),
        ("read", C + "composer.rs", 5), ("say", "Seven empty checks; two draw a blank strip.", 3),
        ("read", C + "dock/tests.rs", 6), ("grep", '"empty" in crates/chasm-app/src/chat/dock', 3, "12 matches"),
        ("read", C + "model.rs", 7), ("read", C + "rows.rs", 8), ("run", "cargo nextest run -p chasm-app dock", 30, "41 passed"),
        ("read", "docs/ui.md", 5), ("run", "cargo nextest run -p chasm-app empty", 30, "12 passed"),
    ],
    "report": "Seven empty states; two draw a blank strip.",
}

PROFILE = {
    "id": "0c9e5d3b1a7f2", "title": "Profile the question dock's render", "model": "sonnet", "kind": "general-purpose",
    "launch": 17, "warm": 6, "relay": 9, "tok0": 11900, "rate": 120,
    "brief": "Measure how long the dock takes to lay out with 1, 10 and 100 pending questions.",
    "steps": [
        ("read", "scripts/bench", 5), ("read", C + "dock.rs", 6),
        ("run", "scripts/bench --scenario dock-questions", 60, "p50 1.8 ms, p99 4.1 ms"),
        ("read", "crates/chasm-app/src/chat/dock/layout.rs", 6), ("say", "The layout is linear in the questions.", 3),
        ("run", "scripts/bench --scenario dock-questions --count 100", 70, "p50 9.6 ms, p99 18.2 ms"),
    ],
    "report": "The dock lays out in 1.8 ms with one question and 9.6 ms with a hundred.",
}

STORIES = {
    "one": {
        "agents": [CARDS],
        "turns": [(0, 19), (95, 110)],
        "events": [
            (0, "user", "The question card spec is settled. Hand the implementation to Sonnet 5.5 so you stay free "
                        "for review. The spec is history/2026-12-12-question-dialogs.html."),
            (1, "work", 13, ["history/2026-12-12-question-dialogs.html", C + "async_questions.rs", C + "dock.rs"]),
            (13, "say", "The spec leaves nothing open, so this hands off cleanly. Sonnet 5.5 gets the spec, the two "
                        "files it has to change and one rule: an answered question keeps folding to a single "
                        "receipt line."),
            (18, "say", "Sonnet 5.5 has it. I'll go through its report when it comes back. Ask me anything in the "
                        "meantime; that won't interrupt its work."),
            (95, "user", "While that runs: does the redesign change what the dock shows after I answer?"),
            (96, "work", 108, [C + "dock.rs"]),
            (108, "say", "No. The dock keeps one line per answered question, with your answer at the right edge. The "
                         "redesign only changes the open card.\n\nSonnet 5.5 is partway through `dock.rs` right now, "
                         "so I read the version it hasn't touched."),
        ],
        "moments": [("lead-idle", 60), ("follow-up", 103), ("report-back", "end")],
    },
    "three": {
        "agents": [dict(CARDS, launch=15), TESTS, CALLERS],
        "turns": [(0, 19)],
        "events": [
            (0, "user", "Split the question card work three ways: Sonnet implements the cards, a second Sonnet ports "
                        "the dock tests, and Haiku finds every caller of the old card so nothing gets missed."),
            (1, "work", 12, ["history/2026-12-12-question-dialogs.html", C + "async_questions.rs", C + "dock.rs",
                             C + "dock/tests_legacy.rs"]),
            (12, "say", "None of the three depends on another, so they can run side by side. Each agent gets the "
                        "spec and its own slice; the tests agent is told to stay off the card itself."),
            (18, "say", "All three are running. Each report lands here as it comes back."),
        ],
        "allow": {TESTS["id"]: 150},
        "moments": [("fan-out", 19), ("needs-approval", 150), ("all-reported", "end")],
    },
    "many": {
        # The tests agent asks for nothing here.
        "agents": [CARDS, SWEEP, LONG, NO_MODEL, PROFILE,
                   {k: v for k, v in TESTS.items() if k not in ("hold", "allow")}],
        "turns": [(0, 20)],
        "events": [
            (0, "user", "Fan the dialog work out as wide as it goes: the cards, a text role sweep, keyboard focus "
                        "for every card, the dock's empty states, a dock profile and the dock tests."),
            (1, "work", 12, ["history/2026-12-12-question-dialogs.html", C + "dock.rs"]),
            (19, "say", "Six agents are running. Each report lands here as it comes back."),
        ],
        "moments": [("six", 100)],
    },
}
STORIES["fail"] = dict(STORIES["one"], failing=CARDS["id"], moments=[("failed", "end")])
STORIES["stop"] = dict(STORIES["one"], stops={CARDS["id"]: 150}, moments=[("stopped", 150)])


def step_tuple(s):
    k = s[0]
    if k == "edit":
        return {"k": k, "arg": s[1], "dur": s[2], "a": s[3], "d": s[4]}
    if k == "say":
        return {"k": k, "arg": s[1], "dur": s[2]}
    return {"k": k, "arg": s[1], "dur": s[2], "note": s[3] if len(s) > 3 else "", "bad": bool(s[4]) if len(s) > 4 else False}


# --- the lead's script ----------------------------------------------------


class Script:
    """The lead's fake-claude script, built from a story's timeline."""

    def __init__(self, cwd, sid):
        self.cwd, self.sid = str(cwd), sid
        self.n = 0
        self.prompts = 0
        # (second, order, kind, lines): kind "lines", or the user's action
        # ("send", "allow", "stop") whose step reads its input.
        self.events = []
        self.actions = {}

    def next(self):
        self.n += 1
        return self.n

    @staticmethod
    def out(obj):
        return json.dumps(obj, ensure_ascii=False)

    def at(self, t, order, lines, action=None):
        self.events.append((t, order, len(self.events), lines, action))

    # The lead's frames.

    def init(self):
        return self.out({"type": "system", "subtype": "init", "cwd": self.cwd, "session_id": self.sid,
                         "tools": ["Agent", "Bash", "Read", "Edit", "Write", "Grep", "Glob", "TodoWrite"],
                         "model": LEAD_MODEL, "permissionMode": "default", "uuid": f"init-{self.next()}"})

    def assistant(self, *blocks, parent=None, agent=None, model=LEAD_MODEL):
        n = self.next()
        message = {"id": f"msg_{n}", "type": "message", "role": "assistant", "content": list(blocks),
                   "usage": {"input_tokens": 3, "cache_creation_input_tokens": 600,
                             "cache_read_input_tokens": 9000, "output_tokens": 60}}
        if model:
            message["model"] = model
        frame = {"type": "assistant", "message": message, "parent_tool_use_id": parent,
                 "session_id": self.sid, "uuid": f"msg_{n}-u"}
        if agent:
            frame |= {"agent_id": agent["id"], "subagent_type": agent["kind"], "task_description": agent["title"]}
        return self.out(frame)

    def result(self, content, tool, error=False, parent=None, agent=None, extra=None):
        frame = {"type": "user", "message": {"role": "user", "content": [
            {"tool_use_id": tool, "type": "tool_result", "content": content, "is_error": error}]},
            "parent_tool_use_id": parent, "session_id": self.sid, "uuid": f"r{self.next()}"}
        if agent:
            frame |= {"agent_id": agent["id"], "subagent_type": agent["kind"], "task_description": agent["title"]}
        if extra:
            frame |= extra
        return self.out(frame)

    def end_turn(self, text="", origin=None):
        frame = {"type": "result", "subtype": "success", "is_error": False, "result": text,
                 "terminal_reason": "completed", "stop_reason": "end_turn", "num_turns": 1, "session_id": self.sid}
        if origin:
            frame["origin"] = origin
        return self.out(frame)

    def task(self, agent, subtype, fields):
        return self.out({"type": "system", "subtype": subtype, "task_id": agent["id"], "run_id": f"run-{agent['id']}",
                         "session_id": self.sid, "uuid": f"s{self.next()}", **fields})

    @staticmethod
    def tasks_changed(agent, live):
        """A placeholder for the `background_tasks_changed` frame after
        `agent` starts (`live`) or ends; `steps` fills in the tasks live at
        that point of the timeline."""
        return ("tasks", agent, live)

    def tasks_frame(self, n, live):
        return self.out({"type": "system", "subtype": "background_tasks_changed", "session_id": self.sid,
                         "uuid": f"tasks-{n}", "tasks": [
                             {"task_id": a["id"], "run_id": f"run-{a['id']}", "task_type": "local_agent",
                              "subagent_type": a["kind"], "description": a["title"]} for a in live]})

    # A story.

    def story(self, name):
        story = STORIES[name]
        multi = len(story["agents"]) > 1
        for t, kind, *rest in story["events"]:
            if kind == "user":
                self.prompts += 1
                uuid = f"00000000-0000-4000-8000-{self.prompts:012d}"
                self.at(t, 0, [f"### prompt {uuid}", self.init(), self.out(
                    {"type": "user", "message": {"role": "user", "content": rest[0]}, "session_id": self.sid,
                     "parent_tool_use_id": None, "uuid": uuid, "isReplay": True})], ("send", rest[0]))
            elif kind == "work":
                until, files = rest
                gap = (until - t) / len(files)
                for i, f in enumerate(files):
                    tid = f"toolu_{self.next():03d}"
                    s = t + round(i * gap)
                    self.at(s, 1, [self.assistant({"type": "tool_use", "id": tid, "name": "Read",
                                                   "input": {"file_path": f"{self.cwd}/{f}"}})])
                    self.at(s + max(1, round(gap)) if i + 1 < len(files) else until, 0,
                            [self.result(read_output(f), tid)])
            elif kind == "say":
                self.at(t, 2, [self.assistant({"type": "text", "text": rest[0]})])
        for start, end in story["turns"]:
            self.at(end, 9, [self.end_turn()])
        ends = [self.agent(agent, story) for agent in story["agents"]]
        # Claude relays each report in a turn of its own once no turn is
        # open, in the order they ended.
        free = 0
        for end, agent, el, failed in sorted((e for e in ends if e), key=lambda e: e[0]):
            start = max(end, free)
            for t0, t1 in story["turns"]:
                if t0 <= start < t1:
                    start = t1
            relay = RELAYS.get(agent["id"], lambda el, failed, multi: f"{agent['title']}: {agent['report']}")(
                el, failed, multi)
            self.at(start, 7, [self.init(), self.assistant(
                {"type": "thinking", "thinking": f"Reading {display(agent)}'s report."})])
            self.at(start + agent["relay"], 8, [self.assistant({"type": "text", "text": relay}), self.end_turn(
                relay, {"kind": "task-notification", "producer": "session-task", "runId": f"run-{agent['id']}"})])
            free = start + agent["relay"]

    def agent(self, agent, story):
        """Plays `agent`'s launch and steps; returns (end second, agent,
        seconds it took, failed) if it ends on its own."""
        launch = agent["launch"]
        model = MODELS.get(agent["model"])
        tool = f"toolu_{self.next():03d}"
        task = agent["id"]
        output = f"/private/tmp/claude-demo/-code-chasm/{self.sid}/tasks/{task}.output"
        call = {"description": agent["title"], "prompt": agent["brief"], "subagent_type": agent["kind"],
                "run_in_background": True}
        if model:
            call["model"] = agent["model"]
        ack = (f"Async agent launched successfully.\nagentId: {task} (internal ID - do not mention to user.)\n"
               f"The agent is working in the background. You will be notified automatically when it completes.\n"
               f"output_file: {output}")
        meta = {"isAsync": True, "status": "async_launched", "agentId": task, "description": agent["title"],
                "prompt": agent["brief"], "outputFile": output, "canReadOutputFile": True, "canContinueAgent": True}
        if model:
            meta["resolvedModel"] = model
        self.at(launch, 3, [
            self.assistant({"type": "tool_use", "id": tool, "name": "Agent", "input": call}),
            self.task(agent, "task_started", {"tool_use_id": tool, "description": agent["title"],
                                              "subagent_type": agent["kind"], "is_backgrounded": True,
                                              "spawn_depth": 1, "task_type": "local_agent", "prompt": agent["brief"]}),
            self.tasks_changed(agent, True),
            self.result([{"type": "text", "text": ack}], tool, extra={"tool_use_result": meta}),
        ])

        steps = [step_tuple(s) for s in agent["steps"]]
        allow_at = story.get("allow", {}).get(task)
        hold = step_tuple(agent["hold"]) if "hold" in agent else None
        failing = story.get("failing") == task
        fail_at = agent["fail"][0] if failing else None
        stop_at = story.get("stops", {}).get(task)
        local = agent["warm"]
        sub = dict(parent=tool, agent=agent, model=model)
        calls = 0

        def second(at_local):
            """The story's second at the agent's own `at_local`, which stands
            still while it waits for an approval."""
            if hold and allow_at is not None and at_local > hold_local:
                return allow_at + at_local - hold_local
            return launch + at_local

        hold_local = agent["warm"] + sum(s["dur"] for s in steps) if hold else None
        plan = steps + ([dict(hold, hold=True)] + [step_tuple(s) for s in agent["allow"]] if hold else [])

        def progress(doing, name, at_local):
            return self.task(agent, "task_progress", {
                "tool_use_id": tool, "description": doing, "subagent_type": agent["kind"], "last_tool_name": name,
                "usage": {"total_tokens": agent["tok0"] + agent["rate"] * at_local, "tool_uses": calls,
                          "duration_ms": at_local * 1000}})

        for s in plan:
            start, finish = local, local + s["dur"]
            if fail_at is not None and start >= fail_at:
                break
            t = second(start)
            if stop_at is not None and t >= stop_at:
                break
            if s["k"] == "say":
                self.at(t, 4, [self.assistant({"type": "text", "text": s["arg"]}, **sub)])
                local = finish
                continue
            cid = f"toolu_{self.next():03d}"
            name, inp, doing, out = tool_call(s, self.cwd)
            calls += 1
            lines = [self.assistant({"type": "tool_use", "id": cid, "name": name, "input": inp}, **sub),
                     progress(doing, name, start)]
            if s.get("hold"):
                rid = f"req-{task}"
                request = {"subtype": "can_use_tool", "tool_name": name, "input": inp, "tool_use_id": cid,
                           "agent_id": task, "permission_suggestions": [{"type": "addRules", "rules": [
                               {"toolName": name, "ruleContent": inp["command"]}], "behavior": "allow",
                               "destination": "localSettings"}]}
                lines.append(self.out({"type": "control_request", "request_id": rid, "request": request}))
                self.at(t, 5, lines)
                if allow_at is None:
                    return None
                answer = {"type": "control_response", "response": {"subtype": "success", "request_id": rid,
                                                                     "response": {"behavior": "allow", "updatedInput": inp}}}
                # Claude prints the answer it was given; the daemon closes
                # the request on it. Order 10: after the second's own steps.
                self.at(allow_at, 10, [">>> " + self.out(answer), self.out(answer)], ("allow", task))
            else:
                self.at(t, 5, lines)
            fin = second(finish)
            if fail_at is not None and finish > fail_at:
                break
            if stop_at is not None and fin > stop_at:
                break
            self.at(fin, 1, [self.result(out, cid, error=s.get("bad", False), **{k: sub[k] for k in ("parent", "agent")})])
            local = finish

        if stop_at is not None:
            rid = f"stop-{task}"
            self.at(stop_at, 10, [
                ">>> " + self.out({"type": "control_request", "request_id": rid,
                                   "request": {"subtype": "stop_task", "task_id": task}}),
                self.out({"type": "control_response", "response": {"subtype": "success", "request_id": rid,
                                                                   "response": {}}}),
                self.task(agent, "task_updated", {"patch": {"status": "killed", "end_time": T0 + stop_at * 1000}}),
                self.task(agent, "task_notification", {"tool_use_id": tool, "status": "stopped",
                                                       "output_file": output, "summary": agent["title"]}),
                self.tasks_changed(agent, False),
            ], ("stop", task))
            return None
        if failing:
            end = launch + fail_at
            why = agent["fail"][1]
            self.at(end, 6, [
                self.task(agent, "task_updated", {"patch": {"status": "failed", "error": why,
                                                            "end_time": T0 + end * 1000}}),
                self.task(agent, "task_notification", {"tool_use_id": tool, "status": "failed",
                                                       "output_file": output, "summary": why}),
                self.tasks_changed(agent, False),
            ])
            return (end, agent, fail_at, True)
        end = second(local)
        usage = {"total_tokens": agent["tok0"] + agent["rate"] * local, "tool_uses": calls,
                 "duration_ms": (end - launch) * 1000}
        self.at(end, 6, [
            self.assistant({"type": "text", "text": agent["report"]}, **sub),
            self.task(agent, "task_updated", {"patch": {"status": "completed", "end_time": T0 + end * 1000}}),
            self.task(agent, "task_notification", {"tool_use_id": tool, "status": "completed",
                                                   "output_file": output, "summary": agent["report"],
                                                   "usage": usage}),
            self.tasks_changed(agent, False),
        ])
        return (end, agent, end - launch, False)

    def steps(self):
        """The timeline cut into steps: (second, lines, action), in order."""
        out = []
        live = []
        for t, _, _, lines, action in sorted(self.events, key=lambda e: (e[0], e[1], e[2])):
            lines = list(lines)
            for i, line in enumerate(lines):
                if isinstance(line, tuple):
                    _, agent, started = line
                    live = live + [agent] if started else [a for a in live if a is not agent]
                    lines[i] = self.tasks_frame(f"{t}-{agent['id']}", live)
            if out and out[-1][0] == t and action is None and out[-1][2] is None:
                out[-1][1].extend(lines)
            else:
                out.append((t, list(lines), action))
        return out

    def text(self):
        lines = []
        for i, (t, body, action) in enumerate(self.steps()):
            lines.append(f"# step {i} at {t}s" + (f": {action[0]}" if action else ""))
            if action is None:
                lines.append(f"### await $FAKE_CLAUDE_DIR/agents/go-{i}")
            lines += body
            lines.append(f'### write $FAKE_CLAUDE_DIR/agents/done-{i} "1"')
        lines.append("### hang")
        return "\n".join(lines) + "\n"


def read_output(path):
    return f"1\t// {path}\n2\t\n3\t(content elided in the demo)\n"


def tool_call(s, cwd):
    """A step's tool call: (tool, input, what task_progress says, output)."""
    k, arg = s["k"], s["arg"]
    base = arg.rsplit("/", 1)[-1]
    if k == "read":
        return "Read", {"file_path": f"{cwd}/{arg}"}, f"Reading {base}", read_output(arg)
    if k == "grep":
        pattern, _, path = arg.partition(" in ")
        inp = {"pattern": pattern.strip('"')}
        if path:
            inp["path"] = f"{cwd}/{path}"
        return "Grep", inp, f"Searching for {pattern}", s["note"]
    if k == "edit":
        # One line both sides keep, so a line diff counts exactly a and d.
        old = "\n".join(["// keep"] + [f"old line {i}" for i in range(s["d"])])
        new = "\n".join(["// keep"] + [f"new line {i}" for i in range(s["a"])])
        return ("Edit", {"file_path": f"{cwd}/{arg}", "old_string": old, "new_string": new},
                f"Editing {base}", f"The file {cwd}/{arg} has been updated successfully.")
    return ("Bash", {"command": arg, "description": arg}, f"Running {arg}",
            s["note"] or "")


# --- playing a story --------------------------------------------------------


def end_of(name):
    """The story's last second: its last relay done, plus 3, as the
    prototype's endOf has it."""
    script = Script("/x", "x")
    script.story(name)
    return max(t for t, *_ in script.steps()) + 3


def moment_second(name, moment):
    for m, t in STORIES[name]["moments"]:
        if m == moment:
            return end_of(name) if t == "end" else t
    sys.exit(f"demo_agents: story {name} has no moment {moment}; "
             f"its moments: {', '.join(m for m, _ in STORIES[name]['moments'])}")


class Demo:
    """A set-up fixture, from inside its isolated environment."""

    def __init__(self, fixture, env="demo.env"):
        self.fixture = Path(fixture)
        # demo-app takes demo.env for a fixture whose setup has finished.
        self.env_file = self.fixture / env
        self.bin = self.fixture / "bin"
        self.fake = self.fixture / "fake" / "claude"
        self.clock = Path(os.environ["CHASM_DEMO_CLOCK"])

    def set_clock(self, ms):
        tmp = self.clock.with_suffix(".new")
        tmp.write_text(f"{ms}\n")
        tmp.replace(self.clock)
        time.sleep(0.12)

    def chasm(self, *args):
        return subprocess.run([str(self.bin / "chasm"), "ctl", *map(str, args)], check=True, text=True,
                              stdout=subprocess.PIPE).stdout

    def env(self):
        text = self.env_file.read_text()
        return dict(line.split("=", 1) for line in text.splitlines() if "=" in line)

    def set_env(self, **values):
        env = self.env() | {k: str(v) for k, v in values.items()}
        self.env_file.write_text("".join(f"{k}={v}\n" for k, v in env.items()))

    def window_of(self, worktree, sid):
        """The id of the tab showing session `sid` in `worktree`'s layout."""
        for row in json.loads(self.chasm("layout", "show"))["rows"]:
            layout = row.get("WorktreeLayout") or {}
            if Path(layout.get("worktree", {}).get("path", "")).resolve() != Path(worktree).resolve():
                continue
            for window in layout["windows"]:
                if f'"session": "{sid}"' in json.dumps(window["root"]):
                    return window["id"]
        sys.exit(f"demo_agents: no tab shows session {sid}")

    def run_of(self, sid):
        """The number of the session's running run."""
        run = json.loads(self.chasm("live", sid))["run"]
        if "Running" not in run:
            sys.exit(f"demo_agents: session {sid} has no running run: {run}")
        return run["Running"]["run"]

    def advance(self, story, sid, cwd, upto_t, upto_action):
        """Plays the story's steps whose second is before `upto_t`, or at it
        unless it is an action other than `upto_action`, from the step
        demo.env says is next."""
        script = Script(cwd, SID)
        script.story(story)
        steps = script.steps()
        k = int(self.env().get("next_step", "0"))
        while k < len(steps):
            t, _, action = steps[k]
            if t > upto_t or (t == upto_t and action is not None and action[0] not in upto_action):
                break
            self.set_clock(T0 + t * 1000)
            done = self.fake / "agents" / f"done-{k}"
            if action is None:
                (self.fake / "agents" / f"go-{k}").write_text("")
            elif action[0] == "send":
                self.chasm("act", "send", sid, action[1])
            elif action[0] == "allow":
                subprocess.run([str(self.bin / "chasm"), "agent", "approve", sid], check=True,
                               stdout=subprocess.DEVNULL)
            elif action[0] == "stop":
                self.chasm("act", "stop-task", sid, self.run_of(sid), action[1])
            wait_for(done, f"step {k} at {t}s of story {story}")
            time.sleep(SETTLE)
            k += 1
            self.set_env(next_step=k)
        self.set_clock(T0 + upto_t * 1000)


def wait_for(path, what, timeout=30):
    end = time.time() + timeout
    while not path.exists():
        if time.time() > end:
            sys.exit(f"demo_agents: timed out waiting for {what}")
        time.sleep(0.02)


# The lead's session id in its frames.
SID = "5e2c7a90-3b14-4d8f-a6e1-9c0d2f4b7a31"


# --- setting up -------------------------------------------------------------

SHELL = r'''#!/bin/zsh -f
# The demo's terminal shell: an interactive zsh with a plain prompt and no
# history.
exec /bin/zsh -i
'''
ZSHRC = r"""unset HISTFILE
SAVEHIST=0
PROMPT='%F{cyan}%1~%f %F{magenta}❯%f '
RPROMPT=''
"""


def finished(cwd, sid, prompt, reply, files):
    """A recorded run: one turn that reads `files` and replies."""
    s = Script(cwd, sid)
    lines = ["### prompt 00000000-0000-4000-8000-000000000001", s.init(), s.out(
        {"type": "user", "message": {"role": "user", "content": prompt}, "session_id": sid,
         "parent_tool_use_id": None, "uuid": "00000000-0000-4000-8000-000000000001", "isReplay": True})]
    for f in files:
        tid = f"toolu_{s.next():03d}"
        lines += [s.assistant({"type": "tool_use", "id": tid, "name": "Read", "input": {"file_path": f"{cwd}/{f}"}}),
                  s.result(read_output(f), tid)]
    lines += [s.assistant({"type": "text", "text": reply}), s.end_turn(reply)]
    return "\n".join(lines) + "\n"


def working(cwd, sid, prompt):
    """A turn that stays at work, as the prototype's Phase 3 session is."""
    s = Script(cwd, sid)
    return "\n".join(["### prompt 00000000-0000-4000-8000-000000000001", s.init(), s.out(
        {"type": "user", "message": {"role": "user", "content": prompt}, "session_id": sid,
         "parent_tool_use_id": None, "uuid": "00000000-0000-4000-8000-000000000001", "isReplay": True}),
        s.assistant({"type": "text", "text": "Batching the publishes per tick. Measuring the before first."}),
        "### hang"]) + "\n"


def setup(fixture, root, story):
    fixture = Path(fixture)
    home = Path(os.environ["HOME"])
    demo = Demo(fixture)
    claude = demo.fake
    (claude / "agents").mkdir(parents=True, exist_ok=True)
    demo.set_clock(T0 - 2 * 24 * HOUR)

    def write(path, text, mode=None):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
        if mode:
            path.chmod(mode)

    def run(*args):
        subprocess.run([str(a) for a in args], check=True, stdout=subprocess.DEVNULL)

    write(home / ".config/chasm/config.yaml",
          f"project_roots: [{home / 'code'}]\nterminal:\n  shell: {home}/.local/bin/demo-shell\n")
    write(home / ".local/bin/demo-shell", SHELL, 0o755)
    write(home / ".zshrc", ZSHRC)
    write(home / ".gitconfig", "[user]\n\tname = Mira Okafor\n\temail = mira@fernhill.example\n"
          "[init]\n\tdefaultBranch = main\n")
    write(Path(os.environ["CHASM_CLAUDE_BIN"]),
          f"#!/bin/sh\nFAKE_CLAUDE_DIR={shlex.quote(str(claude))} "
          f"exec {shlex.quote(str(demo.bin / 'fake-claude'))} \"$@\"\n", 0o755)

    repo = home / "code" / "chasm"
    files = {
        "README.md": "# chasm\n\nAgents, worktrees and terminals in one app.\n",
        "Cargo.toml": '[workspace]\nmembers = ["crates/*"]\n',
        C + "async_questions.rs": "//! The open question card.\n",
        C + "dock.rs": "//! What waits above the composer.\n",
        "docs/ui.md": "# UI\n",
    }
    for rel, text in files.items():
        write(repo / rel, text)
    stamp = f"@{(T0 - 3 * 24 * HOUR) // 1000} +0000"
    env = {**os.environ, "GIT_AUTHOR_DATE": stamp, "GIT_COMMITTER_DATE": stamp}
    subprocess.run(["git", "-C", repo, "init", "-q"], check=True, env=env)
    subprocess.run(["git", "-C", repo, "add", "-A"], check=True, env=env)
    subprocess.run(["git", "-C", repo, "commit", "-q", "-m", "start"], check=True, env=env)
    worktrees = {}
    for branch in ("ui-dialog-redesign", "memory-hover", "phased-chasm-speed"):
        path = repo.parent / "chasm__worktrees" / branch
        subprocess.run(["git", "-C", repo, "worktree", "add", "-q", "-b", branch, path], check=True, env=env)
        worktrees[branch] = path

    demo.chasm("start")
    demo.chasm("project", "add", repo)
    count = 0

    def session(cwd, script, prompt, title, at):
        nonlocal count
        write(claude / f"script-{count}", script)
        count += 1
        demo.set_clock(at)
        sid = find_session(json.loads(demo.chasm("act", "new-session", "--cwd", cwd, "--harness", "claude")))
        demo.chasm("act", "rename-session", sid, title)
        demo.chasm("act", "send", sid, prompt)
        wait_for(claude / f"record-{count - 1}", f"the session in {cwd}")
        time.sleep(1)
        return sid

    def exited(n):
        record = claude / f"record-{n}"
        wait_for(record, f"fake claude {n}")
        pid = json.loads(record.read_text())["pid"]
        for _ in range(600):
            try:
                os.kill(pid, 0)
            except ProcessLookupError:
                return
            time.sleep(0.05)
        sys.exit(f"demo_agents: fake claude {n} didn't finish")

    prompt = "Audit every tooltip that names a hotkey and show the hotkey in one key cap style."
    session(repo, finished(repo, "1d4f6a08-7c2e-4b9a-8e35-0a6c9d2f1e74", prompt,
                           "Every tooltip with a hotkey now shows it in the same key cap style.",
                           ["crates/chasm-app/src/tooltip.rs"]), prompt, "Tooltip hotkey audit", T0 - 2 * HOUR)
    exited(0)
    prompt = "Show the memory meter's breakdown in a tooltip when it is hovered."
    session(worktrees["memory-hover"], finished(
        worktrees["memory-hover"], "8b3e1c5d-2f7a-4e09-b6d4-1a9c3e7f5b20", prompt,
        "The memory meter shows its breakdown in a tooltip on hover.", ["crates/chasm-app/src/status_bar.rs"]),
        prompt, "Memory tooltip on hover", T0 - 41 * MIN)
    exited(1)
    prompt = "Phase 3 of the speed plan: batch the daemon's publishes per tick."
    session(worktrees["phased-chasm-speed"], working(
        worktrees["phased-chasm-speed"], "3c7d9e2a-6b1f-4a58-9d03-e2f4b6a8c1d7", prompt),
        prompt, "Phase 3: batch publishes", T0 - 12 * MIN)
    cwd = worktrees["ui-dialog-redesign"]
    script = Script(cwd, SID)
    script.story(story)
    write(claude / f"script-{count}", script.text())
    demo.set_clock(T0 - MIN)
    sid = find_session(json.loads(demo.chasm("act", "new-session", "--cwd", cwd, "--harness", "claude")))
    demo.chasm("act", "rename-session", sid, "Redesign question cards")
    # The session's tab first, then the shell's, the session's selected.
    demo.chasm("act", "create-shell", cwd)
    window = demo.window_of(cwd, sid)
    demo.chasm("layout", "select", cwd, "--window", window)
    demo.set_clock(T0)
    tasks = [f"task_{a['id']}={a['id']}" for a in STORIES[story]["agents"]]
    env = [f"channel={os.environ['CHASM_CHANNEL']}", "scenario=agents", f"story={story}", f"session_lead={sid}",
           f"worktree_lead={cwd}", f"worktree_main={repo}", "next_step=0", *tasks]
    setup_env = Demo(fixture, "setup.env")
    write(setup_env.env_file, "\n".join(env) + "\n")
    first, _ = STORIES[story]["moments"][0]
    play(setup_env, first)
    setup_env.env_file.replace(fixture / "demo.env")


def play(demo, moment):
    env = demo.env()
    story = env["story"]
    t = moment_second(story, moment)
    if "moment" in env and t < moment_second(story, env["moment"]):
        sys.exit(f"demo_agents: {story} has played to {env['moment']}, past {moment}; "
                 "bring up a new demo to see it")
    actions = {"send"}
    if moment == "all-reported":
        actions.add("allow")
    if moment == "stopped":
        actions.add("stop")
    demo.advance(story, env["session_lead"], env["worktree_lead"], t, actions)
    demo.set_env(moment=moment)


# --- the prototype's matching states ----------------------------------------

# What puts the prototype in the state of each of demo-app's agents scenes
# (`proto.go(scenario, second, open agent)`), and the window size if not
# shoot's. three-sidebar has no state of its own there: the prototype opens
# no other session, so it shows the moment the scene is taken at.
PROTO = {
    "one-lead-idle": "proto.go('one', 60);",
    "one-follow-up": "proto.go('one', 103, 'a');",
    "one-narrow": "proto.go('one', 103, 'a');",
    "one-report-back": "proto.go('one', 'end'); proto.S.exp['r-a'] = true; proto.render();",
    "one-failed": "proto.S.ending = 'fail'; proto.go('one', 'end', 'a');",
    "one-stopped": "proto.go('one', 150, 'a'); "
                   "proto.S.stopped.a = { t: 150, local: proto.A(proto.agent('a')).local }; proto.render();",
    "three-fan-out": "proto.go('multi', 19, 'c');",
    "three-needs-approval": "proto.go('multi', 150);",
    "three-sidebar": "proto.go('multi', 150);",
    "three-all-reported": "proto.go('multi', 150, 'b'); proto.S.decide.b = { t: 150, v: 'allow' }; "
                          "proto.S.t = endOf('multi'); proto.render();",
    "six-agents": "proto.go('multi', 100);",
    "six-long-title": "proto.go('multi', 100, 'c');",
    "six-tape": "proto.go('multi', 100, 'b');",
    "six-no-model": "proto.go('multi', 100, 'd');",
}
PROTO_SIZE = {"one-narrow": "1000x900"}


def proto_agents():
    """JavaScript that gives the prototype's multi scenario the many
    story's six agents and lead, under the ids a to f."""
    names = {"sonnet": ("Sonnet 5.5", "claude-sonnet-5-5"), "haiku": ("Haiku 5.5", "claude-haiku-5-5"),
             "opus": ("Opus 5.5", "claude-opus-5-5"), None: ("Agent", "")}
    agents = []
    for pid, agent in zip("abcdef", STORIES["many"]["agents"]):
        model, model_id = names[agent["model"]]
        agents.append({k: agent[k] for k in ("title", "kind", "launch", "warm", "relay", "tok0", "rate", "brief",
                                             "report")} | {
            "id": pid, "model": model, "modelId": model_id, "agentId": agent["id"],
            "steps": [list(s) for s in agent["steps"]], "gist": agent["report"].split("\n")[0]})
    events = [{"t": t, "k": k, ("text" if k == "user" else "md"): rest[0]}
              for t, k, *rest in STORIES["many"]["events"] if k in ("user", "say")]
    return (f"SC.multi.agents = {json.dumps(agents)}.map(g => ({{ ...g, steps: g.steps.map(step), "
            f"relayText: () => g.report }}));\n"
            f"SC.multi.events = {json.dumps(events)};\nSC.multi.turns = [[0, 20]];\n")


def proto(root, html, out, scenes, scale="2"):
    """Renders the prototype in each scene's state to OUT/<scene>.png, from
    a copy of HTML alone, as proto-shot copies the page's whole directory."""
    import shutil
    import tempfile
    out = Path(out)
    out.mkdir(parents=True, exist_ok=True)
    for scene in scenes or PROTO:
        if scene not in PROTO:
            sys.exit(f"demo_agents: no scene {scene}; one of: {' '.join(PROTO)}")
        js = (proto_agents() if scene.startswith("six-") else "") + PROTO[scene]
        with tempfile.TemporaryDirectory() as tmp:
            page = Path(tmp) / "proto.html"
            shutil.copyfile(html, page)
            subprocess.run([str(Path(root) / "scripts/proto-shot"), "--html", str(page), "--size",
                            PROTO_SIZE.get(scene, "1400x900"), "--scale", scale, "--js", js,
                            str(out / f"{scene}.png")], check=True)


def find_session(answer):
    stack = [answer]
    while stack:
        v = stack.pop()
        if isinstance(v, dict):
            for k, x in v.items():
                if k in ("session", "session_id", "id") and isinstance(x, str) and len(x) > 8:
                    return x
                stack.append(x)
        elif isinstance(v, list):
            stack.extend(v)
    sys.exit(f"demo_agents: no session in {answer}")


def main():
    args = sys.argv[1:]
    if args[:1] == ["setup"] and len(args) == 4:
        if args[3] not in STORIES:
            sys.exit(f"demo_agents: no story {args[3]}; one of: {', '.join(STORIES)}")
        setup(args[1], args[2], args[3])
    elif args[:1] == ["advance"] and len(args) == 3:
        play(Demo(args[1]), args[2])
    elif args[:1] == ["proto"] and len(args) >= 3:
        proto(Path(__file__).resolve().parent.parent, args[1], args[2], args[3:])
    elif args[:1] == ["moments"] and len(args) <= 2:
        for name in args[1:] or STORIES:
            print(name, " ".join(m for m, _ in STORIES[name]["moments"]))
    else:
        sys.exit(__doc__)


if __name__ == "__main__":
    main()
