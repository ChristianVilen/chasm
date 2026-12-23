// Plays the story of a set-up agents demo on, a step at a time, with the
// demo clock set to each step's second first, so every time chasm stamps is
// the prototype's. What the user does in the story is sent through chasm at
// its second.
import { readFileSync, realpathSync, writeFileSync } from "node:fs";
import { die } from "../output";
import { ctl, run, setClock, waitFor, type Stage } from "../setup";
import { pause } from "../signals";
import { assignments } from "../text";
import { findStory } from "./stories";
import { momentSecond, T0, timeline, type Action } from "./timeline";

/** The lead's session id in its records. */
export const LEAD = "5e2c7a90-3b14-4d8f-a6e1-9c0d2f4b7a31";

/** How long chasmd takes, at most, to take in what a step printed, so the
 * next step's clock doesn't date it. */
const SETTLE = 300;

/** What the user does at a moment itself, besides sending a prompt. The
 * others show what waits for it. */
const DOES: Record<string, Action["kind"]> = { "all-reported": "allow", stopped: "stop" };

/** Plays on to `moment` and leaves the clock there. `file` in the fixture is
 * its demo.env, which says how far it has played. */
export async function play(stage: Stage, moment: string, file = "demo.env"): Promise<void> {
  const path = `${stage.fixture}/${file}`;
  const record = assignments(readFileSync(path, "utf8").split("\n"));
  const set = (values: Record<string, string>) => {
    Object.assign(record, values);
    writeFileSync(path, Object.entries(record).map(([name, value]) => `${name}=${value}\n`).join(""));
  };
  const { story: name = "", session_lead: session = "", worktree_lead: worktree = "", moment: played } = record;
  const end = momentSecond(name, moment);
  if (played !== undefined && end < momentSecond(name, played)) {
    die(`${name} has played to ${played}, past ${moment}; bring up a new demo to see it`);
  }
  const steps = timeline(findStory(name), worktree, LEAD);
  for (let i = Number(record.next_step ?? 0); i < steps.length; i++) {
    const { at, action } = steps[i]!;
    if (at > end || (at === end && action && action.kind !== "send" && action.kind !== DOES[moment])) break;
    await setClock(stage, T0 + at * 1000);
    const fake = `${stage.fixture}/fake/claude/agents`;
    if (action) await act(stage, session, action);
    else writeFileSync(`${fake}/go-${i}`, "");
    await waitFor(`${fake}/done-${i}`, `step ${i} at ${at}s of story ${name}`);
    await pause(SETTLE);
    set({ next_step: String(i + 1) });
  }
  await setClock(stage, T0 + end * 1000);
  set({ moment });
}

async function act(stage: Stage, session: string, { kind, on }: Action): Promise<void> {
  switch (kind) {
    case "send":
      return void (await ctl(stage, "act", "send", session, on));
    case "allow":
      return void (await run(stage, [`${stage.fixture}/bin/chasm`, "agent", "approve", session]));
    case "stop":
      return void (await ctl(stage, "act", "stop-task", session, await runOf(stage, session), on));
  }
}

/** The number of the session's running run. */
async function runOf(stage: Stage, session: string): Promise<string> {
  const { run } = JSON.parse(await ctl(stage, "live", session)) as { run: string | { Running?: { run: number } } };
  if (typeof run === "string" || !run.Running) die(`session ${session} has no running run: ${JSON.stringify(run)}`);
  return String(run.Running.run);
}

interface Layout {
  worktree?: { path?: string };
  windows: { id: string; root: unknown }[];
}

/** The id of the tab showing `session` in the layout of `worktree`. */
export async function windowOf(stage: Stage, worktree: string, session: string): Promise<string> {
  const { rows } = JSON.parse(await ctl(stage, "layout", "show")) as { rows: { WorktreeLayout?: Layout | null }[] };
  const shows = (value: unknown): boolean =>
    typeof value === "object" && value !== null &&
    ((value as { session?: unknown }).session === session || Object.values(value).some(shows));
  for (const { WorktreeLayout: layout } of rows) {
    if (!layout?.worktree?.path || resolved(layout.worktree.path) !== resolved(worktree)) continue;
    const window = layout.windows.find(({ root }) => shows(root));
    if (window) return window.id;
  }
  return die(`no tab shows session ${session}`);
}

/** `path` without symlinks, or as it is if nothing is there. */
function resolved(path: string): string {
  try {
    return realpathSync(path);
  } catch {
    return path;
  }
}
