// What `shoot` captures: the showcase's scenes and the agents scenario's,
// each set up in a running demo and taken back after.
import { readFileSync } from "node:fs";
import { keys } from "./env";
import { agentsCommand, control, ctl, isolated, recorded, type Demo } from "./fixture";
import { die } from "./output";
import { must, output, sleep } from "./proc";
import { values } from "./text";

/** The showcase's, in the order shoot takes them. */
export const SCENES = ["overview", "approval", "diff-review", "focus-mode", "palette", "history"];

export function checkScene(name: string): void {
  if (!SCENES.includes(name)) die(`no scene ${name}; one of: ${SCENES.join(" ")}`);
}

const ask = (request: string) => control(request, { quiet: true });

async function select(demo: Demo, worktree: string): Promise<void> {
  await ctl(demo, ["layout", "select", recorded(demo.record, `worktree_${worktree}`)], { stdout: "null" });
}

/** Sets up scene `name` in the app of `demo`. */
export async function scene(demo: Demo, name: string): Promise<void> {
  switch (name) {
    case "overview":
      return select(demo, "passkey");
    case "approval":
      return select(demo, "invoice");
    case "diff-review":
      await select(demo, "gps");
      await sleep(1);
      return ask(`keys ${keys.prefix} d`);
    case "focus-mode":
      await select(demo, "packets");
      await sleep(1);
      await ask(`keys ${keys.palette}`);
      return ask("keys f o c u s space o n space t h i s enter");
    case "palette":
      await select(demo, "passkey");
      await ask(`wait-id session-title-${recorded(demo.record, "session_stream")}`);
      await ask(`keys ${keys.search}`);
      await ask("wait-id search-query");
      return ask("keys p a s s k e y");
    case "history":
      await select(demo, "passkey");
      await ask("click-id history");
      await ask("wait-id history-close");
      // Off the button, whose tooltip would cover the list.
      return ask("move 4 4");
  }
}

/** Closes what scene `name` opened. */
export async function undoScene(name: string): Promise<void> {
  switch (name) {
    case "diff-review":
      return ask(`keys ${keys.prefix} d`);
    case "focus-mode":
      await ask(`keys ${keys.palette}`);
      return ask("keys s h o w space a l l space p r o j enter");
    case "palette":
    case "history":
      return ask("keys escape");
  }
}

/** One of the agents scenario's, a row of demo_agents.py's table. */
export interface AgentScene {
  name: string;
  story: string;
  moment: string;
  /** The window's, or shoot's if "". */
  size: string;
  worktree: string;
  /** The id of the target it clicks, if any. */
  click: string;
  /** Whether that opens the agent pane. */
  pane: boolean;
}

/** The agents scenario's scenes in the order shoot takes them. Each story
 * is set up in a demo of its own. */
export async function agentScenes(): Promise<AgentScene[]> {
  const table = await output(agentsCommand("scenes"));
  return table.split("\n").map((row) => {
    const [name = "", story = "", moment = "", size = "", worktree = "", click = "", pane = ""] = row.split("\t");
    return { name, story, moment, size, worktree, click, pane: pane !== "" };
  });
}

/** Clicks the target with id `id` once it is painted. */
async function clickWhen(id: string): Promise<void> {
  await ask(`wait-id ${id}`);
  await ask(`click-id ${id}`);
}

/** Plays the story of `demo` on to the scene's moment, then opens what the
 * scene shows. */
export async function agentScene(demo: Demo, scene: AgentScene): Promise<void> {
  if (scene.moment !== values(readFileSync(`${demo.dir}/demo.env`, "utf8"), "moment")) {
    await must(isolated(demo, agentsCommand("advance", demo.dir, scene.moment)), { stdout: "null" });
  }
  await select(demo, scene.worktree === "main" ? "main" : "lead");
  await sleep(1);
  if (scene.click) await clickWhen(scene.click);
  // Off whatever was clicked, whose hover would show in the shot.
  await ask("move 4 4");
}

/** Closes the agent pane the scene opened. */
export async function undoAgentScene(scene: AgentScene): Promise<void> {
  if (scene.pane) await clickWhen("subagent-pane-close");
}
