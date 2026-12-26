"""Workers' requests above their lead's composer: answered one after another
there, answered elsewhere, and beside the lead's own request."""

import json
import time

DEMO = ["--scenario", "lab"]


def run(ui):
    def agents():
        out = ui.chasm_out("none", "acme", "agent", "list", "--json")
        return [json.loads(line) for line in out.splitlines()]

    def start(by, branch):
        known = {a["session"] for a in agents()}
        ui.chasm_out(by, "acme", "agent", "new", "--branch", branch, "--wait", "done")
        return next(a["session"] for a in agents() if a["session"] not in known)

    def click(at):
        ui.demo("click", at.x + at.width / 2, at.y + at.height / 2)

    def status(session):
        return next(a["status"] for a in agents() if a["session"] == session)

    with ui.step("a lead with three workers"):
        lead = start("none", "release")
        workers = {name: start(lead, name)
                   for name in ("rate-limits", "csv-export", "docs-search")}
        click(ui.reach(f"worktree-agent-{lead}", 15))

    def ask(name, prompt):
        ui.chasm_out(lead, "acme", "agent", "send", workers[name], prompt)

    with ui.step("three wait"):
        ask("rate-limits", "approval: npm run migrate -- --env staging")
        ui.reach("worker-allow", 15)
        ask("csv-export", "approval: npm test -- export")
        ask("docs-search", "question")
        ui.reach("workers-more", 15)
        ui.shot("three")

    with ui.step("a click too soon answers nothing"):
        at = ui.reach("worker-allow", 5)
        click(at)
        time.sleep(0.45)
        click(at)
        ui.check("needs you" in status(workers["csv-export"]), "a click too soon answered")
        ui.check("needs you" not in status(workers["rate-limits"]), "the first wasn't answered")
        ui.shot("next")

    with ui.step("answered in its own chat"):
        ui.chasm_out("none", "acme", "agent", "approve", workers["csv-export"])
        ui.reach("worker-open", 10)
        ui.shot("question")

    with ui.step("beside the lead's own request"):
        ui.chasm_out("none", "acme", "agent", "send", lead,
                     "approval: git push origin release")
        own = ui.reach("approval-deny", 15)
        ui.check(ui.wait_id("worker-open").y < own.y, "the strip isn't above the lead's request")
        ui.shot("own")
