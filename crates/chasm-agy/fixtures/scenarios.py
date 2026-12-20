#!/usr/bin/env python3
"""Scenarios recorded into this directory. See README.md.

Usage: scenarios.py NAME OUT_DIR WORK_DIR
Prints created session ids as `SESSION <id>` on stderr.
"""

import json
import os
import sys
import threading
import time
import uuid

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from record import Agy, is_perm, pick, text  # noqa: E402

SKIP = ["--dangerously-skip-permissions"]


def created(sid):
    print(f"SESSION {sid}", file=sys.stderr)


def answer_perms(a, choose):
    """Return an `on` hook replying to permission requests via choose(frame)."""

    def on(m):
        if is_perm(m):
            outcome = choose(m)
            a.respond(m["id"], {"outcome": outcome})

    return on


def selected(kind):
    return lambda m: {
        "outcome": "selected",
        "optionId": pick(m["params"]["options"], kind),
    }


def start(out, cwd, name, extra=(), form=False):
    a = Agy(os.path.join(out, name + ".ndjson"), cwd, extra, log_name=None)
    a.handshake(form)
    sid, _ = a.new_session()
    created(sid)
    return a, sid


def prompt(a, sid, s, on=None, timeout=240):
    rid = a.request("session/prompt", {"sessionId": sid, "prompt": text(s)})
    return a.wait_response(rid, timeout, on)


ECHO = "Run the shell command `echo hello-chasm` and reply with only its output."


def tool_run_allow(out, cwd):
    a, sid = start(out, cwd, "tool-run-allow")
    prompt(a, sid, ECHO, answer_perms(a, selected("allow_once")))
    a.close()


def approval_deny(out, cwd):
    a, sid = start(out, cwd, "approval-deny")
    prompt(
        a,
        sid,
        "Run the shell command `echo denied-chasm`. If it is not allowed, "
        "reply with only the word DENIED and do not retry.",
        answer_perms(a, selected("reject_once")),
    )
    a.close()


def approval_edit(out, cwd):
    """File edits and commands; picks allow_always whenever agy offers it."""
    a, sid = start(out, cwd, "approval-edit")

    def choose(m):
        kinds = [o.get("kind") for o in m["params"]["options"]]
        kind = "allow_always" if "allow_always" in kinds else "allow_once"
        return selected(kind)(m)

    prompt(
        a,
        sid,
        "Create a file named note.txt containing `one` in the current "
        "directory using your file-writing tool, then run `cat note.txt`. "
        "Reply with only the file's contents.",
        answer_perms(a, choose),
    )
    prompt(
        a,
        sid,
        "Now overwrite note.txt with `two` using your file tool, then run "
        "`cat note.txt` again. Reply with only the contents.",
        answer_perms(a, choose),
    )
    a.close()


def question(out, cwd):
    a, sid = start(out, cwd, "question")

    def choose(m):
        opts = m["params"]["options"]
        print(json.dumps(m["params"])[:2000], file=sys.stderr)
        return {"outcome": "selected", "optionId": opts[-1]["optionId"]}

    prompt(
        a,
        sid,
        "Use your ask_question tool to ask me one single-choice question: "
        "whether I prefer red or blue (two options). Then reply with only my "
        "answer. Do not run any other tools.",
        answer_perms(a, choose),
    )
    # Without the form capability the question ends the turn as text; the
    # answer goes back as the next prompt.
    prompt(a, sid, "2", answer_perms(a, choose))
    a.close()


def cancel_mid_tool(out, cwd):
    a, sid = start(out, cwd, "cancel-mid-tool")
    state = {"cancelled": False}

    def on(m):
        if is_perm(m):
            a.respond(m["id"], {"outcome": selected("allow_once")(m)})
        upd = m.get("params", {}).get("update", {})
        if (
            not state["cancelled"]
            and upd.get("sessionUpdate") == "tool_call_update"
            and upd.get("status") == "in_progress"
        ):
            state["cancelled"] = True

            def later():
                time.sleep(3)
                a.notify("session/cancel", {"sessionId": sid})

            threading.Thread(target=later, daemon=True).start()

    prompt(
        a,
        sid,
        "Run the shell command `sleep 30 && echo done-sleeping` and wait for "
        "it to finish, then reply with its output.",
        on,
    )
    # A follow-up shows the session is usable after the cancel.
    prompt(a, sid, "Reply with only the word READY. Do not run tools.")
    time.sleep(2)
    a.close()


