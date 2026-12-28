#!/usr/bin/python3 -I
"""The demos' gh, for pull request review threads.

It is DIR/fake/review/gh.py, with DIR/bin/gh a link to it. It answers the three
queries chasmd has about a pull request by its number (its head, a page of its
review threads, and more comments of one thread) from data.json beside it.
Every other query goes to the scenario's own stand-in, DIR/bin/gh-tables.

`gh.py demo ...` turns the cases below on and off (`demo-app trigger review`
runs it). A case that is on is a file in DIR/fake/review/on.
"""
import json, os, re, subprocess, sys, time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
ON = HERE / "on"
TOUCHED = HERE / "touched.json"

# The pull requests' repository's host while `enterprise` is on.
ENTERPRISE = "github.fernhill.example"

THREAD_CASES = {
    "resolve": "someone resolves the thread on GitHub",
    "outdate": "the thread's lines have changed in the pull request; one on several lines keeps its line numbers, as some do",
    "reply": "someone else replies; again for one more",
    "own-reply": "the user replies on GitHub; again for one more",
}
CASES = {
    "thread": "a new thread, by Codex (number 8)",
    "long": "a thread of nine comments with code, a table, links, a picture and folded details (9)",
    "orders": "a thread that tries to give the agent orders, also where nobody sees them (10)",
    "bot-review": "a review by CodeRabbit with 14 threads (201 to 214)",
    "many": "143 threads in all, one of them with 131 comments (11)",
    "push": "the branch as it is here is pushed; threads on lines it changed are outdated",
    "foreign-push": "someone else pushes a commit that isn't here",
    "merged": "the pull request is merged",
    "closed": "the pull request is closed",
    "second": "it is closed, and a second one from the same branch is open (#227; its threads are 301 to 303)",
    "other": "a pull request whose branch isn't here yet (#229; its threads are 401 and 402)",
    "fork": "a pull request from someone's fork (#231; its threads are 501 to 503)",
    "renamed": "a pull request that renames docs/billing.md and changes it (#233; its threads are 601 to 604)",
    "enterprise": f"the repository is on GitHub Enterprise, {ENTERPRISE}",
    "slow": "answers about threads wait until this is undone",
    "too-much": "GitHub fails on more than 25 threads a page",
    "signed-out": "gh is signed out",
    "offline": "GitHub can't be reached",
    "no-access": "the repository can't be seen",
    "org-sign-in": "the organisation wants gh's account to sign in",
    "rate-limited": "GitHub's rate limit is used up, for 20 minutes more",
    "missing": "gh isn't installed",
}
# Those that change the pull request's updatedAt. Whether resolving does on
# GitHub isn't known, so it doesn't here.
UPDATES = {"reply", "own-reply", "thread", "long", "orders", "bot-review", "many", "push", "foreign-push", "merged", "closed",
           "second"}
# Those that need what only the showcase has.
SHOWCASE = {"push", "foreign-push", "bot-review", "second", "other", "fork", "renamed", "enterprise"}
TOTAL = 143
# The comments of a thread on one page, as chasmd asks for them.
COMMENTS = 50


# --- The pull requests

def git(repo, *args, check=False, text=None, env=None):
    done = subprocess.run(["git", "-C", str(repo), *args], capture_output=True, encoding="utf-8", errors="replace",
                          input=text, env={**os.environ, **(env or {})})
    if check and done.returncode:
        sys.exit(f"gh (demo): git {' '.join(args)}: {done.stderr.strip()}")
    return done.stdout if done.returncode == 0 else None


