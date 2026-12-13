def run(ui):
    seed = dict(line.split("=", 1) for line in (ui.state / "demo.env").read_text().splitlines())
    invoice = seed["session_approval"]
    passkey = seed["session_stream"]

    with ui.step("select invoice worktree"):
        ui.demo("scene", "overview")
        ui.wait_id(f"session-title-{passkey}")
        ui.demo("click-id", f"worktree-agent-{invoice}")
        ui.demo("move", 4, 4)
        ui.wait_id(f"session-title-{invoice}")
        ui.shot("invoice")

    with ui.step("open history"):
        ui.demo("click-id", "history")
        ui.demo("move", 4, 4)
        ui.wait_id("history-close")
        ui.wait_id("history-preview")
        ui.shot("history")

    with ui.step("close history"):
        ui.demo("click-id", "history-close")
        ui.wait_id(f"session-title-{invoice}")
        ui.shot("returned")

    with ui.step("search for passkey"):
        ui.demo("keys", "ctrl-shift-s")
        ui.wait_id("search-query")
        ui.demo("keys", *"passkey")
        result = "search-selected-passkey"
        ui.wait_id(result)
        ui.shot("search")

    with ui.step("select passkey result"):
        ui.demo("click-id", result)
        # Continuing the past conversation opens an untitled agent alongside the stream.
        ui.wait_id(f"worktree-untitled-selected-{passkey}")
        ui.check(not ui.demo("opened"), "unexpected link during navigation")
        ui.shot("passkey")
