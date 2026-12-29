// The commands that drive a running demo's app and agents.
import { appendFileSync, existsSync, mkdirSync, readdirSync, writeFileSync } from "node:fs";
import { play } from "./agents/play";
import { CAUSES, chdir, env, linux } from "./env";
import {
  chasm, contents, control, controlOutput, ctl, fullPath, isDirectory, isFile, isolated, logical, open, pngSize,
  recorded, recordHasLine, type Demo,
} from "./fixture";
import { usage, type Driving, type Options } from "./options";
import { die, exit, print } from "./output";
import { must, output, run, sleep } from "./proc";
import { stageOf } from "./setup";
import { onExit } from "./signals";
import { NUMBER } from "./text";

/** How many arguments each command takes, at least and at most. */
const ARGUMENTS: Record<Driving, [number, number]> = {
  front: [0, 0],
  back: [0, 0],
  opened: [0, 0],
  "port-menus": [0, 0],
  revealed: [0, 0],
  clipboard: [0, 0],
  edited: [0, 0],
  close: [0, 0],
  reopen: [0, 0],
  windows: [0, 0],
  update: [1, Infinity],
  relaunch: [1, Infinity],
  notifications: [1, Infinity],
  refer: [1, Infinity],
  keys: [1, Infinity],
  shot: [1, 1],
  move: [2, 3],
  click: [2, 4],
  scroll: [4, 4],
  drag: [4, 5],
  release: [2, 2],
  "wait-id": [1, 1],
  "click-id": [1, 1],
  paste: [1, 1],
  drop: [3, Infinity],
  pick: [1, Infinity],
  frames: [3, Infinity],
  film: [4, 4],
  device: [1, Infinity],
};

export function takesArguments(command: Driving, count: number): boolean {
  const [least, most] = ARGUMENTS[command];
  return count >= least && count <= most;
}

/** What `shot` reaches the app through. */
export const app = { control, controlOutput };

const ask = (request: string) => app.control(request, { quiet: true });

/** Runs `command`, whose demo is loaded, with a fit number of arguments. */
export async function drive(command: Driving, options: Options): Promise<void> {
  const { args, size } = options;
  switch (command) {
    case "front":
      if (options.visible) return control(size ? `front ${size}` : "front");
      if (options.active || options.inactive) {
        if (size) await ask(`size ${size}`);
        return control(options.active ? "active" : "inactive");
      }
      return control(size ? `size ${size}` : "frame");
    case "keys":
      return ask(`keys ${args.join(" ")}`);
    case "wait-id":
    case "click-id":
      if (!/^[a-zA-Z0-9_:.-]+$/.test(args[0]!)) die("expected a target ID");
      return control(`${command} ${args[0]}`, { quiet: command === "click-id" });
    case "scroll":
      if (!args.every((arg) => NUMBER.test(arg.replace(/^-/, "")))) usage();
      if (args[0]!.startsWith("-") || args[1]!.startsWith("-")) usage();
      return ask(`scroll ${args.join(" ")} 1 0`);
    case "move":
    case "click": {
      if (!NUMBER.test(args[0]!) || !NUMBER.test(args[1]!)) usage();
      // Then the optional button (click only) and modifier, in that order.
      const rest = ` ${args.slice(2).join(" ")} `.replaceAll("  ", " ");
      const button = command === "click" && /^ (right|middle|double|triple)( (cmd|shift|alt))? $/.test(rest);
      if (!/^ ?$/.test(rest) && !/^ (cmd|shift|alt) $/.test(rest) && !button) usage();
      return ask(`${command} ${args.join(" ")}`);
    }
    case "opened":
    case "port-menus":
    case "clipboard":
    case "reopen":
    case "windows":
    case "revealed":
    case "edited":
      return control(command);
    case "close":
    case "back":
      return ask(command);
    case "device":
      return control(`device ${args.join(" ")}`);
    case "refer":
      return ask(`refer ${args.join(" ")}`);
    case "update":
    case "relaunch":
    case "notifications":
      return control(`${command} ${args.join(" ")}`);
    case "drag":
    case "release":
      if (!args.every((arg) => NUMBER.test(arg) || (command === "drag" && arg === "hold"))) usage();
      return ask(`${command} ${args.join(" ")}`);
    case "paste": {
      const file = fullPath(args[0]!);
      if (!isFile(file)) die(`no file ${args[0]}`);
      return ask(`${options.asText ? "paste-as-text" : "paste"} ${file}`);
    }
    case "drop":
      return ask(`drop ${args[0]} ${args[1]} ${sendable(args.slice(2)).join(" ")}`);
    case "pick":
      return ask(`pick ${sendable(args).join(" ")}`);
    case "frames":
      return frames(options);
    case "film":
      return film(options);
    case "shot":
      return shot(options);
  }
}

