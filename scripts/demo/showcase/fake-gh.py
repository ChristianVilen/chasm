#!/usr/bin/python3 -I
# The demo's gh: answers chasmd's pull request and inbox queries from fixed
# tables, and nothing else.
import json, re, sys, time
from pathlib import Path
PULLS = json.loads(__PULLS__)
INBOX = json.loads(__INBOX__)
NOW = __NOW__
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
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(NOW // 1000 - seconds_ago))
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
