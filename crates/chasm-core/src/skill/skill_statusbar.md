# Make a status bar item

A status bar item is a small program you save in one folder. It prints one line
of JSON whenever its item should look different, and Chasm draws that line in
the user's status bar. Chasm keeps the program running while it is in the bar
and the app is open, and starts it again when its file changes.

1. Write the program into the folder `chasm statusbar path` prints. Give it a
   short name for what it shows, such as `buildbox.py`, a `#!` line and
   `chmod +x`. Start from the closest of the programs below.
2. Run `chasm statusbar on buildbox.py`, which puts it in the bar and says how
   it looks, and fix what it says. Give this command a tool call of its own,
   with no `chmod` or `cd` before it: only then does the user get a card for
   the item in the chat.
3. Tell the user what the item shows, when it is hidden, and its file.

If the user's request leaves out a limit or an interval, choose one and say
which. Look at how they reach a machine or service first (`~/.ssh/config`, the
CLIs they are signed in to), so the program works the first time.

## What the program does

```json
{"bar": [{"dot": "green"}, "buildbox", {"graph": [12, 30, 81], "max": 100}, "81%"], "card": ["Up since 09:10", {"text": "Restart", "id": "restart"}], "values": {"up": true, "cpu": 81}}
```

- A line is the whole item as it looks now, on one line, and replaces the one
  before. **Flush** after each: `print(json.dumps(item), flush=True)`.
- `bar` is a list of pieces, side by side. `"bar": []` hides the item. `card`
  is shown while the pointer is on the item, its pieces below each other.
  `values` are numbers, texts and booleans for agents and scripts, which read
  them with `chasm statusbar show buildbox --json`.
- Print the first line at once, before anything slow.
- Either keep running and print on every change, at most 10 times a second, or
  print once and exit with 0: Chasm runs it again a minute later. Any other
  exit, or one without a line, is a failure: the last picture turns faint, the
  user sees the end of stderr, and Chasm tries again, waiting longer each time.
- It runs as the user, in its folder, with their usual `PATH`. Everything
  it needs beyond that must be in the file: your own shell's variables aren't
  there.
- `chasm` in it talks to this Chasm. `chasm agent list --json` prints one JSON
  object per line, whose `state` is `needs-you`, `working`, `idle` or `failed`
  among others.

**Clicks.** A piece with an `id` can be clicked, in the bar and in the card.
The program then reads a line such as `{"click": "restart"}` from stdin. Show
at once that it is under way, then do it.

**The project the user is in.** A program that keeps running and prints
`"focus": true` beside `bar` is told where the user is, with a line on stdin
when it first asks and at every change of project, worktree or branch:

```text
{"focus": {"project": "chasm", "path": "/code/chasm", "worktree": "/code/chasm__fix-login", "branch": "fix-login"}}
```

- `path` is the project's folder, the main worktree. `branch` is `null` with a
  detached HEAD, `worktree` and `branch` in a folder without git, Home
  included, and all four while no project is selected. In the background
  Chasm stays where the user left it. Before its window has ever been open,
  nothing is sent.
- Print a line after each, even for a place you know. The old picture stays
  for 150 ms; without a new line the item is then hidden until there is one.
- In place of `true`, print back the object you got inside `focus`, unchanged,
  for the place the line is about. Chasm then drops an answer that comes after the user has moved on.
- Keep what you find by project, show that at once, and look again only when
  it is old. Wait a moment before a lookup, so flipping through projects
  doesn't make a request for each.
- Ignore lines on stdin you don't know.

## Pieces

| Piece | Also takes |
| --- | --- |
| `"81%"` or `{"text": "81%", "bold": true}` | `size`, `width` (keeps what follows in place), `align` (`left`, `center`, `right`) |
| `{"icon": "server"}`, `{"icon": "penguin.svg"}` | `size`, `spin` |
| `{"dot": "green"}` | `size` |
| `{"graph": [4, 9, null, 7], "max": 100}` | `style` (`area`, `line`, `bars`), `min`, `width`, `height`; oldest first, `null` is a gap |
| `{"meter": 0.6}` | `width`, `height`; from 0 to 1 |
| `{"ring": 0.6}` | `size`; from 0 to 1 |
| `{"cells": ["green", "red", null], "rows": 1}` | `size`, `gap`, `round`; small squares, filled row by row |
| `{"svg": "<svg viewBox='0 0 13 13'><circle cx='6.5' cy='6.5' r='4' fill='var(--green)'/></svg>"}` | `height`; SVG text, or a `.svg` file in the folder |
| `{"row": ["CPU", "81%"], "spread": true}` | `gap`, `width`; `spread` pushes the pieces to both ends |
| `{"column": [{"meter": 0.6}, {"meter": 0.1}]}` | `gap`; two small pieces above each other in the bar |
| `{"stack": [{"ring": 0.6}, {"text": "6", "size": 8}]}` | the first sets the size, the others are centred on it |

