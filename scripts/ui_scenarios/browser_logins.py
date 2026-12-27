"""Signing in to a local app: shared by a project's chats and worktrees, not
by another project, and gone after Clear browser data, with pages open.

The app is served from this process on 127.0.0.1. Its cookie lasts for the
session, which WebKit itself never writes to disk. Nothing leaves loopback."""

from contextlib import contextmanager
import http.server
import threading

PAGE = """<!doctype html><html><head><meta charset="utf-8"><title>Trail club</title><style>
body {{ margin: 0; font: 15px system-ui, sans-serif; background: #f6f5f1; color: #23302a; }}
header {{ background: {colour}; color: #fff; padding: 18px 24px; font-weight: 600; height: 22px; }}
main {{ padding: 24px; }}
h1 {{ font-size: 22px; margin: 0 0 8px; }}
button {{ position: absolute; left: 24px; top: 180px; width: 120px; height: 40px; border: 0;
          border-radius: 6px; background: {colour}; color: #fff; font: inherit; }}
</style></head><body><header>Trail club</header><main><h1>{title}</h1><p>{text}</p>
<form method="post" action="{action}"><button>{button}</button></form></main></body></html>"""
SIGNED_IN, SIGNED_OUT = (31, 122, 77), (154, 59, 46)


class App(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        signed_in = "sess=maya" in (self.headers.get("Cookie") or "")
        page = PAGE.format(
            colour="rgb{}".format(SIGNED_IN if signed_in else SIGNED_OUT),
            title="Signed in as maya" if signed_in else "You are signed out",
            text="Three walks are planned this week." if signed_in else "Sign in to see your walks.",
            action="/out" if signed_in else "/in",
            button="Sign out" if signed_in else "Sign in",
        ).encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(page)))
        self.end_headers()
        self.wfile.write(page)

    def do_POST(self):
        self.rfile.read(int(self.headers.get("Content-Length") or 0))
        self.send_response(303)
        self.send_header("Location", "/")
        value = "maya; Path=/; HttpOnly" if self.path == "/in" else "; Path=/; Max-Age=0"
        self.send_header("Set-Cookie", "sess=" + value)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def log_message(self, *args):
        pass


@contextmanager
def serving():
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), App)
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://localhost:{server.server_address[1]}/"
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=3)


def run(ui):
    seed = dict(line.split("=", 1) for line in (ui.state / "demo.env").read_text().splitlines())
    # Two worktrees of one project, and another project.
    ours, beside, theirs = (seed[f"session_{s}"] for s in ("rewind", "approval", "failed"))

    def select(session):
        ui.demo("click-id", f"worktree-agent-{session}")
        ui.demo("move", 4, 4)
        ui.wait_id(f"session-title-{session}")

    def shows(name, colour):
        ui.wait_id("browser-ready")
        b = ui.wait_id("browser-page")
        ui.shot(name, until=lambda image: _near(image.at(b.x + b.width / 2, b.y + 8), colour))
        return b

    with serving() as url:
        with ui.step("sign in beside one chat"):
            select(ours)
            ui.demo("browser", url, ours, "right")
            b = shows("signed-out", SIGNED_OUT)
            ui.demo("click", b.x + 84, b.y + 200)
            shows("signed-in", SIGNED_IN)

        with ui.step("a chat in another worktree is signed in"):
            select(beside)
            ui.demo("browser", url, beside, "right")
            shows("other-worktree", SIGNED_IN)

        with ui.step("another project is signed out"):
            select(theirs)
            ui.demo("browser", url, theirs, "right")
            b = shows("other-project", SIGNED_OUT)
            ui.demo("click", b.x + 84, b.y + 200)
            shows("other-project-signed-in", SIGNED_IN)

        with ui.step("clearing signs the project's open pages out"):
            select(ours)
            shows("before-clearing", SIGNED_IN)
            ui.demo("keys", "ctrl-shift-p", *"clear", "space", *"browser")
            ui.shot("palette")
            ui.demo("keys", "enter")
            shows("cleared", SIGNED_OUT)
            select(beside)
            shows("other-worktree-cleared", SIGNED_OUT)

        with ui.step("the other project stays signed in"):
            select(theirs)
            shows("other-project-kept", SIGNED_IN)


def _near(colour, expected, tolerance=24):
    return all(abs(a - b) <= tolerance for a, b in zip(colour, expected))
