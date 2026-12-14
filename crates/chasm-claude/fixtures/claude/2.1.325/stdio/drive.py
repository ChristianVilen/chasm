#!/usr/bin/env python3
"""Drive real claude in stream-json mode and record a session.

usage: drive.py <scenario> <cwd> <outdir>

Writes <outdir>/<scenario>.stdout.jsonl (exact stdout bytes) and
<outdir>/<scenario>.script (stdin lines as `>>> json`, stdout lines as is,
in observed order: the fake-claude script format).
"""
import json, os, queue, signal, subprocess, sys, threading, time, uuid

CLAUDE = os.path.expanduser("~/.local/bin/claude")
scenario, cwd, outdir = sys.argv[1:4]
extra = []
if scenario.startswith("plan"):
    extra = ["--permission-mode", "plan"]
args = [CLAUDE, "-p", "--input-format", "stream-json", "--output-format", "stream-json",
        "--verbose", "--include-partial-messages", "--replay-user-messages",
        "--model", "haiku", "--permission-prompt-tool", "stdio",
        "--setting-sources", "", "--strict-mcp-config"] + extra
# Drop the variables of a Claude Code session this driver may run under,
# such as CLAUDE_CODE_DISABLE_BACKGROUND_TASKS.
env = {k: v for k, v in os.environ.items()
       if not (k.startswith("CLAUDE_CODE") or k in ("CLAUDECODE", "AI_AGENT", "CLAUDE_PID", "CLAUDE_EFFORT"))}
if scenario == "todo":
    env["CLAUDE_CODE_ENABLE_TODO_TOOLS"] = "1"
    env["CLAUDE_CODE_ENABLE_TASKS"] = os.environ.get("TODO_TASKS", "1")
if scenario == "agent-fail":
    # The subagent asks for Sonnet, whose every call then fails.
    env["ANTHROPIC_DEFAULT_SONNET_MODEL"] = "claude-no-such-model"
p = subprocess.Popen(args, cwd=cwd, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                     stderr=open(f"{outdir}/{scenario}.stderr", "wb"), start_new_session=True)
raw = open(f"{outdir}/{scenario}.stdout.jsonl", "wb")
script = open(f"{outdir}/{scenario}.script", "w")
lock = threading.Lock()
q = queue.Queue()

def reader():
    for line in p.stdout:
        with lock:
            raw.write(line); raw.flush()
            script.write(line.decode()); script.flush()
        try:
            q.put(json.loads(line))
        except Exception:
            pass
    q.put(None)

threading.Thread(target=reader, daemon=True).start()

def send(obj):
    data = json.dumps(obj, separators=(",", ":"))
    with lock:
        script.write(">>> " + data + "\n"); script.flush()
    p.stdin.write((data + "\n").encode()); p.stdin.flush()
    log("SENT", data[:200])

def log(*a):
    print(time.strftime("%H:%M:%S"), *a, file=sys.stderr, flush=True)

def user(text):
    send({"type": "user", "session_id": "", "parent_tool_use_id": None,
          "uuid": str(uuid.uuid4()), "message": {"role": "user", "content": text}})

seen = []
plans_denied = []
# The background subagents' task IDs, and the runs Claude has started a
# turn of its own for.
agents, relayed = set(), set()
def answer(o):
    r = o["request"]
    rid = o["request_id"]
    if r.get("subtype") != "can_use_tool":
        log("UNHANDLED control_request", json.dumps(o)[:300]); return
    inp = r.get("input", {})
    if r.get("tool_name") == "AskUserQuestion":
        answers = {qq["question"]: qq["options"][0]["label"] for qq in inp.get("questions", [])}
        resp = {"behavior": "allow", "updatedInput": {**inp, "answers": answers}}
    elif scenario == "deny":
        resp = {"behavior": "deny", "message": "The user doesn't want to run this."}
    elif scenario == "plan-feedback" and r.get("tool_name") == "ExitPlanMode" and not plans_denied:
        # The first plan is sent back with feedback; the revision is approved.
        plans_denied.append(rid)
        resp = {"behavior": "deny", "message": "Name the file greeting.txt instead."}
    elif scenario == "plan-accept-edits" and r.get("tool_name") == "ExitPlanMode":
        resp = {"behavior": "allow", "updatedInput": inp,
                "updatedPermissions": [{"type": "setMode", "mode": "acceptEdits", "destination": "session"}]}
    else:
        resp = {"behavior": "allow", "updatedInput": inp}
    send({"type": "control_response", "response": {"subtype": "success", "request_id": rid, "response": resp}})