Every piece takes `color`, `id`, `label` (what a screen reader says; give one
to a drawing that means something) and `pulse` (seconds per fade, for work
under way; `spin` is seconds per turn). Lengths are points. Leave sizes out in
the bar: text, icons, graphs and drawings come out 13 high and match the rest.
The bar allows a drawing 20, and an item 240 in width. In the card a graph
looks good at `{"graph": [12, 30, 81], "width": 240, "height": 60}`.

**Colours:** `green`, `orange`, `red`, `accent`, `purple`, `claude`, `text`,
`text2`, `muted`, `faint`, `wash`, `background`. They follow the user's theme.
`"accent/40"` is 40% strong, `["green", "red"]` runs from top to bottom, and
`"#ff8800"` stays the same in every theme.

**Icons:** `agent`, `agy`, `alarm`, `archive`, `battery`, `bell`, `bolt`,
`book`, `box`, `brain`, `branch`, `calendar`, `check`, `checks-failing`,
`checks-passing`, `checks-pending`, `circle`, `claude`, `clock`, `cloud`,
`codex`, `cpu`, `database`, `diamond`, `disk`, `doc`, `download`, `file`,
`flask`, `folder`, `fork`, `gauge`, `globe`, `home`, `image`, `info`, `issue`,
`lock`, `loop`, `memory`, `messages`, `moon`, `music`, `network`, `opencode`,
`paperclip`, `pause`, `pencil`, `pi`, `play`, `plus`, `pr`, `process`,
`refresh`, `repo`, `rocket`, `search`, `server`, `shield`, `shield-x`,
`sliders`, `square`, `sun`, `table`, `target`, `terminal`, `thermometer`,
`trash`, `update`, `upload`, `video`, `warn`, `x`.

An `icon` from an SVG keeps only its shape and is drawn in one colour;
`"color": "original"` keeps its own colours. An `svg` is drawn as it is. In
it, `var(--muted)` and so on are the theme's colours. Use only those, make the
`viewBox` 13 high so that one unit is one point, and draw round lines 1.2 to
1.5 wide. Text in it is as wide as the user's font makes it: centre it with
`text-anchor='middle'` and leave room around it. Scripts, animations and links
to other files don't work.

## Fit in

- Leave colours out unless they mean something: everything is a quiet grey
  then, like the rest of the bar. `orange` is for "soon a problem", `red` for a
  problem, `green` for a light that says something is up.
- An icon or a short name and one figure are enough. The rest goes in the card.
- If the item matters only sometimes, hide it with `"bar": []` until then.
- Say only what the program saw: "Not answering", not "Switched off".

## Be a good neighbour

- Sleep between readings, seconds or minutes apart. Never loop without a pause.
- Keep one connection open instead of making one for each reading.
- Give every connection and request a timeout. After a failure wait longer
  each time, up to a few minutes.
- Quit when stdin closes, and end what you started.
- Never print a password or token or write one into the file. Use the sign-in
  the user's tools already have.
- Only look. Never wake, start or change a machine to read it. Do that only
  when the user clicks.

## A server: light, CPU graph and a Wake button

One SSH connection stays open and nothing is installed on the server. The
remote part is for Linux.

