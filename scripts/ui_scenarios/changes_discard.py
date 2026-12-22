"""Discarding a hunk, a file and everything uncommitted, and undoing each:
after every write the whole worktree is compared with what it should be."""

from ui_git import DEMO, Project, source  # noqa: F401


def run(ui):
    p = Project(ui)
    sync = "crates/sync/src"

    with ui.step("changes of every kind"):
        p.commit("add the sync crate", {
            f"{sync}/{name}.rs": source(name) for name in ("backoff", "client", "count")
        } | {"docs/old name.md": "# Notes\n\nOne.\nTwo.\nThree.\n", "docs/gone.md": "# Gone\n",
             "run.sh": "echo run\n"}, at=p.main)
        p.git("reset", "-q", "--hard", "main")
        p.commit("fix the first wait", {f"{sync}/backoff.rs": source("backoff", changed=[0])})
        clean = p.tree()
        p.write(f"{sync}/client.rs", source("client", changed=[0, 4, 7]))
        p.write(f"{sync}/count.rs", source("count", changed=[3]))
        # Staged apart from the rest, which a discard's undo gives back.
        p.git("add", f"{sync}/count.rs")
        p.write(f"{sync}/count.rs", source("count", changed=[3, 6]))
        p.git("mv", "docs/old name.md", "docs/été 日本.md")
        (p.path / "docs/gone.md").unlink()
        (p.path / "run.sh").chmod(0o755)
        (p.path / "picture.bin").write_bytes(bytes(range(256)) * 8)
        p.write("notes.txt", "look at the badge\n")
        dirty, status = p.tree(), p.status()
        index = p.git("ls-files", "-s")

    def same(tree, status, what):
        p.eventually(lambda: p.tree() == tree and p.status() == status, what)

    def undo():
        ui.demo("click-id", "toast-action")
        p.away()

    with ui.step("open on what is uncommitted"):
        p.open()
        p.shows("all", 8)
        # With room for every row.
        p.press("changes-maximise")
        p.press("history-uncommitted")
        p.shows("uncommitted", 7)
        ui.shot("uncommitted")

    # Rows are numbered as git lists the files.
    listed = sorted((f"{sync}/client.rs", f"{sync}/count.rs", "docs/gone.md", "docs/été 日本.md",
                     "notes.txt", "picture.bin", "run.sh"), key=str.encode)
    client = listed.index(f"{sync}/client.rs")

    with ui.step("discard a part of a file, and undo it"):
        p.press(f"diff-file-{client}")
        ui.reach(f"diff-selected-{client}", 10)
        p.discard(client, 1)
        part = dict(dirty)
        part[f"{sync}/client.rs"] = source("client", changed=[0, 7]).encode()
        same(part, status, "only the part is gone")
        ui.reach("toast-action", 5)
        ui.shot("part-discarded")
        undo()
        same(dirty, status, "the part is back")
        ui.absent("toast-action", 5)

    with ui.step("discard a file from its row, and undo it with the key"):
        count = listed.index(f"{sync}/count.rs")
        p.discard(count)
        without = dict(dirty)
        without[f"{sync}/count.rs"] = clean[f"{sync}/count.rs"]
        same(without, [s for s in status if not s.endswith("count.rs")], "the file is as committed")
        p.shows("uncommitted", 6)
        ui.shot("file-discarded")
        p.keys("ctrl-z")
        same(dirty, status, "the file is back")
        ui.check(p.git("ls-files", "-s") == index, "what was staged isn't as it was")
        p.shows("uncommitted", 7)

    with ui.step("discard what git doesn't know, deleted and renamed files"):
        for name, back in (("notes.txt", None), ("docs/gone.md", "docs/gone.md"),
                           ("docs/été 日本.md", "docs/old name.md")):
            p.discard(listed.index(name))
            now = dict(dirty)
            now.pop(name, None)
            if back:
                now[back] = clean[back]
            p.eventually(lambda now=now: p.tree() == now, f"{name} is discarded")
            p.shows("uncommitted", 6)
            p.keys("ctrl-z")
            same(dirty, status, f"{name} is back")
            p.shows("uncommitted", 7)

    with ui.step("discard everything, and undo it"):
        p.press("changes-more")
        ui.shot("menu")
        # Undo and by turn can't be picked, so the first is the discard.
        ui.demo("keys", "down", "enter")
        same(clean, [], "everything is as committed")
        p.shows("all", 1)
        ui.shot("all-discarded")
        undo()
        same(dirty, status, "everything is back")
        ui.check((p.path / "run.sh").stat().st_mode & 0o111, "run.sh lost its mode")
        ui.check(p.git("ls-files", "-s") == index, "what was staged isn't as it was")

    with ui.step("an undo that would lose newer work is refused"):
        p.shows("all", 8)
        p.press("history-uncommitted")
        p.shows("uncommitted", 7)
        p.discard(listed.index("notes.txt"))
        p.eventually(lambda: "notes.txt" not in p.tree(), "the notes are discarded")
        p.write("notes.txt", "newer\n")
        undo()
        ui.reach("banner", 10)
        ui.shot("undo-refused")
        ui.check(p.tree()["notes.txt"] == b"newer\n", "newer work was lost")
        (p.path / "notes.txt").unlink()
        p.away()
        p.keys("ctrl-z")
        same(dirty, status, "the notes are back")
        ui.absent("banner", 5)
        ui.shot("undone")