def wait(pred, timeout, label):
    """Consume frames until pred(frame) is true; answers permission prompts."""
    deadline = time.time() + timeout
    while True:
        left = deadline - time.time()
        if left <= 0:
            log("TIMEOUT waiting for", label); return None
        try:
            o = q.get(timeout=left)
        except queue.Empty:
            continue
        if o is None:
            log("EOF waiting for", label); return None
        seen.append(o)
        t, st = o.get("type"), o.get("subtype")
        if st == "task_started" and o.get("task_type") == "local_agent":
            agents.add(o["task_id"])
        origin = o.get("origin") or {}
        if t == "result" and origin.get("kind") == "task-notification":
            relayed.add(origin.get("runId"))
        if t not in ("stream_event",):
            log("FRAME", t, st or "", json.dumps(o)[:160])
        if t == "control_request":
            answer(o)
        if pred(o):
            return o

def drain(seconds):
    wait(lambda o: False, seconds, f"drain {seconds}s")

is_result = lambda o: o.get("type") == "result"
# A subagent's end, not that of a Bash task it ran.
is_agent_end = lambda o: o.get("subtype") == "task_notification" and o.get("task_id") in agents

def relays(n):
    """Waits until Claude has ended n turns of its own, one per subagent that ended."""
    if len(relayed) < n:
        wait(lambda o: len(relayed) >= n, 300, f"{n} turns Claude starts itself")

def launch(kind, task, model="haiku"):
    """A prompt that has the lead start one background subagent and end its turn."""
    return (f"Use the Agent tool once with run_in_background set to true, subagent_type {kind} and model "
            f"{model}. Its task: {task}. Do not wait for it. After launching it, reply with only the word "
            "started.")

send({"type": "control_request", "request_id": "init", "request": {"subtype": "initialize"}})
wait(lambda o: o.get("type") == "control_response", 30, "init")

if scenario == "background":
    user("Use the Bash tool with run_in_background set to true to run exactly: sleep 4; echo finished. Then reply with only the word started.")
    wait(is_result, 120, "result 1")
    log("waiting for the task to finish and anything after it")
    wait(lambda o: o.get("subtype") == "task_notification", 60, "notification 1")
    drain(25)
    user("Use the Bash tool with run_in_background set to true to run exactly: sleep 300. Then reply with only the word started.")
    started = wait(lambda o: o.get("subtype") == "task_started", 120, "task_started 2")
    wait(is_result, 120, "result 2")
    drain(3)
    send({"type": "control_request", "request_id": "stop-1",
          "request": {"subtype": "stop_task", "task_id": started["task_id"]}})
    wait(lambda o: o.get("subtype") == "task_notification", 60, "notification 2")
    drain(25)
elif scenario == "interrupt":
    user("Use the Bash tool to run exactly: sleep 30; echo done. Do not run it in the background. Then say done.")
    wait(lambda o: o.get("type") == "tool_progress" or (o.get("type") == "assistant" and any(b.get("type") == "tool_use" for b in o["message"]["content"])), 120, "tool use")
    time.sleep(3)
    send({"type": "control_request", "request_id": "int-1", "request": {"subtype": "interrupt"}})
    wait(is_result, 60, "result 1")
    drain(3)
    user("Reply with only the word hi.")
    wait(is_result, 120, "result 2")
    # Interrupt while text streams.
    user("Write a 300 word story about a lighthouse.")
    wait(lambda o: o.get("type") == "stream_event" and o["event"].get("type") == "content_block_delta" and o["event"]["delta"].get("type") == "text_delta", 120, "text delta")
    time.sleep(1)
    send({"type": "control_request", "request_id": "int-2", "request": {"subtype": "interrupt"}})
    wait(is_result, 60, "result 3")
    drain(3)
