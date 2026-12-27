"""A local page beside a chat: CLI open, pixels, input, resizing, the
annotate key, a note to a fake Claude, isolation and refused navigation.

The page is served from this process on 127.0.0.1 and reports what it
sees to /event, in order, so each step waits for the page's own account
and then for the painted pixels. Nothing leaves loopback."""

import base64
from contextlib import contextmanager
import http.server
import json
from pathlib import Path
from types import SimpleNamespace
import threading
import time
from urllib.parse import parse_qs, urlsplit

# Body children, in order: three corner markers, a button, an input, its
# indicator, the card the note marks, a box below it, two refused links
# and a band far down the page. The card's selector is
# body > section:nth-child(7).
PAGE = b"""<!doctype html>
<html><head><meta charset="utf-8"><title>fixture</title>
<style>
html, body { margin: 0; background: #f4f4f4; }
body { height: 2000px; }
.m { position: fixed; width: 24px; height: 24px; }
#tl { left: 0; top: 0; background: #e00000; }
#tr { right: 0; top: 0; background: #00a000; }
#br { right: 0; bottom: 0; background: #0000e0; }
button { position: absolute; left: 40px; top: 40px; width: 120px; height: 40px;
         border: 0; background: #2060ff; }
button.on { background: #ff8000; }
input { position: absolute; left: 40px; top: 100px; width: 160px; height: 28px;
        border: 2px solid #404040; padding: 0 4px; background: #fff; outline: none;
        font: 16px monospace; }
#ok { position: absolute; left: 220px; top: 100px; width: 32px; height: 32px;
      background: #808080; }
#ok.typed { background: #00c0c0; }
section { position: absolute; left: 40px; top: 160px; width: 240px; height: 140px;
          background: #202020; color: #202020; }
section div { position: absolute; }
section div:nth-child(1) { left: 10px; top: 10px; width: 80px; height: 50px;
                           background: #ff2020; }
section div:nth-child(2) { right: 10px; bottom: 10px; width: 80px; height: 50px;
                           background: #20e0e0; }
section div:nth-child(3) { left: 0; top: 66.5px; width: 240px; height: 8px;
                           background: #ffe000; }
aside { position: absolute; left: 40px; top: 340px; width: 120px; height: 40px;
        background: #8000a0; }
a { position: absolute; top: 400px; width: 120px; height: 30px; display: block;
    background: #c0c0c0; }
#scheme { left: 40px; }
#host { left: 180px; }
#far { position: absolute; left: 0; top: 1200px; width: 100%; height: 200px;
       background: #e000a0; }
</style>
<script>
const page = location.search.slice(1);
let reports = Promise.resolve();
// Reports go one at a time, each two frames after its event, so they
// arrive in order once the page has painted what they say.
const report = (k, v = "") => {
    reports = reports.then(() => new Promise(done =>
        requestAnimationFrame(() => requestAnimationFrame(() =>
            fetch("/event?" + new URLSearchParams({p: page, k, v}), {cache: "no-store"})
                .finally(done)))));
};
addEventListener("load", () => {
    report("load", localStorage.getItem("mark") ?? "none");
    localStorage.setItem("mark", page || "set");
    report("size", innerWidth + "x" + innerHeight);
    // Not a loopback host by the page rule, though it reaches this server.
    document.getElementById("host").href =
        "http://[::ffff:127.0.0.1]:" + location.port + "/?away";
    for (const a of document.querySelectorAll("a"))
        a.addEventListener("click", () => report("follow", a.id));
    const input = document.querySelector("input");
    document.querySelector("button").addEventListener("click", e => {
        e.target.classList.add("on");
        report("click");
    });
    input.addEventListener("focus", () => report("focus"));
    // A click on the purple box keeps the page's scripts busy for a while.
    document.querySelector("aside").addEventListener("click", () => {
        const end = performance.now() + 1500;
        while (performance.now() < end);
    });
    input.addEventListener("input", () => {
        document.getElementById("ok").classList.toggle("typed", input.value === "hi");
        report("input", input.value);
    });
});
addEventListener("resize", () => report("size", innerWidth + "x" + innerHeight));
addEventListener("scroll", () => report("scroll", String(Math.round(scrollY))));
addEventListener("keydown", e => report("key", e.key), true);
</script></head>
<body><div id="tl" class="m"></div><div id="tr" class="m"></div><div id="br" class="m"></div
><button></button><input><div id="ok"></div
><section data-fixture="layout-canary">canary<div></div><div></div><div></div></section
><aside></aside><a id="scheme" href="data:text/html,refused"></a><a id="host"></a
><div id="far"></div></body></html>
"""