```python
#!/usr/bin/env python3
"""buildbox in the status bar: whether it answers, and how busy its CPU is."""
import json, os, socket, subprocess, sys, threading, time

HOST = "buildbox"  # as in `ssh buildbox`
MAC = "02:00:00:00:00:01"  # its network card, for Wake
# Runs on the server: "up", then the CPU's load in percent every 2 s.
REMOTE = r"""
echo up
pt=0 pi=0
while read -r _ a b c i w q s t _ < /proc/stat; do
  n=$((a+b+c+i+w+q+s+t)) z=$((i+w))
  [ $pt = 0 ] || echo $((100-100*(z-pi)/(n-pt))) || exit
  pt=$n pi=$z; sleep 2
done
"""

state, since, why, cpu, ssh = "connecting", time.strftime("%H:%M"), "", [], None
retry, lock = threading.Event(), threading.Lock()


def show():
    up = state == "up"
    bar = [{"dot": "green" if up else "faint", "label": state}, HOST]
    card = [{"text": HOST, "bold": True}]
    if up and cpu:
        now = cpu[-1]
        color = "red" if now >= 95 else "orange" if now >= 80 else None
        bar += [{"graph": cpu[-40:], "max": 100, "color": color},
                {"text": f"{now}%", "color": color, "width": 26}]
        card += [{"graph": cpu, "max": 100, "color": color, "width": 240, "height": 60}]
    card += [{"text": f"{state.capitalize()} since {since}", "color": "muted"}]
    if state == "not answering":
        card += [{"text": why, "color": "faint"}] if why else []
        card += [{"text": "Wake", "id": "wake"}]
    values = {"up": up, "cpu": cpu[-1] if up and cpu else None}
    print(json.dumps({"bar": bar, "card": card, "values": values}), flush=True)


def become(new):
    global state, since, cpu
    with lock:
        if new != state:
            state, since, cpu = new, time.strftime("%H:%M"), []
        show()


def clicks():
    for line in sys.stdin:
        if json.loads(line).get("click") == "wake":
            become("waking")
            packet = b"\xff" * 6 + bytes.fromhex(MAC.replace(":", "")) * 16
            try:
                with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
                    s.setsockopt(socket.SOL_SOCKET, socket.SO_BROADCAST, 1)
                    s.sendto(packet, ("255.255.255.255", 9))
            except OSError as e:
                print(f"wake: {e}", file=sys.stderr)
            retry.set()
    # Chasm closed stdin: quit, and end the connection.
    if ssh:
        ssh.kill()
    os._exit(0)


show()
threading.Thread(target=clicks, daemon=True).start()
wait = 5
while True:
    ssh = subprocess.Popen(
        ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=5", "-o", "ServerAliveInterval=5",
         "-o", "ServerAliveCountMax=2", HOST, "sh"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    try:
        ssh.stdin.write(REMOTE)
        ssh.stdin.close()
    except BrokenPipeError:
        pass
    for line in ssh.stdout:
        word = line.strip()
        if word.isdigit():
            cpu = (cpu + [int(word)])[-120:]
            wait = 5
        become("up")
    why = (ssh.stderr.read().strip().splitlines() or [""])[-1]
    ssh.wait()
    become("not answering")
    # 5 s, 10 s, 20 s… up to 5 minutes; a click on Wake tries at once.
    if retry.wait(wait):
        wait = 5
    else:
        wait = min(wait * 2, 300)
    retry.clear()
```

## Disk space: prints once and exits, hidden while there is enough

```sh
#!/bin/sh
# Free disk space, in the bar only while it runs low. Runs once a minute.
free=$(df -Pk "$HOME" | awk 'NR == 2 { print int($4 / 1048576) }')
[ -n "$free" ] || exit 1
color=
[ "$free" -lt 30 ] && color=orange
[ "$free" -lt 10 ] && color=red
bar=
[ -n "$color" ] &&
  bar="{\"icon\": \"disk\", \"color\": \"$color\"}, {\"text\": \"$free GB\", \"color\": \"$color\"}"
printf '{"bar": [%s], "values": {"free_gb": %s}}\n' "$bar" "$free"
```

## A drawing made as it goes: the time in Tokyo on a small clock

