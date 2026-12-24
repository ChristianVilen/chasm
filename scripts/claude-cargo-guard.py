"""Claude Code PreToolUse hook for Bash: refuses plain `cargo test`,
`cargo nextest`, `cargo clippy` and `cargo check`, naming the scripts that
replace them.

scripts/nextest and scripts/clippy run on the Linux check machine and reuse
`just check`'s builds; scripts/nextest also shares the machine's test slots.
Doctests go through `scripts/route-check exec`. `cargo build` and `cargo run`
stay allowed, for binaries that are needed here.

The command is tokenized like a POSIX shell, so cargo only counts in command
position: quoted text such as a grep pattern is ignored, while `bash -c`,
`xargs`, `rroute exec --` and similar wrappers are looked through. A command
that can't be tokenized (an unbalanced quote, a heredoc body) is allowed.

Reads the hook's JSON on stdin. Exits 2 with the reason on stderr to block,
0 otherwise.
"""

import json
import shlex
import sys

# Commands that run their remaining arguments as another command.
PREFIXES = {"command", "exec", "time", "env", "nice", "xargs", "sudo", "nohup"}
SHELLS = {"bash", "sh", "zsh", "dash"}
SUBCOMMANDS = {
    "test": "test", "t": "test", "nextest": "nextest",
    "clippy": "clippy", "check": "check", "c": "check",
}
MAX_DEPTH = 5

REASON = {
    "test": (
        "Run tests through `scripts/nextest --target-dir target/test -p PACKAGE "
        "[--lib | --test NAME] [-E 'test(/pattern/)']`, or `just check-pkg PACKAGE`. "
        "They route to the Linux check machine and reuse `just check`'s builds "
        "(see AGENTS.md). Run doctests with `scripts/route-check exec "
        "--exclude history -- cargo test --doc -p PACKAGE`."
    ),
    "nextest": (
        "Run nextest through `scripts/nextest --target-dir target/test ...`, "
        "which routes to the Linux check machine and shares its test slots "
        "(see AGENTS.md)."
    ),
    "clippy": (
        "Run clippy through `scripts/clippy ...`, or `just check-pkg PACKAGE`; "
        "they route to the Linux check machine and reuse `just check`'s builds "
        "(see AGENTS.md)."
    ),
    "check": (
        "Type-check through `scripts/clippy -p PACKAGE [--all-targets]`, which "
        "takes `cargo check`'s arguments, routes to the Linux check machine "
        "and reuses `just check`'s builds (see AGENTS.md)."
    ),
}


def tokenize(command):
    lexer = shlex.shlex(command, posix=True, punctuation_chars=True)
    lexer.whitespace_split = True
    lexer.commenters = ""
    return list(lexer)


def segments(tokens):
    """Splits tokens into simple commands at shell operators."""
    current = []
    for token in tokens:
        if set(token) <= set(";&|()"):
            if current:
                yield current
            current = []
        else:
            current.append(token)
    if current:
        yield current


def is_assignment(word):
    name, eq, _ = word.partition("=")
    return bool(eq) and name.isidentifier()


def check_segment(words, depth):
    routed = False
    i = 0
    while i < len(words):
        word = words[i]
        name = word.rsplit("/", 1)[-1]
        if is_assignment(word):
            i += 1
        elif name in PREFIXES:
            i += 1
            # Skip the wrapper's own flags.
            while i < len(words) and words[i].startswith("-"):
                i += 1
        elif name in ("rroute", "route-check"):
            # `rroute exec [flags] -- cargo ...`: the command follows `--`.
            routed = True
            if "--" not in words[i:]:
                return None
            i = words.index("--", i) + 1
        elif name in SHELLS:
            for j in range(i + 1, len(words)):
                flag = words[j]
                if flag.startswith("-") and not flag.startswith("--") and "c" in flag:
                    if j + 1 < len(words):
                        return blocked(words[j + 1], depth + 1)
                    return None
            return None
        elif name == "cargo":
            rest = words[i + 1 :]
            if rest and rest[0].startswith("+"):
                rest = rest[1:]
            if not rest or rest[0] not in SUBCOMMANDS:
                return None
            sub = SUBCOMMANDS[rest[0]]
            if sub == "test" and "--doc" in rest[1:] and routed:
                return None
            return sub
        else:
            return None
    return None


def blocked(command, depth=0):
    if depth > MAX_DEPTH:
        return None
    try:
        tokens = tokenize(command)
    except ValueError:
        return None
    for words in segments(tokens):
        sub = check_segment(words, depth)
        if sub is not None:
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