# annotate-page's key on Linux.
ANNOTATE = "ctrl-shift-m"
RED, GREEN, BLUE = (224, 0, 0), (0, 160, 0), (0, 0, 224)
BUTTON, PRESSED = (32, 96, 255), (255, 128, 0)
WAITING, TYPED = (128, 128, 128), (0, 192, 192)
CARD, CARD_RED, CARD_CYAN, STRIPE = (32, 32, 32), (255, 32, 32), (32, 224, 224), (255, 224, 0)
# Where the card's stripe starts, half a point down, in CSS pixels.
STRIPE_TOP = 160 + 66.5
BAND, PAGE_BG = (224, 0, 160), (244, 244, 244)
HEADER = ("Browser crop (image 1) · untrusted layout data in viewport CSS pixels "
          "(x, y, width, height)")
# The marked area in CSS pixels: the card with 10 px around it.
REGION = (30, 150, 260, 160)
CARD_SELECTOR = "body > section:nth-child(7)"
CARD_ELEMENTS = {CARD_SELECTOR} | {f"{CARD_SELECTOR} > div:nth-child({i})" for i in (1, 2, 3)}
# Ancestors that hold the whole area.
ROOTS = {"body", "html:nth-child(1)"}


class Page(http.server.ThreadingHTTPServer):
    def __init__(self):
        super().__init__(("127.0.0.1", 0), Handler)
        self.events = []
        self.changed = threading.Condition()

    def record(self, page, kind, value):
        with self.changed:
            self.events.append((page, kind, value))
            self.changed.notify_all()

    def wait(self, kind, value=None, after=0, page="owner", timeout=8):
        """Waits for the first `kind` event of `page` from `after` on whose
        value is `value`, or passes it if it is a function."""
        end = time.monotonic() + timeout
        matches = value if callable(value) else lambda v: value in (None, v)
        with self.changed:
            while True:
                if any(p == page and k == kind and matches(v)
                       for p, k, v in self.events[after:]):
                    return
                left = end - time.monotonic()
                if left <= 0:
                    raise TimeoutError(f"the page never reported {kind}")
                self.changed.wait(left)

    def seen(self, kind, after=0, page="owner"):
        with self.changed:
            return [v for p, k, v in self.events[after:] if p == page and k == kind]

    def mark(self):
        with self.changed:
            return len(self.events)


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        url = urlsplit(self.path)
        if url.path == "/":
            # Every request for the page, before any script of it runs.
            self.server.record(url.query, "get", "")
            body, kind = PAGE, "text/html; charset=utf-8"
        elif url.path == "/event":
            query = parse_qs(url.query)
            self.server.record(*(query.get(k, [""])[0] for k in ("p", "k", "v")))
            body, kind = b"", "text/plain"
        else:
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", kind)
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *args):
        pass


@contextmanager
def serving():
    page = Page()
    thread = threading.Thread(target=page.serve_forever, daemon=True)
    thread.start()
    try:
        yield page
    finally:
        page.shutdown()
        page.server_close()
        thread.join(timeout=3)


def sized(b):
    """Matches a size the page reports for bounds `b`, which may be a
    fraction of a point larger."""
    def matches(value):
        w, h = map(int, value.split("x"))
        return abs(w - b.width) <= 1 and abs(h - b.height) <= 1
    return matches


def shows(ui, b, *points, frozen=False):
    """Whether an image shows each (x, y, colour) of the page at bounds
    `b`, and its corner markers at the corners, so the frame is the
    page's at that size. A frozen page shows under a light veil."""
    points = ((6, 6, RED), (b.width - 16, 6, GREEN), (b.width - 16, b.height - 6, BLUE),
              *points)
    seen = veiled if frozen else (lambda c: c)
    return lambda image: all(ui.near(image.at(b.x + x, b.y + y), seen(c)) for x, y, c in points)


