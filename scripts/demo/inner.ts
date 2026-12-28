// The rest of `up`, in the demo's isolated environment (`__inner`), with
// the fixture in --state: sets the scenario up, or starts it again, and runs
// the app.
import { rmSync, writeFileSync } from "node:fs";
import { setUp as setUpAgents } from "./agents/setup";
import { findStory } from "./agents/stories";
import { teardown } from "./cleanup";
import { env, linux, runtimeRoot } from "./env";
import { home, isFile, load, recorded } from "./fixture";
import { prepareLab } from "./lab";
import type { Options } from "./options";
import { die, print } from "./output";
import { inheritLock, must, releaseLock } from "./proc";
import { setUp as setUpShowcase } from "./showcase/setup";
import { endOnQuit, onExit, pause, SHELL_STATUSES, trap } from "./signals";
import { quote } from "./text";

export async function inner(options: Options): Promise<void> {
  const fixture = options.state;
  if (!env.CHASM_CHANNEL?.startsWith("demo-") || !fixture) {
    die("the isolated demo runs only as demo-app's own __inner, on a demo channel");
  }
  if (linux) {
    if (!inheritLock() || env.HOME !== `${fixture}/home`) die("missing fixture lock");
    if (!options.headless && !options.control) die("Linux requires --headless or --control");
  }
  if (options.scenario === "showcase") await showcase(fixture, options);
  else if (options.scenario === "agents") await agents(fixture, options);
  else await lab(fixture, options);
  await runApp(fixture, options);
}

/** Runs `setup`, undone if it fails or is interrupted: a partial fixture
 * can't be reattached. */
async function undoable(fixture: string, setup: () => Promise<void>): Promise<void> {
  onExit(async () => {
    releaseLock();
    await teardown(fixture, false);
  });
  trap(SHELL_STATUSES);
  await setup();
  onExit(undefined);
  trap({});
}

/** On Linux, the fixture's lock is held until the setup has finished; a
 * held run is torn down when it is interrupted. */
function setupDone(fixture: string, hold: boolean): void {
  if (!linux) return;
  releaseLock();
  if (!hold) return;
  onExit(async () => void (await teardown(fixture, false)));
  trap(SHELL_STATUSES);
}

/** Starts chasmd, which outlives the setup that holds the lock. */
async function startDaemon(fixture: string, quiet: boolean): Promise<void> {
  await must([`${fixture}/bin/chasm`, "ctl", "start"], { unlocked: true, stdout: quiet ? "null" : undefined });
}

async function showcase(fixture: string, options: Options): Promise<void> {
  // The fake agents, and the harnesses' stores in the demo's home, which
  // History reads.
  Object.assign(env, {
    CHASM_CLAUDE_BIN: `${fixture}/agents/claude`,
    CHASM_CODEX_BIN: `${fixture}/agents/codex`,
    CHASM_PI_BIN: `${fixture}/agents/pi`,
    CHASM_AGY_BIN: `${fixture}/agents/agy`,
    CLAUDE_CONFIG_DIR: `${home()}/.claude`,
    CODEX_HOME: `${home()}/.codex`,
    PI_CODING_AGENT_DIR: `${home()}/.pi/agent`,
    CHASM_AGY_STORE: `${home()}/.agy`,
    // By its path, so that none on the system stands in when it is away.
    CHASM_GH_BIN: `${fixture}/bin/gh`,
    // Its sessions keep the titles their prompts give them.
    CHASM_TITLE_BIN: "",
  });
  if (isFile(`${fixture}/demo.env`)) {
    await startDaemon(fixture, true);
  } else {
    await undoable(fixture, () => setUpShowcase(fixture, options.clock === "live" ? "live" : "frozen"));
  }
  setupDone(fixture, options.hold);
  await load(fixture, options);
  // Agents that stream do so until paused.
  const play = `${fixture}/fake/claude/play`;
  if (options.paused) rmSync(play, { force: true });
  else writeFileSync(play, "");
  print(`demo channel ${env.CHASM_CHANNEL}, fixture in ${fixture}`);
}

async function agents(fixture: string, options: Options): Promise<void> {
  Object.assign(env, {
    CHASM_CLAUDE_BIN: `${fixture}/agents/claude`,
    CLAUDE_CONFIG_DIR: `${home()}/.claude`,
    // The lead's session is named by the story; the others by their prompts.
    CHASM_TITLE_BIN: "",
  });
  if (isFile(`${fixture}/demo.env`)) {
    await startDaemon(fixture, true);
  } else {
    await undoable(fixture, () => setUpAgents(fixture, options.story || "one"));
  }
  setupDone(fixture, options.hold);
  const record = await load(fixture, options);
  const { story } = options;
  print(`demo channel ${env.CHASM_CHANNEL}, fixture in ${fixture}, story ${story} at ${recorded(record, "moment")}`);
  print(`moments: ${story} ${Object.keys(findStory(story).moments).join(" ")}`);
  print(`play on to a moment: scripts/demo-app trigger --state ${quote(fixture)} MOMENT`);
}

async function lab(fixture: string, options: Options): Promise<void> {
  const reattached = isFile(`${fixture}/demo.env`);
  const demo = prepareLab(fixture);
  if (reattached) {
    await load(fixture, options);
    demo.signIn();
    await startDaemon(fixture, false);
  } else {
    await undoable(fixture, demo.setUp);
    await load(fixture, options);
    // Its agents ran signed in; chasmd learns otherwise from the next turn.
    demo.signIn();
  }
  setupDone(fixture, options.hold);
  print(`demo channel ${env.CHASM_CHANNEL}, fixture in ${fixture}`);
  print(`trigger a cause: scripts/demo-app trigger --state ${quote(fixture)} approval`);
}

/** Runs the app, or with --headless and a temporary fixture waits until
 * interrupted. */
async function runApp(fixture: string, { headless, control, hold }: Options): Promise<void> {
  if (!headless) {
    // A Linux page's helper keeps its sockets under XDG_RUNTIME_DIR, whose
    // path must stay short. The channel's runtime directory is, and down
    // clears it.
    if (linux) env.XDG_RUNTIME_DIR = `${runtimeRoot}/${env.CHASM_CHANNEL}`;
    await must([`${fixture}/bin/chasm-app`], { env: control ? { ...env, CHASM_DEV_CONTROL: "1" } : env });
  } else if (hold) {
    print("ready; Ctrl-C stops it");
    // The script that waits for this one then takes the demo down. On Linux
    // none does: this one replaced it.
    if (!linux) endOnQuit();
    for (;;) await pause(3_600_000);
  }
}
