def run(ui):
    with ui.step("open an interactive shell"):
        # The overview worktree runs a simulated server in every new tab.
        ui.demo("scene", "approval")
        ui.demo("click-id", "new-tab-invoice-rounding")
        ui.demo("keys", "down", "down", "enter")
        ui.demo("move", 4, 4)
        ui.wait_id("terminal-ready")

    with ui.step("type without submitting"):
        # The shell joins the two arguments with just one space.
        ui.demo("keys", *"echo", "space", *"chasm", "space", "space", *"ready")
        ui.wait_id("terminal-input")

    with ui.step("interrupt input and type again"):
        ui.demo("keys", "ctrl-c")
        ui.wait_id("terminal-ready")
        ui.demo("keys", *"echo", "space", *"chasm", "space", "space", *"ready")
        ui.wait_id("terminal-input")

    with ui.step("verify shell output"):
        ui.demo("keys", "enter")
        ui.wait_id("terminal-output")
        ui.check(not ui.demo("opened"), "unexpected link opened")
        ui.wait_id("history")
        ui.shot("terminal")