/** The full paths of `files`, which a control request can name. */
function sendable(files: string[]): string[] {
  return files.map((file) => {
    if (!existsSync(file)) die(`no file ${file}`);
    if (/\s/.test(file)) die(`${file}: a path with spaces can't be sent`);
    return fullPath(file);
  });
}

async function frames({ args, every }: Options): Promise<void> {
  const [dir = "", count = "", ...keys] = args;
  if (!/^[1-9][0-9]?$/.test(count)) die("frames: N from 1 to 99");
  if (!/^[0-9]{1,4}$/.test(every)) die("frames: --every MS from 0 to 9999");
  mkdirSync(dir, { recursive: true });
  if (/\s/.test(dir)) die(`${dir}: a path with spaces can't be sent`);
  const out = logical(dir);
  const [first, ...point] = keys;
  if (first === "click") await ask(`capture-click ${out} ${count} ${every} ${point.join(" ")}`);
  else await ask(`capture-keys ${out} ${count} ${every} ${keys.join(" ")}`);
  const drawn = readdirSync(out).filter((name) => /^[0-9][0-9]\.png$/.test(name)).sort();
  for (const name of drawn.length > 0 ? drawn : ["[0-9][0-9].png"]) print(`${out}/${name}`);
}

async function film({ args }: Options): Promise<void> {
  const [dir = "", ...how] = args;
  if (!how.every((arg) => NUMBER.test(arg))) usage();
  if (!(Number(how[0]) > 0 && Number(how[0]) <= 60)) die("film: SECONDS up to 60");
  mkdirSync(dir, { recursive: true });
  if (/\s/.test(dir)) die(`${dir}: a path with spaces can't be sent`);
  await ask(`film ${logical(dir)} ${how.join(" ")}`);
}

/** A new directory for a shot, which goes when the script ends. */
export async function shotDirectory(): Promise<string> {
  const dir = await output(["mktemp", "-d", `${env.TMPDIR || "/tmp"}/shot.XXXXXXXX`]);
  onExit(async () => void (await run(["rm", "-rf", dir])));
  return dir;
}

export async function shot({ args, size, scale }: Options): Promise<void> {
  if (size) await ask(`size ${size}`);
  const native = (await app.controlOutput("info")).split("\n")
    .flatMap((line) => line.match(/.*scale=([^ ]*)/)?.[1] ?? []).join("\n");
  if (scale && !(Number(scale) > 0)) die(`--scale ${scale}: more than 0`);
  const dest = fullPath(args[0]!);
  const file = `${await shotDirectory()}/shot.png`;
  await ask(`capture ${file}`);
  let { status, out: dims } = await pngSize(file);
  if (status !== 0 || !/^[1-9][0-9]* [1-9][0-9]*$/.test(dims)) die("invalid PNG");
  if (scale && !(NUMBER.test(native) && Number(native) === Number(scale))) {
    if (!/^[0-9]+(\.[0-9]+)?$/.test(native) || !(Number(native) > 0)) die("invalid native scale");
    const [width, height] = dims.split(" ")
      .map((side) => Math.trunc((Number(side) * Number(scale)) / Number(native) + 0.5)) as [number, number];
    if (width <= 0 || height <= 0) die("scaled screenshot is too small");
    if (linux) await must(["magick", file, "-resize", `${width}x${height}!`, file]);
    else await must(["sips", "--resampleHeightWidth", String(height), String(width), file], { stdout: "null" });
    ({ status, out: dims } = await pngSize(file));
    if (status !== 0) exit(status);
    if (dims !== `${width} ${height}`) die("cannot scale the screenshot");
  }
  await must(["mv", file, dest]);
  print(`${args[0]} ${dims.replace(" ", "x")}`);
}

const ID = /^[0-9A-Za-z]+$/;

