"""Claude Code PreToolUse hook for Bash: refuses plain `cargo test`,
`cargo nextest` and `cargo clippy`, naming the scripts that replace them.

scripts/nextest and scripts/clippy reuse `just check`'s builds.
scripts/nextest also shares the machine's test slots and can route tests
to Linux. `cargo test --doc` stays allowed for doctests.

Reads the hook's JSON on stdin. Exits 2 with the reason on stderr to block,
0 otherwise.
"""

import json
import re
import sys

# cargo in command position: at the start of a line or after a shell
# operator, past any variable assignments and command prefixes.
CARGO = re.compile(
    r"(?:^|[;&|(]|\$\()\s*"
    r"(?:(?:[A-Za-z_][A-Za-z0-9_]*=\S*|command|exec|time|env|nice)\s+)*"
    r"cargo(?:\s+\+\S+)?\s+(test|nextest|clippy)\b([^\n;&|)]*)",
    re.MULTILINE,
)

REASON = {
    "test": (
        "Run tests through `scripts/nextest --target-dir target/test -p PACKAGE "
        "[--lib | --test NAME] [-E 'test(/pattern/)']`, or `just check-pkg PACKAGE`. "
        "They route to the Linux check machine and reuse `just check`'s builds "
        "(see AGENTS.md). `cargo test --doc` is allowed for doctests."
    ),
    "nextest": (
        "Run nextest through `scripts/nextest --target-dir target/test ...`, "
        "which routes to the Linux check machine and shares its test slots "
        "(see AGENTS.md)."
    ),
    "clippy": (
        "Run clippy through `scripts/clippy ...`, or `just check-pkg PACKAGE`; "
        "it reuses `just check`'s builds (see AGENTS.md)."
    ),
}


def blocked(command):
    for match in CARGO.finditer(command):
        sub, rest = match.group(1), match.group(2)
        if sub == "test" and re.search(r"(?:^|\s)--doc\b", rest):
            continue
        return sub
    return None


def main():
    try:
        event = json.load(sys.stdin)
    except ValueError:
        return 0
    command = (event.get("tool_input") or {}).get("command") or ""
    sub = blocked(command)
    if sub is None:
        return 0
    print(
        f"Plain `cargo {sub}` is blocked in this repository, so nothing in this "
        f"command ran, including any other commands chained with it. {REASON[sub]}",
        file=sys.stderr,
    )
    return 2


if __name__ == "__main__":
    sys.exit(main())