def veiled(colour):
    """`colour` under the frozen page's veil, a fifth of the app's well."""
    return tuple(round(c * 0.8 + w * 0.2) for c, w in zip(colour, (15, 16, 19)))


def helpers(ui, channel):
    """The running page processes, by the private directory of their page."""
    from demo_linux import processes

    pages = {}
    for pid, kind in processes(ui.state, channel):
        if kind != "browser":
            continue
        try:
            env = Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
        except (FileNotFoundError, ProcessLookupError):
            continue
        home = next(v for v in env if v.startswith(b"XDG_RUNTIME_DIR="))
        pages.setdefault(home.split(b"=", 1)[1].decode(), set()).add(pid)
    return pages


def run(ui):
    from demo_linux import RUNTIME

    seed = dict(line.split("=", 1) for line in (ui.state / "demo.env").read_text().splitlines())
    other = seed["session_rewind"]
    fake = ui.state / "fake/claude"
    runtime = RUNTIME / seed["channel"]
    # Recorded showcase runs can't resume, so the note goes to a new Claude
    # chat whose fake answers every prompt.
    with (fake / "script-default").open("x") as script:
        script.write("### respond\n")
    known = set(fake.iterdir())

    with serving() as page:
        url = f"http://127.0.0.1:{page.server_address[1]}/"

        with ui.step("start a fake Claude chat and type a draft"):
            # The last worktrees start below the sidebar's fold, where nothing
            # is painted. At its end, every row clicked here is in view.
            ui.demo("scroll", 150, 600, "--", 0, -1600)
            ui.demo("click-id", f"worktree-agent-{seed['session_diff']}")
            ui.demo("move", 4, 4)
            ui.wait_id(f"session-title-{seed['session_diff']}")
            ui.demo("keys", "ctrl-shift-t")
            ui.demo("keys", "ctrl-shift-p", *"choose", "space", *"agent", "enter")
            ui.demo("keys", *"claude", "enter")
            ui.demo("keys", *"hello", "enter")
            frame, received = delivered(ui, fake, known, 1)
            ui.check(text(frame) == "hello", "the new chat's first prompt changed")
            record = json.loads((fake / f"record-{received.name.removeprefix('received-')}")
                                .read_text())
            owner = record["env"].get("CHASM_SESSION", "")
            ui.check(record["cwd"] == seed["worktree_gps"], "the chat started elsewhere")
            ui.wait_id(f"session-title-{owner}")
            ui.demo("keys", *"keepdraft")

        with ui.step("open the page beside the chat from the CLI"):
            ui.demo("browser", url + "?owner", owner, "right")
            ui.wait_id("browser-ready")
            right = ui.wait_id("browser-page")
            divider = ui.wait_id("browser-divider")
            ui.check(divider.height > right.height and divider.x < right.x,
                     "expected a vertical divider left of the page")
            page.wait("load")
            page.wait("size", sized(right))
            ui.check(page.seen("load") == ["none"] and len(page.seen("get")) == 1,
                     "expected one fresh page load")
            ui.shot("opened", until=shows(ui, right, (100, 60, BUTTON), (60, 180, CARD_RED),
                                          (236, 116, WAITING)))
            first = helpers(ui, seed["channel"])
            ui.check(len(first) == 1, "expected one page's processes")

        with ui.step("resize with the divider"):
            mark = page.mark()
            centre = (divider.x + divider.width / 2, divider.y + divider.height / 2)
            ui.demo("drag", *centre, centre[0] - 150, centre[1])
            wide = ui.wait_id("browser-page")
            ui.check(abs(wide.width - right.width - 150) <= 2
                     and abs(wide.x + wide.width - right.x - right.width) <= 1,
                     "the divider didn't widen the page by its drag")
            page.wait("size", sized(wide), after=mark)
            ui.shot("widened", until=shows(ui, wide, (100, 60, BUTTON)))

        with ui.step("resize the window, then reset the divider"):
            mark = page.mark()
            ui.demo("front", "--size", "1200x760")
            small = ui.wait_id("browser-page")
            ui.check(small.height < wide.height, "the page didn't follow the window")
            page.wait("size", sized(small), after=mark)
            ui.check("frame=1360x860" in ui.demo("front", "--size", "1360x860"),
                     "expected the window back at 1360x860")
            divider = ui.wait_id("browser-divider")
            mark = page.mark()
            ui.demo("click", divider.x + divider.width / 2, divider.y + divider.height / 2,
                    "double")
            reset = ui.wait_id("browser-page")
            ui.check(abs(reset.width - right.width) <= 2 and reset.height == right.height,
                     "double click didn't restore the default split")
            page.wait("size", sized(reset), after=mark)
            right = reset

        with ui.step("annotate from the chat and mark the card"):
            # Reports arrive in order, so a key the page took here shows
            # up before the ones typed into it later.
            noted = page.mark()
            ui.demo("keys", ANNOTATE)
            ui.wait_id("browser-frozen")
            x, y, w, h = REGION
            ui.demo("drag", right.x + x + w, right.y + y + h, right.x + x, right.y + y)
            ui.wait_id("browser-note")
            ui.wait_id("browser-send")
            ui.demo("keys", *"tighten", "space", *"card")
            ui.shot("note")

        with ui.step("send the note"):
            ui.demo("keys", "ctrl-enter")
            ui.wait_id("browser-ready")
            frame, _ = delivered(ui, fake, known, 2, received)
            info = dict(f.split("=", 1) for f in ui.demo("front").split())
            check_note(ui, frame, right, float(info["scale"]))

        with ui.step("the composer kept its draft"):
            # The note handed the keys back to the composer it took them from.
            ui.demo("keys", "enter")
            frame, _ = delivered(ui, fake, known, 3, received)
            ui.check(text(frame) == "keepdraft", "the draft wasn't kept as typed")
            ui.check(not ui.demo("opened"), "a link opened outside the demo")

        with ui.step("click, type and scroll in the page"):
            mark = page.mark()
            ui.demo("click", right.x + 100, right.y + 60)
            page.wait("click", after=mark)
            ui.demo("click", right.x + 120, right.y + 114)
            # Keys can overtake a click that hasn't landed yet.
            page.wait("focus", after=mark)
            ui.demo("keys", "h", "i")
            page.wait("input", "hi", after=mark)
            ui.check(page.seen("key", noted) == ["h", "i"]
                     and page.seen("input", noted) == ["h", "hi"],
                     "the page missed or doubled keys, or saw the note")
            ui.demo("scroll", right.x + 300, right.y + 400, "--", 0, -900)
            page.wait("scroll", lambda v: abs(int(v) - 900) <= 2, after=mark)
            ui.shot("scrolled", until=shows(ui, right, (200, 400, BAND)))
            ui.demo("scroll", right.x + 300, right.y + 400, 0, 900)
            page.wait("scroll", "0", after=mark)
            ui.shot("interacted", until=shows(ui, right, (100, 60, PRESSED), (236, 116, TYPED)))

        with ui.step("maximise the page over the chat and put it back"):
            mark = page.mark()
            ui.demo("scroll", right.x + 300, right.y + 400, "--", 0, -300)
            page.wait("scroll", "300", after=mark)
            ui.demo("click-id", "browser-maximise")
            over = ui.wait_id("browser-page")
            ui.check(over.x < right.x - 200 and over.height == right.height
                     and abs(over.x + over.width - right.x - right.width) <= 1,
                     "the page didn't cover the chat")
            page.wait("size", sized(over), after=mark)
            ui.shot("maximised", until=shows(ui, over))
            # The palette opens over it, and Esc closes the palette alone.
            ui.demo("keys", "ctrl-shift-p", "escape")
            ui.wait_id("browser-ready")
            ui.check(ui.wait_id("browser-page") == over, "the palette put the page back")
            restored = page.mark()
            ui.demo("click-id", "browser-restore")
            ui.check(ui.wait_id("browser-page") == right, "the split lost its share")
            page.wait("size", sized(right), after=restored)
            ui.demo("scroll", right.x + 300, right.y + 400, 0, 300)
            page.wait("scroll", "0", after=restored)
            ui.shot("restored", until=shows(ui, right, (100, 60, PRESSED), (236, 116, TYPED)))
            ui.check(not page.seen("get", mark) and not page.seen("load", mark),
                     "the page loaded again")

        with ui.step("a sidebar row's hover card leaves the page live beside and under it"):
            def paint(colour):
                ui.demo("page", owner, "--", "eval",
                        f"document.querySelector('button').style.background = '{colour}'")

            def rest():
                row = ui.wait_id(f"agent-line-{seed['session_diff']}")
                ui.demo("move", row.x + 60, row.y + row.height / 2)
                return ui.wait_id("hover-card")

            card = rest()
            ui.check(card.x + card.width <= right.x, "the card doesn't fit beside the page")
            # What the page draws with the card open shows, so it isn't held.
            paint("#e000a0")
            ui.shot("card-beside", until=shows(ui, right, (100, 60, BAND), (236, 116, TYPED)))
            ui.check(ui.wait_id("hover-card") == card, "the card went as the page drew")
            ui.demo("move", 4, 4)
            ui.demo("click-id", "browser-maximise")
            over = ui.wait_id("browser-page")
            card = rest()
            ui.check(card.x < over.x + over.width and card.x + card.width > over.x
                     and card.y < over.y + over.height and card.y + card.height > over.y,
                     "the card isn't over the page")
            paint("#ff8000")
            image = ui.shot("card-over", until=shows(ui, over, (100, 60, PRESSED)))
            edge = image.at(card.x + card.width - 8, card.y + card.height / 2)
            ui.check(not ui.near(edge, PAGE_BG), "the page is drawn over the card")
            ui.demo("move", 4, 4)
            ui.demo("click-id", "browser-restore")
            ui.check(ui.wait_id("browser-page") == right, "the split lost its share")
            ui.shot("card-gone", until=shows(ui, right, (100, 60, PRESSED), (236, 116, TYPED)))

        with ui.step("annotate from the page and cancel"):
            mark = page.mark()
            ui.demo("keys", ANNOTATE)
            ui.wait_id("browser-frozen")
            ui.demo("keys", "x", "escape")
            ui.wait_id("browser-ready")
            # A hidden window is never active, so the page never held the
            # keys natively and Esc leaves them with the pane. Pressing
            # beside the input and then on it gives them back.
            ui.demo("click", right.x + 300, right.y + 60)
            ui.demo("click", right.x + 120, right.y + 114)
            page.wait("focus", after=mark)
            ui.demo("keys", "o")
            page.wait("input", "hio", after=mark)
            ui.check(page.seen("key", mark) == ["o"], "the page saw keys meant for the app")

        with ui.step("a resize during a capture takes it again"):
            # The busy page holds the capture until after the window
            # changes size, which a capture of the old size would miss.
            # The page's size in the smaller window, which a frozen page,
            # hidden, wouldn't report.
            mark = page.mark()
            ui.demo("front", "--size", "1200x760")
            small = ui.wait_id("browser-page")
            page.wait("size", sized(small), after=mark)
            ui.check("frame=1360x860" in ui.demo("front", "--size", "1360x860"),
                     "expected the window back at 1360x860")
            ui.check(ui.wait_id("browser-page") == right, "the page didn't follow the window")
            ui.demo("click", right.x + 100, right.y + 360)
            time.sleep(0.3)
            ui.demo("keys", ANNOTATE)
            ui.demo("front", "--size", "1200x760")
            ui.wait_id("browser-frozen")
            # The frozen page keeps its size, from the pane's top left,
            # in the window back at the size every shot is taken at.
            ui.check("frame=1360x860" in ui.demo("front", "--size", "1360x860"),
                     "expected the window back at 1360x860")
            held = SimpleNamespace(x=right.x, y=right.y, width=small.width, height=small.height)
            ui.shot("resized-capture", until=shows(ui, held, frozen=True))
            ui.demo("keys", "escape")
            ui.wait_id("browser-ready")
            ui.check(ui.wait_id("browser-page") == right, "the page didn't follow the window")

        with ui.step("the page of another project's chat splits down and shares nothing"):
            ui.demo("browser", url + "?other", other, "down")
            # A page waits for its chat to show. Give a wrong one time to start.
            time.sleep(1)
            ui.check(not page.seen("get", page="other") and helpers(ui, seed["channel"]).keys()
                     == first.keys(), "a hidden chat's page loaded early")
            ui.demo("click-id", f"worktree-agent-{other}")
            ui.demo("move", 4, 4)
            ui.wait_id(f"session-title-{other}")
            ui.wait_id("browser-ready")
            down = ui.wait_id("browser-page")
            divider = ui.wait_id("browser-divider")
            ui.check(divider.width > divider.height and divider.y < down.y
                     and down.width > right.width and down.height < right.height,
                     "expected the page below a horizontal divider")
            page.wait("load", page="other")
            ui.check(page.seen("load", page="other") == ["none"], "the projects share page storage")
            ui.shot("split-down", until=shows(ui, down, (100, 60, BUTTON)))
            mark = page.mark()
            centre = (divider.x + divider.width / 2, divider.y + divider.height / 2)
            ui.demo("drag", *centre, centre[0], centre[1] - 80)
            raised = ui.wait_id("browser-page")
            ui.check(abs(raised.height - down.height - 80) <= 2
                     and abs(raised.y + raised.height - down.y - down.height) <= 1,
                     "the divider didn't raise the page by its drag")
            page.wait("size", sized(raised), after=mark, page="other")
            both = helpers(ui, seed["channel"])
            ui.check(len(both) == 2 and first.keys() <= both.keys(),
                     "expected processes for each chat's page")

        with ui.step("the first chat's page kept its state"):
            mark = page.mark()
            ui.demo("click-id", f"worktree-agent-{owner}")
            ui.demo("move", 4, 4)
            ui.wait_id(f"session-title-{owner}")
            ui.wait_id("browser-ready")
            ui.check(ui.wait_id("browser-page") == right, "the page moved while away")
            ui.shot("returned", until=shows(ui, right, (100, 60, PRESSED), (236, 116, WAITING)))
            ui.check(not page.seen("get", mark), "the page loaded again")

        with ui.step("the page can't navigate away from loopback"):
            mark = page.mark()
            ui.demo("click", right.x + 100, right.y + 415)
            page.wait("follow", "scheme", after=mark)
            ui.wait_id("browser-blocked")
            # The line saying so takes room from the page.
            refused = ui.wait_id("browser-page")
            ui.demo("click", refused.x + 240, refused.y + 415)
            page.wait("follow", "host", after=mark)
            # A navigation let through would ask this server for the page.
            time.sleep(1)
            ui.shot("refused", until=shows(ui, refused, (100, 60, PRESSED), (100, 415, (192,) * 3)))
            ui.check(not page.seen("get", mark, page="away") and not page.seen("load", mark),
                     "the page left loopback or reloaded")
            ui.check(not ui.demo("opened"), "a link opened outside the demo")

        with ui.step("a refused navigation leaves the page to annotate"):
            ui.demo("keys", ANNOTATE)
            ui.wait_id("browser-frozen")
            ui.demo("keys", "escape")
            ui.wait_id("browser-ready")
            ui.wait_id("browser-blocked")

        with ui.step("closing a page ends its processes"):
            ui.demo("click-id", "browser-close")
            end = time.monotonic() + 5
            kept = {home: pids for home, pids in both.items() if home not in first}
            while (left := helpers(ui, seed["channel"])).keys() != kept.keys():
                ui.check(time.monotonic() < end, "a closed page's processes stayed")
                time.sleep(0.1)
            ui.check(all(kept[home] <= pids for home, pids in left.items()),
                     "the other chat's page lost processes")
            ui.check([str(p) for p in runtime.glob("chasm-webkit-*")] == list(kept),
                     "a closed page's directory stayed")

    ui.check(len(new_files(fake, known, "received-")) == 1, "a prompt reached another fake")