def steer(out, cwd):
    a, sid = start(out, cwd, "steer")
    r1 = a.request(
        "session/prompt",
        {
            "sessionId": sid,
            "prompt": text(
                "Run the shell command `sleep 12 && echo first-done`, then "
                "reply with its output."
            ),
        },
    )
    state = {"sent": None}

    def on(m):
        if is_perm(m):
            a.respond(m["id"], {"outcome": selected("allow_once")(m)})
        upd = m.get("params", {}).get("update", {})
        if (
            state["sent"] is None
            and upd.get("sessionUpdate") == "tool_call_update"
            and upd.get("status") == "in_progress"
        ):
            state["sent"] = a.request(
                "session/prompt",
                {
                    "sessionId": sid,
                    "prompt": text(
                        "Also: when you reply, append the word STEERED."
                    ),
                },
            )

    got = set()

    def done(m):
        if "method" not in m and m.get("id") in (r1, state["sent"]):
            got.add(m["id"])
        return state["sent"] is not None and got >= {r1, state["sent"]}

    a.wait(done, 240, on)
    time.sleep(3)
    a.close()


def resume(out, cwd):
    a, sid = start(out, cwd, "resume-1")
    prompt(a, sid, "Remember the code word PELICAN. Reply with only OK. No tools.")
    a.close()
    b = Agy(os.path.join(out, "resume-2.ndjson"), cwd)
    b.handshake()
    rid = b.request(
        "session/resume", {"sessionId": sid, "cwd": cwd, "mcpServers": []}
    )
    b.wait_response(rid, 60)
    prompt(b, sid, "What was the code word? Reply with only the word. No tools.")
    time.sleep(2)
    b.close()


def resume_not_found(out, cwd):
    a = Agy(os.path.join(out, "resume-not-found.ndjson"), cwd)
    a.handshake()
    bogus = str(uuid.UUID("00000000-0000-4000-8000-000000000a0a"))
    rid = a.request(
        "session/resume", {"sessionId": bogus, "cwd": cwd, "mcpServers": []}
    )
    a.wait_response(rid, 60)
    rid = a.request(
        "session/prompt", {"sessionId": bogus, "prompt": text("hello")}
    )
    a.wait_response(rid, 60)
    a.close()


def slash_command(out, cwd):
    a, sid = start(out, cwd, "slash-command")
    prompt(a, sid, "Reply with only the word PING. No tools.")
    prompt(a, sid, "/compact")
    time.sleep(2)
    a.close()


def clear(out, cwd):
    """A second `session/new` in the same process, as chasm's `/clear`
    sends it: the new session doesn't know the first one's conversation."""
    a, sid = start(out, cwd, "clear")
    prompt(a, sid, "Remember the code word ZEBRA-41. Reply with only OK. No tools.")
    meta = {"chasm": {"action": "01ARZ3NDEKTSV4RRFFQ69G5FAV"}}
    rid = a.request(
        "session/new", {"cwd": a.cwd, "mcpServers": [], "_meta": meta}
    )
    sid = a.wait_response(rid, 60)["result"]["sessionId"]
    created(sid)
    prompt(
        a,
        sid,
        "What code word did I ask you to remember? If you were never told "
        "one, reply with only UNKNOWN. No tools.",
    )
    time.sleep(2)
    a.close()


def slash_skill(out, cwd):
    a, sid = start(out, cwd, "slash-skill")
    prompt(a, sid, "/plan Reply with only the word PONG. Do not run tools.")
    time.sleep(2)
    a.close()


def skip_tool_run(out, cwd):
    a, sid = start(out, cwd, "skip-tool-run", SKIP)
    prompt(a, sid, ECHO, answer_perms(a, selected("allow_once")))
    a.close()


def skip_question(out, cwd):
    a, sid = start(out, cwd, "skip-question", SKIP)

    def choose(m):
        opts = m["params"]["options"]
        return {"outcome": "selected", "optionId": opts[-1]["optionId"]}

    prompt(
        a,
        sid,
        "Use your ask_question tool to ask me one single-choice question: "
        "whether I prefer red or blue (two options). Then reply with only my "
        "answer. Do not run any other tools.",
        answer_perms(a, choose),
    )
    a.close()


def answer_form(a):
    """Answer elicitation/create forms with each field's first choice."""

    def on(m):
        if m.get("method") != "elicitation/create":
            return
        print(json.dumps(m["params"])[:3000], file=sys.stderr)
        content = {}
        props = m["params"]["requestedSchema"]["properties"]
        for key, prop in props.items():
            if key.endswith("_other") and key[: -len("_other")] in props:
                continue
            choices = prop.get("enum") or [c["const"] for c in prop.get("oneOf", [])]
            if prop.get("type") == "array":
                items = prop.get("items", {})
                choices = items.get("enum") or [c["const"] for c in items.get("anyOf", [])]
                content[key] = choices[:1]
            elif prop.get("type") == "boolean":
                content[key] = True
            else:
                content[key] = choices[0] if choices else "green"
        a.respond(m["id"], {"action": "accept", "content": content})

    return on


