// What setting up the scenarios' fixtures shares.
import { chmodSync, existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { linux, type Env } from "./env";
import type { Demo } from "./fixture";
import { die } from "./output";
import { capture } from "./proc";
import { pause } from "./signals";
import { assignments } from "./text";

/** Writes `text` to `path`, in directories made for it. */
export function write(path: string, text: string, mode?: number): void {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, text);
  if (mode !== undefined) chmodSync(path, mode);
}

/** Waits up to `seconds` for `path`, and tells whether it is there. */
export async function appears(path: string, seconds: number): Promise<boolean> {
  const end = Date.now() + seconds * 1000;
  while (!existsSync(path)) {
    if (Date.now() > end) return false;
    await pause(50);
  }
  return true;
}

/** Writes demo.env, by which demo-app knows that the setup has finished. */
export function writeRecord(fixture: string, lines: string[]): void {
  writeFileSync(`${fixture}/demo.env.tmp`, `${lines.join("\n")}\n`);
  renameSync(`${fixture}/demo.env.tmp`, `${fixture}/demo.env`);
}

/** A fixture as its scenario reaches it: its directory, and the environment
 * that its programs run in, which is not this process's when a demo is
 * driven from outside. */
export interface Stage {
  fixture: string;
  env: Env;
}

/** The stage of `demo`, whose environment is its isolation alone. */
export function stageOf({ dir, iso }: Demo): Stage {
  return { fixture: dir, env: assignments(iso) };
}

/** Runs `argv` for `stage` and returns what it prints. Its failure ends the
 * script. chasmd and its agents outlive the setup that holds the lock, so
 * they don't get it. */
export async function run({ env }: Stage, argv: string[], more: Env = {}): Promise<string> {
  const { status, out } = await capture(argv, { env: { ...env, ...more }, unlocked: true });
  if (status !== 0) die(`${argv.join(" ")}: exit status ${status}`);
  return out;
}

export async function ctl(stage: Stage, ...args: string[]): Promise<string> {
  return run(stage, [`${stage.fixture}/bin/chasm`, "ctl", ...args]);
}

/** Sets the demo clock and waits out chasm's reread of it. */
export async function setClock({ fixture }: Stage, ms: number): Promise<void> {
  writeFileSync(`${fixture}/clock.new`, `${ms}\n`);
  renameSync(`${fixture}/clock.new`, `${fixture}/clock`);
  await pause(120);
}

export async function waitFor(path: string, what: string): Promise<void> {
  if (!(await appears(path, 30))) die(`timed out waiting for ${what}`);
}

/** Waits for the `n`th process of the fake agent with directory `fake` to
 * exit. */
export async function waitExit(fake: string, n: number, what: string): Promise<void> {
  const record = `${fake}/record-${n}`;
  await waitFor(record, what);
  const { pid } = JSON.parse(readFileSync(record, "utf8")) as { pid: number };
  const end = Date.now() + 30_000;
  for (;;) {
    try {
      process.kill(pid, 0);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ESRCH") return;
      throw error;
    }
    if (Date.now() > end) die(`${what} didn't finish`);
    await pause(50);
  }
}

/** Starts a session of `harness` in `cwd` and returns its id. */
export async function newSession(stage: Stage, cwd: string, harness: string): Promise<string> {
  const answer = await ctl(stage, "act", "new-session", "--cwd", cwd, "--harness", harness);
  return findSession(JSON.parse(answer)) ?? die(`no session in ${answer}`);
}

/** The session id in an act's answer. */
function findSession(answer: unknown): string | undefined {
  const stack = [answer];
  while (stack.length > 0) {
    const value = stack.pop();
    if (typeof value !== "object" || value === null) continue;
    for (const [name, field] of Object.entries(value)) {
      if (["session", "session_id", "id"].includes(name) && typeof field === "string" && field.length > 8) return field;
      stack.push(field);
    }
  }
  return undefined;
}

// The terminals' family on the maintainer's Mac, so Linux screenshots look
// like it where it is installed.
const TERMINAL_FONT = "IoskeleyMonoTerm Nerd Font Mono";

/** Whether fontconfig has `family`; only Linux asks it. */
async function installed(family: string): Promise<boolean> {
  if (!linux) return false;
  const { out } = await capture(["timeout", "10", "fc-list", family, "family"], { stderr: "null", unlocked: true });
  return out.split("\n").some((line) => line.split(",").includes(family));
}

/** Writes the isolated home's chasm config, terminal shell `shell` and font,
 * zsh setup and git identity. */
export async function homeConfig({ fixture }: Stage, shell: string): Promise<void> {
  const home = `${fixture}/home`;
  const font = (await installed(TERMINAL_FONT)) ? `  font_family: ${TERMINAL_FONT}\n` : "";
  // A simulated turn can stay paused indefinitely on a shared worker.
  const power = linux ? "power: { keep_awake: off }\n" : "";
  write(
    `${home}/.config/chasm/config.yaml`,
    `project_roots: [${home}/code]\nterminal:\n  shell: ${home}/.local/bin/demo-shell\n${font}${power}`,
  );
  write(`${home}/.local/bin/demo-shell`, shell, 0o755);
  write(`${home}/.zshrc`, "unset HISTFILE\nSAVEHIST=0\nPROMPT='%F{cyan}%1~%f %F{magenta}❯%f '\nRPROMPT=''\n");
  write(
    `${home}/.gitconfig`,
    "[user]\n\tname = Mira Okafor\n\temail = mira@fernhill.example\n[init]\n\tdefaultBranch = main\n",
  );
}