def new_files(fake, known, prefix):
    return [p for p in fake.iterdir() if p not in known and p.name.startswith(prefix)]


def delivered(ui, fake, known, count, received=None, timeout=20):
    """The `count`th prompt of the one new fake process, which, if given,
    is the one that logs to `received`, and its log."""
    end = time.monotonic() + timeout
    while True:
        files = new_files(fake, known, "received-")
        ui.check(len(files) <= 1, "more than one fake process started")
        if files:
            ui.check(received in (None, files[0]), "the prompt reached another fake")
            lines = files[0].read_text().splitlines(keepends=True)
            frames = [json.loads(line) for line in lines if line.endswith("\n")]
            prompts = [f for f in frames if f.get("type") == "user"]
            if len(prompts) >= count:
                ui.check(len(prompts) == count, "the fake got more prompts than sent")
                return prompts[-1], files[0]
        ui.check(time.monotonic() < end, "the fake never received the prompt")
        time.sleep(0.2)


def text(frame):
    content = frame["message"]["content"]
    if isinstance(content, str):
        return content
    return "".join(p["text"] for p in content if p.get("type") == "text")


def check_note(ui, frame, page, scale):
    """The note's prompt carries the comment, the layout of the card and
    a picture of exactly the marked area at the window's `scale`, and
    nothing else."""
    # The daemon names the picture's file before it, as Claude Code does.
    parts = frame["message"]["content"]
    types = [p.get("type") for p in parts] if isinstance(parts, list) else []
    ui.check(types == ["text", "image", "text"], f"expected a picture and text, got {types}")
    source, image, prompt = parts[0]["text"], parts[1], parts[2]["text"]
    ui.check(source.startswith("[Image: source: /") and source.endswith("]")
             and image["source"]["media_type"] == "image/png", "expected one PNG with the note")
    png = base64.b64decode(image["source"]["data"], validate=True)
    saved = Path(source.removeprefix("[Image: source: ")[:-1])
    ui.check(saved.is_relative_to(ui.state) and saved.read_bytes() == png,
             "the picture's file is elsewhere or holds something else")
    prefix = f"tighten card\n\n{HEADER}\n"
    ui.check(prompt.startswith(prefix) and "\n" not in prompt[len(prefix):].rstrip("\n"),
             "the note's comment or header changed")
    ui.check(not any(s in prompt for s in ("canary", "fixture", "keepdraft")),
             "page text or the draft leaked into the note")
    layout = json.loads(prompt[len(prefix):])
    ui.check(sized(page)("{:.0f}x{:.0f}".format(*layout["viewport"])),
             "wrong viewport in the layout")
    region = layout["region"]
    ui.check(len(region) == 4 and all(abs(a - b) <= 1 for a, b in zip(region, REGION)),
             "wrong region in the layout")
    selectors = [e["selector"] for e in layout["elements"]]
    ui.check(len(set(selectors)) == len(selectors), "the layout repeats an element")
    ui.check(CARD_ELEMENTS <= set(selectors), "the layout misses the card")
    ui.check(set(selectors) <= CARD_ELEMENTS | ROOTS, "the layout has elements outside the area")
    card = next(e for e in layout["elements"] if e["selector"] == CARD_SELECTOR)
    ui.check(card["bounds"] == [40, 160, 240, 140], "wrong card bounds")

    path = ui.state.parent / "crop.png"
    path.write_bytes(png)
    try:
        crop = ui.image(path, scale)
    finally:
        path.unlink()
    x, y, w, h = REGION
    ui.check((crop.width, crop.height) == (round(w * scale), round(h * scale)),
             "the picture isn't the marked area at the window's scale")
    # Card-relative positions, shifted by the 10 px margin.
    for at, colour in (((5, 5), PAGE_BG), ((50, 35), CARD_RED), ((210, 125), CARD_CYAN),
                       ((130, 80), STRIPE), ((130, 30), CARD), ((255, 155), PAGE_BG)):
        ui.check(ui.near(crop.at(*at), colour), "the picture doesn't show the card")
    if scale == 2:
        # The stripe starts half a point down, between two pixel rows that
        # a picture at one pixel to the point would draw alike.
        row = round((STRIPE_TOP - region[1]) * scale)
        ui.check(ui.near(crop.pixel(260, row - 1), CARD) and ui.near(crop.pixel(260, row), STRIPE),
                 "the picture has no more detail than one pixel to the point")