```python
#!/usr/bin/env python3
"""The time in Tokyo as a small clock face."""
import json, select, sys, time
from datetime import datetime
from math import cos, pi, sin
from zoneinfo import ZoneInfo


def hand(turn, length):
    x, y = 6.5 + length * sin(2 * pi * turn), 6.5 - length * cos(2 * pi * turn)
    return f"M6.5 6.5L{x:.2f} {y:.2f}"


while True:
    now = datetime.now(ZoneInfo("Asia/Tokyo"))
    minute = now.minute / 60
    hour = (now.hour % 12 + minute) / 12
    face = ("<svg viewBox='0 0 13 13' fill='none' stroke='var(--muted)'"
            " stroke-width='1.2' stroke-linecap='round'><circle cx='6.5' cy='6.5' r='5.8'/>"
            f"<path d='{hand(hour, 2.4)}{hand(minute, 3.8)}'/></svg>")
    print(json.dumps({"bar": [{"svg": face, "label": "Tokyo"}, f"{now:%H:%M}"],
                      "card": [f"Tokyo, {now:%A %H:%M}"]}), flush=True)
    # Sleeps until the next minute, and quits when stdin closes.
    if select.select([sys.stdin], [], [], 60 - time.time() % 60)[0]:
        break
```

## CI of the project the user is in

```python
#!/usr/bin/env python3
"""The newest CI run of the branch the user is in, hidden without one."""
import json, os, subprocess, sys, threading, time

focus = True  # asks for it; then what Chasm sent last
found = {}  # by project and branch: when, and passing, failing or pending
moved, lock = threading.Event(), threading.Lock()


def key(at):
    return (at["path"], at["branch"]) if at is not True and at["branch"] else None


def show():
    with lock:
        at = focus
        state = found.get(key(at), (0, None))[1]
        color = "red" if state == "failing" else None
        bar = [{"icon": f"checks-{state}", "color": color, "label": state}, "CI"] if state else []
        print(json.dumps({"focus": at, "bar": bar}), flush=True)


def listen():
    global focus
    for line in sys.stdin:
        told = json.loads(line)
        if "focus" in told:
            focus = told["focus"]
            show()  # what is known, at once
            moved.set()
    os._exit(0)


show()
threading.Thread(target=listen, daemon=True).start()
while True:
    moved.wait(60)
    while moved.wait(0.5):  # until the user stays for half a second
        moved.clear()
    at = focus
    when, state = found.get(key(at), (0, None))
    if not key(at) or time.time() - when < 60:
        continue
    try:
        runs = json.loads(subprocess.run(
            ["gh", "run", "list", "--branch", at["branch"], "--limit", "1", "--json", "conclusion"],
            cwd=at["path"], capture_output=True, text=True, timeout=20).stdout)
        states = {"": "pending", "success": "passing", "failure": "failing"}
        state = states.get(runs[0]["conclusion"]) if runs else None
    except (OSError, ValueError, subprocess.TimeoutExpired):
        pass  # what was known stays
    found[key(at)] = time.time(), state
    show()
```

## Check it

```sh
chasm statusbar on buildbox.py         # the first time
chasm statusbar check buildbox.py      # after every later save
echo '{"bar": ["81%"]}' | chasm statusbar check -   # one line, without running anything
```

`on` and `check` wait up to 15 seconds for the program's first line. They then
say in words what is in the bar and the card, as you can't see them yourself.

- **`drawn`**: compare the words with what the user asked for. Fix every
  warning: what it names was left out or changed. If the first line only says
  that it is connecting, wait a few seconds and run
  `chasm statusbar show buildbox`.
- **`failed`**: the error and the end of stderr follow. Fix the file and check
  again. If the program printed nothing, it is slow to start or doesn't flush.

Try every click too, unless it would change something the user hasn't asked
for.

```sh
chasm statusbar                         # what is in the bar, in order, then what isn't
chasm statusbar show buildbox           # what it draws now; --json for its values
chasm statusbar click buildbox wake     # as a click in the bar
chasm statusbar restart buildbox
chasm statusbar off buildbox            # out of the bar, and its program stops
chasm statusbar remove buildbox         # moves the program to the trash
```

Take an item out of the bar or remove it only when the user asks. To change
one, edit its file: Chasm starts it again at once.

## The order, and Chasm's own parts

The user's `config.yaml` (`chasm config path` prints where it is) lists what
is in the bar, from left to right on each side. To move something, move its
name; to hide it, take it out.

```yaml
status_bar:
  left: [connection, agents, memory, pull_request, buildbox.py]
  right: [disk.sh, update, usage]
```

A bare word is a part of Chasm's own: `connection`, `agents`, `memory`,
`pull_request`, `update` or `usage`. `on` and `off` take those too, and
`on disk.sh --right` puts an item on the right. A program whose file has no
extension is written `./clock`. Without these lists the bar has Chasm's own
parts as above.
