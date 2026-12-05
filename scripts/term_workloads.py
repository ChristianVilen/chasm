"""Writes the terminal throughput workloads `scripts/term-bench` prints.

Each file is a deterministic byte stream a terminal of COLSxROWS cells
parses, in the spirit of vtebench's benchmarks:

- cat:        plain ASCII text lines of varying length (the `cat` of a big
              file)
- dense:      every cell of the screen rewritten with a character and an
              SGR attribute change per cell
- scroll:     lines scrolled inside a scrolling region (DECSTBM) that
              leaves a header and a footer still
- unicode:    wide CJK, emoji and combining marks mixed with ASCII
- colour:     truecolor foreground and background churn on every cell
- fullscreen: htop-like frames: cursor home, then every row redrawn with
              coloured columns, as a 120 Hz full-screen redraw sends them
- lines:      exactly 100,000 numbered lines of 100 columns, for scrollback
              memory
- tiny:       one line, for a terminal's memory before any output

`tui_frame` and `region_step` make frames for `scripts/term-gui-bench` to
send at a rate: a btop-like screen of box drawing, block elements and
braille, and a line scrolled into a scrolling region.
"""

from __future__ import annotations

import argparse
import random
from pathlib import Path

WORDS = (
    "parser cache index layout sidebar worker queue retry socket buffer "
    "config schema token stream render frame timer session channel daemon "
    "shim terminal pane window agent prompt draft reply branch commit merge"
).split()
CJK = "漢字仮名交じり文中文字符串한국어텍스트"
EMOJI = ["😀", "🚀", "🔥", "✨", "🎉", "👍", "🧪", "📦"]
COMBINING = ["é", "ä", "ñ", "ô", "ù"]


def cat(rng: random.Random, size: int, cols: int, rows: int) -> bytes:
    out, n = [], 0
    while n < size:
        line = " ".join(rng.choice(WORDS) for _ in range(rng.randint(2, 18)))
        b = (line[: cols - 1] + "\n").encode()
        out.append(b)
        n += len(b)
    return b"".join(out)


def dense(rng: random.Random, size: int, cols: int, rows: int) -> bytes:
    out, n, frame = [], 0, 0
    attrs = ["1", "3", "4", "7", "22", "23", "24", "27"]
    while n < size:
        parts = ["\x1b[H"]
        for _ in range(rows * cols):
            parts.append(f"\x1b[{attrs[frame % len(attrs)]}m{chr(0x21 + rng.randrange(94))}")
            frame += 1
        b = "".join(parts).encode()
        out.append(b)
        n += len(b)
    return b"".join(out) + b"\x1b[0m\x1b[2J\x1b[H"


def scroll(rng: random.Random, size: int, cols: int, rows: int) -> bytes:
    head = f"\x1b[2J\x1b[H\x1b[7m{'header'.ljust(cols)}\x1b[{rows};1H{'footer'.ljust(cols - 1)}\x1b[0m"
    out, n = [head.encode(), f"\x1b[2;{rows - 1}r\x1b[{rows - 1};1H".encode()], 0
    while n < size:
        line = " ".join(rng.choice(WORDS) for _ in range(rng.randint(2, 14)))
        b = ("\n" + line[: cols - 1]).encode()
        out.append(b)
        n += len(b)
    return b"".join(out) + b"\x1b[r\x1b[2J\x1b[H"


def unicode(rng: random.Random, size: int, cols: int, rows: int) -> bytes:
    out, n = [], 0
    while n < size:
        width, parts = 0, []
        while width < cols - 3:
            r = rng.random()
            if r < 0.3:
                parts.append(rng.choice(CJK))
                width += 2
            elif r < 0.4:
                parts.append(rng.choice(EMOJI))
                width += 2
            elif r < 0.55:
                parts.append(rng.choice(COMBINING))
                width += 1
            else:
                parts.append(chr(0x61 + rng.randrange(26)))
                width += 1
        b = ("".join(parts) + "\n").encode()
        out.append(b)
        n += len(b)
    return b"".join(out)


