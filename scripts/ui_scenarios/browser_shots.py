"""An agent's pictures of its page while the user looks at another chat.

The page is served from this process on 127.0.0.1, behind a sign-in. Its
header fades in, its dot moves without end and its corner is light or dark."""

from contextlib import contextmanager
import http.server
import threading
import time

PAGE = b"""<!doctype html><html><head><meta charset="utf-8"><title>Trail club</title><style>
body { margin: 0; font: 15px system-ui, sans-serif; background: #f6f5f1; color: #23302a; }
header { background: #1f7a4d; color: #fff; padding: 18px 24px; font-weight: 600; height: 22px;
         animation: appear 1s .3s both; }
@keyframes appear { from { opacity: 0; } }
#dot { width: 20px; height: 20px; margin: 20px 24px; border-radius: 10px; background: #9a3b2e;
       animation: move 4s linear infinite; }
@keyframes move { to { transform: translateX(200px); } }
main { display: grid; grid-template-columns: repeat(3, 1fr); gap: 16px; padding: 0 24px; }
section { background: #dfe8dc; border-radius: 8px; padding: 16px; height: 120px; }
#corner { position: fixed; right: 0; bottom: 0; width: 20px; height: 20px; background: #fff; }
@media (prefers-color-scheme: dark) { #corner { background: #000; } }
@media (max-width: 500px) { main { grid-template-columns: 1fr; } }
</style></head><body><header>Trail club: signed in as maya</header><div id="dot"></div><main>
<section>Ridge walk</section><section>Lake loop</section><section>Night hike</section></main>
<div id="corner"></div>
<p style="padding: 0 24px" id="size"></p><script>
const tell = () => size.textContent = `The page is ${innerWidth} by ${innerHeight}`;
addEventListener("resize", tell); tell();
</script></body></html>"""
OUT = b"<!doctype html><body style='background:#9a3b2e;color:#fff'>Signed out"
HEADER, CARD, PAPER = (31, 122, 77), (223, 232, 220), (246, 245, 241)


class App(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        signed_in = "sess=maya" in (self.headers.get("Cookie") or "")
        page = PAGE if signed_in or self.path == "/in" else OUT
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Content-Length", str(len(page)))
        if self.path == "/in":
            self.send_header("Set-Cookie", "sess=maya; Path=/; HttpOnly")
        self.end_headers()
        self.wfile.write(page)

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
    # Two worktrees of one project.
    viewed, agent = seed["session_rewind"], seed["session_approval"]

    def select(session):
        ui.demo("click-id", f"worktree-agent-{session}")
        ui.demo("move", 4, 4)
        ui.wait_id(f"session-title-{session}")

    def measured():
        return ui.demo("page", agent, "--", "eval", "`${innerWidth}x${innerHeight}`").strip('"\n')

    def corner(image):
        dark = image.pixel(image.width - 10, image.height - 10)
        ui.check(dark in ((255, 255, 255), (0, 0, 0)), "the corner is neither light nor dark")
        return "dark" if dark == (0, 0, 0) else "light"

    def sees():
        dark = "matchMedia('(prefers-color-scheme: dark)').matches"
        return "dark" if "true" in ui.demo("page", agent, "--", "eval", dark) else "light"

    def taken(image, width, height, columns):
        scale = image.width / width
        ui.check(scale in (1, 2) and image.height == height * scale, "a picture of another size")
        at = lambda x, y: image.pixel(x * scale, y * scale)
        ui.check(ui.near(at(width - 20, 10), HEADER), "the header hasn't faded in, or is signed out")
        ui.check(ui.near(at(width - 40, 140), CARD), "the last column's card is missing")
        ui.check(ui.near(at(36, 270), PAPER if columns > 1 else CARD), "another layout")

    with serving() as url:
        with ui.step("sign in beside the chat in view"):
            select(viewed)
            ui.demo("browser", url + "in", viewed, "right")
            ui.wait_id("browser-ready")
            page = ui.wait_id("browser-page")
            ui.shot("viewed", until=lambda i: ui.near(
                i.at(page.x + page.width - 20, page.y + 10), HEADER))

        with ui.step("an agent's page that never showed"):
            ui.demo("browser", url, agent, "right")
            taken(ui.page_shot("never-shown", agent), 1280, 800, 3)
            taken(ui.page_shot("phone", agent, "--size", "390x844"), 390, 844, 1)
            ui.check(measured() == "390x844", "the page didn't keep its size")
            taken(ui.page_shot("phone-kept", agent), 390, 844, 1)
            taken(ui.page_shot("desktop", agent, "--size", "1440x900"), 1440, 900, 3)

        with ui.step("the agent's page in light and dark"):
            usual = sees()
            other = "light" if usual == "dark" else "dark"
            for theme in (usual, other):
                image = ui.page_shot(theme, agent, "--theme", theme, "--size", "1280x800")
                ui.check(corner(image) == theme, f"the page isn't {theme}")
            ui.check(corner(ui.page_shot("theme-kept", agent)) == other, "the theme wasn't kept")
            ui.demo("page", agent, "--", "reload")
            ui.check(sees() == other, "a reload ended the theme")

        with ui.step("waiting for what comes and goes"):
            later = "setTimeout(() => { %s }, 1500); 0"
            wait = lambda *args: ui.demo("page", agent, "--", "wait", *args)
            add = "document.body.insertAdjacentHTML('beforeend', '<p id=saved>Saved</p>')"
            ui.demo("page", agent, "--", "eval", later % add)
            ui.check("yes" in wait("#saved"), "it didn't wait for an element")
            ui.demo("page", agent, "--", "eval", later % "location.reload()")
            ui.check("yes" in wait("--expect-gone", "saved"), "it didn't wait for text to go")

        with ui.step("nothing changed in view"):
            ui.shot("still-viewed")
            ui.check(ui.wait_id("browser-page") == page, "the page in view moved")
            ui.wait_id(f"session-title-{viewed}")

        with ui.step("the page shows at the pane's size, and moves"):
            select(agent)
            ui.wait_id("browser-ready")
            pane = ui.wait_id("browser-page")
            size = f"{round(pane.width)}x{round(pane.height)}"
            deadline = time.monotonic() + 5
            while measured() != size:
                ui.check(time.monotonic() < deadline, "the page kept the agent's size")
                time.sleep(0.1)
            ui.check(sees() == usual, "the page kept the agent's theme")
            ui.shot("shown", until=lambda i: ui.near(
                i.at(pane.x + pane.width - 20, pane.y + 10), HEADER))
            dot = "Math.round(dot.getBoundingClientRect().x)"
            places = {ui.demo("page", agent, "--", "eval", dot) for _ in range(4)}
            ui.check(len(places) > 1, "the page's animation stands still")
            taken(ui.page_shot("in-view", agent), round(pane.width), round(pane.height), 3)
            refused = ui.chasm("none", "home", "browser", "screenshot", "--size", "390x844",
                               "--agent", agent)
            out, _ = refused.communicate(timeout=20)
            ui.check(refused.returncode != 0 and size.encode() in out, "another size was taken")
            ui.check(measured() == size, "the page in view changed size")
            refused = ui.chasm("none", "home", "browser", "screenshot", "--theme", other,
                               "--agent", agent)
            out, _ = refused.communicate(timeout=20)
            ui.check(refused.returncode != 0 and usual.encode() in out, "another theme was taken")
            ui.check(sees() == usual, "the page in view changed theme")
