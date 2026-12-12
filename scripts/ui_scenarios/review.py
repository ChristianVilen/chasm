def run(ui):
    with ui.step("deny fake approval"):
        ui.demo("scene", "approval")
        ui.wait_id("approval-deny")
        ui.shot("approval-pending")
        ui.demo("click-id", "approval-deny")
        # The fake script ends at the request, so the turn folds on reply.
        ui.demo("click-id", "approval-fold")
        ui.demo("move", 4, 4)
        ui.wait_id("approval-denied")
        ui.shot("approval-denied")

    with ui.step("select test file"):
        ui.demo("scene", "diff-review")
        ui.wait_id("diff-selected-0")
        ui.shot("diff-source")
        ui.demo("click-id", "diff-file-1")
        ui.demo("move", 4, 4)
        ui.wait_id("diff-selected-1")
        ui.shot("diff-test")

    ui.check(not ui.demo("opened"), "review unexpectedly opened a URL")