def hunks(repo, old, new, path, context=3):
    """The hunks of `path` between two commits: (old line, new line, [text])."""
    # Of a renamed file, `path` is the new name. Without the old one git shows
    # it as new.
    renames = (git(repo, "diff", "--find-renames", "--diff-filter=R", "--name-status", "-z", old, new) or "").split("\0")
    before = [a for _, a, b in zip(*[iter(renames)] * 3) if b == path]
    text = git(repo, "diff", "--no-ext-diff", "--find-renames", f"-U{context}", old, new, "--", *before, path) or ""
    found = []
    for line in text.split("\n"):
        if m := re.match(r"@@ -(\d+)(,\d+)? \+(\d+)(,\d+)? @@", line):
            # With no line on a side, git names the one before.
            a, b = (int(m[i]) + (m[i + 1] == ",0") for i in (1, 3))
            found.append((a, b, [line]))
        elif found and line[:1] in ("+", "-", " ", "\\"):
            found[-1][2].append(line)
    return found


def carried(changes, line):
    """Where `line` is after `changes`, hunks without context, or None if they
    changed it."""
    moved = line
    for old, _, text in changes:
        removed = sum(t[0] == "-" for t in text[1:])
        if old + removed <= line:
            moved += sum(t[0] == "+" for t in text[1:]) - removed
        elif old <= line:
            return None
    return moved


def when(ms):
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(ms / 1000))


