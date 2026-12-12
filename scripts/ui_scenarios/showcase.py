import time


def run(ui):
    for scene in ("overview", "approval", "diff-review", "focus-mode", "palette", "history"):
        with ui.step(scene):
            ui.demo("scene", scene)
            # Match shoot's settling intervals for content arriving over several frames.
            time.sleep(2)
            ui.shot(scene)
            ui.demo("undo-scene", scene)
            time.sleep(0.5)