elif scenario == "interrupt-tool":
    user("Use the Bash tool to run exactly: python3 -c 'import time; time.sleep(40)'. Do not run it in the background. Then say done.")
    wait(lambda o: o.get("type") == "control_response" or o.get("type") == "tool_progress", 120, "tool running")
    time.sleep(4)
    send({"type": "control_request", "request_id": "int-1", "request": {"subtype": "interrupt"}})
    wait(is_result, 60, "result 1")
    drain(3)
elif scenario == "deny":
    user("Use the Bash tool to run exactly: touch denied.txt. Then reply in one short sentence.")
    wait(is_result, 120, "result 1")
    drain(2)
elif scenario == "todo":
    user("Use the TodoWrite tool to record two todos, 'write tests' (in progress) and 'ship it' (pending). Then reply with only ok.")
    wait(is_result, 120, "result 1")
elif scenario == "question":
    user("Use the AskUserQuestion tool to ask me one question: which color do I prefer, with options red and blue. Then tell me my answer in one sentence.")
    wait(is_result, 180, "result")
elif scenario == "compact":
    user("Use the TodoWrite tool to record two todos, 'write tests' (in progress) and 'ship it' (pending). Then reply with only ok.")
    wait(is_result, 120, "result 1")
    user("/compact")
    wait(is_result, 180, "result 2")
    drain(3)
    user("Reply with only the word hi.")
    wait(is_result, 120, "result 3")
elif scenario == "plan":
    user("Plan how to create a file hello.txt containing the word hi. Keep the plan to two lines, then exit plan mode and do it.")
    wait(is_result, 240, "result")
    drain(3)
elif scenario == "plan-accept-edits":
    user("Plan how to create a file hello.txt containing the word hi. Keep the plan to two lines, then exit plan mode and do it.")
    wait(is_result, 240, "result")
    drain(3)
elif scenario == "plan-feedback":
    user("Plan how to create a file hello.txt containing the word hi. Keep the plan to two lines, then exit plan mode and do it. If the plan is rejected, revise it as asked and exit plan mode again.")
    wait(is_result, 300, "result")
    drain(3)
elif scenario == "agent-background":
    user(launch("general-purpose", "run the Bash command `sleep 20`, then read a.txt, then read b.txt, "
                "and report what the two files contain as a markdown list with one bullet per file, "
                "followed by a closing paragraph of two sentences"))
    wait(is_result, 180, "result 1")
    user("Reply with only the word hi.")
    wait(is_result, 120, "result 2")
    relays(1)
    drain(10)
elif scenario == "agent-permission":
    user(launch("general-purpose", "use the Edit tool to replace alpha with gamma in a.txt, then run the Bash "
                "command `touch made-by-subagent.txt`, and report what you did in one sentence"))
    wait(is_result, 180, "result 1")
    relays(1)
    drain(10)
elif scenario == "agent-stop":
    user(launch("general-purpose", "run the Bash command `sleep 300` and then report done"))
    started = wait(lambda o: o.get("subtype") == "task_started" and o.get("task_type") == "local_agent",
                   180, "task_started")
    wait(is_result, 180, "result 1")
    wait(lambda o: o.get("subtype") == "task_progress", 60, "the subagent's first tool call")
    drain(3)
    send({"type": "control_request", "request_id": "stop-1",
          "request": {"subtype": "stop_task", "task_id": started["task_id"]}})
    wait(is_agent_end, 60, "notification")
    relays(1)
    drain(10)
elif scenario == "agent-parallel":
    user("Make two Agent tool calls in one message, both with run_in_background set to true and model set to "
         "haiku. The first has subagent_type Explore and this task: read a.txt and report what it contains in "
         "one sentence. The second has subagent_type general-purpose and this task: run the Bash command "
         "`sleep 10`, then read b.txt and report what it contains in one sentence. Do not wait for them. "
         "After launching them, reply with only the word started.")
    wait(is_result, 180, "result 1")
    relays(2)
    drain(10)
elif scenario == "agent-fail":
    user(launch("general-purpose", "read a.txt and report what it contains in one sentence", model="sonnet"))
    # The subagent fails at its first model call, before the lead's turn ends.
    wait(is_result, 180, "result 1")
    relays(1)
    drain(10)

try:
    p.stdin.close()
except Exception:
    pass
try:
    p.wait(timeout=30)
except subprocess.TimeoutExpired:
    os.killpg(p.pid, signal.SIGKILL); p.wait()
drain(1)
log("EXIT", p.returncode)
