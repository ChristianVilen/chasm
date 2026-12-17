import socket


def run(ui):
    from demo_linux import RUNTIME, channel

    def click(name):
        ui.demo("click-id", name)

    with ui.step("open diagnostics from settings"):
        ui.check("visible=false" in ui.demo("front"), "expected a hidden frame")
        click("settings")
        click("settings-diagnostics")
        ui.wait_id("diagnostics-checked")
        ui.shot("review")

    with ui.step("show all results with pinned filters"):
        click("diagnostics-all")
        ui.wait_id("diagnostics-channel")
        ui.shot("all")
        ui.demo("scroll", 900, 600, "--", 0, -1600)
        ui.wait_id("diagnostics-banners")
        ui.wait_id("diagnostics-review")
        ui.shot("last")
        click("diagnostics-report")
        click("report-dismiss")
        ui.wait_id("diagnostics-banners")
        click("diagnostics-review")
        click("diagnostics-close")

    with ui.step("diagnose a broken setting from its banner"):
        config = ui.state / "home/.config/chasm/config.yaml"
        original = config.read_bytes()
        try:
            config.write_bytes(original + b"private_fixture_key: [\n")
            click("diagnose")
            ui.wait_id("diagnostics-invalid")
            ui.shot("broken")
            click("diagnostics-report")
            ui.wait_id("report-copy")
            ui.shot("preview")
            click("report-copy")
            ui.wait_id("diagnostics-run")
        finally:
            config.write_bytes(original)
        click("diagnostics-run")
        ui.wait_id("diagnostics-checked")
        ui.demo("keys", "escape")

    with ui.step("open with doctor and check an unreachable endpoint"):
        endpoint = RUNTIME / channel(ui.state) / "chasmd.sock"
        saved = endpoint.with_suffix(".saved")
        ui.check(endpoint.is_socket() and not saved.exists(), "expected the demo socket")
        endpoint.rename(saved)
        try:
            ui.demo("keys", "ctrl-shift-p", *"doctor", "enter")
            ui.wait_id("diagnostics-offline")
            ui.shot("offline")
            with socket.socket(socket.AF_UNIX) as stalled:
                stalled.bind(str(endpoint))
                stalled.listen()
                click("diagnostics-run")
                click("diagnostics-report")
                ui.shot("partial")
                click("report-dismiss")
                click("diagnostics-cancel")
                ui.shot("cancelled")
        finally:
            saved.replace(endpoint)

    with ui.step("verify recovery"):
        click("diagnostics-run")
        ui.wait_id("diagnostics-checked")
        click("diagnostics-all")
        ui.wait_id("diagnostics-channel")
        ui.shot("recovered")
        ui.check(not ui.demo("opened"), "unexpected external launch")
