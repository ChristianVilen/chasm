"""Sets up `scripts/demo-app --scenario showcase` in an empty fixture.

Run by demo-app inside the demo's isolated environment (HOME is the
fixture's own), as `demo_showcase.py FIXTURE ROOT CLOCK`. It writes three
invented projects with icons, real git history and worktrees under ~/code, the
fake agents' scripts, a fake gh, past sessions for History, and a config
whose terminals play scripted output; then it starts chasmd and plays each
session's scripted turns with the demo clock set to when they happened.

Sessions whose turns are over are recorded runs: their fake agent plays
its turns and exits, as an agent chasm stopped would leave them. Only the
sessions a scene shows waiting or working keep a fake agent running. The
streaming one stops at the same point every time until `play` exists in
the fake directory (demo-app up creates it; shoot doesn't).

CLOCK `frozen` holds the clock at a fixed time afterwards; `live` sets the
times relative to now and lets the clock run on. Everything is written
from fixed content, so two fixtures differ only in their paths.
"""

import base64
import calendar
import json
import os
import re
import subprocess
import sys
import time
import uuid
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from demo_common import find_session, home_config, set_clock, wait_exit, wait_for, write  # noqa: E402

FIXTURE = Path(sys.argv[1])
ROOT = Path(sys.argv[2])
CLOCK_MODE = sys.argv[3]
HOME = Path(os.environ["HOME"])
BIN = FIXTURE / "bin"
FAKE = FIXTURE / "fake"
CODE = HOME / "code"
CLOCK = Path(os.environ["CHASM_DEMO_CLOCK"])

MIN = 60_000
HOUR = 60 * MIN
DAY = 24 * HOUR
FROZEN_AT = calendar.timegm((2026, 11, 18, 15, 42, 0)) * 1000
NOW = FROZEN_AT if CLOCK_MODE == "frozen" else int(time.time() * 1000) // MIN * MIN

PEOPLE = {
    "mira": ("Mira Okafor", "mira@fernhill.example"),
    "jun": ("Jun Takeda", "jun@fernhill.example"),
    "sol": ("Sol Brandt", "sol@fernhill.example"),
}


def run(*args, cwd=None, env=None, capture=True):
    out = subprocess.run(
        [str(a) for a in args],
        cwd=cwd,
        env={**os.environ, **(env or {})},
        check=True,
        text=True,
        stdout=subprocess.PIPE if capture else None,
    )
    return out.stdout if capture else ""


def chasm(*args):
    return run(BIN / "chasm", "ctl", *args)