class World:
    """The pull requests as GitHub has them now."""
    def __init__(self):
        self.data = json.loads((HERE / "data.json").read_text())
        self.on = {}
        # The host that gh is asked about.
        self.asked = "github.com"
        for f in ON.iterdir() if ON.is_dir() else ():
            try:
                self.on[f.name] = json.loads(f.read_text() or "{}")
            except (OSError, ValueError):
                self.on[f.name] = {}
        # When each pull request was last changed by what left no case behind:
        # one taken back, and a push from a checkout.
        self.touched = {}
        if TOUCHED.exists():
            self.touched = {int(n): at for n, at in json.loads(TOUCHED.read_text()).items()}

    def touch(self, numbers):
        now = self.now()
        self.touched.update((n, now) for n in numbers)
        TOUCHED.write_text(json.dumps(self.touched))

    def now(self):
        """The demo's time, later than what happened last."""
        try:
            now = int((ROOT / "clock").read_text())
        except (OSError, ValueError):
            now = int(time.time() * 1000)
        return max([now, *(v.get("at", 0) + 1000 for v in self.on.values()), *(at + 1000 for at in self.touched.values())])

    def repo(self, pull):
        """The repository on GitHub that has the pull request's branch, or
        where there is none, the one here."""
        name = self.source(pull)
        return ROOT / (self.data.get("remotes", {}).get(name) or self.data["repos"][name])

    @staticmethod
    def source(pull):
        """The repository its branch is in, which can be a fork."""
        return pull.get("fork") or pull["repo"]

    def pulls(self):
        """Those there are now: some come with a case, and stay, closed, once
        that is taken back, as none ever goes from GitHub."""
        return [p for p in self.data["pulls"] if p.get("case") in (None, *self.on) or p["number"] in self.touched]

    def host(self, repo):
        return ENTERPRISE if "enterprise" in self.on and repo == self.reviewed()["repo"] else "github.com"

    def head(self, pull):
        ref = f"refs/heads/{pull['branch']}"
        return ((git(self.repo(pull), "rev-parse", "-q", "--verify", f"{ref}^{{commit}}") or "").strip()
                or pull.get("head") or "0" * 40)

    def base(self, pull):
        return ((git(self.repo(pull), "rev-parse", "-q", "--verify", "refs/heads/main^{commit}") or "").strip()
                or pull.get("base") or "0" * 40)

    def pull_of(self, repo, number):
        return next((p for p in self.pulls() if p["repo"] == repo.lower() and p["number"] == number), None)

    def reviewed(self):
        """The one the cases are about."""
        return next(p for p in self.data["pulls"] if "threads" in p)

    def updated(self, pull):
        mine = [v.get("at", 0) for k, v in self.on.items() if k.split(".")[0] in UPDATES and self.changed(k) == pull["number"]]
        return max([pull["updated"], self.touched.get(pull["number"], 0), *mine])

    def changed(self, name):
        """The number of the pull request that the case `name` changes."""
        thread = re.search(r"\.(\d+)", name)
        of = next((p for p in self.data["pulls"] if thread and p.get("first", 0) <= int(thread[1]) < p.get("first", 0) + 100
                   and "case" in p), None)
        return (of or self.reviewed())["number"]

    def state(self, pull):
        if pull is self.reviewed():
            for case in ("merged", "closed"):
                if case in self.on:
                    return case.upper()
            if "second" in self.on:
                return "CLOSED"
        if pull.get("case") not in (None, *self.on):
            return "CLOSED"
        return pull["state"]

    def threads(self, pull):
        """The threads by number, each a plain record."""
        found = {i: t for i, t in enumerate(pull.get("threads", []), pull.get("first", 1))}
        if not found:
            return found
        main = pull is self.reviewed()
        for number, case in enumerate(("thread", "long", "orders"), 8):
            if main and case in self.on:
                found[number] = {**pull["extra"][case], "at": self.on[case].get("at", 0)}
        if main and "many" in self.on:
            places, n = pull["places"], 11
            while len(found) < TOTAL:
                place = places[(n - 11) % len(places)]
                found[n] = {**place, "by": ["maria-lind", "coderabbitai", "jonas-berg"][n % 3], "at": pull["created"] + n * 1000,
                            "body": f"Comment {n} of many: {MANY[n % len(MANY)]}"}
                if n == 11:
                    found[n]["replies"] = [{"by": ["jonas-berg", "maria-lind"][i % 2], "at": pull["created"] + n * 1000 + i,
                                            "body": f"Reply {i}."} for i in range(1, 131)]
                n += 1
        if main and "bot-review" in self.on:
            found.update((n, {**t, "at": self.on["bot-review"].get("at", 0)}) for n, t in enumerate(pull["extra"]["review"], 201))
        found = {n: {**t, "replies": [*t.get("replies", ())]} for n, t in found.items()}
        for name, value in sorted(self.on.items(), key=lambda i: i[1].get("at", 0)):
            case, *rest = name.split(".")
            thread = found.get(int(rest[0])) if rest else None
            if not thread:
                continue
            if case == "resolve":
                thread["resolved"] = True
            elif case == "outdate":
                thread["outdated"] = True
            elif case in ("reply", "own-reply"):
                own = case == "own-reply"
                first = "I checked: it does. The export needs the unrounded one." if rest[0] == "3" and rest[1] == "1" \
                    else "Any news on this one?" if rest[1] == "1" else f"And one more thing, number {rest[1]}."
                thread["replies"].append({"by": self.data["viewer"] if own else "maria-lind", "at": value.get("at", 0),
                                          "body": f"I'll take care of it. ({rest[1]})" if own else first})
        head = self.head(pull)
        for t in found.values():
            self.place(pull, t, head)
        return found

    def place(self, pull, t, head):
        """Sets where the thread is in the pull request now."""
        t["now"], t["from_now"] = t["line"], t.get("from") or t["line"]
        if t.get("file"):
            t["from_now"] = None
            return
        original = pull.get("head")
        if original and head not in (original, "0" * 40):
            if t["side"] == "RIGHT":
                changes = hunks(self.repo(pull), original, head, t["path"], 0)
                line, start = carried(changes, t["line"]), carried(changes, t.get("from") or t["line"])
                t["now"], t["from_now"] = (line, start) if line and start else (None, None)
            else:
                gone = [old + i for old, _, text in hunks(self.repo(pull), pull["base"], head, t["path"], 0)
                        for i in range(sum(x[0] == "-" for x in text[1:]))]
                if t["line"] not in gone:
                    t["now"] = t["from_now"] = None
            t["outdated"] = t.get("outdated") or t["now"] is None
        elif t.get("outdated") and not t.get("from"):
            t["now"] = t["from_now"] = None

    # As GitHub answers.

    def site(self, repo):
        return f"https://{self.host(repo)}/"

    def url(self, p):
        return f"{self.site(p['repo'])}{p['repo']}/pull/{p['number']}"

    def visible(self, repo):
        return repo in self.data["repos"] and "no-access" not in self.on and self.host(repo) == self.asked

    def pull(self, p):
        """A pull request looked up by its number."""
        owner, name = self.source(p).split("/")
        return {"number": p["number"], "title": p["title"], "state": self.state(p), "baseRefName": "main",
                "headRefName": p["branch"], "headRepository": {"name": name, "owner": {"login": owner}}}

    def page(self, p, size, start):
        """The pull request and `size` of its threads from number `start` on."""
        threads = list(self.threads(p).items())
        nodes = [self.thread(p, n, t) for n, t in threads[start:start + size]]
        return {"state": self.state(p), "updatedAt": when(self.updated(p)), "headRefOid": self.head(p),
                "baseRefOid": self.base(p), "reviewThreads": page_of(nodes, start + size, len(threads))}

    def thread(self, p, n, t):
        return {"id": f"PRRT_kwDOdemo{n:04}", "isResolved": t.get("resolved", False), "isOutdated": t.get("outdated", False),
                "subjectType": "FILE" if t.get("file") else "LINE", "path": t["path"],
                "first": {"nodes": [{"line": t["now"], "startLine": t["from_now"] if t.get("from") else None,
                                     "commit": {"oid": self.head(p)}}]},
                "originalLine": t["line"], "diffSide": t["side"],
                "startDiffSide": t["side"] if t.get("from") else None, "comments": self.comments(p, n, t, 0)}

    def comments(self, p, n, t, start):
        every = [t, *t["replies"]]
        nodes = []
        for i, c in enumerate(every[start:start + COMMENTS], start):
            # A deleted account has no author.
            author = c["by"] and {"login": c["by"], "__typename": "Bot" if c["by"] in self.data["bots"] else "User"}
            nodes.append({"id": f"PRRC_kwDOdemo{n:04}_{i:04}", "author": author, "body": c["body"],
                          "createdAt": when(c["at"]), "url": f"{self.url(p)}#discussion_r{2190000000 + n * 1000 + i}",
                          "diffHunk": t.get("hunk", ""), "isMinimized": c.get("minimized", False),
                          "viewerDidAuthor": c["by"] == self.data["viewer"]})
        return page_of(nodes, start + COMMENTS, len(every))

    def numbered(self, repo, number, args):
        """The answer about pull request `number`, by the fields asked of it."""
        path = ["repository"]
        if not self.visible(repo):
            return refused({"repository": None}, path, f"Could not resolve to a Repository with the name '{repo}'.")
        pull = self.pull_of(repo, number)
        if not pull:
            return refused({"repository": {"pullRequest": None}}, [*path, "pullRequest"],
                           f"Could not resolve to a PullRequest with the number of {number}.")
        size, start = args
        if size and "too-much" in self.on and size > 25:
            return {"errors": [{"message": f"Something went wrong while executing your query on {when(self.now())}. "
                                "Please include `DE30:0000:DE300000:DE300000:DE300000` when reporting this issue."}]}
        found = self.page(pull, size, start) if size else self.pull(pull)
        return {"data": {"repository": {"pullRequest": found}}}

    def more(self, id, start):
        """More comments of the thread `id`."""
        m = re.fullmatch(r"PRRT_kwDOdemo(\d{4})", id)
        for pull in self.pulls() if m and self.visible(self.reviewed()["repo"]) else ():
            if t := self.threads(pull).get(int(m[1])):
                return {"data": {"node": {"comments": self.comments(pull, int(m[1]), t, start)}}}
        return refused({"node": None}, ["node"], f"Could not resolve to a node with the global id of '{id}'")

    def listed(self, p):
        """A pull request that comes with a case, as a lookup by branch gives it."""
        return {"number": p["number"], "url": self.url(p), "title": p["title"], "state": self.state(p), "isDraft": p["draft"],
                "reviewDecision": p.get("review"), "mergeable": "MERGEABLE", "createdAt": when(p["created"]),
                "updatedAt": when(self.updated(p)), "author": {"login": p["author"]}, "headRefName": p["branch"],
                "baseRefName": "main", "headRefOid": self.head(p), "baseRepository": {"nameWithOwner": p["repo"]},
                "headRepository": {"nameWithOwner": self.source(p)},
                "statusCheckRollup": {"state": "SUCCESS", "contexts": {"nodes": []}},
                "latestOpinionatedReviews": {"nodes": []}, "reviewRequests": {"nodes": []}}

    def patched(self, value, given):
        """Another stand-in's answer to a query with the variables `given`,
        with what the cases changed."""
        pull = self.reviewed()
        data = value.get("data") if isinstance(value, dict) else None
        for alias, found in list(data.items()) if isinstance(data, dict) else ():
            i = alias[1:]
            repo = f"{given.get(f'o{i}')}/{given.get(f'n{i}')}".lower()
            if not isinstance(found, dict) or f"o{i}" not in given:
                continue
            if self.host(repo) != self.asked:
                data[alias] = None
                value.setdefault("errors", []).append({"type": "NOT_FOUND", "path": [alias], "message":
                                                       f"Could not resolve to a Repository with the name '{repo}'."})
                continue
            for b, branch in found.items():
                more = [self.listed(p) for p in self.pulls() if "case" in p and (p["repo"], p["branch"]) == (repo, given.get(b))]
                branch["nodes"] = more + branch["nodes"]

        def walk(v):
            if isinstance(v, list):
                for item in v:
                    walk(item)
            elif isinstance(v, dict):
                if v.get("url") == f"https://github.com/{pull['repo']}/pull/{pull['number']}":
                    v["state"], v["updatedAt"], v["headRefOid"] = self.state(pull), when(self.updated(pull)), self.head(pull)
                for key in ("url", "detailsUrl"):
                    if str(v.get(key)).startswith(f"https://github.com/{pull['repo']}/"):
                        v[key] = self.site(pull["repo"]) + v[key][19:]
                for item in v.values():
                    walk(item)
        walk(value)
        return value


