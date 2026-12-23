// Renders the native subagents prototype in the state of each agents scene,
// to compare with shoot's captures: OUTDIR/<scene>.png, from a copy of HTML
// alone, as proto-shot copies the page's whole directory.
//
//   bun scripts/demo/agents/proto.ts HTML OUTDIR [SCENE...]
import { copyFileSync, mkdirSync } from "node:fs";
import { shotDirectory } from "../drive";
import { root } from "../env";
import { die } from "../output";
import { must } from "../proc";
import { script } from "../signals";
import { AGENT_SCENES } from "./scenes";
import { MODELS, STORIES } from "./stories";

/** JavaScript that gives the prototype's multi scenario the many story's six
 * agents and lead, under the ids a to f. */
function sixAgents(): string {
  const { agents, events } = STORIES.many!;
  const shown = agents.map((agent, i) => {
    const { id, title, kind, launch, warm, relay, tok0, rate, brief, report, steps } = agent;
    const model = agent.model && MODELS[agent.model];
    return {
      title, kind, launch, warm, relay, tok0, rate, brief, report, id: "abcdef"[i], model: model?.name ?? "Agent",
      modelId: model?.id ?? "", agentId: id, steps, gist: report.split("\n")[0],
    };
  });
  const said = events.flatMap((event) => {
    if (event.kind === "work") return [];
    return [{ t: event.at, k: event.kind, [event.kind === "user" ? "text" : "md"]: event.text }];
  });
  return `SC.multi.agents = ${JSON.stringify(shown)}.map(g => ({ ...g, steps: g.steps.map(step), ` +
    `relayText: () => g.report }));\nSC.multi.events = ${JSON.stringify(said)};\nSC.multi.turns = [[0, 20]];\n`;
}

async function render([html = "", out = "", ...names]: string[]): Promise<void> {
  if (!html || !out) die("usage: bun scripts/demo/agents/proto.ts HTML OUTDIR [SCENE...]");
  mkdirSync(out, { recursive: true });
  const all = AGENT_SCENES.map(({ name }) => name);
  const page = `${await shotDirectory()}/proto.html`;
  copyFileSync(html, page);
  for (const name of names.length > 0 ? names : all) {
    const scene = AGENT_SCENES.find((scene) => scene.name === name) ?? die(`no scene ${name}; one of: ${all.join(" ")}`);
    const js = (scene.story === "many" ? sixAgents() : "") + scene.proto;
    await must([
      `${root}/scripts/proto-shot`, "--html", page, "--size", scene.size ?? "1400x900", "--scale", "2", "--js", js,
      `${out}/${name}.png`,
    ]);
  }
}

await script(() => render(process.argv.slice(2)));