def iso(ms):
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(ms // 1000))


# --- repositories ------------------------------------------------------


def git(repo, *args, at=None, who="mira"):
    name, email = PEOPLE[who]
    env = {
        "GIT_AUTHOR_NAME": name,
        "GIT_AUTHOR_EMAIL": email,
        "GIT_COMMITTER_NAME": name,
        "GIT_COMMITTER_EMAIL": email,
    }
    if at is not None:
        stamp = f"@{at // 1000} +0000"
        env |= {"GIT_AUTHOR_DATE": stamp, "GIT_COMMITTER_DATE": stamp}
    return run("git", "-C", repo, *args, env=env)


def commit(repo, files, message, at, who="mira"):
    for rel, text in files.items():
        write(repo / rel, text)
    git(repo, "add", "-A")
    git(repo, "commit", "-q", "-m", message, at=at, who=who)


def worktree(repo, branch, files=None, message=None, at=None, who="mira", dirty=None):
    """A worktree of `repo` on a new `branch`, with a commit of `files` and
    uncommitted changes `dirty`, where workmux puts it."""
    path = repo.parent / f"{repo.name}__worktrees" / branch.split("/")[-1]
    git(repo, "worktree", "add", "-q", "-b", branch, path)
    if files:
        commit(path, files, message, at, who)
    for rel, text in (dirty or {}).items():
        write(path / rel, text)
    return path


LUMEN_FILES = {
    "README.md": "# Lumen\n\nThe customer portal: billing, invoices and sign-in.\n\n"
    "```sh\nnpm install\nnpm run dev\n```\n",
    "package.json": json.dumps(
        {
            "name": "lumen",
            "private": True,
            "type": "module",
            "scripts": {"dev": "vite", "build": "vite build", "test": "vitest run"},
            "dependencies": {"react": "^19.2.0", "react-dom": "^19.2.0"},
            "devDependencies": {"vite": "^7.1.0", "vitest": "^3.2.0", "typescript": "^5.9.0"},
        },
        indent=2,
    )
    + "\n",
    "src/auth/session.ts": """import { cookies } from "../http/cookies";

export interface Session {
  userId: string;
  expiresAt: number;
}

export async function signIn(email: string, password: string): Promise<Session> {
  const res = await fetch("/api/session", {
    method: "POST",
    body: JSON.stringify({ email, password }),
  });
  if (!res.ok) throw new Error("Sign-in failed");
  return res.json();
}

export function signOut() {
  cookies.clear("session");
}
""",
    "src/billing/invoice.ts": """export interface LineItem {
  description: string;
  quantity: number;
  unitPrice: number;
}

export function lineTotal(item: LineItem): number {
  return item.quantity * item.unitPrice;
}

export function invoiceTotal(items: LineItem[], taxRate: number): number {
  const subtotal = items.reduce((sum, item) => sum + lineTotal(item), 0);
  return subtotal * (1 + taxRate);
}
""",
    "src/api/limits.ts": """export const limits = {
  publicRequestsPerMinute: 120,
};
""",
}

FERRITE_FILES = {
    "README.md": "# ferrite\n\nA fast, friendly file finder.\n\n```sh\ncargo install ferrite\nfe 'TODO' src/\n```\n",
    "Cargo.toml": '[package]\nname = "ferrite"\nversion = "0.9.2"\nedition = "2024"\n\n'
    '[dependencies]\nclap = { version = "4", features = ["derive"] }\nignore = "0.4"\n',
    "src/main.rs": """use clap::Parser;

mod walk;

#[derive(Parser)]
struct Args {
    pattern: String,
    #[arg(default_value = ".")]
    root: std::path::PathBuf,
}

fn main() {
    let args = Args::parse();
    for hit in walk::search(&args.root, &args.pattern) {
        println!("{}", hit.display());
    }
}
""",
    "src/walk.rs": """use std::path::{Path, PathBuf};

pub fn search(root: &Path, pattern: &str) -> Vec<PathBuf> {
    ignore::Walk::new(root)
        .filter_map(Result::ok)
        .filter(|e| e.path().to_str().unwrap().contains(pattern))
        .map(|e| e.into_path())
        .collect()
}
""",
}

HANDBOOK_FILES = {
    "README.md": "# Handbook\n\nFernhill's developer docs, built with Astro.\n",
    "package.json": '{\n  "name": "handbook",\n  "private": true,\n  "scripts": {\n'
    '    "dev": "astro dev",\n    "build": "astro build",\n    "lint:links": "lychee dist"\n  }\n}\n',
    "src/content/docs/index.mdx": "---\ntitle: Welcome\n---\n\nStart with the [quickstart](/quickstart/).\n",
    "src/content/docs/quickstart.mdx": "---\ntitle: Quickstart\n---\n\n1. Install the CLI.\n2. Sign in.\n",
}


# Where each project keeps the icon the sidebar finds.
ICONS = {
    "lumen": "public/favicon.svg",
    "ferrite": "assets/icon.svg",
    "handbook": "public/favicon.svg",
}


def repositories():
    lumen, ferrite, handbook = CODE / "lumen", CODE / "ferrite", CODE / "handbook"
    for repo, files, origin, start in (
        (lumen, LUMEN_FILES, "fernhill/lumen", 40 * DAY),
        (ferrite, FERRITE_FILES, "fernhill/ferrite", 90 * DAY),
        (handbook, HANDBOOK_FILES, "fernhill/handbook", 20 * DAY),
    ):
        run("git", "init", "-q", "-b", "main", repo)
        git(repo, "config", "core.hooksPath", "/dev/null")
        icon = (ROOT / f"scripts/demo_icons/{repo.name}.svg").read_text()
        commit(repo, {**files, ICONS[repo.name]: icon}, "initial commit", NOW - start)
        git(repo, "remote", "add", "origin", f"git@github.com:{origin}.git")
    commit(
        lumen,
        {"src/api/limits.ts": "export const limits = {\n  publicRequestsPerMinute: 120,\n  burst: 20,\n};\n"},
        "api: allow short bursts above the rate limit",
        NOW - 3 * DAY,
        "jun",
    )
    commit(
        ferrite,
        {"CHANGELOG.md": "# Changelog\n\n## 0.9.2\n\n- Skip unreadable directories instead of failing.\n"},
        "release 0.9.2",
        NOW - 6 * DAY,
        "sol",
    )
    w = {}
    w["passkey"] = worktree(
        lumen,
        "feature/passkey-login",
        {"src/auth/passkey.ts": "// Passkey sign-in: WebAuthn assertion against the stored key.\n"
         "export async function signInWithPasskey(): Promise<void> {}\n"},
        "auth: stub passkey sign-in",
        NOW - 2 * HOUR,
    )
    w["invoice"] = worktree(
        lumen,
        "fix/invoice-rounding",
        dirty={
            "src/billing/invoice.ts": LUMEN_FILES["src/billing/invoice.ts"]
            .replace(
                "export function lineTotal",
                "/** Rounds to whole cents, half away from zero. */\n"
                "export function roundCents(amount: number): number {\n"
                "  return Math.sign(amount) * Math.round(Math.abs(amount) * 100) / 100;\n"
                "}\n\nexport function lineTotal",
            )
            .replace("return item.quantity * item.unitPrice;", "return roundCents(item.quantity * item.unitPrice);")
            .replace("return subtotal * (1 + taxRate);", "return roundCents(subtotal * (1 + taxRate));"),
            "src/billing/invoice.test.ts": """import { describe, expect, it } from "vitest";
import { invoiceTotal, roundCents } from "./invoice";

describe("roundCents", () => {
  it("rounds half away from zero", () => {
    expect(roundCents(0.125)).toBe(0.13);
    expect(roundCents(-0.125)).toBe(-0.13);
  });
});

describe("invoiceTotal", () => {
  it("adds tax to the rounded lines", () => {
    const items = [{ description: "Seat", quantity: 3, unitPrice: 19.99 }];
    expect(invoiceTotal(items, 0.2)).toBe(71.96);
  });
});
""",
        },
    )
    w["vite"] = worktree(
        lumen,
        "chore/upgrade-vite",
        {"package.json": LUMEN_FILES["package.json"].replace("^7.1.0", "^7.2.4")},
        "deps: vite 7.2",
        NOW - DAY - 2 * HOUR,
        "jun",
    )
    w["json"] = worktree(ferrite, "feature/json-output")
    w["utf8"] = worktree(
        ferrite,
        "fix/utf8-paths",
        dirty={
            "src/walk.rs": """use std::path::{Path, PathBuf};

/// Every path under `root` whose name contains `pattern`. Names that
/// aren't UTF-8 are compared lossily, so they are found, not skipped.
pub fn search(root: &Path, pattern: &str) -> Vec<PathBuf> {
    ignore::Walk::new(root)
        .filter_map(Result::ok)
        .filter(|e| e.path().to_string_lossy().contains(pattern))
        .map(|e| e.into_path())
        .collect()
}
""",
            "tests/non_utf8.rs": """use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

#[test]
fn finds_files_with_non_utf8_names() {
    let dir = tempfile::tempdir().unwrap();
    let name = OsStr::from_bytes(b"caf\\xe9-notes.txt");
    std::fs::write(dir.path().join(name), "").unwrap();
    let hits = ferrite::walk::search(dir.path(), "notes");
    assert_eq!(hits.len(), 1);
}
""",
        },
    )
    w["mmap"] = worktree(ferrite, "perf/mmap-reader")
    w["quickstart"] = worktree(
        handbook,
        "docs/quickstart",
        {"src/content/docs/quickstart.mdx": HANDBOOK_FILES["src/content/docs/quickstart.mdx"]
         + "3. Create your first project with `fern new`.\n"},
        "docs: quickstart's third step",
        NOW - 6 * DAY,
        "sol",
    )
    return lumen, ferrite, handbook, w


# --- fake gh -----------------------------------------------------------

# Pull requests by repository and branch: number, title, state, draft,
# checks, author, days since opened, and the rest of what the hover card
# shows: review decision, mergeability, hours since updated, checks as
# (name, status, conclusion) and reviews as (login, state), a REQUESTED
# state for a review asked for.
PULLS = {
    "fernhill/lumen": {
        "feature/passkey-login": (214, "Sign in with passkeys", "OPEN", False, "FAILURE", "mira", 2, {
            "review": "REVIEW_REQUIRED", "mergeable": "MERGEABLE", "updated": 1,
            "checks": [("e2e (webkit)", "COMPLETED", "FAILURE"), ("e2e (chromium)", "COMPLETED", "FAILURE"),
                       ("typecheck", "COMPLETED", "FAILURE"), ("unit (node 22)", "COMPLETED", "TIMED_OUT"),
                       ("deploy-preview", "IN_PROGRESS", None)]
                      + [(f"lint / {n}", "COMPLETED", "SUCCESS") for n in ("eslint", "stylelint", "prettier")]
                      + [("unit (node 20)", "COMPLETED", "SUCCESS"), ("build", "COMPLETED", "SUCCESS")],
            "reviews": [("jun", "REQUESTED"), ("sol", "REQUESTED")]}),
        "fix/invoice-rounding": (219, "Round invoice totals to whole cents", "OPEN", True, "SUCCESS", "mira", 0, {
            "review": None, "mergeable": "MERGEABLE", "updated": 0,
            "checks": [("build", "COMPLETED", "SUCCESS"), ("unit (node 22)", "COMPLETED", "SUCCESS"),
                       ("typecheck", "COMPLETED", "SUCCESS")],
            "reviews": []}),
        "chore/upgrade-vite": (207, "Upgrade Vite to 7.2", "MERGED", False, "SUCCESS", "jun", 3, {
            "review": "APPROVED", "mergeable": "UNKNOWN", "updated": 30,
            "checks": [("build", "COMPLETED", "SUCCESS")], "reviews": [("mira", "APPROVED")]}),
    },
    "fernhill/ferrite": {
        "feature/json-output": (88, "Add --json output", "OPEN", False, "SUCCESS", "sol", 4, {
            "review": "APPROVED", "mergeable": "MERGEABLE", "updated": 5,
            "checks": [(f"test ({os})", "COMPLETED", "SUCCESS") for os in ("ubuntu", "macos", "windows")]
                      + [("clippy", "COMPLETED", "SUCCESS"), ("fmt", "COMPLETED", "SUCCESS"),
                         ("msrv", "COMPLETED", "SKIPPED")],
            "reviews": [("mira", "APPROVED"), ("jun", "APPROVED")]}),
        "fix/utf8-paths": (91, "Find files whose names aren't UTF-8", "OPEN", False, "PENDING", "mira", 1, {
            "review": "REVIEW_REQUIRED", "mergeable": "MERGEABLE", "updated": 0,
            "checks": [("test (windows)", "IN_PROGRESS", None), ("test (macos)", "QUEUED", None),
                       ("test (ubuntu)", "COMPLETED", "SUCCESS"), ("clippy", "COMPLETED", "SUCCESS"),
                       ("fmt", "COMPLETED", "SUCCESS")],
            "reviews": [("sol", "APPROVED")]}),
    },
    "fernhill/handbook": {
        "docs/quickstart": (41, "Quickstart: create a project, invite your team, connect the billing "
                                "provider and publish the first release from the dashboard", "OPEN",
                            False, "SUCCESS", "sol", 6, {
            "review": "CHANGES_REQUESTED", "mergeable": "CONFLICTING", "updated": 26,
            "checks": [("links", "COMPLETED", "SUCCESS"), ("spelling", "COMPLETED", "SUCCESS")],
            "reviews": [("mira", "CHANGES_REQUESTED"), ("jun", "APPROVED")]}),
    },
}

# Open issues and pull requests by repository, for the sidebar's inbox:
# number, whether it is a pull request, title, author, age in minutes and
# what else applies: how it involves the user, a draft, its checks, and
# "later", which the inbox reports only after `demo-app trigger inbox`.
# The signed-in user is the repositories' owner, so everything counts.
DAYS = 24 * 60
INBOX = {
    "fernhill/lumen": [
        (214, True, "Sign in with passkeys", "mira", 2 * DAYS, {"checks": "FAILURE"}),
        (219, True, "Round invoice totals to whole cents", "mira", 40, {"draft": True, "checks": "SUCCESS"}),
        (203, False, "Invoices show the wrong currency for Swiss accounts", "jun", 9 * DAYS, {}),
        (198, False, "Session expires while a payment is being confirmed", "sol", 12 * DAYS, {}),
        (226, False, "Export invoices as CSV", "sol", 6, {"later": True}),
        (225, False, "Rate limit headers are missing on 429 responses", "jun", 9,
         {"later": True, "involves": "mentioned"}),
        (224, False, "Passkey prompt opens twice on Safari", "sol", 14,
         {"later": True, "involves": "assigned"}),
        (223, True, "Retry webhooks that fail with a 5xx", "jun", 18, {"later": True, "checks": "FAILURE"}),
        (222, True, "Move billing emails to the new templates", "sol", 25,
         {"later": True, "draft": True, "checks": "PENDING"}),
        (221, True, "Cache the pricing table", "jun", 31,
         {"later": True, "involves": "review", "checks": "SUCCESS"}),
    ],
    "fernhill/ferrite": [
        (88, True, "Add --json output", "sol", 4 * DAYS, {"checks": "SUCCESS"}),
        (91, True, "Find files whose names aren't UTF-8", "mira", DAYS, {"checks": "PENDING"}),
        (87, False, "Panics on a file name that isn't UTF-8", "jun", 3 * DAYS, {}),
        (79, False, "Respect .gitignore in parent directories", "sol", 15 * DAYS, {}),
    ],
    "fernhill/handbook": [
        (41, True, "Quickstart: create a project, invite your team, connect the billing provider and "
                   "publish the first release from the dashboard", "sol", 6 * DAYS, {"checks": "SUCCESS"}),
        (38, False, "Search finds nothing for two-letter words", "jun", 8 * DAYS, {}),
        (35, False, "Document the deploy previews", "mira", 20 * DAYS, {}),
    ],
}

GH = r'''#!/usr/bin/python3 -I
# The demo's gh: answers chasmd's pull request and inbox queries from fixed
# tables, and nothing else.
import json, re, sys, time
from pathlib import Path
PULLS = json.loads(%r)
INBOX = json.loads(%r)
NOW = %d
FAKE = Path(__file__).resolve().parent.parent / "fake"
args = sys.argv[1:]
if args[:2] != ["api", "graphql"]:
    sys.exit("gh (demo): only api graphql")
vars = {}
for i, a in enumerate(args):
    if a in ("-f", "-F") and i + 1 < len(args) and "=" in args[i + 1]:
        k, v = args[i + 1].split("=", 1)
        vars[k] = v
query = vars.get("query", "")
def at(seconds_ago):
    return time.strftime("%%Y-%%m-%%dT%%H:%%M:%%SZ", time.gmtime(NOW // 1000 - seconds_ago))
def node(repo, branch, n, title, state, draft, checks, author, days, more):
    url = f"https://github.com/{repo}/pull/{n}"
    contexts = [{"__typename": "CheckRun", "name": name, "status": status, "conclusion": conclusion,
                 "detailsUrl": f"{url}/checks?check={i}"}
                for i, (name, status, conclusion) in enumerate(more["checks"])]
    done = [{"state": s, "author": {"login": who}} for who, s in more["reviews"] if s != "REQUESTED"]
    asked = [{"requestedReviewer": {"login": who}} for who, s in more["reviews"] if s == "REQUESTED"]
    return {"number": n, "url": url, "title": title,
            "state": state, "isDraft": draft, "reviewDecision": more["review"],
            "mergeable": more["mergeable"],
            "createdAt": at(days * 86400), "updatedAt": at(more["updated"] * 3600 + 120),
            "author": {"login": author}, "headRefName": branch, "baseRefName": "main",
            "baseRepository": {"nameWithOwner": repo},
            "headRepository": {"nameWithOwner": repo},
            "statusCheckRollup": {"state": checks, "contexts": {"nodes": contexts}},
            "latestOpinionatedReviews": {"nodes": done}, "reviewRequests": {"nodes": asked}}
def inbox():
    repo = f"{vars.get('o', '')}/{vars.get('n', '')}".lower()
    later = (FAKE / "inbox-new").exists()
    items = [i for i in INBOX.get(repo, []) if later or not i[5].get("later")]
    def item(i):
        number, pr, title, author, age, more = i
        node = {"__typename": "PullRequest" if pr else "Issue", "number": number, "title": title,
                "createdAt": at(age * 60), "author": {"login": author}}
        if pr:
            checks = more.get("checks")
            node |= {"isDraft": more.get("draft", False),
                     "statusCheckRollup": {"state": checks} if checks else None}
        return node
    def listed(pr):
        nodes = [item(i) for i in items if i[1] == pr]
        return {"totalCount": len(nodes), "nodes": nodes}
    def search(involves):
        return {"pageInfo": {"hasNextPage": False, "endCursor": None},
                "nodes": [item(i) for i in items if i[5].get("involves") == involves]}
    # Tells `trigger inbox` that the first look, which is silent, is over.
    if not later:
        (FAKE / f"inbox-read-{repo.split('/')[-1]}").touch()
    return {"viewer": {"login": "fernhill"},
            "repository": {"issues": listed(False), "pullRequests": listed(True)},
            "review": search("review"), "assigned": search("assigned"), "mentioned": search("mentioned")}
if "viewer{login}" in query:
    print(json.dumps({"data": inbox()}))
    sys.exit()
data = {}
for m in re.finditer(r"(r\d+):repository\(owner:\$(o\d+),name:\$(n\d+)\)\{(.*?)\}(?=r\d+:|$)", query):
    alias, o, n, body = m.groups()
    repo = f"{vars.get(o, '')}/{vars.get(n, '')}".lower()
    branches = {}
    for b in re.findall(r"(b\d+):pullRequests", body):
        branch = vars.get(b, "")
        pull = PULLS.get(repo, {}).get(branch)
        branches[b] = {"nodes": [node(repo, branch, *pull)] if pull else []}
    data[alias] = branches
print(json.dumps({"data": data}))
'''


def fake_gh():
    write(BIN / "gh", GH % (json.dumps(PULLS), json.dumps(INBOX), NOW), 0o755)


# --- terminals ---------------------------------------------------------

PROMPT = "\x1b[36m%s\x1b[0m \x1b[35m❯\x1b[0m "

TERMINALS = {
    "utf8-paths": (
        "cargo test",
        """   Compiling ferrite v0.9.2 (~/code/ferrite__worktrees/utf8-paths)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 2.84s
     Running unittests src/main.rs (target/debug/deps/ferrite-3f9c2a1e)

running 14 tests
test walk::tests::empty_root ... ok
test walk::tests::finds_nested ... ok
test walk::tests::respects_gitignore ... ok
test walk::tests::skips_unreadable ... ok
test output::tests::plain_paths ... ok
test output::tests::relative_to_cwd ... ok
test cli::tests::default_root ... ok
test cli::tests::pattern_required ... ok
test cli::tests::hidden_flag ... ok
test walk::tests::follows_symlinks_once ... ok
test walk::tests::max_depth ... ok
test walk::tests::case_insensitive ... ok
test walk::tests::glob_pattern ... ok
test walk::tests::sorted_output ... ok

test result: \x1b[32mok\x1b[0m. 14 passed; 0 failed; 0 ignored; finished in 0.04s

     Running tests/non_utf8.rs (target/debug/deps/non_utf8-8b1d07c4)

running 1 test
test finds_files_with_non_utf8_names ... ok

test result: \x1b[32mok\x1b[0m. 1 passed; 0 failed; 0 ignored; finished in 0.01s
""",
        False,
    ),
    "passkey-login": (
        "npm run dev",
        """
> lumen@0.1.0 dev
> vite


  \x1b[32m\x1b[1mVITE\x1b[0m \x1b[32mv7.2.4\x1b[0m  ready in \x1b[1m412\x1b[0m ms

  \x1b[32m➜\x1b[0m  \x1b[1mLocal\x1b[0m:   \x1b[36mhttp://localhost:\x1b[1m5173\x1b[0m\x1b[36m/\x1b[0m
  \x1b[32m➜\x1b[0m  \x1b[2mNetwork\x1b[0m: \x1b[2muse --host to expose\x1b[0m
  \x1b[32m➜\x1b[0m  \x1b[2mpress h + enter to show help\x1b[0m
\x1b[2m3:39:12 PM\x1b[0m \x1b[36m\x1b[1m[vite]\x1b[0m \x1b[32mhmr update\x1b[0m \x1b[2m/src/auth/passkey.ts\x1b[0m
\x1b[2m3:40:47 PM\x1b[0m \x1b[36m\x1b[1m[vite]\x1b[0m \x1b[32mhmr update\x1b[0m \x1b[2m/src/auth/SignIn.tsx, /src/auth/passkey.ts\x1b[0m
""",
        True,
    ),
}

SHELL = r'''#!/bin/zsh -f
# The demo's terminal shell: plays the scripted command of its worktree,
# then is an interactive zsh with a plain prompt and no history.
here=${PWD:t}
script=$HOME/.demo-terminals/$here
if [[ -f $script.cmd ]]; then
  printf '%s%s\n' "$(<$HOME/.demo-terminals/prompt)" "$(<$script.cmd)" | sed "s/@DIR@/$here/"
  cat $script.out
  # A server stays in the foreground until the terminal closes.
  [[ -f $script.hold ]] && { while read -r _; do :; done; exit 0; }
fi
exec /bin/zsh -i
'''


def terminals():
    dir = HOME / ".demo-terminals"
    write(dir / "prompt", PROMPT % "@DIR@")
    for name, (cmd, out, hold) in TERMINALS.items():
        write(dir / f"{name}.cmd", cmd)
        write(dir / f"{name}.out", out)
        if hold:
            write(dir / f"{name}.hold", "")


# --- agents' scripts ---------------------------------------------------


class Claude:
    """fake-claude's script for one session, as claude prints stream-json."""

    def __init__(self, cwd, sid, model="claude-opus-5-5"):
        self.cwd, self.sid, self.model = str(cwd), sid, model
        self.lines = []
        self.n = 0
        self.prompts = 0

    def raw(self, line):
        self.lines.append(line)

    def out(self, obj):
        self.lines.append(json.dumps(obj, ensure_ascii=False))

    def prompt(self, text):
        """Reads the prompt chasm sends, and starts its turn."""
        self.prompts += 1
        uuid = f"00000000-0000-4000-8000-{self.prompts:012d}"
        self.raw(f"### prompt {uuid}")
        self.out({"type": "system", "subtype": "init", "cwd": self.cwd, "session_id": self.sid,
                  "tools": ["Bash", "Read", "Edit", "Write", "Grep", "Glob", "TodoWrite", "Task"],
                  "model": self.model, "permissionMode": "default", "uuid": f"init-{self.prompts}"})
        self.out({"type": "user", "message": {"role": "user", "content": text}, "session_id": self.sid,
                  "parent_tool_use_id": None, "uuid": uuid, "isReplay": True})

    def assistant(self, *blocks):
        self.n += 1
        self.out({"type": "assistant", "message": {"model": self.model, "id": f"msg_{self.n}", "type": "message",
                                                   "role": "assistant", "content": list(blocks)},
                  "parent_tool_use_id": None, "session_id": self.sid, "uuid": f"msg_{self.n}-u"})

    def text(self, text):
        self.assistant({"type": "text", "text": text})

    def thinking(self, text):
        self.assistant({"type": "thinking", "thinking": text})

    def tool(self, name, input, output, error=False, result=None):
        self.n += 1
        tid = f"toolu_{self.n:02d}"
        self.assistant({"type": "tool_use", "id": tid, "name": name, "input": input})
        self.out({"type": "user", "message": {"role": "user", "content": [
            {"tool_use_id": tid, "type": "tool_result", "content": output, "is_error": error}]},
            "parent_tool_use_id": None, "tool_use_result": result, "session_id": self.sid, "uuid": f"r{self.n}"})

    def edit(self, path, old, new, hunks):
        self.tool("Edit", {"file_path": path, "old_string": old, "new_string": new}, "The file was updated.",
                  result={"filePath": path, "structuredPatch": hunks})

    def todos(self, items):
        self.tool("TodoWrite", {"todos": [{"content": c, "status": s, "activeForm": a} for c, a, s in items]},
                  "Todos have been modified successfully.")

    def usage(self, five, week, five_left_ms, week_left_ms):
        five_at, week_at = (NOW + five_left_ms) // 1000, (NOW + week_left_ms) // 1000
        self.out({"type": "rate_limit_event", "rate_limit_info": {
            "status": "allowed", "resetsAt": five_at, "rateLimitType": "five_hour", "unifiedWindows": {
                "five_hour": {"utilization": five, "resetsAt": five_at, "status": "allowed"},
                "seven_day": {"utilization": week, "resetsAt": week_at, "status": "allowed"}}},
            "session_id": self.sid, "uuid": f"rl-{self.n}"})

    def end(self, error=None):
        self.out({"type": "result", "subtype": "success", "is_error": error is not None, "result": error or "",
                  "terminal_reason": "completed", "stop_reason": "end_turn", "num_turns": 1,
                  "session_id": self.sid})

    def script(self):
        return "\n".join(self.lines) + "\n"

    def mark(self, name):
        self.raw(f'### write $FAKE_CLAUDE_DIR/{name} "1"')

    def stream(self, chunks, held_from):
        """Streams a reply in chunks, the ones from `held_from` on only while
        `play` exists."""
        self.n += 1
        ev = lambda e: self.out({"type": "stream_event", "event": e, "parent_tool_use_id": None,
                                 "session_id": self.sid, "uuid": f"e{self.n}-{len(self.lines)}"})
        ev({"type": "message_start", "message": {"model": self.model, "id": f"msg_s{self.n}", "type": "message",
                                                 "role": "assistant", "content": []}})
        ev({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}})
        for i, chunk in enumerate(chunks):
            if i == held_from:
                self.mark("streaming")
            if i >= held_from:
                self.raw("### await $FAKE_CLAUDE_DIR/play")
                self.raw("### sleep 90")
            ev({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": chunk}})
        ev({"type": "content_block_stop", "index": 0})
        self.text("".join(chunks))


def hunk(old_start, lines):
    old = sum(1 for l in lines if not l.startswith("+"))
    new = sum(1 for l in lines if not l.startswith("-"))
    return {"oldStart": old_start, "oldLines": old, "newStart": old_start, "newLines": new, "lines": lines}


def words(text, size=3):
    """`text` in chunks of a few words, as a model streams it."""
    tokens = re.findall(r"[ \t]*\S+[ \t]*|\n+", text)
    return ["".join(tokens[i:i + size]) for i in range(0, len(tokens), size)]


def lumen_main(cwd):
    c = Claude(cwd, "6b1f0c3e-2d4a-4e8b-9f17-3c5a7e9d1b20")
    c.prompt("The public API's rate limit is a flat 120/min. Make it per API key and return the standard headers.")
    c.thinking("Find where the limit is enforced, then where keys are resolved. "
               "A token bucket per key fits the existing `burst` setting.")
    c.text("I'll find where the limit is enforced first.")
    c.tool("Grep", {"pattern": "publicRequestsPerMinute", "path": "src"},
           "src/api/limits.ts:2:  publicRequestsPerMinute: 120,\nsrc/api/middleware.ts:14:  if (count > limits.publicRequestsPerMinute) {")
    c.tool("Read", {"file_path": "src/api/middleware.ts"},
           "import { limits } from \"./limits\";\n\nconst counts = new Map<string, number>();\n\n"
           "export function rateLimit(req: Request) {\n  const ip = req.headers.get(\"x-forwarded-for\") ?? \"local\";\n"
           "  const count = (counts.get(ip) ?? 0) + 1;\n  counts.set(ip, count);\n"
           "  if (count > limits.publicRequestsPerMinute) {\n    return new Response(\"Too many requests\", { status: 429 });\n  }\n}")
    c.todos([("Key the limiter by API key", "Keying the limiter by API key", "completed"),
             ("Replace the counter with a token bucket", "Replacing the counter with a token bucket", "completed"),
             ("Send RateLimit headers", "Sending RateLimit headers", "completed"),
             ("Test bursts and refills", "Testing bursts and refills", "completed")])
    c.edit("src/api/middleware.ts",
           "const counts = new Map<string, number>();",
           "const buckets = new Map<string, TokenBucket>();",
           [hunk(1, [" import { limits } from \"./limits\";", "+import { TokenBucket } from \"./bucket\";", " ",
                     "-const counts = new Map<string, number>();", "+const buckets = new Map<string, TokenBucket>();"]),
            hunk(6, ["-  const ip = req.headers.get(\"x-forwarded-for\") ?? \"local\";",
                     "-  const count = (counts.get(ip) ?? 0) + 1;",
                     "-  counts.set(ip, count);",
                     "-  if (count > limits.publicRequestsPerMinute) {",
                     "-    return new Response(\"Too many requests\", { status: 429 });",
                     "+  const key = req.headers.get(\"x-api-key\") ?? clientAddress(req);",
                     "+  const bucket = buckets.get(key) ?? bucketFor(key);",
                     "+  const headers = rateLimitHeaders(bucket);",
                     "+  if (!bucket.take()) {",
                     "+    return new Response(\"Too many requests\", { status: 429, headers });",
                     "   }"])])
    c.tool("Bash", {"command": "npm test -- api", "description": "Run the API tests"},
           " RUN  v3.2.4 ~/code/lumen\n\n ✓ src/api/bucket.test.ts (6 tests) 4ms\n ✓ src/api/middleware.test.ts (9 tests) 11ms\n\n"
           " Test Files  2 passed (2)\n      Tests  15 passed (15)\n   Duration  412ms")
    c.text("Rate limiting is now **per API key**, with a token bucket instead of a fixed counter.\n\n"
           "| Setting | Value |\n|---|---|\n| Refill | 120 tokens / minute |\n| Burst | 20 |\n| Unkeyed clients | by address |\n\n"
           "Every response carries the standard headers:\n\n```http\nRateLimit-Limit: 120\nRateLimit-Remaining: 97\nRateLimit-Reset: 23\n```\n\n"
           "All 15 API tests pass, including a new one for a burst followed by a refill.")
    c.usage(0.41, 0.23, 2 * HOUR + 18 * MIN, 4 * DAY + 6 * HOUR)
    c.end()
    c.mark("turn-1")
    c.prompt("Document the headers in the API reference.")
    c.tool("Read", {"file_path": "docs/api.md"}, "# API\n\n## Authentication\n\nSend your key in `x-api-key`.\n")
    c.edit("docs/api.md", "## Authentication", "## Rate limits\n\n...\n\n## Authentication",
           [hunk(1, [" # API", " ", "+## Rate limits", "+",
                     "+Each key may make 120 requests a minute, with bursts of up to 20.",
                     "+Responses say where you stand:", "+",
                     "+- `RateLimit-Limit`: requests per minute",
                     "+- `RateLimit-Remaining`: what is left now",
                     "+- `RateLimit-Reset`: seconds until the bucket is full", "+",
                     " ## Authentication"])])
    c.text("Added a **Rate limits** section above Authentication in `docs/api.md`, describing the three headers.")
    c.usage(0.44, 0.24, 2 * HOUR + 18 * MIN, 4 * DAY + 6 * HOUR)
    c.end()
    c.mark("turn-2")
    c.raw("### exit 0")
    return c


PASSKEY_REPLY = """Here's the plan for passkey sign-in, then I'll wire it up.

## How it fits

The password form stays as it is. A **Sign in with a passkey** button goes above it and runs the WebAuthn ceremony:

1. `POST /api/passkey/options` returns a challenge bound to the session
2. The browser asks the authenticator with `navigator.credentials.get()`
3. `POST /api/passkey/verify` checks the assertion against the stored public key

```ts
export async function signInWithPasskey(): Promise<Session> {
  const options = await post("/api/passkey/options");
  const credential = await navigator.credentials.get({ publicKey: options });
  return post("/api/passkey/verify", serialize(credential));
}
```

## Why CI fails

The failing check is `e2e/sign-in.spec.ts`: it waits for the password field by its placeholder, which the new layout moved into a label. I'll switch the selector to the field's role and name, which survives layout changes.

## Next

- Store credentials in a `passkeys` table keyed by user, with the counter
- Reject an assertion whose counter didn't increase
- Fall back to the password form when the browser has no passkey support

Starting with the table and the options endpoint now. The migration adds `passkeys(id, user_id, public_key, counter, created_at)` with an index on `user_id`, and the options endpoint reuses the session store for the challenge so it expires with the session.
"""


def lumen_passkey(cwd):
    c = Claude(cwd, "1c9e4a7b-5f20-4d3c-8e61-9a2b7d4f0c58")
    c.prompt("Finish passkey sign-in on this branch and get CI green again.")
    c.text("Let me look at the stub and the failing check.")
    c.tool("Read", {"file_path": "src/auth/passkey.ts"},
           "// Passkey sign-in: WebAuthn assertion against the stored key.\nexport async function signInWithPasskey(): Promise<void> {}")
    c.tool("Bash", {"command": "gh pr checks 214", "description": "Show the PR's checks"},
           "build        pass   1m12s\nunit         pass   48s\ne2e          fail   3m05s\nlint         pass   21s")
    c.todos([("Read the failing e2e check", "Reading the failing e2e check", "completed"),
             ("Plan the WebAuthn flow", "Planning the WebAuthn flow", "in_progress"),
             ("Add the passkeys table", "Adding the passkeys table", "pending"),
             ("Fix the sign-in selector", "Fixing the sign-in selector", "pending")])
    chunks = words(PASSKEY_REPLY)
    c.stream(chunks, held_from=len(chunks) * 2 // 5)
    c.end()
    c.raw("### eof")
    return c


def ferrite_main(cwd):
    c = Claude(cwd, "4e7a2c91-0b3d-4f58-a6e2-7d1c9b3f5a04")
    c.prompt("Profile the release build on the linux-kernel corpus and find the hot spots.")
    c.text("Building in release mode first.")
    c.tool("Bash", {"command": "cargo build --release", "description": "Build the release binary"},
           "   Compiling ferrite v0.9.2\n    Finished `release` profile [optimized] target(s) in 18.42s")
    c.tool("Bash", {"command": "hyperfine 'target/release/fe TODO ~/corpus/linux'", "description": "Time a search"},
           "Benchmark 1: target/release/fe TODO ~/corpus/linux\n  Time (mean ± σ):     1.284 s ±  0.031 s\n  Range (min … max):   1.241 s …  1.339 s    10 runs")
    c.end(error='API Error: 529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}')
    c.mark("turn-1")
    c.raw("### exit 0")
    return c


def ferrite_utf8(cwd):
    c = Claude(cwd, "8d2b6f40-3a1e-4c97-b5d8-0e4f2a6c9b13")
    c.prompt("Files with non-UTF-8 names make ferrite panic (issue #87). Fix it and add a test.")
    c.tool("Grep", {"pattern": "to_str\\(\\)\\.unwrap", "path": "src"},
           "src/walk.rs:6:        .filter(|e| e.path().to_str().unwrap().contains(pattern))")
    c.text("`to_str()` returns `None` for a name that isn't UTF-8, and the `unwrap` panics. "
           "Comparing a lossy conversion keeps those files searchable instead of dropping them.")
    c.todos([("Reproduce the panic", "Reproducing the panic", "completed"),
             ("Compare names lossily", "Comparing names lossily", "completed"),
             ("Add a regression test", "Adding a regression test", "completed"),
             ("Run the suite", "Running the suite", "completed")])
    c.edit("src/walk.rs", ".filter(|e| e.path().to_str().unwrap().contains(pattern))",
           ".filter(|e| e.path().to_string_lossy().contains(pattern))",
           [hunk(1, [" use std::path::{Path, PathBuf};", " ",
                     "+/// Every path under `root` whose name contains `pattern`. Names that",
                     "+/// aren't UTF-8 are compared lossily, so they are found, not skipped.",
                     " pub fn search(root: &Path, pattern: &str) -> Vec<PathBuf> {",
                     "     ignore::Walk::new(root)",
                     "         .filter_map(Result::ok)",
                     "-        .filter(|e| e.path().to_str().unwrap().contains(pattern))",
                     "+        .filter(|e| e.path().to_string_lossy().contains(pattern))",
                     "         .map(|e| e.into_path())"])])
    c.tool("Write", {"file_path": "tests/non_utf8.rs", "content": "#[test]\nfn finds_files_with_non_utf8_names() { … }\n"},
           "File created successfully at: tests/non_utf8.rs",
           result={"type": "create", "filePath": "tests/non_utf8.rs", "structuredPatch": []})
    c.tool("Bash", {"command": "cargo test", "description": "Run the tests"},
           "running 14 tests\n..............\ntest result: ok. 14 passed; 0 failed\n\nrunning 1 test\n"
           "test finds_files_with_non_utf8_names ... ok\n\ntest result: ok. 1 passed; 0 failed")
    c.text("Fixed. `search` compares `to_string_lossy()` instead of unwrapping `to_str()`:\n\n"
           "```rust\n.filter(|e| e.path().to_string_lossy().contains(pattern))\n```\n\n"
           "- A name like `caf\\xe9-notes.txt` is now **found** rather than crashing the walk\n"
           "- `tests/non_utf8.rs` creates such a file and checks it is listed\n\n"
           "All 15 tests pass. The PR description can reference #87.")
    c.end()
    c.mark("turn-1")
    c.raw("### exit 0")
    return c


def ferrite_mmap(cwd):
    c = Claude(cwd, "2a5c8e13-7f4b-4d09-9c36-b1e0d7a4f285")
    c.prompt("Would memory-mapping large files speed up content search?")
    c.text("Probably, for files over a few hundred KB. Reading them into a buffer costs a copy, "
           "while `memmap2` lets the matcher scan the page cache directly. For small files the "
           "mapping's setup costs more than it saves, so I'd switch at **256 KB**. "
           "I'll benchmark both once the JSON output lands.")
    c.end()
    c.mark("turn-1")
    c.raw("### exit 0")
    return c


QUESTIONS = {"questions": [
    {"question": "Which shape should --json print?", "header": "Shape", "multiSelect": False, "options": [
        {"label": "One object per line", "description": "NDJSON, streams as results arrive"},
        {"label": "One array", "description": "Valid JSON, printed once the search ends"}]},
    {"question": "Which fields should each match carry?", "header": "Fields", "multiSelect": True, "options": [
        {"label": "path", "description": "Relative to the search root"},
        {"label": "line", "description": "1-based line number"},
        {"label": "column", "description": "Byte offset in the line"},
        {"label": "text", "description": "The matching line"}]},
    {"question": "Should paths that aren't UTF-8 be included?", "header": "Encoding", "multiSelect": False, "options": [
        {"label": "As bytes", "description": "Base64 in a path_bytes field"},
        {"label": "Lossily", "description": "Replacement characters in path"}]},
]}


def ferrite_json():
    """An agy turn that reads a file, then asks QUESTIONS as a form and
    waits for the answers."""
    sid = "5f0d3b82-9e6a-4c1f-8a27-d4b9e1c6f730"
    template = ROOT / "crates/chasm-agy/scenarios/unsupported-request.ndjson"
    s = Ndjson(template)
    # The handshake, which the scenario's own session ID stands in for.
    for i in range(4):
        s.add(sub(s.t(i), "5c1f0e2a-7b44-4d0e-9a51-3f2d8c6b1e07", sid))
    prompt = "Add a --json flag that prints matches as JSON for editor integrations."

    def update(**u):
        return {"dir": "out", "msg": {"jsonrpc": "2.0", "method": "session/update",
                                      "params": {"sessionId": sid, "update": u}}}

    s.add({"dir": "in", "msg": {"jsonrpc": "2.0", "id": 3, "method": "session/prompt", "params": {
        "sessionId": sid, "prompt": [{"type": "text", "text": prompt}]}}})
    read = {"Path": "src/main.rs"}
    call = {"name": "view_file", "args": read, "kind": "read", "title": "File main.rs", "rawInput": read}
    output = FERRITE_FILES["src/main.rs"]
    s.add(update(sessionUpdate="tool_call", toolCallId="c1", status="in_progress", **call))
    s.add(update(sessionUpdate="tool_call_update", toolCallId="c1", status="completed", **call,
                 rawOutput={"output": output},
                 content=[{"type": "content", "content": {"type": "text", "text": output}}]))
    s.add(update(sessionUpdate="agent_message_chunk", content={"type": "text", "text":
                 "A few choices shape the format, and editors will depend on it, so I'd rather ask first."}))
    questions = [{"is_multi_select": q["multiSelect"], "options": [o["label"] for o in q["options"]],
                  "question": q["question"]} for q in QUESTIONS["questions"]]
    ask = {"name": "ask_question", "args": {"questions": questions}, "kind": "other",
           "title": "Run ask_question", "rawInput": {"questions": questions}}
    s.add(update(sessionUpdate="tool_call", toolCallId="c2", status="in_progress", **ask))
    s.add(update(sessionUpdate="tool_call_update", toolCallId="c2", status="pending", **ask))
    props = {}
    for n, q in enumerate(questions, 1):
        choices = [{"const": str(i), "title": o} for i, o in enumerate(q["options"], 1)]
        props[f"q{n}"] = ({"type": "array", "title": q["question"], "items": {"anyOf": choices}}
                          if q["is_multi_select"] else
                          {"type": "string", "title": q["question"], "oneOf": choices})
        props[f"q{n}_other"] = {"type": "string", "title": "Other",
                                "description": "Optional free-form answer to: " + q["question"]}
    s.add({"dir": "out", "msg": {"jsonrpc": "2.0", "id": "1", "method": "elicitation/create", "params": {
        "sessionId": sid, "toolCallId": "c2", "mode": "form",
        "message": f"The agent has {len(questions)} questions.",
        "requestedSchema": {"type": "object", "properties": props}}}})
    # Once answered, the turn goes on to its end.
    s.add({"dir": "in", "msg": {"jsonrpc": "2.0", "id": "1", "result": {}}})
    s.add(update(sessionUpdate="tool_call_update", toolCallId="c2", status="completed", **ask))
    s.add(update(sessionUpdate="agent_message_chunk", content={"type": "text", "text": "Thanks, I'll start there."}))
    s.add({"dir": "out", "msg": {"jsonrpc": "2.0", "id": 3, "result": {"stopReason": "end_turn"}}})
    return s


class Ndjson:
    """A fake-codex or fake-pi script: steps in the recordings' format."""

    def __init__(self, template):
        self.template = [json.loads(l) for l in open(template)]
        self.steps = []

    def t(self, i):
        return json.loads(json.dumps(self.template[i]))

    def add(self, step):
        self.steps.append(step)

    def text(self):
        return "".join(json.dumps(s, ensure_ascii=False) + "\n" for s in self.steps)


def sub(obj, old, new):
    """`obj` with every string equal to or containing `old` rewritten."""
    if isinstance(obj, dict):
        return {k: sub(v, old, new) for k, v in obj.items()}
    if isinstance(obj, list):
        return [sub(v, old, new) for v in obj]
    if isinstance(obj, str):
        return obj.replace(old, new)
    return obj


def codex(cwd, prompt, intro, command, output, final, approve):
    """A Codex turn that runs `command`: waiting for its approval if
    `approve`, else run and answered with `final`, then exits."""
    s = Ndjson(ROOT / "crates/chasm-codex/fixtures/tool-approval.ndjson")
    fix_prompt = s.template[13]["msg"]["params"]["input"][0]["text"]
    # Each session its own thread, the same in every fixture.
    thread = str(uuid.uuid5(uuid.NAMESPACE_URL, f"codex:{cwd.name}"))
    msg = lambda i: sub(sub(sub(s.t(i), "/home/u/.codex", str(HOME / ".codex")),
                            "01a24def-bd19-7ba1-b239-cfdfe316bbf7", thread), fix_prompt, prompt)

    def at_cwd(step):
        return json.loads(json.dumps(step).replace('"/w"', json.dumps(str(cwd))))

    for i in range(0, 20):
        if i == 14:
            continue
        s.add(at_cwd(msg(i)))

    def message(start, completed, text):
        st = msg(start)
        item = st["msg"]["params"]["item"]["id"]
        s.add(st)
        tmpl = msg(start + 1)
        for chunk in words(text, 4):
            d = json.loads(json.dumps(tmpl))
            d["msg"]["params"]["delta"] = chunk
            d["msg"]["params"]["itemId"] = item
            s.add(d)
        done = msg(completed)
        done["msg"]["params"]["item"]["text"] = text
        s.add(done)

    message(20, 34, intro)
    s.add(msg(36))
    shell = f"/bin/zsh -lc '{command}'"
    old_cmd = "/bin/zsh -lc 'touch b.txt'"
    fix = lambda step: at_cwd(sub(sub(step, old_cmd, shell), "touch b.txt", command))
    if approve:
        s.add(fix(msg(38)))
        s.add(fix(msg(39)))
        req = fix(msg(40))
        req["msg"]["params"]["reason"] = "Running the tests needs network access to fetch the test browsers. Allow it?"
        req["msg"]["params"]["proposedExecpolicyAmendment"] = command.split()
        req["msg"]["params"]["availableDecisions"] = [
            "accept", {"acceptWithExecpolicyAmendment": {"execpolicy_amendment": command.split()}}, "cancel"]
        s.add(req)
        # The active chat polls MCP status independently of the approval.
        s.add({"dir": "in", "msg": {"id": req["msg"]["id"], "result": {}},
               "respond": {"mcpServerStatus/list": {"data": []}}})
        s.add(msg(42))
        s.add({"do": "exit", "code": 0})
        return s
    s.add(fix(msg(39)))
    done = fix(msg(44))
    done["msg"]["params"]["item"]["aggregatedOutput"] = output
    s.add(done)
    s.add(msg(45))
    message(46, 49, final)
    s.add(msg(50))
    s.add(msg(51))
    s.add(msg(52))
    end = msg(53)
    end["msg"]["params"]["turn"]["items"][0]["text"] = final
    s.add(end)
    s.add({"do": "exit", "code": 0})
    return s


def pi(cwd, title, prompt, tools, final):
    """A Pi turn running `tools` ((command, output) pairs) and answering
    `final`, then exiting."""
    s = Ndjson(ROOT / "crates/chasm-pi/fixtures/tool-run.ndjson")
    fix_prompt = s.template[8]["msg"]["message"]
    session = str(uuid.uuid5(uuid.NAMESPACE_URL, f"pi:{cwd.name}"))
    msg = lambda i: sub(sub(sub(s.t(i), "01a24d53-b347-76dd-9ac4-331793abb505", session),
                            "/home/user", str(HOME)), fix_prompt, prompt)
    for i in range(0, 8):
        m = msg(i)
        if i in (5, 7):
            m["msg"]["title"] = title
        s.add(m)
    for i in range(8, 18):
        s.add(msg(i))
    for k, (command, output) in enumerate(tools):
        call = s.template[20]["msg"]["assistantMessageEvent"]["id"]
        new = f"call_demo{k}"
        step = lambda i: sub(sub(sub(msg(i), call, new), "cat a.txt", command), "hello\n", output)
        if k:
            s.add(msg(41))
        s.add(step(19))
        s.add(step(20))
        delta = step(21)
        delta["msg"]["assistantMessageEvent"]["delta"] = json.dumps({"command": command, "timeout": None})
        s.add(delta)
        for i in range(32, 41):
            if i in (35, 36):
                continue
            s.add(step(i))
    s.add(msg(41))
    s.add(msg(42))
    s.add(msg(43))
    tmpl = msg(44)
    for chunk in words(final, 4):
        d = json.loads(json.dumps(tmpl))
        d["msg"]["assistantMessageEvent"]["delta"] = chunk
        s.add(d)
    old = s.template[52]["msg"]["assistantMessageEvent"]["content"]
    for i in (52, 53, 54, 55, 56):
        s.add(sub(msg(i), old, final))
    s.add({"do": "exit", "code": 0})
    return s


# --- History -----------------------------------------------------------

# Past sessions for History and ⌘K: harness, days ago, worktree, prompt,
# reply.
PAST = [
    ("claude", 0.3, "lumen", "Why does the invoice PDF render the logo twice?",
     "The template includes the header partial and the layout adds it again. I removed the include from `invoice.hbs`."),
    ("codex", 0.8, "invoice-rounding", "write a failing test for the rounding bug",
     "Added `invoice.test.ts`: three seats at 19.99 with 20% tax should total 71.96 and currently give 71.964."),
    ("pi", 1.2, "upgrade-vite", "Upgrade Vite and fix whatever breaks",
     "Vite 7.2 needed `resolve.conditions` for the auth package; the build and tests pass."),
    ("claude", 2.0, "passkey-login", "Sketch how passkeys would fit next to passwords",
     "A passkey button above the password form, a `passkeys` table, and two endpoints for the WebAuthn ceremony."),
    ("claude", 3.5, "ferrite", "Add shell completions for zsh and fish",
     "`fe completions zsh|fish|bash` prints the script, generated by `clap_complete`."),
    ("codex", 4.0, "json-output", "survey how ripgrep and fd shape their JSON output",
     "ripgrep prints one object per event (begin, match, end); fd has no JSON mode. NDJSON per match suits editors best."),
    ("pi", 5.5, "quickstart", "Rewrite the quickstart for someone who has never used a terminal",
     "Each step now says what to type and what you should see, with a screenshot placeholder after the sign-in."),
    ("claude", 8.0, "handbook", "Set up link checking in CI",
     "A `lint:links` job builds the site and runs lychee on `dist`, failing on broken internal links."),
    ("claude", 12.0, "ferrite", "Why is the walk slower inside git repositories?",
     "Parsing nested `.gitignore` files: each directory re-reads its parents'. Caching the parsed matchers per directory halves the time."),
    ("codex", 17.0, "lumen", "migrate the date formatting to Intl",
     "Replaced `moment` with `Intl.DateTimeFormat` in 14 places; the bundle is 64 KB smaller."),
    ("pi", 24.0, "handbook", "Draft a style guide for the docs",
     "Sentence-case headings, second person, one idea per paragraph, and code samples that run as written."),
    ("claude", 33.0, "lumen", "Plan the billing page redesign",
     "Three sections: current plan, usage this month, and invoices, with the plan change as a side sheet."),
]


def history(paths):
    for n, (harness, days, where, prompt, reply) in enumerate(PAST, 1):
        cwd = str(paths[where])
        sid = f"7d3c{n:04x}-5a1e-4b2f-9c6d-{n:012x}"
        at = NOW - int(days * DAY)
        if harness == "claude":
            slug = cwd.replace("/", "-").replace(".", "-")
            lines = [
                {"type": "user", "sessionId": sid, "uuid": f"{sid}-1", "cwd": cwd, "timestamp": iso(at),
                 "message": {"role": "user", "content": prompt}},
                {"type": "assistant", "sessionId": sid, "uuid": f"{sid}-2", "cwd": cwd,
                 "timestamp": iso(at + 2 * MIN), "message": {"role": "assistant", "content": reply}},
            ]
            path = HOME / ".claude/projects" / slug / f"{sid}.jsonl"
        elif harness == "pi":
            slug = cwd.replace("/", "-")
            stamp = iso(at).replace(":", "-")
            lines = [
                {"type": "session", "version": 3, "id": sid, "timestamp": iso(at), "cwd": cwd},
                {"type": "message", "timestamp": iso(at), "message": {"role": "user", "content": [{"type": "text", "text": prompt}]}},
                {"type": "message", "timestamp": iso(at + 2 * MIN),
                 "message": {"role": "assistant", "content": [{"type": "text", "text": reply}]}},
            ]
            path = HOME / ".pi/agent/sessions" / f"-{slug}--" / f"{stamp}_{sid}.jsonl"
        else:
            day = time.strftime("%Y/%m/%d", time.gmtime(at // 1000))
            stamp = iso(at).rstrip("Z").replace(":", "-")
            lines = [
                {"timestamp": iso(at), "type": "session_meta", "payload": {"id": sid, "cwd": cwd}},
                {"timestamp": iso(at), "type": "response_item", "payload": {
                    "type": "message", "role": "user", "content": [{"type": "input_text", "text": prompt}]}},
                {"timestamp": iso(at + 2 * MIN), "type": "response_item", "payload": {
                    "type": "message", "role": "assistant", "content": [{"type": "output_text", "text": reply}]}},
            ]
            path = HOME / ".codex/sessions" / day / f"rollout-{stamp}-{sid}.jsonl"
        write(path, "".join(json.dumps(l) + "\n" for l in lines))
    (HOME / ".agy").mkdir(exist_ok=True)


# --- playing the sessions ------------------------------------------------

counters = {"claude": 0, "codex": 0, "pi": 0, "agy": 0}
DIRS = {name: FAKE / name for name in counters}


def session(cwd, harness, script, prompts):
    """Starts a session of `harness` in `cwd` playing `script`, sending
    `prompts` ((minutes before now, text) pairs), and returns its ID and
    its fake's process number."""
    fake = harness
    n = counters[fake]
    counters[fake] += 1
    write(DIRS[fake] / f"script-{n}", script)
    args = ["act", "new-session", "--cwd", cwd, "--harness", harness]
    answer = json.loads(chasm(*args))
    sid = find_session(answer)
    for k, (ago, text) in enumerate(prompts, 1):
        set_clock(NOW - ago)
        # Another session's script may have left a marker of that name.
        (DIRS[fake] / f"turn-{k}").unlink(missing_ok=True)
        chasm("act", "send", sid, text)
        if fake == "claude" and k < len(prompts):
            wait_for(DIRS[fake] / f"turn-{k}", f"turn {k} in {cwd}")
    return sid, n


def wait_blocked(sid, what, timeout=30):
    """Waits until session `sid` waits on the user."""
    end = time.time() + timeout
    while '"reason"' not in chasm("peek", sid):
        if time.time() > end:
            sys.exit(f"demo_showcase: {what} isn't waiting")
        time.sleep(0.1)


def profiles():
    """Adds a Personal profile owning ~/code, shown on startup, and an
    empty Work profile, so the sidebar shows its profile button. Every
    harness directory exists, as a configured profile needs."""
    for d in (".claude", ".codex", ".pi/agent", "work/.claude", "work/.codex", "work/.pi"):
        (HOME / d).mkdir(parents=True, exist_ok=True)
    config = HOME / ".config/chasm/config.yaml"
    config.write_text(config.read_text() + (
        "profiles:\n"
        "  personal:\n    roots: [~/code]\n    default: true\n"
        "  work:\n    roots: [~/work]\n    claude_dir: ~/work/.claude\n"
        "    codex_dir: ~/work/.codex\n    pi_dir: ~/work/.pi\n"))


def accounts():
    """Signs the Personal profile in to Claude and Codex as an invented
    account, which the usage meters' tooltips name."""
    email = "sam.rivera@example.com"
    claude = HOME / ".claude.json"
    config = json.loads(claude.read_text()) if claude.exists() else {}
    config["oauthAccount"] = {"accountUuid": "demo", "emailAddress": email, "planDisplayName": "Max"}
    claude.write_text(json.dumps(config))
    b64 = lambda v: base64.urlsafe_b64encode(json.dumps(v).encode()).decode().rstrip("=")
    claims = {"email": email, "https://api.openai.com/auth": {"chatgpt_plan_type": "plus"}}
    token = f"{b64({'alg': 'none'})}.{b64(claims)}.demo"
    (HOME / ".codex/auth.json").write_text(json.dumps(
        {"auth_mode": "chatgpt", "tokens": {"id_token": token, "access_token": "demo", "refresh_token": "demo"}}))


def main():
    for d in DIRS.values():
        d.mkdir(parents=True, exist_ok=True)
    set_clock(NOW - 90 * DAY)
    home_config(HOME, SHELL)
    profiles()
    accounts()
    terminals()
    lumen, ferrite, handbook, w = repositories()
    fake_gh()
    paths = {"lumen": lumen, "ferrite": ferrite, "handbook": handbook,
             **{p.name: p for p in w.values()}}
    history(paths)
    for name, fake in (("claude", "fake-claude"), ("codex", "fake-codex"), ("pi", "fake-pi"),
                       ("agy", "fake-agy")):
        var = f"FAKE_{name.upper()}_DIR"
        write(Path(os.environ[f"CHASM_{name.upper()}_BIN"]),
              f"#!/bin/sh\n{var}='{DIRS[name]}' exec '{BIN / fake}' \"$@\"\n", 0o755)

    set_clock(NOW - 7 * DAY)
    chasm("start")
    for repo in (lumen, ferrite, handbook):
        chasm("project", "add", repo)

    sessions = {}
    # Over: recorded runs, oldest first.
    sid, n = session(w["quickstart"], "pi", pi(
        w["quickstart"], "quickstart", "Check the quickstart against the CLI's current flags",
        [("fern new --help", "Usage: fern new [OPTIONS] <NAME>\n\nOptions:\n  --template <T>  starter|blog|docs\n  -h, --help\n")],
        "The quickstart matches the CLI, except step 3 should mention `--template docs`, which is what most readers want. "
        "I updated it and the page builds.").text(), [(6 * DAY, "Check the quickstart against the CLI's current flags")])
    wait_exit(DIRS["pi"], n, "the quickstart session")
    sid, n = session(w["mmap"], "claude", ferrite_mmap(w["mmap"]).script(),
                     [(2 * DAY, "Would memory-mapping large files speed up content search?")])
    wait_exit(DIRS["claude"], n, "the mmap session")
    sessions["snoozed"] = sid
    sid, n = session(w["vite"], "pi", pi(
        w["vite"], "upgrade-vite", "Upgrade Vite to 7.2 and make sure the build still works",
        [("npm install vite@^7.2.4", "added 3 packages, changed 11 packages in 4s\n"),
         ("npm run build", "vite v7.2.4 building for production...\n✓ 412 modules transformed.\ndist/index.html  0.62 kB\n"
          "dist/assets/index-4f2a9c.js  186.40 kB │ gzip: 59.12 kB\n✓ built in 2.31s\n")],
        "Upgraded to **Vite 7.2.4**. The build passes with no config changes and the bundle is 3 KB smaller.").text(),
        [(DAY + 3 * HOUR, "Upgrade Vite to 7.2 and make sure the build still works")])
    wait_exit(DIRS["pi"], n, "the vite session")
    sid, n = session(handbook, "codex", codex(
        handbook, "Find and fix the broken links in the docs", "I'll build the site and run the link checker.",
        "npm run lint:links", "🔍 128 Total ✅ 125 OK 🚫 3 Errors\n[404] /guides/deploy/ | src/content/docs/index.mdx\n",
        "Fixed 3 broken links:\n\n- `/guides/deploy/` → `/deploy/` (the page moved)\n- two anchors in `quickstart.mdx` "
        "that changed with the headings\n\n`npm run lint:links` now reports 128 OK.", approve=False).text(),
        [(4 * HOUR, "Find and fix the broken links in the docs")])
    wait_exit(DIRS["codex"], n, "the handbook session")
    sid, n = session(lumen, "claude", lumen_main(lumen).script(),
                     [(3 * HOUR, "The public API's rate limit is a flat 120/min. Make it per API key and return the standard headers."),
                      (2 * HOUR + 40 * MIN, "Document the headers in the API reference.")])
    wait_exit(DIRS["claude"], n, "the lumen session")
    sessions["rewind"] = sid
    sid, n = session(ferrite, "claude", ferrite_main(ferrite).script(),
                     [(55 * MIN, "Profile the release build on the linux-kernel corpus and find the hot spots.")])
    wait_exit(DIRS["claude"], n, "the ferrite session")
    sessions["failed"] = sid
    sid, n = session(w["utf8"], "claude", ferrite_utf8(w["utf8"]).script(),
                     [(25 * MIN, "Files with non-UTF-8 names make ferrite panic (issue #87). Fix it and add a test.")])
    wait_exit(DIRS["claude"], n, "the utf8 session")
    sessions["diff"] = sid

    # Live: waiting on the user, or working.
    sid, n = session(w["json"], "agy", ferrite_json().text(),
                     [(9 * MIN, "Add a --json flag that prints matches as JSON for editor integrations.")])
    wait_blocked(sid, "the question")
    sessions["question"] = sid
    sid, n = session(w["invoice"], "codex", codex(
        w["invoice"], "Invoice totals are off by a cent sometimes. Round to whole cents and add tests.",
        "I'll round each line and the total to whole cents, then run the billing tests.",
        "npm test -- billing", "", "", approve=True).text(),
        [(4 * MIN, "Invoice totals are off by a cent sometimes. Round to whole cents and add tests.")])
    wait_blocked(sid, "the approval")
    sessions["approval"] = sid
    sid, n = session(w["passkey"], "claude", lumen_passkey(w["passkey"]).script(),
                     [(2 * MIN, "Finish passkey sign-in on this branch and get CI green again.")])
    wait_for(DIRS["claude"] / "streaming", "the streaming reply")
    sessions["stream"] = sid

    set_clock(NOW - MIN)
    chasm("act", "snooze", sessions["snoozed"], "--until-needed")
    chasm("act", "create-shell", w["utf8"])
    chasm("act", "create-shell", w["passkey"])
    time.sleep(1)
    set_clock(NOW)

    env = [f"channel={os.environ['CHASM_CHANNEL']}", "scenario=showcase"]
    env += [f"session_{k}={v}" for k, v in sessions.items()]
    env += [f"worktree_{k}={v}" for k, v in w.items()]
    env += [f"repo_{p.name}={p}" for p in (lumen, ferrite, handbook)]
    if CLOCK_MODE == "live":
        CLOCK.unlink()
    ready = FIXTURE / "demo.env.tmp"
    write(ready, "\n".join(env) + "\n")
    ready.replace(FIXTURE / "demo.env")


if __name__ == "__main__":
    main()
