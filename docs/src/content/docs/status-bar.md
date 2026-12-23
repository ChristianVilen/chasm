---
title: Status bar items
description: Put your own things in the status bar, such as a server's state, free disk space or a job's progress. Ask an agent, or write a small program.
---

The status bar at the bottom of the window can show anything a program can find out: whether a server is up and how busy it is, how much disk space is left, how far a long job has come. Each item is a small program in one folder on your computer. Chasm runs it and draws what it prints, in the colours of your theme.

## Ask an agent

You don't have to write the program yourself. Tell any agent in Chasm what you want to see:

- "Show me in the status bar whether my build machine is up, with its CPU."
- "Show free disk space, but only when less than 30 GB is left."
- "Show how many pull requests wait for my review. Open them when I click it."

The agent writes the program, saves it and checks that it draws. The item appears in the bar without a restart. To change it, ask again: "Make it orange above 90%."

## Write one yourself

Run `chasm statusbar path`. It prints the folder, usually `~/.config/chasm/statusbar`, and makes it if it isn't there. Save this program in it as `downloads.sh`:

```sh
#!/bin/sh
# How many files are in Downloads.
count=$(ls "$HOME/Downloads" 2>/dev/null | wc -l | tr -d ' ')
echo "{\"bar\": [{\"icon\": \"download\"}, \"$count\"]}"
```

Make it executable with `chmod +x`, then run `chasm statusbar check downloads.sh`. It says what the item draws, or what is wrong.

This program prints one line and ends, so Chasm runs it again every minute. A program can also keep running and print a new line whenever something changes, up to 10 times a second. Chasm then leaves it running for as long as the app is open. Make sure it flushes its output after each line.

Items stand in the order of their file names. Chasm picks up edits as soon as you save.

## What a line can hold

Each line is one JSON object that describes the whole item:

```json
{"bar": [{"dot": "green"}, "buildbox", {"graph": [12, 30, 81], "max": 100}, "81%"], "card": ["Up since 09:10", {"text": "Restart", "id": "restart"}], "values": {"up": true, "cpu": 81}}
```

- `bar` holds the pieces in the bar, side by side. An empty list hides the item.
- `card` holds the pieces of the card shown when you point at the item, below each other.
- `values` holds numbers, texts and booleans for scripts and agents. `chasm statusbar show buildbox --json` prints them.

| Piece | Example |
| --- | --- |
| Text | `"81%"` or `{"text": "81%", "bold": true}` |
| Icon, one of Chasm's or your own SVG file | `{"icon": "server"}`, `{"icon": "penguin.svg"}` |
| Light | `{"dot": "green"}` |
| Graph as an area, a line or bars | `{"graph": [4, 9, null, 7], "style": "bars"}` |
| Meter and ring, from 0 to 1 | `{"meter": 0.6}`, `{"ring": 0.6}` |
| Small squares | `{"cells": ["green", "red"], "rows": 1}` |
| Drawing, as SVG text or a file | `{"svg": "leaf.svg"}` |
| Side by side, above each other, or on top of each other | `{"row": ["CPU", "81%"]}`, `{"column": [{"meter": 0.6}, {"meter": 0.1}]}`, `{"stack": [{"ring": 0.6}, "6"]}` |

Pieces are grey unless you give them a `color`: `green`, `orange`, `red`, `accent`, `purple` and other names follow your theme, and `"#ff8800"` stays as it is. `chasm skill statusbar` prints the guide agents follow, with every icon, colour and setting and three complete programs.

An item can be at most 240 points wide.

### Clicks

Give a piece an `id` to make it clickable, in the bar or in the card. When you click it, the program reads a line such as `{"click": "restart"}` from its standard input and does what it wants with it. This needs a program that keeps running.

## Switch off or remove an item

**Settings → Status bar** lists your items with a switch for each. The same from a terminal:

| Command | What it does |
| --- | --- |
| `chasm statusbar` | Lists your items and their state |
| `chasm statusbar off buildbox` | Stops the program and takes the item out of the bar |
| `chasm statusbar on buildbox` | Brings it back |
| `chasm statusbar remove buildbox` | Moves the program to the trash |

Items that are off are listed under [`status_bar.off`](/configuration/#appearance-and-sidebar) in `config.yaml`. Deleting the file from the folder removes the item too.

## When an item breaks

If a program ends with an error, its last picture stays in the bar but turns faint. Chasm starts the program again by itself, waiting a little longer each time, up to a minute.

- `chasm statusbar show buildbox` prints the error and the end of what the program wrote to standard error.
- `chasm statusbar check buildbox` waits for the program's first line and lists everything in it that Chasm couldn't use.
- `chasm statusbar restart buildbox` starts it again at once.

Common causes are a file that isn't executable, output that isn't flushed, and a setting that only exists in your own shell. Or ask an agent to fix it.

## What a program can do

A program in this folder runs as you and can do whatever you can: read your files, use the network and the tools you're signed in to. Only save programs there that you'd also run yourself, and read what you copy from others.

Only the folder beside your own `config.yaml` counts. A repository can't add an item to your status bar.