MANY = ["could this have a shorter name?", "is this covered by a test?", "why not `Intl.NumberFormat` here?",
        "nitpick: a blank line before this would help.", "does this hold for negative amounts, as in a credit note?",
        "please link the ticket that asks for this."]


# --- The command

def ends(status, out="", err=""):
    sys.stdout.write(out)
    sys.stdout.flush()
    sys.stderr.write(err)
    sys.exit(status)


def answered(answer):
    """Prints an answer as gh does, and ends with its status."""
    errors = answer.get("errors")
    ends(1 if errors else 0, json.dumps(answer), "gh: " + "\n".join(e["message"] for e in errors) + "\n" if errors else "")


def page_of(nodes, end, total):
    return {"pageInfo": {"hasNextPage": end < total, "endCursor": str(end)}, "nodes": nodes}


def refused(data, path, message):
    return {"data": data, "errors": [{"type": "NOT_FOUND", "path": path, "message": message}]}


def main(args):
    world = World()
    world.asked = next((host.lower() for flag, host in zip(args, args[1:]) if flag == "--hostname"), "github.com")
    if args[:2] in (["auth", "login"], ["auth", "refresh"]):
        # Without a browser, and with nobody asked: signed in on Enter.
        print("! First copy your one-time code: DEMO-0219\nPress Enter to sign in (demo)... ", end="", flush=True)
        sys.stdin.readline()
        for case in ("signed-out", "org-sign-in"):
            (HERE / "on" / case).unlink(missing_ok=True)
        ends(0, "Logged in as demo\n")
    if "signed-out" in world.on:
        ends(4, err="To get started with GitHub CLI, please run:  gh auth login\n"
             "Alternatively, populate the GH_TOKEN environment variable with a GitHub API authentication token.\n")
    if args[:1] != ["api"]:
        sys.exit("gh (demo): only api graphql and api rate_limit")
    if "offline" in world.on:
        ends(1, err="error connecting to api.github.com\ncheck your internet connection or https://githubstatus.com\n")
    if "rate_limit" in args:
        limited = "rate-limited" in world.on
        ends(0, json.dumps({"resources": {"graphql": {"limit": 5000, "used": 5000 if limited else 9, "remaining": 0 if limited else 4991,
                                                      "reset": int(time.time()) + 20 * 60}}}))
    if "org-sign-in" in world.on:
        ends(1, err="gh: Resource protected by organization SAML enforcement. You must grant your OAuth token access to this organization. (HTTP 403)\n"
             "Authorize in your web browser: https://github.com/orgs/fernhill/sso?authorization_request=DEMO\n")
    if "rate-limited" in world.on:
        answered({"errors": [{"type": "RATE_LIMIT", "code": "graphql_rate_limit",
                              "message": "API rate limit already exceeded for user ID 1009."}]})
    given = dict(value.split("=", 1) for flag, value in zip(args, args[1:]) if flag == "-f")
    query = given.pop("query", "")
    repo = f"{given.get('o')}/{given.get('n')}".lower()
    number = re.search(r"\bpullRequest\(number:(\d+)\)\{(?:number title|state updatedAt)", query)
    size = re.search(r"\breviewThreads\(first:(\d+)", query)
    more = "node(id:$t)" in query
    if args[:2] == ["api", "graphql"] and (number or more):
        threads = size or more
        while threads and "slow" in world.on:
            time.sleep(0.1)
            host, world = world.asked, World()
            world.asked = host
        # A case may have been turned on while it waited.
        if world.on.keys() & {"signed-out", "offline", "org-sign-in", "rate-limited"}:
            return main(args)
        start = int(given.get("c", 0))
        answer = (world.more(given["t"], start) if more
                  else world.numbered(repo, int(number[1]), (size and int(size[1]), start)))
        if threads:
            asked = " ".join(f"{k}={v}" for k, v in given.items())
            with (HERE / "asked.log").open("a") as log:
                log.write(f"{time.strftime('%H:%M:%S')} {world.asked} {asked}: "
                          f"{answer['errors'][0]['message'] if 'errors' in answer else 'answered'}\n")
        answered(answer)
    if "no-access" in world.on and any(world.reviewed()["repo"] == f"{given.get(o)}/{given.get(o.replace('o', 'n'))}".lower()
                                       for o in given if re.fullmatch(r"o\d*", o)):
        name = world.reviewed()["repo"]
        alias = (re.search(r"(\w+)\s*:\s*repository\b", query) or [None, "repository"])[1]
        answered({"data": {alias: None}, "errors": [{"type": "NOT_FOUND", "path": [alias], "locations": [{"line": 1, "column": 2}],
                                                     "message": f"Could not resolve to a Repository with the name '{name}'."}]})
    done = subprocess.run([str(ROOT / "bin/gh-tables"), *args], stdout=subprocess.PIPE)
    try:
        answer = world.patched(json.loads(done.stdout), given)
        out = json.dumps(answer) + "\n"
        if "errors" in answer and done.returncode == 0:
            ends(1, out, "gh: " + "\n".join(e["message"] for e in answer["errors"]) + "\n")
    except ValueError:
        out = done.stdout.decode()
    ends(done.returncode, out)