def colour(rng: random.Random, size: int, cols: int, rows: int) -> bytes:
    out, n = [], 0
    while n < size:
        parts = []
        for _ in range(cols - 1):
            fg = (rng.randrange(256), rng.randrange(256), rng.randrange(256))
            bg = (rng.randrange(256), rng.randrange(256), rng.randrange(256))
            parts.append(
                f"\x1b[38;2;{fg[0]};{fg[1]};{fg[2]}m\x1b[48;2;{bg[0]};{bg[1]};{bg[2]}m"
                f"{chr(0x21 + rng.randrange(94))}"
            )
        b = ("".join(parts) + "\x1b[0m\n").encode()
        out.append(b)
        n += len(b)
    return b"".join(out)


def fullscreen_frame(rng: random.Random, i: int, cols: int, rows: int) -> str:
    parts = ["\x1b[H"]
    for r in range(rows):
        cpu = (i * 7 + r * 13) % 100
        bar = "|" * (cpu * (cols - 40) // 100)
        parts.append(
            f"\x1b[{r + 1};1H\x1b[36m{r:4d}\x1b[0m \x1b[1;32m{bar}\x1b[0m"
            f"\x1b[{cols - 32}G\x1b[33m{cpu:3d}%\x1b[0m \x1b[35m{rng.choice(WORDS):>12}\x1b[0m"
            f" \x1b[2m{i % 100000:8d}\x1b[0m\x1b[K"
        )
    return "".join(parts)


BARS = " ▁▂▃▄▅▆▇█"
EIGHTHS = " ▏▎▍▌▋▊▉█"
SHADES = "░▒▓"


def braille(left: int, right: int) -> str:
    """A braille cell plotting two columns of a graph, each 0..4 dots high
    from the bottom."""
    bits = 0
    for k in range(left):
        bits |= (0x40, 0x04, 0x02, 0x01)[k]
    for k in range(right):
        bits |= (0x80, 0x20, 0x10, 0x08)[k]
    return chr(0x2800 + bits)


def tui_frame(rng: random.Random, i: int, cols: int, rows: int) -> str:
    """A btop-like frame: rounded and square box-drawing panels, block
    element bars and meters, a braille graph and shaded fills, in colour."""
    rows = max(rows, 12)
    cols = max(cols, 40)
    half = cols // 2
    graph_h = rows // 2
    parts = ["\x1b[H"]

    def at(r: int, c: int, s: str) -> None:
        parts.append(f"\x1b[{r + 1};{c + 1}H{s}")

    def panel(top: int, left: int, h: int, w: int, title: str, rounded: bool, colour: int) -> None:
        tl, tr, bl, br = "╭╮╰╯" if rounded else "┌┐└┘"
        at(top, left, f"\x1b[{colour}m{tl}─┤\x1b[1m{title}\x1b[22m├"
           + "─" * (w - len(title) - 5) + tr)
        for r in range(top + 1, top + h - 1):
            at(r, left, "│")
            at(r, left + w - 1, "│")
        at(top + h - 1, left, bl + "─" * (w - 2) + br + "\x1b[0m")

    # CPU graph: braille, two samples per cell, scrolling with the frame.
    panel(0, 0, graph_h, cols, "cpu", True, 36)
    width = cols - 2
    for r in range(1, graph_h - 1):
        line = []
        level = (graph_h - 2 - r) * 4
        for c in range(width):
            a = (c * 2 + i) * 7 % 97
            b = (c * 2 + 1 + i) * 7 % 97
            ha, hb = a * (graph_h - 2) * 4 // 97, b * (graph_h - 2) * 4 // 97
            line.append(braille(max(0, min(4, ha - level)), max(0, min(4, hb - level))))
        at(r, 1, f"\x1b[3{1 + r % 6}m" + "".join(line) + "\x1b[0m")
    # Memory: eighth-block meters; processes: bars, a tree and shades.
    lower = rows - graph_h
    panel(graph_h, 0, lower, half, "mem", False, 33)
    for r in range(graph_h + 1, rows - 1):
        v = (i * 3 + r * 17) % 101
        full, part = divmod(v * (half - 14) * 8 // 100, 8)
        bar = "█" * full + (EIGHTHS[part] if part else "")
        at(r, 1, f"\x1b[32m{rng.choice(WORDS)[:6]:>6} \x1b[0m{bar:<{half - 14}}\x1b[2m{v:3d}%\x1b[0m")
    panel(graph_h, half, lower, cols - half, "proc", True, 35)
    for r in range(graph_h + 1, rows - 1):
        k = r - graph_h
        tree = "├─" if r < rows - 2 else "└─"
        spark = "".join(BARS[(i + k * 3 + c) * 5 % 9] for c in range(8))
        shade = SHADES[(i + k) % 3] * 4
        at(r, half + 1, f"{tree}\x1b[1m{rng.choice(WORDS)[:8]:<8}\x1b[22m "
           f"\x1b[34m{spark}\x1b[0m \x1b[31m{shade}\x1b[0m ▐▌▀▄▖▗▘▝")
    return "".join(parts)


def region_step(i: int, cols: int, rows: int) -> str:
    """One line scrolled into a scrolling region (DECSTBM) between a still
    header and footer, as a pager or a log view inside a TUI does."""
    head = f"\x1b[1;1H\x1b[7m header {i:8d}\x1b[K\x1b[0m"
    foot = f"\x1b[{rows};1H\x1b[7m footer\x1b[K\x1b[0m"
    line = (f"\x1b[{rows - 1};1H\n\x1b[33m{i:07d}\x1b[0m "
            + " ".join(WORDS[(i + k) % len(WORDS)] for k in range(8)))[: cols + 20]
    return f"\x1b[2;{rows - 1}r{head}{line}\x1b[K{foot}"


def fullscreen(rng: random.Random, size: int, cols: int, rows: int) -> bytes:
    out, n, i = ["\x1b[?1049h\x1b[?25l".encode()], 0, 0
    while n < size:
        b = fullscreen_frame(rng, i, cols, rows).encode()
        out.append(b)
        n += len(b)
        i += 1
    return b"".join(out) + b"\x1b[?25h\x1b[?1049l"


def lines(rng: random.Random, size: int, cols: int, rows: int) -> bytes:
    out = []
    for i in range(100_000):
        words = " ".join(rng.choice(WORDS) for _ in range(16))
        out.append(f"{i:07d} {words}"[:100].ljust(100) + "\n")
    return "".join(out).encode()


def tiny(rng: random.Random, size: int, cols: int, rows: int) -> bytes:
    return b"ready\n"


KINDS = {
    "cat": cat,
    "dense": dense,
    "scroll": scroll,
    "unicode": unicode,
    "colour": colour,
    "fullscreen": fullscreen,
    "lines": lines,
    "tiny": tiny,
}


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("out", type=Path, help="directory to write <kind>.bin files to")
    p.add_argument("--size", default="120x40", help="terminal COLSxROWS")
    p.add_argument("--mb", type=float, default=10, help="megabytes per workload")
    p.add_argument("--cat-mb", type=float, default=100, help="megabytes of the cat workload")
    p.add_argument("--only", nargs="*", choices=sorted(KINDS), help="kinds to write")
    a = p.parse_args()
    cols, rows = (int(v) for v in a.size.split("x"))
    a.out.mkdir(parents=True, exist_ok=True)
    for kind in a.only or KINDS:
        mb = a.cat_mb if kind == "cat" else a.mb
        data = KINDS[kind](random.Random(kind), int(mb * 1e6), cols, rows)
        (a.out / f"{kind}.bin").write_bytes(data)
        print(f"{kind}: {len(data)} bytes")


if __name__ == "__main__":
    main()