def question_form(out, cwd):
    a, sid = start(out, cwd, "question-form", form=True)
    prompt(
        a,
        sid,
        "In a single ask_question call, ask me two questions at once: "
        "1) red or blue (single choice), 2) which of cats, dogs, birds I like "
        "(multi-select). Then reply with only my answers. "
        "Do not run any other tools.",
        answer_form(a),
    )
    a.close()


def skip_question_form(out, cwd):
    a, sid = start(out, cwd, "skip-question-form", SKIP, form=True)
    prompt(
        a,
        sid,
        "Use your ask_question tool to ask me one single-choice question: "
        "whether I prefer red or blue (two options). Then reply with only my "
        "answer. Do not run any other tools.",
        answer_form(a),
    )
    a.close()


def concurrent(out, cwd, name, extra):
    """B starts and runs a whole turn while A is inside a running tool."""
    logs = os.environ.get("AGY_SPIKE_LOGS")

    def log(tag):
        return ["--log-file", os.path.join(logs, f"{name}-{tag}.log")] if logs else []

    a = Agy(os.path.join(out, f"{name}-a.ndjson"), cwd, [*SKIP, *extra, *log("a")])
    a.handshake()
    sa, _ = a.new_session()
    created(sa)
    ra = a.request(
        "session/prompt",
        {
            "sessionId": sa,
            "prompt": text(
                "Run the shell command `sleep 20 && echo a-done` and wait for "
                "it, then reply with only its output."
            ),
        },
    )
    a.wait(
        lambda m: m.get("params", {}).get("update", {}).get("status") == "in_progress",
        120,
    )
    b = Agy(os.path.join(out, f"{name}-b.ndjson"), cwd, [*SKIP, *extra, *log("b")])
    b.handshake()
    sb, _ = b.new_session()
    created(sb)
    prompt(b, sb, ECHO.replace("hello-chasm", "b-done"))
    a.wait_response(ra, 240)
    prompt(a, sa, "Reply with only the word AFTER. No tools.")
    prompt(b, sb, "Reply with only the word AFTER. No tools.")
    a.close()
    b.close()


def crash_resume(out, cwd):
    """SIGKILL agy inside a running tool, then resume from a new process."""
    import signal
    import subprocess

    logs = os.environ.get("AGY_SPIKE_LOGS")
    log = ["--log-file", os.path.join(logs, "crash-resume-2.log")] if logs else []
    a, sid = start(out, cwd, "crash-resume-1", SKIP)
    a.request(
        "session/prompt",
        {
            "sessionId": sid,
            "prompt": text(
                "Run the shell command `sleep 20 && echo crash-done` and wait "
                "for it, then reply with only its output."
            ),
        },
    )
    a.wait(
        lambda m: m.get("params", {}).get("update", {}).get("status") == "in_progress",
        120,
    )
    time.sleep(2)
    os.kill(a.proc.pid, signal.SIGKILL)
    a.close()
    ps = subprocess.run(["ps", "-o", "pid,ppid,command", "-ax"], capture_output=True, text=True)
    left = [l for l in ps.stdout.splitlines() if "crash-done" in l and "ps -o" not in l]
    print("ORPHANS", left, file=sys.stderr)
    b = Agy(os.path.join(out, "crash-resume-2.ndjson"), cwd, [*SKIP, *log])
    b.handshake()
    rid = b.request("session/resume", {"sessionId": sid, "cwd": cwd, "mcpServers": []})
    b.wait_response(rid, 60)
    prompt(
        b,
        sid,
        "Did your previous shell command finish? Reply with only its output, "
        "or UNFINISHED if you never saw it finish. Do not run tools.",
    )
    time.sleep(2)
    b.close()


SCENARIOS = {
    "crash-resume": crash_resume,
    "concurrent": lambda out, cwd: concurrent(out, cwd, "concurrent", []),
    "concurrent-pps": lambda out, cwd: concurrent(
        out, cwd, "concurrent-pps", ["--process-per-session"]
    ),
    "question-form": question_form,
    "skip-question-form": skip_question_form,
    "tool-run-allow": tool_run_allow,
    "approval-deny": approval_deny,
    "approval-edit": approval_edit,
    "question": question,
    "cancel-mid-tool": cancel_mid_tool,
    "steer": steer,
    "resume": resume,
    "resume-not-found": resume_not_found,
    "slash-command": slash_command,
    "slash-skill": slash_skill,
    "clear": clear,
    "skip-tool-run": skip_tool_run,
    "skip-question": skip_question,
}

if __name__ == "__main__":
    name, out, cwd = sys.argv[1:4]
    out, cwd = os.path.abspath(out), os.path.abspath(cwd)
    os.makedirs(out, exist_ok=True)
    os.makedirs(cwd, exist_ok=True)
    SCENARIOS[name](out, cwd)
