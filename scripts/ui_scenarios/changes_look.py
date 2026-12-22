"""Choosing what the changes panel shows: every row of its commits, by
pointer and by key, beside the chat and maximised. What each lists is
checked against git."""

from ui_git import DEMO, Project, source  # noqa: F401


def run(ui):
    p = Project(ui)

    def between(*args):
        return len(p.git("diff", "--name-only", *args).splitlines())

    with ui.step("a branch with two turns, commits by hand and a base ahead"):
        p.commit("add the sync crate", {
            f"crates/sync/src/{name}.rs": source(name) for name in ("backoff", "client", "count")
        } | {"docs/offline.md": "# Offline\n"}, at=p.main)
        p.git("reset", "-q", "--hard", "main")
        p.commit("show how many edits wait", {
            "crates/sync/src/count.rs": source("count", changed=[2]),
            "crates/app/src/badge.rs": source("badge", 3)})
        p.turn("spread the reconnects",
               "sed -i 's/ - 1;/ - 41;/' crates/sync/src/backoff.rs"
               " && git commit -qam 'spread reconnects with jitter'"
               " && sed -i 's/ - 2;/ - 42;/' crates/sync/src/client.rs"
               " && git commit -qam 'wait two minutes at most'")
        p.later()
        p.commit("fix typo", {"docs/offline.md": "# Offline mode\n"})
        # By hand before the last turn, so not of it.
        p.write("crates/sync/src/count.rs", source("count", changed=[2, 5]))
        p.write("notes.txt", "look at the badge\n")
        p.turn("explain offline mode",
               "echo 'Edits wait until the server is back.' >> docs/offline.md"
               " && git commit -qm 'docs: explain offline mode' docs/offline.md"
               " && echo 'They are sent in order.' >> docs/offline.md")
        p.commit("log every request", {"crates/server/src/log.rs": source("log", 2)}, at=p.main)
        p.commit("bump the timeout", {"crates/server/src/time.rs": source("time", 2)}, at=p.main)
        fork = p.git("merge-base", "main", "HEAD")
        ui.check(len(p.log()) == 5, "expected five commits")
        everything = between(fork) + 1

    with ui.step("everything first, with the commits closed"):
        p.open()
        p.shows("all", everything)
        ui.absent("history-all")
        ui.reach("changes-only-uncommitted", 5)
        ui.reach("changes-base-news", 5)
        ui.shot("everything-closed")

    with ui.step("the steps and keys with the commits closed"):
        p.press("changes-newer")
        p.shows("commit-4", between("HEAD~5", "HEAD~4"))
        p.press("changes-newer")
        p.shows("commit-3", 1)
        p.press("changes-older")
        p.shows("commit-4", 2)
        p.keys("]", "]")
        p.shows("commit-2", 1)
        p.keys("[")
        p.shows("commit-3", 1)
        p.keys("u")
        p.shows("uncommitted", len(p.status()))
        p.keys("l")
        p.shows("last", 1)
        ui.shot("last-turn-closed")
        p.keys("escape")
        p.shows("all", everything)
        p.press("changes-only-uncommitted")
        p.shows("uncommitted", 3)
        p.keys("b")
        p.shows("all", everything)

    with ui.step("the commits open beside the chat"):
        p.press("changes-history-toggle")
        p.press("history-uncommitted")
        p.shows("uncommitted", 3)
        p.press("history-last")
        p.shows("last", 1)
        p.press("history-commit-0")
        p.shows("commit-0", 1)
        ui.shot("commit-beside")
        p.keys("down", "down")
        p.shows("commit-2", 1)
        p.keys("up")
        p.shows("commit-1", 1)

    with ui.step("a range by keys, by shift and by dragging"):
        p.keys("shift-down", "shift-down")
        p.shows("commits-1-to-3", between("HEAD~4", "HEAD~1"))
        p.keys("shift-up")
        p.shows("commits-1-to-2", between("HEAD~3", "HEAD~1"))
        p.press("changes-maximise")
        p.press("history-uncommitted")
        x, y = p.middle("history-commit-2")
        ui.demo("click", x, y, "shift")
        p.away()
        p.shows("uncommitted-to-2", between("HEAD~3") + 1)
        ui.shot("range-maximised")
        x, y = p.middle("history-commit-1")
        ui.demo("drag", x, y, *p.middle("history-commit-3"), "hold")
        ui.demo("release", *p.middle("history-commit-3"))
        p.away()
        p.shows("commits-1-to-3", between("HEAD~4", "HEAD~1"))

    with ui.step("by turn"):
        p.press("changes-by-turn")
        ui.reach("history-turn-0", 5)
        p.press("history-turn-1")
        # It lasts until the next begins, so what was done by hand between
        # them counts: the typo and the two files not committed.
        p.shows("turn-1", 5)
        ui.shot("by-turn-maximised")
        p.keys("t")
        # A turn chosen by its heading is its commits without one.
        p.shows("commits-2-to-3", 2)
        ui.absent("history-turn-0")

    with ui.step("the base's own commits"):
        p.press("history-base")
        p.press("history-new-0")
        p.shows("new-0", 1)
        p.press("history-new-1")
        p.shows("new-1", 1)
        ui.shot("base-maximised")
        p.press("history-base")
        ui.absent("history-new-0", 5)

    with ui.step("back beside the chat, closed and shut"):
        p.press("changes-maximise")
        p.keys("b")
        p.shows("all", everything)
        # Its row closes the list when it is chosen already.
        p.press("history-all")
        ui.absent("history-all", 5)
        ui.shot("back-beside")
        p.keys("escape")
        ui.absent("changes-shows-all", 5)
