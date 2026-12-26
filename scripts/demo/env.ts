// The environment and what follows from it: where the checkout is, and
// which system this is.
import { statSync } from "node:fs";
import { dirname, isAbsolute, join } from "node:path";

export type Env = Record<string, string | undefined>;

/** This process's environment, which children get unless given another. */
export const env: Env = process.env;

const main = join(import.meta.dir, "main.ts");

/** The checkout, by the path it was reached by: main.ts's first argument,
 * as Bun resolves symlinks in its own path. */
export const root = process.argv[1] === main ? process.argv[2]! : dirname(dirname(import.meta.dir));

/** How the script was started, before Bun: main.ts's second argument, as
 * scripts/demo-app writes it. */
const started = process.argv[1] === main ? process.argv[3]! : "";
/** The soft limit on open files: a number or "unlimited". */
export const fileLimit = started.split(",")[0]!;
export const ignoresPipe = started.endsWith(",nopipe");

/** What runs the code here again, on `args`. Bun reads no .env or
 * bunfig.toml of the directory it runs in. */
export function self(...args: string[]): string[] {
  return [process.execPath, "--no-env-file", "--config=/dev/null", main, root, started, ...args];
}

export const demoApp = `${root}/scripts/demo-app`;
export const linux = process.platform === "linux";

/** The causes a beacon agent of the lab raises. */
export const CAUSES = [
  "approval",
  "question",
  "plan",
  "rate-limit",
  "fail",
  "done",
  "interrupt",
  "long",
  "work",
  "skill",
  "skill-fail",
];

export const keys = linux
  ? { prefix: "ctrl-f", palette: "ctrl-shift-p", search: "ctrl-shift-s" }
  : { prefix: "ctrl-f", palette: "shift-cmd-p", search: "cmd-k" };

/** What of the caller's environment reaches the demo, and a routed demo's
 * worker. */
const DEMO_VARS = [
  "CHASM_DEMO_AGY",
  "CHASM_DEMO_CLAUDE",
  "CHASM_DEMO_DECORATIONS",
  "CHASM_DEMO_IDLE_SECS",
  "CHASM_DEMO_LAUNCH_RECORD",
  "CHASM_DEMO_LAUNCH_RECORD_MS",
  "CHASM_DEMO_LAUNCH_SLOW",
  "CHASM_DEMO_STILL",
  "CHASM_DEVICE_SCRIPT",
  "CHASM_DEVICE_SHIM_BIN",
  "CHASM_STREAM_REVEAL",
  "CHASM_HEADLESS_ARCHIVE",
];

export function demoVars(): string[] {
  return DEMO_VARS.filter((name) => env[name]).map((name) => `${name}=${env[name]}`);
}

export const uid = process.geteuid!();
/** Where a channel's runtime directory is, as chasm_core::channel says. */
export const runtimeRoot = `/tmp/chasm-${uid}`;

function sameFile(a: string, b: string): boolean {
  try {
    const [x, y] = [statSync(a), statSync(b)];
    return x.dev === y.dev && x.ino === y.ino;
  } catch {
    return false;
  }
}

/** Sets the variables a shell would set for itself and its children. */
export function shellVars(): void {
  const { PWD } = env;
  if (!PWD || !isAbsolute(PWD) || !sameFile(PWD, ".")) {
    try {
      env.PWD = process.cwd();
    } catch {
      // The directory is gone, which leaves PWD as it was.
    }
  }
  env.SHLVL = String((Number.parseInt(env.SHLVL ?? "", 10) || 0) + 1);
}

/** Enters `dir`, as children see too. */
export function chdir(dir: string): void {
  process.chdir(dir);
  env.OLDPWD = env.PWD;
  env.PWD = dir;
}