# --- Turning cases on and off

def prepare():
    """Fills in what data.json takes from the repositories as they are now:
    the head and base of each pull request and its threads' diff hunks."""
    world = World()
    for pull in world.data["pulls"]:
        pull["head"], pull["base"] = world.head(pull), world.base(pull)
        repo, places = world.repo(pull), []
        fork = (git(repo, "merge-base", pull["base"], pull["head"]) or "").strip()
        pull["base"] = fork or pull["base"]
        if "threads" not in pull:
            continue
        found = {}
        extra = pull.get("extra", {})
        every = [*pull["threads"], *(t for name, t in extra.items() if name != "review"), *extra.get("review", [])]
        for path in sorted({t["path"] for t in every}):
            found[path] = hunks(repo, pull["base"], pull["head"], path)
            for old, new, text in found[path]:
                for i, line in enumerate(text[1:], 1):
                    hunk = "\n".join(text[:i + 1])
                    if line[0] in "+ ":
                        places.append({"path": path, "side": "RIGHT", "line": new, "hunk": hunk})
                    elif line[0] == "-":
                        places.append({"path": path, "side": "LEFT", "line": old, "hunk": hunk})
                    new, old = new + (line[0] in "+ "), old + (line[0] in "- ")
        for t in every:
            if t.get("file"):
                if not found[t["path"]]:
                    sys.exit(f"gh (demo): {t['path']} isn't in the pull request")
                continue
            t["hunk"] = next((p["hunk"] for p in places if all(p[k] == t[k] for k in ("path", "side", "line"))), None)
            if not t["hunk"]:
                sys.exit(f"gh (demo): no line {t['line']} of {t['path']} in the pull request")
        pull["places"] = places
    (HERE / "data.json").write_text(json.dumps(world.data))


