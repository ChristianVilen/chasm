"""Record OpenCode ACP with a local scripted Chat Completions endpoint."""

import json
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

child = sys.argv[1:] == ["child"]
cards = sys.argv[1:] == ["cards"]
events = child or cards or sys.argv[1:] == ["events"]
background = "sleep 1 && echo blue"
recovered = threading.Event()
compacted = threading.Event()
tools = {
    "allow": ("shell", dict(command="echo allowed", description="Print allowed")),
    "deny": ("shell", dict(command="echo denied", description="Print denied")),
    "ask": (
        "question",
        dict(
            questions=[
                dict(
                    header="Color",
                    question="Which color?",
                    options=[
                        dict(label=c, description=c + " paint") for c in ["Red", "Blue"]
                    ],
                )
            ]
        ),
    ),
    "delegate": (
        "subagent",
        dict(agent="general", description="Check color", prompt="Report blue"),
    ),
}
if events:
    tools["background"] = (
        "shell",
        dict(command=background, description="Print later", background=True),
    )
if cards:
    tools.update(
        edit=(
            "apply_patch",
            dict(patchText="*** Begin Patch\n*** Add File: chasm-smoke.txt\n+sample\n*** End Patch"),
        ),
        read=("read", dict(path="chasm-smoke.txt")),
        deny=("shell", dict(command="touch denied-marker.txt", description="Create marker")),
        fail=("shell", dict(command="echo failing; exit 7", description="Exit with failure")),
    )
release = threading.Event()
image_seen = threading.Event()
pixel = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="


