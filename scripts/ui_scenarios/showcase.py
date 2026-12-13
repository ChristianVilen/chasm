import time


def run(ui):
    seed = dict(line.split("=", 1) for line in (ui.state / "demo.env").read_text().splitlines())
    scenes = {
        "overview": (f"session-title-{seed['session_stream']}",),
        "approval": (f"session-title-{seed['session_approval']}", "approval-deny"),
        "diff-review": (f"session-title-{seed['session_diff']}", "diff-selected-0"),
        "focus-mode": (f"session-without-changes-{seed['session_question']}", "all-projects"),
        "palette": ("search-selected-passkey",),
        "history": ("history-preview",),
    }
    for scene, targets in scenes.items():
        with ui.step(scene):
            ui.demo("scene", scene)
            # Match shoot's settling intervals for content arriving over several frames.
            time.sleep(2)
            for target in targets:
                ui.wait_id(target)
            ui.shot(scene)
            ui.demo("undo-scene", scene)
            time.sleep(0.5)
            if scene == "focus-mode":
                # The passkey worktree belongs to another project.
                ui.wait_id(f"worktree-agent-{seed['session_stream']}")

    ui.check(not ui.demo("opened"), "showcase unexpectedly opened a URL")
