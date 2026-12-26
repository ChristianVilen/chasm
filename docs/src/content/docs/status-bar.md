---
title: Status bar
description: Add custom status bar items with live metrics, sparklines, hover cards, and clickable actions backed by small local programs.
---

Chasm's bottom status bar shows your connection to `chasmd`, your sessions, processes, pull requests, and plan usage meters. You can extend it with your own live items, such as server status, sparklines, timers, agent counts, build pipelines, or anything else a small local program can print.

![Four rows of custom status bar items in dark mode, including CPU graphs, cell grids, disk space, network throughput, battery, timers, world clocks, pipeline status, and weather](../../assets/screenshots/status-bar-loop.webp)
![Four rows of custom status bar items in light mode, including CPU graphs, cell grids, disk space, network throughput, battery, timers, world clocks, pipeline status, and weather](../../assets/screenshots/status-bar-loop-light.webp)

<p class="media-caption">Custom items use the same colours and scale as the rest of the bar, and can include graphs, meters, rings, cell grids, icons, and SVGs.</p>

## Choosing what is in the bar

Open **Settings → Status bar** to see everything that can be in the bar: Chasm's own parts and your own items. Drag a line to move it, within a side or to the other one, and use its switch to show or hide it. What isn't in the bar is listed at the end.

The same is in `config.yaml` as two lists, `left` and `right`. What they name is in the bar, in that order:

```yaml
status_bar:
  left: [connection, agents, memory, pull_request, buildbox.py]
  right: [disk.sh, update, usage]
```

To move something, move its name. To hide it, take the name out. Without these lists, the bar has Chasm's own parts in their usual places.