class Provider(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        if self.path != "/v1/chat/completions":
            return self.send_error(404)
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        last = body["messages"][-1]
        if pixel in str(last["content"]) and body.get("tools"):
            image_seen.set()
        prompt = (
            str(last["content"]) if last["role"] == "user" and body.get("tools") else ""
        )
        action = next(
            (
                k
                for k in [*tools, "cancel", "steer", "retry", "recover", "bad", "quota"]
                if "Probe " + k in prompt
            ),
            None,
        )
        if child and "Report blue" in prompt:
            action = "allow"
        if action in ("retry", "bad", "quota") or (
            action == "recover" and not recovered.is_set()
        ):
            recovered.set()
            self.send_response(400 if action == "bad" else 429)
            if events:
                self.send_header("Retry-After", "1")
                self.send_header("x-ratelimit-remaining-requests", "17")
                self.send_header("x-ratelimit-limit-requests", "100")
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            message = {
                "bad": "Fixture invalid input",
                "quota": "Fixture quota exceeded",
            }.get(action, "Fixture rate limit")
            self.wfile.write(json.dumps(dict(error=dict(message=message))).encode())
            return
        self.send_response(200)
        if events:
            self.send_header("x-ratelimit-remaining-requests", "16")
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def send(chunk):
            self.wfile.write(("data: " + json.dumps(chunk) + "\n\n").encode())

        def delta(data, reason=None):
            send(dict(choices=[dict(index=0, delta=data, finish_reason=reason)]))

        delta(dict(role="assistant", reasoning_content="Checking the sample."))
        if action in tools:
            name, args = tools[action]
            delta(
                dict(
                    tool_calls=[
                        dict(
                            index=0,
                            id="call_" + action,
                            type="function",
                            function=dict(name=name, arguments=""),
                        )
                    ]
                )
            )
            delta(
                dict(
                    tool_calls=[
                        dict(index=0, function=dict(arguments=json.dumps(args)))
                    ]
                )
            )
            delta({}, "tool_calls")
        else:
            if action in ("cancel", "steer"):
                delta(dict(content="Working."))
                release.wait(15)
                if action == "cancel":
                    return
            text = "Blue." if "Report blue" in prompt else "Done."
            if events and "<template>" in str(last["content"]):
                if compacted.is_set():
                    text = "## Objective\nCheck blue.\n## Work State\n### Completed\nChecked.\n## Next Move\nReport blue."
                compacted.set()
            delta(dict(content=text))
            delta({}, "stop")
        send(
            dict(
                choices=[],
                usage=dict(prompt_tokens=20, completion_tokens=3, total_tokens=23),
            )
        )
        self.wfile.write(b"data: [DONE]\n\n")


def record(root, port):
    work = root / "work"
    work.mkdir()
    if cards:
        (work / "chasm-smoke.txt").write_text("sample\n")
    config = root / "config"
    config.mkdir()
    catalog = root / "models.json"
    catalog.write_text("{}")
    env = dict(
        PATH="/usr/bin:/bin",
        HOME=str(root),
        TMPDIR=str(root),
        OPENCODE_TEST_HOME=str(root),
        OPENCODE_CONFIG_DIR=str(config),
        OPENCODE_DB=str(root / "opencode.db"),
        OPENCODE_MODELS_PATH=str(catalog),
        OPENCODE_DISABLE_MODELS_FETCH="true",
        OPENCODE_DISABLE_AUTOUPDATE="true",
        OPENCODE_DISABLE_FILEWATCHER="true",
        OPENCODE_FLAGS="-full_codemode",
    )
    for key in ["CACHE", "CONFIG", "DATA", "STATE"]:
        env[f"XDG_{key}_HOME"] = str(root / key.lower())
    model = dict(
        capabilities=dict(tools=True, input=["text", "image"], output=["text"]),
        cost=dict(input=0, output=0),
        limit=dict(context=100000, output=10000),
        variants=[dict(id="low"), dict(id="high")],
    )
    provider = dict(
        name="Fixture",
        package="aisdk:@ai-sdk/openai-compatible",
        settings=dict(apiKey="unused", baseURL=f"http://127.0.0.1:{port}/v1"),
        models={k: dict(model, name=k) for k in ("first", "second")},
    )
    (config / "opencode.json").write_text(
        json.dumps(
            dict(
                update="disable",
                **({"enabled_providers": ["test"]} if events else {}),
                model="test/first",
                providers=dict(test=provider),
                permissions=[dict(action="shell", resource="*", effect="ask")],
            )
        )
    )
    binary = shutil.which("opencode")
    if subprocess.check_output(
        [binary, "--version"], env=env, cwd=work, text=True
    ).strip() != ("opencode v2.6.4" if events else "opencode v2.4.4"):
        raise RuntimeError("Unexpected OpenCode version")

    def run(name, sid=None):
        start = time.monotonic()
        frames = []

        def log(direction, msg):
            frames.append(
                dict(
                    t_ms=int(1000 * (time.monotonic() - start)), dir=direction, msg=msg
                )
            )

        proc = subprocess.Popen(
            [binary, "acp"],
            cwd=work,
            env=env,
            text=True,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
        )

        timeout = threading.Timer(60, proc.kill)
        timeout.start()

        def write(**msg):
            msg["jsonrpc"] = "2.0"
            log("in", msg)
            print(json.dumps(msg), file=proc.stdin, flush=True)

        def send(method, **params):
            i = len(frames) + 1
            write(id=i, method=method, params=params)
            return i

        def wait(i):
            for line in proc.stdout:
                msg = json.loads(line)
                log("out", msg)
                if "method" not in msg:
                    if msg.get("result", {}).get("outcome") == "injected":
                        release.set()
                    if "error" in msg:
                        if action in ("bad", "quota") and msg["id"] == i:
                            return msg["error"]
                        raise ValueError(msg)
                    if msg["id"] == i:
                        return msg["result"]
                elif msg["method"] == "session/request_permission":
                    command = msg["params"]["toolCall"]["rawInput"]["command"]
                    kind = (
                        "allow_once"
                        if (action == "allow" and command == "echo allowed")
                        or (action == "background" and command == background)
                        or (cards and action == "fail" and command == "echo failing; exit 7")
                        else "reject_once"
                    )
                    opt = next(o for o in msg["params"]["options"] if o["kind"] == kind)
                    write(
                        id=msg["id"],
                        result=dict(
                            outcome=dict(outcome="selected", optionId=opt["optionId"])
                        ),
                    )
                elif msg["method"] == "elicitation/create":
                    write(
                        id=msg["id"],
                        result=dict(action="accept", content=dict(q0="Blue")),
                    )
                elif action == "retry" and "opencode/retry" in line:
                    write(method="session/cancel", params=dict(sessionId=sid))
                elif action in ("cancel", "steer") and msg["params"].get(
                    "update", {}
                ).get("content", {}) == dict(type="text", text="Working."):
                    if action == "cancel":
                        write(method="session/cancel", params=dict(sessionId=sid))
                    else:
                        send(
                            "_session/steering",
                            sessionId=sid,
                            prompt=blocks("Change to blue"),
                        )
            raise RuntimeError("Unexpected EOF")

        def call(method, **params):
            return wait(send(method, **params))

        def blocks(text):
            return [dict(type="text", text=text)]

        base = dict(cwd=str(work), mcpServers=[])
        action = None
        try:
            call(
                "initialize",
                protocolVersion=1,
                clientCapabilities=dict(
                    elicitation=dict(form={}),
                    **({"session": {"compaction": {}}} if events else {}),
                    _meta={"opencode/child-session-updates": True},
                ),
            )
            if sid:
                call("session/resume", sessionId=sid, **base)
                call("session/prompt", sessionId=sid, prompt=blocks("After resume"))
                fork = call("session/fork", sessionId=sid, **base)
                call(
                    "session/prompt",
                    sessionId=fork["sessionId"],
                    prompt=blocks("On fork"),
                )
                call("session/load", sessionId=sid, **base)
                return
            session = call("session/new", **base)

            sid = session["sessionId"]
            if cards:
                for action in ["edit", "read", "deny", "fail"]:
                    call("session/prompt", sessionId=sid, prompt=blocks("Probe " + action))
                assert not (work / "denied-marker.txt").exists()
                call("session/load", sessionId=sid, **base)
                return
            if child:
                action = "allow"
                call("session/prompt", sessionId=sid, prompt=blocks("Probe delegate"))
                for _ in range(3):
                    time.sleep(1)
                    call(
                        "session/set_config_option",
                        sessionId=sid,
                        configId="mode",
                        value="build",
                    )
                return
            if events:
                for action in [
                    "recover",
                    "bad",
                    "quota",
                    "compact",
                    "compact",
                    "background",
                ]:
                    prompt = "/compact" if action == "compact" else "Probe " + action
                    call("session/prompt", sessionId=sid, prompt=blocks(prompt))
                time.sleep(3)
                call(
                    "session/set_config_option",
                    sessionId=sid,
                    configId="mode",
                    value="build",
                )
                return
            for key, value in [
                ("model", "test/second"),
                ("effort", "high"),
                ("mode", "plan"),
                ("mode", "build"),
            ]:
                call(
                    "session/set_config_option",
                    sessionId=sid,
                    configId=key,
                    value=value,
                )
            call(
                "session/prompt",
                sessionId=sid,
                prompt=blocks("Probe image")
                + [dict(type="image", mimeType="image/png", data=pixel)],
            )
            if not image_seen.is_set():
                raise RuntimeError("Missing image at provider")
            for action in [*tools, "steer", "retry", "cancel"]:
                release.clear()
                result = call(
                    "session/prompt", sessionId=sid, prompt=blocks("Probe " + action)
                )
                release.set()
                expected = (
                    "cancelled" if action in ("deny", "cancel", "retry") else "end_turn"
                )
                if result["stopReason"] != expected:
                    raise ValueError(result)
            call("session/list", cwd=str(work))
            return sid
        finally:
            proc.stdin.close()
            try:
                proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
                raise
            finally:
                timeout.cancel()
            data = "".join(json.dumps(f) + "\n" for f in frames).replace(
                str(root), "/tmp/oc-fixture"
            )
            data = data.replace(f"127.0.0.1:{port}", "127.0.0.1:12345")
            if any(
                marker in data
                for marker in (
                    root.name,
                    "/Users/",
                    "/home/",
                    "unused",
                    "Bearer ",
                    "apiKey",
                )
            ):
                raise ValueError("Check capture for unexpected local data")
            with Path(name + ".jsonl").open("x") as output:
                output.write(data)

    if cards:
        run("cards")
    elif events:
        run("child" if child else "events")
    else:
        run("restart", run("turns"))


if __name__ == "__main__":
    with (
        tempfile.TemporaryDirectory() as tmp,
        ThreadingHTTPServer(("127.0.0.1", 0), Provider) as server,
    ):
        threading.Thread(target=server.serve_forever, daemon=True).start()
        record(Path(tmp).resolve(), server.server_port)
