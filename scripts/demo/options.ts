// The command line.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { BrokenPipe, exit, write } from "./output";
import { NUMBER } from "./text";

/** Commands that ask the app of a running demo for something. */
const DRIVING = [
  "front", "keys", "move", "click", "scroll", "wait-id", "click-id", "opened", "port-menus", "revealed", "edited",
  "clipboard", "refer", "close", "reopen", "windows", "update", "relaunch", "notifications", "drag", "release", "paste", "drop", "pick",
  "shot", "frames", "film", "back", "device",
] as const;
const OTHERS = [
  "trigger", "down", "reap", "browser", "page", "cli", "shoot", "scene", "undo-scene", "scan", "scan-shots",
  "pause", "play", "__inner",
] as const;

export type Driving = (typeof DRIVING)[number];
/** `run` is up, also when the command line names no command. */
export type Command = "run" | Driving | (typeof OTHERS)[number];

export interface Options {
  command: Command;
  /** The command line as given, which a routed demo passes on. */
  given: string[];
  /** What is neither the command nor an option. */
  args: string[];
  headless: boolean;
  build: boolean;
  control: boolean;
  dryRun: boolean;
  visible: boolean;
  active: boolean;
  inactive: boolean;
  asText: boolean;
  paused: boolean;
  /** An __inner run of a temporary fixture, which goes with it. */
  hold: boolean;
  remote: boolean;
  local: boolean;
  foreground: boolean;
  /** A routed up's own, on the worker (see startup.ts). */
  detach: boolean;
  /** Texts are empty when not given. */
  state: string;
  size: string;
  scale: string;
  scenario: string;
  clock: string;
  scenes: string;
  leaving: string;
  /** Where the binaries are on the machine the demo runs on, if not in the
   * checkout's target/debug. */
  binaries: string;
  story: string;
  every: string;
}

const FLAGS = {
  "--control": "control",
  "--headless": "headless",
  "--dry-run": "dryRun",
  "--visible": "visible",
  "--active": "active",
  "--inactive": "inactive",
  "--as-text": "asText",
  "--paused": "paused",
  "--hold": "hold",
  "--remote": "remote",
  "--local": "local",
  "--foreground": "foreground",
  "--detach": "detach",
} as const;
const VALUES = {
  "--state": "state",
  "--size": "size",
  "--scale": "scale",
  "--scenario": "scenario",
  "--clock": "clock",
  "--scenes": "scenes",
  "--leaving": "leaving",
  "--binaries": "binaries",
  "--story": "story",
  "--every": "every",
} as const;

function help(fd: 1 | 2): void {
  try {
    write(fd, readFileSync(join(import.meta.dir, "usage.txt")));
  } catch (error) {
    if (error instanceof BrokenPipe) exit(141);
    throw error;
  }
}

/** Ends the script over a command line it doesn't take. */
export function usage(): never {
  help(2);
  exit(2);
}

export function isDriving(command: Command): command is Driving {
  return (DRIVING as readonly string[]).includes(command);
}

export function parse(given: string[]): Options {
  const options: Options = {
    command: "run", given, args: [],
    headless: false, build: true, control: false, dryRun: false, visible: false, asText: false, paused: false,
    active: false, inactive: false, hold: false, remote: false, local: false, foreground: false, detach: false,
    state: "", size: "", scale: "", scenario: "lab", clock: "", scenes: "", leaving: "", binaries: "", story: "",
    every: "0",
  };
  const rest = [...given];
  if (rest[0] === "up") {
    rest.shift();
  } else if (([...DRIVING, ...OTHERS] as string[]).includes(rest[0] ?? "")) {
    options.command = rest.shift() as Command;
  }
  while (rest.length > 0) {
    const arg = rest.shift()!;
    if (Object.hasOwn(FLAGS, arg)) {
      options[FLAGS[arg as keyof typeof FLAGS]] = true;
    } else if (Object.hasOwn(VALUES, arg)) {
      if (rest.length === 0) usage();
      options[VALUES[arg as keyof typeof VALUES]] = rest.shift()!;
    } else if (arg === "--no-build") {
      options.build = false;
    } else if (arg === "-h" || arg === "--help") {
      help(1);
      exit(0);
    } else if (arg === "--") {
      options.args.push(...rest.splice(0));
    } else if (arg.startsWith("-")) {
      usage();
    } else {
      options.args.push(arg);
    }
  }
  if (!valid(options)) usage();
  if (options.binaries) options.build = false;
  return options;
}

/** Whether every option given goes with the command and has a fit value. */
function valid(o: Options): boolean {
  const { command } = o;
  const routing = o.remote || o.local || o.foreground || o.detach;
  return (
    (o.size === "" || ["front", "shot", "shoot"].includes(command)) &&
    (!(o.visible || o.active || o.inactive) || command === "front") &&
    Number(o.visible) + Number(o.active) + Number(o.inactive) <= 1 &&
    (o.leaving === "" || command === "reap") &&
    (o.binaries === "" || command === "run") &&
    (!o.dryRun || command === "down" || command === "reap") &&
    (!routing || command === "run") &&
    !(o.remote && (o.local || o.foreground)) &&
    (o.scale === "" || (["shot", "shoot"].includes(command) && NUMBER.test(o.scale))) &&
    ["lab", "showcase", "agents"].includes(o.scenario) &&
    ["", "frozen", "live"].includes(o.clock) &&
    (o.story === "" || (o.scenario === "agents" && /^[a-z]+$/.test(o.story)))
  );
}