| Name | Shows |
| --- | --- |
| `connection` | Whether Chasm is connected to `chasmd` |
| `agents` | How many sessions you have, with a dot when an agent needs you. Its [card](#see-what-your-agents-are-doing) lists the agents |
| `memory` | The memory Chasm and its agents use |
| `pull_request` | The pull request of the worktree you are in |
| `update` | A new version, when there is one |
| `usage` | [Plan usage meters](/profiles-and-history/) |
| `buildbox.py` | [Your own item](#create-your-own), by its file name in the `statusbar` folder. Write `./clock` for a file without an extension |

Problems, such as a lost connection, always show, even when `connection` isn't listed.

Set `status_bar.usage.style` to `columns` or `stacked` to choose how the plan usage meters are drawn. It is also in **Settings → Status bar**.

## See what your agents are doing

The `agents` item counts the sessions you haven't archived, idle ones too, such as "22 sessions". An orange dot before it means at least one agent needs you. Sessions on [servers](/servers/) you're connected to count as well.

Rest the pointer over it to see which agents need you, which are working, and which have finished with a reply you haven't read. Workers whose report went to another agent aren't listed as finished. Each has its server, if it runs on one, its project, what it wants or is doing where Chasm knows, and how long it has been. Click one to open it. The last line says how many more are idle.

## Using items in the bar

- **Hidden items:** an item can stay out of sight until it has something to show.
- **Hover cards:** rest the pointer over an item to open its card above the bar for extra detail, larger graphs, or action buttons. Move away or press `Esc` to close it.
- **Clicks:** an item can have parts to click in the bar and buttons in its card.
- **Overflow:** when the window is too narrow for every item, the rest fold into a `+N` counter. Hover or click `+N` to view them in a card.
- **Right-click menu:** right-click anything in the bar to **Turn off** what is there or open its settings. Your own items also have **Open program**, which opens the file in your editor, and **Restart**.

## Create your own

An item is a small program that prints what to show. An agent can write it for you, or you can write it yourself.

Programs run as you, with your normal `PATH` and existing CLI sign-ins. They run only while Chasm (or a `chasm statusbar` command) is open, stop shortly after the window closes, and take any child processes they started with them.

### With an agent

The quickest way to add an item is to ask any agent in Chasm in plain words. Say what you want to see, when it should show or hide, and any action you want on click.

- "Show in the status bar whether `buildbox` is up, with a CPU graph and a Wake button."
- "Show free disk space in the status bar only when it drops below 30 GB."
- "Show the time in London and Tokyo in the status bar."
- "Show in the status bar how many agents are waiting on me."

You can also open **Settings → Status bar** and click **Ask an agent**, which opens a chat pre-filled for you to describe what you want.

The agent writes a small executable into Chasm's `statusbar` folder and puts it in the bar with `chasm statusbar on`. A live preview card appears in the chat, with a **Remove** button if you change your mind.

### By hand

A status bar item is any executable program placed directly in your `statusbar` folder. Run `chasm statusbar path` to create and print that folder. It's `~/.config/chasm/statusbar` by default, or beside the file in `CHASM_CONFIG`.

- **macOS and Linux:** mark the file executable (`chmod +x`). Scripts must start with a `#!` line and use Unix line endings (LF); compiled binaries work directly.
- **Windows:** use an executable with a `.exe`, `.cmd`, or `.bat` extension.
- **Live reload:** Chasm watches the top level of `statusbar/` (including symlinks to regular files) and ignores dotfiles and backup files ending in `~`. Saving an edit restarts the program automatically; editing a `.svg` file referenced by an item redraws it automatically.

#### Minimal example

This script checks free disk space once a minute and stays hidden until less than 30 GB remain:

```sh
#!/bin/sh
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

Save it as `disk.sh` in the `statusbar` folder, run `chmod +x`, and put it in the bar with `chasm statusbar on disk.sh`.

#### With a hover card

An item with a `card` opens it when you rest the pointer on it. The card is made of the same pieces as the bar, stacked from top to bottom. This program pings a server every two seconds:

![Ping item in the status bar with its card open above it, showing a graph of response times, the average, the slowest, the number lost, and a Start over button](../../assets/screenshots/status-bar-card.webp)
![Ping item in the status bar with its card open above it, showing a graph of response times, the average, the slowest, the number lost, and a Start over button](../../assets/screenshots/status-bar-card-light.webp)

```python
#!/usr/bin/env python3
import json, re, select, subprocess, sys

HOST = "1.1.1.1"
times = []  # the last 60 pings in ms, None for a lost one

while True:
    out = subprocess.run(["ping", "-c1", HOST], capture_output=True, text=True).stdout
    found = re.search(r"time=([\d.]+)", out)
    times = (times + [float(found[1]) if found else None])[-60:]
    ok = [t for t in times if t is not None]
    now = f"{times[-1]:.0f} ms" if found else "offline"
    color = "green" if found else "red"
    graph = {"graph": times, "min": 0, "color": color}

    print(json.dumps({
        "bar": [graph, now],
        "card": [
            {"row": [{"text": "Ping", "bold": True}, {"text": HOST, "color": "muted"}], "spread": True},
            {**graph, "width": 240, "height": 60},
            {"row": ["Average", f"{sum(ok) / len(ok):.0f} ms" if ok else "-"], "spread": True},
            {"row": ["Slowest", f"{max(ok):.0f} ms" if ok else "-"], "spread": True},
            {"row": ["Lost", f"{times.count(None)} of {len(times)}"], "spread": True},
            {"text": "Start over", "id": "reset"},
        ],
    }), flush=True)

    # Wait two seconds, or until there is a click. An empty line means stop.
    if select.select([sys.stdin], [], [], 2)[0]:
        line = sys.stdin.readline()
        if not line:
            break
        if json.loads(line).get("click") == "reset":
            times = []
```

Chasm keeps the newest card, so it opens at once and changes while it is open. The program isn't told when that happens. The last piece has an `id`, which makes it a button: clicking it sends `{"click": "reset"}` to the program.

This one is for macOS and Linux, as Python on Windows can't wait for stdin with `select`.

A card can hold much more. This one shows what keeps a build server busy. The CPU history and the squares for each thread are `cells`, memory, swap and GPU are a `ring` with a `text` on it in a `stack`, and each running job has a small `graph`:

![Card of a build server's status bar item in dark mode, showing its CPU history as columns of dots, the load of each thread as coloured squares, rings for memory, swap and GPU, and four jobs, two with a graph of the cores they use](../../assets/screenshots/status-bar-server.webp)
![Card of a build server's status bar item in light mode, showing its CPU history as columns of dots, the load of each thread as coloured squares, rings for memory, swap and GPU, and four jobs, two with a graph of the cores they use](../../assets/screenshots/status-bar-server-light.webp)

#### How programs run

Each non-empty line printed to stdout must be a single JSON object that replaces the item's previous picture (up to 256 KB per line). Always flush stdout after printing.

A program can run in either of two modes:

- **Long-running:** stay open and print a new JSON line whenever the item changes. Print an initial line right away before slow network or SSH work. Chasm applies updates at most 10 times a second, always keeping the newest line. Exit cleanly when stdin closes; when stopping an item, Chasm closes stdin, sends `SIGTERM` to its process group, and kills remaining child processes after a short grace period.
- **One-shot:** print one JSON line and exit with status `0`. Chasm keeps that picture up and runs the program again 60 seconds later. Exiting `0` without printing a valid line counts as a failure.

**Environment.** Programs start with the `statusbar` folder as their working directory and inherit your default profile's environment and `PATH`. Chasm also puts its own `chasm` CLI on `PATH` and sets `CHASM_CHANNEL`, so running commands like `chasm agent list --json` inside an item talks to the same Chasm instance.

**Clicks.** When you click a piece that has an `id`, Chasm writes one JSON line to the program's stdin:

```json
{"click": "wake"}
```

Update the bar right away to show that the action is underway, then perform it.

#### Following the project you are in

An item can show something about the current project, such as its CI. Add `"focus": true` to the line the program prints, and Chasm writes a line to its stdin right away and each time you go to another project, worktree, or branch:

```json
{"focus": {"project": "chasm", "path": "/Users/me/code/chasm", "worktree": "/Users/me/code/chasm__fix-login", "branch": "fix-login"}}
```

`path` is the project's folder, which for a git repository is its main worktree. What there isn't is `null`:

| Where you are | `project`, `path` | `worktree` | `branch` |
| --- | --- | --- | --- |
| A git worktree | set | set | set |
| A worktree with a detached HEAD | set | set | `null` |
| A folder without git, or Home | set | `null` | `null` |
| No project selected | `null` | `null` | `null` |

- **Keep the program running.** One that prints once and exits can't be told anything.
- **Answer every such line** with a new one of your own. The old picture stays for up to 150 ms so that a quick answer replaces it without a blink. After that the item is hidden until the program prints.
- **Say which project a line is about** by printing the object you got inside `focus` back in place of `true`, unchanged. Chasm drops the line if you have moved on since, so a slow lookup never shows up under the wrong project.
- **Keep results by project.** Show what you have at once and refresh it only when it is old. Before a lookup, wait half a second or so for the next line, so flipping through projects doesn't cause a request for each one.
- **Ignore lines you don't know** on stdin.

While Chasm is in the background, the last project counts. If no Chasm window has been open yet, for example when only a `chasm statusbar` command runs the item, nothing is sent until one is. `chasm skill statusbar` has a complete CI item to start from.

### Your items in Settings

A program runs only while it is listed. In Settings, each of your items also has a live preview, its current state (`Running`, `Runs again in…`, `Failed`, or `Off`), any JSON warnings, and a **⋯** menu with **Open program**, **Restart**, and **Remove**. Removing an item takes it out of the bar and moves its file to the Trash.

### When an item fails

If a program crashes, exits non-zero, or exits without printing a valid line, Chasm retries it with backoff (1 second, doubling up to 60 seconds). If the failure lasts more than two seconds, the item's last picture turns faint. If it never printed one, the bar shows a warning icon and its name.

Hover over a failed item to read the error and click **Ask an agent to fix it**. Chasm opens a chat pre-filled with the program's path, the error, and the end of its stderr.

## JSON format and pieces

```json
{"bar": [{"dot": "green"}, "buildbox", {"graph": [12, 30, 81], "max": 100}, "81%"], "card": ["Up since 09:10", {"text": "Restart", "id": "restart"}], "values": {"up": true, "cpu": 81}}
```

Top-level fields:

- **`bar`** (required): a list of pieces drawn side by side in the status bar. Use `[]` to hide the item.
- **`card`** (optional): a list of pieces stacked vertically in the hover card. Clickable pieces in a card render as buttons.
- **`focus`** (optional): `true` to be told [which project you are in](#following-the-project-you-are-in), or the last `focus` object received.
- **`values`** (optional): a flat object of up to 64 named numbers, strings, or booleans. Values aren't drawn in the UI; scripts and agents read them with `chasm statusbar show <item> --json`.

The parser is forgiving: unknown keys or invalid attributes are ignored with warnings (shown in **Settings → Status bar** and `chasm statusbar check`) while the rest of the picture still draws.

| Piece | Options |
| --- | --- |
| `"81%"` or `{"text": "81%"}` | `bold`, `size`, `width` (minimum width to prevent jitter), `align` (`left`, `center`, `right`; numeric strings right-align by default) |
| `{"icon": "server"}` or `{"icon": "logo.svg"}` | `size`, `spin` (seconds per turn, or `true` for 2 s), `"color": "original"` |
| `{"dot": "green"}` | `size`; the value is its colour (or `true` for default muted) |
| `{"graph": [4, 9, null, 7]}` | `style` (`area`, `line`, `bars`), `min`, `max`, `width`, `height`; oldest first, `null` draws a gap, up to 1,000 points |
| `{"meter": 0.6}` | `width`, `height`; `0` to `1` |
| `{"ring": 0.6}` | `size`; `0` to `1`, filled clockwise from the top |
| `{"cells": ["green", "red", null]}` | `rows` (default `1`), `size`, `gap`, `round`; filled row by row, `null` or `""` leaves a space, up to 2,000 cells |
| `{"svg": "<svg .../>"}` or `{"svg": "clock.svg"}` | `height`; inline SVG markup or a `.svg` file in `statusbar/` |
| `{"row": ["CPU", "81%"]}` | `gap`, `width`, `spread` (`true` pushes pieces to opposite ends) |
| `{"column": [{"meter": 0.6}, {"meter": 0.2}]}` | `gap`; stacks pieces vertically (also fits two small lines in the bar) |
| `{"stack": [{"ring": 0.6}, {"text": "6", "size": 8}]}` | first piece sets the size, later pieces are centred on it |

Every piece also accepts:

- **`color`**: a colour or vertical gradient (see [Colours](#colours)). Omit it to use the bar's quiet default grey.
- **`id`**: makes the piece clickable and sends `{"click": "<id>"}` to stdin.
- **`label`**: spoken text for screen readers and `chasm statusbar list` (useful on icons, dots, and custom drawings).
- **`pulse`**: fades the piece out and back in every N seconds (`true` defaults to 2 s).

Lengths are in points and scale with `ui.text_size`. Leave sizes out in the bar so pieces match Chasm's own proportions: items in the bar are capped at 240 pt wide and 20 pt tall, and card pieces up to 400 × 240 pt. A picture can contain up to 400 pieces nested up to 8 levels deep.

### Colours

Use theme colour names so items follow your active [theme](/themes/) automatically:

`green`, `orange`, `red`, `accent`, `purple`, `claude`, `text`, `text2`, `muted`, `faint`, `wash`, `background`.

- **Opacity:** append `/0` to `/100`, such as `"accent/40"`.
- **Gradient:** pass a two-colour array from top to bottom, such as `["green", "red"]`.
- **Fixed colour:** pass a hex colour (`"#ff8800"` or `"#f80"`), which stays the same in every theme.

### Icons and SVGs

Built-in icon names for `{"icon": "..."}`:

`agent`, `agy`, `alarm`, `archive`, `battery`, `bell`, `bolt`, `book`, `box`, `brain`, `branch`, `calendar`, `check`, `checks-failing`, `checks-passing`, `checks-pending`, `circle`, `claude`, `clock`, `cloud`, `codex`, `cpu`, `database`, `diamond`, `disk`, `doc`, `download`, `file`, `flask`, `folder`, `fork`, `gauge`, `globe`, `home`, `image`, `info`, `issue`, `lock`, `loop`, `memory`, `messages`, `moon`, `music`, `network`, `opencode`, `paperclip`, `pause`, `pencil`, `pi`, `play`, `plus`, `pr`, `process`, `refresh`, `repo`, `rocket`, `search`, `server`, `shield`, `shield-x`, `sliders`, `square`, `sun`, `table`, `target`, `terminal`, `thermometer`, `trash`, `update`, `upload`, `video`, `warn`, `x`.

You can also pass inline SVG markup or a `.svg` filename in the `statusbar` folder:

- **`icon`** takes only the SVG's shape and paints it in one colour, or keeps its own colours toned down with `"color": "original"`.
- **`svg`** draws the SVG in its own colours. You can use `var(--green)`, `var(--muted)`, and the other theme colour names, as well as `currentColor`. Make the `viewBox` 13 units high in the bar so one unit equals one point.

Scripts, SVG animations, and references to external files aren't supported. Individual SVGs are limited to 64 KB, and all SVGs in one picture to 512 KB combined.

## Command-line reference

You can inspect, test, and control items from the terminal or from scripts. Name an item by its filename with or without its extension (for example `buildbox` or `buildbox.py`):

```sh
chasm statusbar                     # list what is in the bar and what isn't, with state, text, and age (--json for JSON lines)
chasm statusbar on buildbox.py      # put an item in the bar and check it (--right for the right side)
chasm statusbar off buildbox        # take it out of the bar and stop its program
chasm statusbar show buildbox       # state, error/stderr, drawn bar & card, values, warnings (--json)
chasm statusbar check buildbox.py   # wait up to 15 s for a first line and verify after saving
echo '{"bar": ["81%"]}' | chasm statusbar check -   # validate a single JSON line from stdin
chasm statusbar click buildbox wake # send a click by piece id
chasm statusbar restart buildbox    # stop and restart the program
chasm statusbar remove buildbox     # move the program to the Trash
chasm statusbar path                # create if needed and print the statusbar folder
```

`on` and `off` take the names of Chasm's own parts too, such as `chasm statusbar off memory`.

For a compact guide with full starter programs (an SSH server monitor with Wake-on-LAN, a disk space alert, a live SVG clock, and the current project's CI), run `chasm skill statusbar`.
