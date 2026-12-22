"""Pushing from the changes panel to a bare repository beside the project:
the first push, commits that replace pushed ones, and one refused as
someone else pushed. Then a branch for a detached HEAD, and a merge."""

from ui_git import DEMO, Project, source  # noqa: F401


def run(ui):
    p = Project(ui)
    remote, other = ui.state / "remote.git", ui.state / "other"

    def pushed(branch=p.branch):
        return p.git("rev-parse", "-q", "--verify", f"refs/heads/{branch}", at=remote, ok=False)

    with ui.step("a branch with a remote that lacks it"):
        p.commit("add the sync crate", {"src/count.rs": source("count")}, at=p.main)
        p.git("reset", "-q", "--hard", "main")
        p.git("init", "-q", "--bare", "-b", "main", remote, at=ui.state)
        p.git("remote", "add", "origin", remote)
        p.git("push", "-q", "origin", "main", at=p.main)
        p.commit("count what waits", {"src/count.rs": source("count", changed=[1])})
        p.commit("explain the count", {"docs/count.md": "# Count\n"})
        p.open()
        p.shows("all", 2)
        ui.shot("unpushed")

    with ui.step("the first push"):
        p.press("changes-push")
        p.eventually(lambda: pushed() == p.head(), "the remote has the branch")
        p.gone("changes-push")
        ui.check(p.git("rev-parse", "--abbrev-ref", "@{u}") == f"origin/{p.branch}",
                 "the branch has no upstream")
        ui.shot("pushed")

    with ui.step("an amended commit replaces the pushed one"):
        p.write("docs/count.md", "# Counting\n")
        p.git("commit", "-qam", "explain the counting", "--amend")
        ui.reach("changes-push", 10)
        p.shows("all", 2)
        p.press("changes-history-toggle")
        ui.reach("history-commit-1", 5)
        ui.shot("rewritten")
        p.press("changes-push")
        p.eventually(lambda: pushed() == p.head(), "the remote has the rewritten commit")
        p.gone("changes-push")

    with ui.step("someone else pushed: refused, and theirs stays"):
        p.git("clone", "-q", "-b", p.branch, remote, other, at=ui.state)
        p.commit("theirs", {"theirs.txt": "theirs\n"}, at=other)
        p.git("push", "-q", at=other)
        theirs = p.head(other)
        p.write("docs/count.md", "# Counting on\n")
        p.git("commit", "-qam", "explain the counting", "--amend")
        ui.reach("changes-push", 10)
        head = p.head()
        p.press("changes-push")
        ui.reach("banner", 10)
        ui.check(pushed() == theirs and p.head() == head, "a commit was lost")
        ui.shot("refused")

    with ui.step("once theirs is taken in, the push goes and the banner with it"):
        p.git("fetch", "-q")
        p.git("reset", "-q", "--hard", theirs)
        p.commit("count on", {"docs/count.md": "# Counting on\n"})
        ui.reach("history-commit-3", 10)
        p.press("changes-push")
        p.eventually(lambda: pushed() == p.head(), "the remote has all of it")
        ui.absent("banner", 10)
        p.gone("changes-push")
        ui.shot("pushed-again")

    with ui.step("a branch for a detached HEAD"):
        head = p.head()
        p.git("checkout", "-q", "--detach")
        p.commit("try another way", {"docs/other.md": "# Other\n"})
        p.press("changes-create-branch", 15)
        ui.reach("changes-branch-name", 5)
        ui.shot("naming")
        ui.demo("keys", *"try", "/", *"count", "enter")
        p.eventually(lambda: p.git("symbolic-ref", "-q", "--short", "HEAD", ok=False)
                     == "try/count", "it is on the new branch")
        ui.check(p.head(of="try/count~1") == head and p.head(of=p.branch) == head,
                 "a branch moved")
        p.gone("changes-create-branch")
        ui.shot("created")

    with ui.step("merge into the base"):
        head, log = p.head(), p.log()
        p.press("changes-merge", 15)
        p.eventually(lambda: p.log("main") == log + ["add the sync crate", "initial commit"],
                     "main has the commits", 30)
        ui.check(p.git("rev-parse", "HEAD^{tree}") == p.head(p.main, "HEAD^{tree}"),
                 "main differs from the branch")
        ui.check(p.git("status", "--porcelain", at=p.main) == "", "main's checkout isn't clean")
        ui.check(p.head(remote, "main") != p.head(p.main), "merging pushed main")
        p.gone("changes-merge")
        ui.shot("merged")