def foreign_push(world):
    """A commit on the pull request's branch that only GitHub has, which adds
    lines above the threads' and changes none of them."""
    pull = world.reviewed()
    repo, head = world.repo(pull), world.head(pull)
    path = pull["threads"][0]["path"]
    index = {"GIT_INDEX_FILE": str(HERE / "index"), "GIT_AUTHOR_NAME": "Maria Lind", "GIT_AUTHOR_EMAIL": "maria@fernhill.example",
             "GIT_COMMITTER_NAME": "Maria Lind", "GIT_COMMITTER_EMAIL": "maria@fernhill.example"}
    text = git(repo, "show", f"{head}:{path}", check=True)
    blob = git(repo, "hash-object", "-w", "--stdin", text=f"// Amounts are in the invoice's currency.\n\n{text}", check=True).strip()
    git(repo, "read-tree", head, env=index, check=True)
    git(repo, "update-index", "--cacheinfo", f"100644,{blob},{path}", env=index, check=True)
    tree = git(repo, "write-tree", env=index, check=True).strip()
    (HERE / "index").unlink()
    return git(repo, "commit-tree", tree, "-p", head, "-m", "say which currency amounts are in", env=index, check=True).strip()


def enterprise(world, host):
    """Moves the repository's checkouts to `host`, where gh is signed in too."""
    repo = world.reviewed()["repo"]
    git(ROOT / world.data["repos"][repo], "remote", "set-url", "origin", f"git@{host}:{repo}.git", check=True)
    home = ROOT / "home"
    config = (home if home.is_dir() else Path(os.environ["HOME"])) / ".config/gh"
    config.mkdir(parents=True, exist_ok=True)
    hosts = dict.fromkeys(["github.com", host])
    (config / "hosts.yml").write_text("".join(f"{h}:\n    user: {world.data['viewer']}\n" for h in hosts))


