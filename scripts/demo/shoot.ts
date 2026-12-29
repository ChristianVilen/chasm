// `shoot`: captures scenes of demos set up for it, scans them and takes the
// demos down.
import { closeSync, mkdirSync, openSync, readFileSync, renameSync } from "node:fs";
import { AGENT_SCENES } from "./agents/scenes";
import { build, lockBuild } from "./build";
import { demoApp, linux } from "./env";
import { control, isFile, isolation, load, physical, type Demo } from "./fixture";
import { usage, type Options } from "./options";
import { die, print, say, write } from "./output";
import { output, releaseLock, run, sleep, start, type Job } from "./proc";
import { scan } from "./privacy";
import { agentScene, scene, SCENES, undoAgentScene, undoScene } from "./scenes";
import { onExit } from "./signals";

/** What shoot starts and drives its demos with. */
export const stage = { demoApp, load, isolation, control, scene, undoScene, sleep, SCENES, agentScenes: AGENT_SCENES };

/** The demo that is up now. */
let up: { job: Job; state: string; logs: string } | undefined;

/** Takes the demo down, once a setup still under way has finished (it
 * ignores ^C, as a background job). */
async function shootDown(): Promise<void> {
  if (!up) return;
  const { job, state, logs } = up;
  while (job.ended() === undefined && !isFile(`${state}/demo.env`)) await stage.sleep(0.5);
  if (isFile(`${state}/demo.env`)) {
    const status = await run([stage.demoApp, "down", "--state", state], { stdout: "null", stderr: "null" });
    if (status !== 0) say(`shoot: down --state ${state} failed`);
  }
  await run(["rm", "-rf", logs]);
  up = undefined;
}

/** One scene of a demo: its name, and what sets it up and takes it back. */
interface Shot {
  name: string;
  size: string;
  open(demo: Demo): Promise<void>;
  close(): Promise<void>;
}

/** Sets up a demo with `args` in a new temporary DIR, captures `shots` into
 * `out`, scans the fixture and those shots, and takes the demo down. */
async function shootGroup(options: Options, args: string[], shots: Shot[], out: string): Promise<void> {
  const state = physical(await output(["mktemp", "-d", "/tmp/chasm-shoot.XXXXXX"]));
  const logs = await output(["mktemp", "-d"]);
  const log = `${logs}/demo.log`;
  const fd = openSync(log, "w");
  const job = start(
    [stage.demoApp, "up", "--local", "--foreground", "--no-build", ...args, "--control", "--state", state], fd,
  );
  closeSync(fd);
  up = { job, state, logs };
  const ready = () => readFileSync(log).includes("chasm-app: ready");
  // A failed setup tears itself down and exits.
  while (!ready() && job.ended() === undefined) await stage.sleep(0.1);
  if (!ready()) {
    write(2, readFileSync(log));
    die(`shoot: the demo didn't start; its log: ${log}`);
  }
  options.story = "";
  const record = await stage.load(state, options);
  const demo = { dir: state, iso: stage.isolation(state), record };
  for (const { name, size, open, close } of shots) {
    await stage.control(`size ${size}`, { quiet: true });
    await open(demo);
    // What the scene opened arrives over the next few frames.
    await stage.sleep(2);
    const file = `${out}/${name}.png`;
    await stage.control(`capture ${file}.tmp`, { quiet: true });
    const native = (await output(["sips", "-g", "pixelWidth", `${file}.tmp`])).match(/pixelWidth: (\d+)/)?.[1];
    const width = Number.parseFloat(size.replace(/x[^x]*$/, "")) || 0;
    const wanted = String(Math.trunc(width * Number(options.scale) + 0.5));
    if (native !== wanted &&
        (await run(["sips", "--resampleWidth", wanted, `${file}.tmp`], { stdout: "null" })) !== 0) {
      die(`cannot scale ${name}`);
    }
    renameSync(`${file}.tmp`, file);
    print(file);
    await close();
    await stage.sleep(0.5);
  }
  await scan(state, out, shots.map(({ name }) => `${name}.png`), options.story);
  await shootDown();
}

/** The scenes `list` names, separated by commas or spaces. */
function chosen(list: string, agents: string[]): string[] {
  const all = [...stage.SCENES, ...agents];
  const names = list.split(/[,\s]+/).filter(Boolean).flatMap((name) => (name === "agents" ? agents : [name]));
  names.forEach((name, i) => {
    if (!all.includes(name)) {
      die(`no scene ${name}; one of: ${stage.SCENES.join(" ")} ${agents.join(" ")}, or agents for all of the latter`);
    }
    if (names.indexOf(name) !== i) die(`shoot: duplicate scene ${name}`);
  });
  if (names.length === 0) die("shoot: no scenes requested");
  return names;
}

export async function shoot(options: Options): Promise<void> {
  if (linux) die("shoot needs macOS Vision to scan the captures");
  const { args, state } = options;
  if (args.length !== 1 || state) usage();
  options.size ||= "1440x900";
  options.scale ||= "2";
  const agents = stage.agentScenes;
  const names = chosen(options.scenes || stage.SCENES.join(" "), agents.map(({ name }) => name));
  mkdirSync(args[0]!, { recursive: true });
  const out = physical(args[0]!);
  if (options.build) {
    await lockBuild();
    try {
      await build(["-p", "chasm-app", "--features", "demo-capture"]);
    } finally {
      releaseLock();
    }
  }
  onExit(shootDown);
  // The showcase's scenes in one demo, then each story's in a demo of its
  // own.
  const showcase = names.filter((name) => stage.SCENES.includes(name));
  if (showcase.length > 0) {
    await shootGroup(options, ["--scenario", "showcase", "--clock", "frozen", "--paused"], showcase.map((name) => ({
      name,
      size: options.size,
      open: (demo) => stage.scene(demo, name),
      close: () => stage.undoScene(name),
    })), out);
  }
  for (const story of new Set(agents.map((agent) => agent.story))) {
    const group = agents.filter((agent) => agent.story === story && names.includes(agent.name));
    if (group.length === 0) continue;
    await shootGroup(options, ["--scenario", "agents", "--story", story], group.map((agent) => ({
      name: agent.name,
      size: agent.size || options.size,
      open: (demo) => agentScene(demo, agent),
      close: () => undoAgentScene(agent),
    })), out);
  }
}
