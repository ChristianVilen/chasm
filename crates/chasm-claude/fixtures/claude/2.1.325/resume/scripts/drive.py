#!/usr/bin/env python3
"""Drive claude in stream-json mode.
usage: drive.py <cwd> <out.jsonl> <prompt> [--resume ID] [--kill-on-tool-use] [--extra args...]
"""
import json, os, signal, subprocess, sys, time

CLAUDE = os.path.expanduser("~/.local/bin/claude")
cwd, out, prompt = sys.argv[1], sys.argv[2], sys.argv[3]
rest = sys.argv[4:]
kill = "--kill-on-tool-use" in rest
rest = [a for a in rest if a != "--kill-on-tool-use"]
args = [CLAUDE, "-p", "--input-format", "stream-json", "--output-format", "stream-json",
        "--verbose", "--include-partial-messages", "--replay-user-messages",
        "--model", "haiku", "--permission-mode", "bypassPermissions",
        "--setting-sources", "", "--strict-mcp-config"] + rest
print("ARGS", args, file=sys.stderr)
p = subprocess.Popen(args, cwd=cwd, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                     stderr=open(out + ".stderr", "w"), start_new_session=True, text=True)
msg = {"type": "user", "session_id": "", "parent_tool_use_id": None,
       "message": {"role": "user", "content": prompt}}
p.stdin.write(json.dumps(msg) + "\n"); p.stdin.flush()
f = open(out, "w")
deadline = time.time() + 180
for line in p.stdout:
    f.write(line); f.flush()
    try:
        o = json.loads(line)
    except Exception:
        continue
    t = o.get("type")
    if t == "system" and o.get("subtype") == "init":
        print("INIT session_id", o.get("session_id"), file=sys.stderr)
    if kill and t == "assistant":
        if any(b.get("type") == "tool_use" for b in o["message"]["content"]):
            time.sleep(1.0)  # let the Bash tool actually start
            ps = subprocess.run(["pgrep", "-g", str(p.pid), "-l"], capture_output=True, text=True).stdout
            print("PGROUP before kill:\n" + ps, file=sys.stderr)
            os.killpg(p.pid, signal.SIGKILL)
            print("KILLED pgid", p.pid, file=sys.stderr)
            break
    if t == "result":
        print("RESULT", o.get("subtype"), o.get("is_error"), repr(o.get("result"))[:400], file=sys.stderr)
        break
    if time.time() > deadline:
        print("TIMEOUT", file=sys.stderr); break
try:
    p.stdin.close()
except Exception:
    pass
try:
    p.wait(timeout=20)
except subprocess.TimeoutExpired:
    os.killpg(p.pid, signal.SIGKILL); p.wait()
print("EXIT", p.returncode, file=sys.stderr)