def pushed(repo):
    """What git pushed to `repo` on GitHub, as its post-receive hook hears it,
    changed the pull requests of those branches."""
    world = World()
    refs = {line.split()[2] for line in sys.stdin if line.strip()}
    world.touch(p["number"] for p in world.pulls() if world.source(p) == repo and f"refs/heads/{p['branch']}" in refs)


def demo(args):
    world = World()
    undo = args[:1] == ["undo"]
    case, *rest = args[undo:] or [""]
    pull = world.reviewed()
    link = Path(world.data.get("link") or ROOT / "bin/gh")
    ON.mkdir(exist_ok=True)

    def take_back(name):
        value = world.on.get(name, {})
        if "head" in value:
            git(world.repo(pull), "update-ref", f"refs/heads/{pull['branch']}", value["head"], check=True)
        if name == "missing" and not link.is_symlink():
            link.symlink_to(HERE / "gh.py")
        if name == "enterprise":
            enterprise(world, "github.com")
        (ON / name).unlink()

    if undo and case == "all" and not rest:
        numbers = [p["number"] for p in world.pulls() if "threads" in p]
        # The last push first, whose head is the one before it.
        for name in sorted(world.on, key=lambda n: -world.on[n].get("at", 0)):
            take_back(name)
        world.touch(numbers)
    elif case in THREAD_CASES:
        numbers = {n for p in world.pulls() for n in world.threads(p)}
        if len(rest) != 1 or not rest[0].isdigit() or int(rest[0]) not in numbers:
            sys.exit(f"{case} takes the number of a thread: {' '.join(map(str, sorted(numbers)[:24]))}")
        n = int(rest[0])
        mine = [k for k in world.on if k == f"{case}.{n}" or k.startswith(f"{case}.{n}.")]
        if undo:
            for name in mine:
                take_back(name)
            if mine and case in UPDATES:
                world.touch([world.changed(mine[0])])
        else:
            name = f"{case}.{n}.{len(mine) + 1}" if "reply" in case else f"{case}.{n}"
            (ON / name).write_text(json.dumps({"at": world.now()}))
    elif case in CASES and not rest:
        value = {"at": world.now()}
        pushes = [k for k in ("push", "foreign-push") if k in world.on]
        if undo:
            if case in world.on:
                if case in pushes and any(world.on[k]["at"] > world.on[case]["at"] for k in pushes):
                    sys.exit(f"undo {' '.join(k for k in pushes if k != case)} first: it came after")
                take_back(case)
                world.touch([p["number"] for p in world.data["pulls"] if p.get("case") == case]
                            + [pull["number"]] * (case in UPDATES))
        else:
            if case in SHOWCASE and pull["repo"] not in world.data.get("remotes", {}):
                sys.exit(f"{case} is for the showcase")
            if case == "enterprise":
                enterprise(world, ENTERPRISE)
            if case in ("push", "foreign-push"):
                before = world.head(pull)
                # A push again keeps the head from before the first.
                value["head"] = world.on.get(case, {}).get("head", before)
                if case == "push":
                    git(ROOT / world.data["repos"][pull["repo"]], "push", "-q", "--force", str(world.repo(pull)),
                        f"refs/heads/{pull['branch']}:refs/heads/{pull['branch']}", check=True)
                elif case not in world.on:
                    git(world.repo(pull), "update-ref", f"refs/heads/{pull['branch']}", foreign_push(world), check=True)
            if case == "missing" and link.is_symlink():
                link.unlink()
            for other in {"merged": ["closed"], "closed": ["merged"]}.get(case, []):
                if other in world.on:
                    take_back(other)
            (ON / case).write_text(json.dumps(value))
    elif case or undo:
        width = max(map(len, CASES))
        known = "\n".join(["review: one of", *(f"  {c + ' N':<{width}}  {what}" for c, what in THREAD_CASES.items()),
                           *(f"  {c:<{width}}  {what}" for c, what in CASES.items()),
                           "`undo CASE [N]` takes one back, `undo all` every one."])
        if case == "help":
            return print(known)
        sys.exit(known)
    world = World()
    for pull in world.pulls():
        threads = world.threads(pull)
        if not threads:
            continue
        print(f"#{pull['number']} {world.state(pull)}, {world.source(pull)} {pull['branch']} at {world.head(pull)[:7]}, "
              f"updated {when(world.updated(pull))}")
        shown = [n for i, n in enumerate(threads) if i < 12 or 200 < n < 300]
        for n in shown:
            t = threads[n]
            first = "file" if t.get("file") else f"{t['from_now']}-{t['now']}" if t.get("from") else t["now"]
            notes = [k for k in ("resolved", "outdated") if t.get(k)]
            print(f"{n:>4} {t['path']}:{first}{' (removed)' if t['side'] == 'LEFT' else ''} {t['by']}, "
                  f"{len(t['replies'])} replies{''.join(', ' + k for k in notes)}")
        if len(threads) > len(shown):
            print(f"     and {len(threads) - len(shown)} more")
    print(f"on: {' '.join(sorted(world.on)) or 'none'}")


if __name__ == "__main__":
    os.environ.setdefault("GIT_CONFIG_NOSYSTEM", "1")
    given = sys.argv[1:]
    if given == ["demo-prepare"]:
        prepare()
    elif given[:1] == ["demo-pushed"]:
        pushed(given[1])
    elif given[:1] == ["demo"]:
        demo(given[1:])
    else:
        main(given)
