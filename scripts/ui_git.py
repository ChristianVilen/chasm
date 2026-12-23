"""What the scenarios of the changes panel share: a project of the lab with
commits by an agent and by hand, its panel, and git's own word on what was
done to it."""

import json
import subprocess
import time

# A live clock, as a turn's commits are placed by when they were made.
DEMO = ["--scenario", "lab"]

SOURCE = """//! {name}.

pub struct {type} {{
    waiting: usize,
}}

{body}"""


def source(name, count=8, changed=()):
    """A file of `count` functions, those `changed` telling so."""
    body = "\n".join(
        f"pub fn {name}_{i}(count: usize) -> usize {{\n"
        f"    let waiting = count * {i + 1};\n"
        f"    let left = waiting - {100 + i if i in changed else i};\n"
        f"    waiting + left\n}}\n" for i in range(count))
    return SOURCE.format(name=name, type=name.title(), body=body)


class Project:
    """The worktree of the lab's idle agent `cause` and the repository it
    is of, which the scenario fills."""

    def __init__(self, ui, cause="done"):
        self.ui = ui
        self.main = ui.state / "beacon"
        self.path = ui.state / f"beacon-{cause}"
        self.branch = f"cause/{cause}"
        env = dict(line.split("=", 1) for line in
                   (ui.state / "demo.env").read_text().splitlines() if "=" in line)
        self.session = env[f"session_{cause}"]
        self.fake = ui.state / "fake"

    def git(self, *args, at=None, ok=True, stdin=None):
        """What git prints, in the worktree unless `at` says where."""
        out = subprocess.run(
            ["git", "-C", at or self.path, "-c", "user.name=demo",
             "-c", "user.email=demo@example.invalid", *args],
            input=stdin, capture_output=True, text=True, timeout=20)
        self.ui.check(out.returncode == 0 or not ok, f"git {args[0]} failed")
        return out.stdout.rstrip("\n")

    def write(self, name, text, at=None):
        file = (at or self.path) / name
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)

    def commit(self, message, files, at=None):
        for name, text in files.items():
            self.write(name, text, at)
        self.git("add", "-A", at=at)
        self.git("commit", "-q", "-m", message, at=at)
        return self.head(at)

    def head(self, at=None, of="HEAD"):
        return self.git("rev-parse", of, at=at)

    def log(self, of="main..HEAD", at=None):
        """The subjects of its commits, newest first."""
        return self.git("log", "--format=%s", of, at=at).splitlines()

    def status(self):
        return sorted(self.git("status", "--porcelain=v1").splitlines())

    def tree(self):
        """Everything in the worktree but git's own, with its content. A
        file git takes away while this looks isn't in it."""
        found = {}
        for p in self.path.rglob("*"):
            if p.name != ".git" and p.is_file():
                try:
                    found[str(p.relative_to(self.path))] = p.read_bytes()
                except FileNotFoundError:
                    pass
        return found

    def eventually(self, holds, what, timeout=15):
        """Waits until `holds()`, as git is asked again."""
        with self.ui.step(f"until {what}"):
            end = time.monotonic() + timeout
            while not holds():
                self.ui.check(time.monotonic() < end, f"never: {what}")
                time.sleep(0.1)

    # The agent.

    def agent(self):
        out = self.ui.chasm_out("none", "beacon", "agent", "list", "--json")
        return next(a for a in map(json.loads, out.splitlines())
                    if a["session"] == self.session)

    def send(self, prompt):
        self.ui.chasm_out("none", "beacon", "agent", "send", self.session, prompt)

    def turn(self, title, command):
        """A turn of the agent that runs `command`, to its end."""
        done = self.ui.state / "turn-done"
        done.unlink(missing_ok=True)
        self.send(f"run : {title}; {command}; touch {done}")
        self.eventually(done.exists, f"the turn ran: {title}")
        self.rest()

    def later(self):
        """Lets a second pass, the least git's dates tell apart, so what is
        committed next is after the turn."""
        time.sleep(1.1)

    def rest(self):
        self.eventually(lambda: self.agent()["status"] in ("idle", "done"), "the agent rests")

    def received(self):
        """The prompts the agent's fake got, in order."""
        out = []
        for log in self.fake.glob("received-*"):
            for line in log.read_text().splitlines():
                try:
                    frame = json.loads(line)
                except ValueError:
                    continue
                if frame.get("type") == "user":
                    content = frame["message"]["content"]
                    out.append(content if isinstance(content, str) else
                               "".join(p.get("text", "") for p in content))
        return out

    # The panel.

    def open(self):
        """Opens the panel on the worktree and waits for its changes."""
        at = self.ui.reach(f"worktree-agent-{self.session}", 15)
        self.ui.demo("click", at.x + at.width / 2, at.y + at.height / 2)
        self.ui.wait_id(f"session-title-{self.session}")
        self.ui.demo("keys", "ctrl-f", "d")
        self.away()

    def away(self):
        """Takes the pointer off everything."""
        self.ui.demo("move", 4, 4)

    def shows(self, what, files=None, timeout=10):
        """Waits until the diff shows `what` with `files` files."""
        self.ui.reach(f"changes-shows-{what}", timeout)
        if files is not None:
            self.ui.reach(f"changes-files-{files}", timeout)

    def rebase(self, behind):
        """Rebases once the open list tells of `behind` new commits."""
        self.ui.reach(f"changes-base-has-{behind}", 10)
        self.press("changes-rebase")

    def keys(self, *keys):
        self.ui.demo("keys", *keys)

    def press(self, target, timeout=10):
        """Clicks a control once it shows, and takes the pointer away."""
        self.ui.reach(target, timeout)
        self.ui.demo("click-id", target)
        self.away()

    def discard(self, index, hunk=None):
        """Discards the file at `index` of the list, or a hunk of it, by the
        button that shows with the pointer there."""
        of = f"changes-hunk-{index}-{hunk}" if hunk is not None else f"diff-file-{index}"
        button = f"hunk-{index}-{hunk}" if hunk is not None else f"row-{index}"
        self.ui.demo("move", *self.middle(of))
        self.press(f"changes-discard-{button}")

    def gone(self, control):
        """Waits until a control isn't offered, not even as one that can't
        be used now."""
        self.ui.absent(f"{control}-blocked", 10)
        self.ui.absent(control, 10)

    def middle(self, target):
        at = self.ui.reach(target, 10)
        return at.x + at.width / 2, at.y + at.height / 2