export async function browser(options: Options): Promise<void> {
  const { state, args } = options;
  const [url = "", session = "", side = ""] = args;
  if (!state || args.length < 2 || args.length > 3 || url.startsWith("-") || !ID.test(session) ||
      !["", "right", "down", "left", "up"].includes(side)) {
    usage();
  }
  const demo = await open(options);
  await chasm(demo, [
    "browser", "open", ...(url === "picker" ? [] : [url]), "--agent", session, ...(side ? ["--split", side] : []),
  ]);
}

export async function page(options: Options): Promise<void> {
  const { state, args: [session = "", ...command] } = options;
  if (!state || command.length < 1 || !ID.test(session)) usage();
  const demo = await open(options);
  // Longer than chasm's own wait for the page.
  await chasm(demo, ["browser", ...command, "--agent", session], { timeout: 60 });
}

export async function cli(options: Options): Promise<void> {
  const { state, args: [session = "", path = "", ...command] } = options;
  if (!state || command.length < 1 || !ID.test(session)) usage();
  const demo = await open(options);
  if (session !== "none") demo.iso.push(`CHASM_SESSION=${session}`);
  // In full too, as a shell or an agent in the demo prints it.
  const inside = path === demo.dir || path.startsWith(`${demo.dir}/`);
  if (path.startsWith("/") && !inside) die(`cli: ${path} isn't in the demo, ${demo.dir}`);
  chdir(logical(inside ? path : `${demo.dir}/${path}`));
  await chasm(demo, command, { timeout: 600 });
}

export async function trigger(options: Options): Promise<void> {
  const { state, args } = options;
  if (!state || args.length < 1 || args.length > (args[0] === "review" ? 4 : 2)) usage();
  const demo = await open(options);
  const cause = args[0]!;
  if (cause === "review") {
    const gh = `${demo.dir}/fake/review/gh.py`;
    if (!isFile(gh)) die("trigger review requires a showcase or a lab");
    return must(isolated(demo, [gh, "demo", ...args.slice(1)]));
  }
  let target = args[1] ?? "";
  if (cause === "inbox") {
    if (args.length !== 1) die("trigger: inbox takes no session");
    if (!recordHasLine(demo.dir, "scenario=showcase")) die("trigger inbox requires a showcase");
    return triggerInbox(demo);
  }
  if (options.story) {
    if (args.length !== 1) die("trigger: an agents demo takes a moment only");
    await play(stageOf(demo), cause);
    // The lead's worktree, which shows the moment.
    return ctl(demo, ["layout", "select", recorded(demo.record, "worktree_lead")], { stdout: "null" });
  }
  if (!target) {
    if (CAUSES.includes(cause)) target = recorded(demo.record, `session_${cause.replaceAll("-", "_")}`);
    if (!target) die(`no agent for ${cause}; one of: ${CAUSES.join(" ")}`);
  }
  await ctl(demo, ["act", "send", target, cause]);
}

/** Gives the showcase's inboxes new issues and pull requests: once
 * yard-portal has had its silent first look, its gh reports more of them.
 * Naming the level already in force in the config has chasmd read them
 * again at once. Also adds scratch, a project with no GitHub remote. */
async function triggerInbox(demo: Demo): Promise<void> {
  const looked = `${demo.dir}/fake/inbox-read-yard-portal`;
  for (let i = 0; i < 300 && !existsSync(looked); i++) await sleep(0.1);
  if (!existsSync(looked)) die("trigger inbox: chasmd hasn't looked at yard-portal yet");
  writeFileSync(`${demo.dir}/fake/inbox-new`, "");
  const home = `${demo.dir}/home`;
  const config = `${home}/.config/chasm/config.yaml`;
  if (!/^github:/m.test(contents(config))) {
    appendFileSync(config, "github:\n  show_new: everything\n");
  }
  const scratch = `${home}/code/scratch`;
  const added = !isDirectory(scratch);
  if (added) {
    await must(isolated(demo, ["git", "init", "-q", "-b", "main", scratch]));
    await must(isolated(demo, ["git", "-C", scratch, "commit", "-q", "--allow-empty", "-m", "initial commit"]));
  }
  writeFileSync(`${demo.dir}/fake/inbox-scratch`, added ? `${scratch}\n` : "");
  if (added) await ctl(demo, ["act", "create-shell", scratch], { stdout: "null" });
}
