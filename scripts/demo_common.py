"""What `demo_showcase.py` and `demo_agents.py` share: the fixture's files and
the waits on its fake agents.

Both run inside the demo's isolated environment (HOME is the fixture's own),
so these read `CHASM_DEMO_CLOCK` and the like from it. Their errors name the
script that was run.
"""

import json
import os
import subprocess
import sys
import time
from pathlib import Path

PROG = Path(sys.argv[0]).stem

ZSHRC = r"""unset HISTFILE
SAVEHIST=0
PROMPT='%F{cyan}%1~%f %F{magenta}❯%f '
RPROMPT=''
"""


def write(path, text, mode=None):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    if mode:
        path.chmod(mode)


def set_clock(ms):
    """Sets the demo clock and waits out chasm's reread of it."""
    clock = Path(os.environ["CHASM_DEMO_CLOCK"])
    tmp = clock.with_suffix(".new")
    tmp.write_text(f"{ms}\n")
    tmp.replace(clock)
    time.sleep(0.12)


# The terminals' family on the maintainer's Mac, so Linux screenshots look
# like it where it is installed.
TERMINAL_FONT = "IoskeleyMonoTerm Nerd Font Mono"


def installed(family):
    """Whether fontconfig has `family`; only Linux asks it."""
    if sys.platform != "linux":
        return False
    try:
        out = subprocess.run(["fc-list", family, "family"], capture_output=True,
                             text=True, timeout=10).stdout
    except (OSError, subprocess.TimeoutExpired):
        return False
    return any(family in line.split(",") for line in out.splitlines())


def home_config(home, shell):
    """Writes the isolated home's chasm config, terminal shell `shell` and
    font, zsh setup and git identity."""
    # A simulated turn can stay paused indefinitely on a shared worker.
    power = "power: { keep_awake: off }\n" if sys.platform == "linux" else ""
    font = f"  font_family: {TERMINAL_FONT}\n" if installed(TERMINAL_FONT) else ""
    write(home / ".config/chasm/config.yaml",
          f"project_roots: [{home / 'code'}]\nterminal:\n  shell: {home}/.local/bin/demo-shell\n"
          f"{font}{power}")
    write(home / ".local/bin/demo-shell", shell, 0o755)
    write(home / ".zshrc", ZSHRC)
    write(home / ".gitconfig", "[user]\n\tname = Mira Okafor\n\temail = mira@fernhill.example\n"
          "[init]\n\tdefaultBranch = main\n")


def wait_for(path, what, timeout=30):
    end = time.time() + timeout
    while not path.exists():
        if time.time() > end:
            sys.exit(f"{PROG}: timed out waiting for {what}")
        time.sleep(0.05)


def wait_exit(fake, n, what, timeout=30):
    """Waits for the n-th process of a fake agent to exit."""
    record = fake / f"record-{n}"
    wait_for(record, what)
    pid = json.loads(record.read_text())["pid"]
    end = time.time() + timeout
    while True:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return
        if time.time() > end:
            sys.exit(f"{PROG}: {what} didn't finish")
        time.sleep(0.05)


def find_session(answer):
    """The session ID in an act's JSON answer."""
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
    sys.exit(f"{PROG}: no session in {answer}")
