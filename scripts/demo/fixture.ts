// A demo's fixture: its record (demo.env), its isolated environment and
// the commands that reach what runs on its channel.
import { accessSync, constants, existsSync, readdirSync, readFileSync, realpathSync, statSync, type Stats } from "node:fs";
import { resolve } from "node:path";
import { demoVars, env, linux, root, runtimeRoot } from "./env";
import type { Options } from "./options";
import { die, exit, say } from "./output";
import { capture, must, output, passedOn, runFor, type Options as RunOptions } from "./proc";
import { basename, dirname, pairs } from "./text";

/** What demo.env records of a finished fixture. */
export type Record = Map<string, string>;

/** What is at `path`, or undefined if that can't be told. */
function info(path: string): Stats | undefined {
  try {
    return statSync(path);
  } catch {
    return undefined;
  }
}

export function isFile(path: string): boolean {
  return info(path)?.isFile() ?? false;
}

export function isDirectory(path: string): boolean {
  return info(path)?.isDirectory() ?? false;
}

/** Whether directory `path` shows no entries, as one that can't be read. */
export function isEmpty(path: string): boolean {
  try {
    return readdirSync(path).length === 0;
  } catch {
    return true;
  }
}

/** The text of file `path`, "" if it can't be read. */
export function contents(path: string): string {
  try {
    return readFileSync(path, "utf8");
  } catch {
    return "";
  }
}

/** Directory `dir` as `cd` names it, with the symlinks in its path, or
 * undefined, having said so, if it can't be entered. */
function entered(dir: string): string | undefined {
  try {
    if (isDirectory(dir)) {
      accessSync(dir, constants.X_OK);
      return resolve(env.PWD ?? "/", dir);
    }
    say(`cd: ${dir}: ${existsSync(dir) ? "Not a directory" : "No such file or directory"}`);
  } catch (error) {
    const { code, message } = error as NodeJS.ErrnoException;
    say(`cd: ${dir}: ${code === "EACCES" ? "Permission denied" : message}`);
  }
  return undefined;
}

export function logical(dir: string): string {
  return entered(dir) ?? exit(1);
}

export function physical(dir: string): string {
  return realpathSync(logical(dir));
}

/** File `path` in full. In a directory that can't be entered it is taken
 * to be in /, where it won't be found. */
export function fullPath(path: string): string {
  return `${entered(dirname(path)) ?? ""}/${basename(path)}`;
}

export async function linuxFixture(...args: string[]): Promise<void> {
  await must(linuxFixtureCommand(...args));
}

export function linuxFixtureCommand(...args: string[]): string[] {
  return ["/usr/bin/python3", "-I", `${root}/scripts/demo_linux.py`, ...args];
}

export function agentsCommand(...args: string[]): string[] {
  return ["/usr/bin/python3", "-I", `${root}/scripts/demo_agents.py`, ...args];
}

/** Reads fixture `dir`'s demo.env and makes its channel the current one.
 * An agents demo's story replaces the one in `options`. */
export async function load(dir: string, options: Options): Promise<Record> {
  if (!isFile(`${dir}/demo.env`)) die(`${dir} holds no finished demo fixture`);
  const record: Record = new Map();
  let channel = "";
  for (const [key, value] of pairs(readFileSync(`${dir}/demo.env`, "utf8"))) {
    if (key === "channel") channel = value;
    if (/^((session|worktree|repo)_[a-z0-9_]+|story|moment)$/.test(key)) record.set(key, value);
  }
  if (!/^demo-[a-z0-9_-]+$/.test(channel)) die(`${dir}/demo.env names no demo channel`);
  if (linux) await linuxFixture("verify", physical(dir), channel);
  options.story = record.get("story") ?? options.story;
  env.CHASM_CHANNEL = channel;
  return record;
}

/** The value `record` has for `name`, which the demo must have. */
export function recorded(record: Record, name: string): string {
  return record.get(name) ?? die(`${name}: unbound variable`);
}

export function recordHasLine(dir: string, line: string): boolean {
  return readFileSync(`${dir}/demo.env`, "utf8").split("\n").includes(line);
}

let dataRootOverride: string | undefined;

/** Where channels keep their data, as chasm_core::channel says. It is the
 * real home's also inside the isolated demo, whose HOME is the fixture's. */
export function dataRoot(): string {
  return dataRootOverride || `${home()}/Library/Application Support/chasm`;
}

export function takeDataRoot(): void {
  dataRootOverride = env.DEMO_DATA_ROOT;
  delete env.DEMO_DATA_ROOT;
  // Fails now if there is none, before anything is done.
  dataRoot();
}

export function home(): string {
  return env.HOME ?? die("HOME: unbound variable");
}

/** The environment of fixture `dir`'s demo, on the current channel, as
 * NAME=VALUE. Nothing of the user's environment reaches it: its own home,
 * user, git and shell configuration, and only system tools besides its own
 * on PATH. */
export function isolation(dir: string): string[] {
  const vars = [
    `HOME=${dir}/home`, "USER=demo", "LOGNAME=demo", "SHELL=/bin/zsh", "TZ=UTC",
    `LANG=${linux ? "C" : "en_US"}.UTF-8`, `TMPDIR=${dir}/tmp`, `XDG_CONFIG_HOME=${dir}/home/.config`,
    `PATH=${dir}/bin:/usr/bin:/bin:/usr/sbin:/sbin`, "GIT_CONFIG_NOSYSTEM=1",
    `CHASM_DEMO_CLOCK=${dir}/clock`, `CHASM_CHANNEL=${env.CHASM_CHANNEL}`,
  ];
  if (linux) {
    // XDG_RUNTIME_DIR stays unset. demo_linux.py claims the fallback
    // runtime directory before launch so reap can discover every fixture.
    vars.push(`XDG_CACHE_HOME=${dir}/home/.cache`, `XDG_DATA_HOME=${dir}/home/.local/share`);
  } else {
    vars.push(`DEMO_DATA_ROOT=${dataRoot()}`);
  }
  return [...vars, ...demoVars()];
}

/** A demo that is set up, and its isolated environment. */
export interface Demo {
  dir: string;
  iso: string[];
  record: Record;
}

/** Fixture `state`'s demo, loaded. */
export async function open(options: Options): Promise<Demo> {
  const record = await load(options.state, options);
  const dir = physical(options.state);
  return { dir, iso: isolation(dir), record };
}

/** Runs `argv` in the isolated environment of `demo`. */
export function isolated(demo: Demo, argv: string[]): string[] {
  return ["env", "-i", ...demo.iso, ...argv];
}

/** Runs `chasm args` in `demo`, for at most `timeout` seconds. */
export async function chasm(
  demo: Demo,
  args: string[],
  { timeout = 15, ...options }: RunOptions & { timeout?: number } = {},
): Promise<void> {
  const file = `${demo.dir}/bin/chasm`;
  if (!existsSync(file)) die(`no ${file}`);
  const ended = await runFor(timeout, isolated(demo, [file, ...args]), options);
  if (ended === undefined) die("chasm timed out");
  if (ended.status !== 0) exit(passedOn(ended));
}

export async function ctl(demo: Demo, args: string[], options: RunOptions = {}): Promise<void> {
  await chasm(demo, ["ctl", ...args], options);
}

function controlCommand(request: string): string[] {
  const socket = `${runtimeRoot}/${env.CHASM_CHANNEL}/dev-control.sock`;
  if (!info(socket)?.isSocket()) {
    die(`no app listens on ${socket}; start it with --control`);
  }
  return ["/usr/bin/python3", "-I", `${root}/scripts/demo_control.py`, socket, request];
}

/** Sends `request` to the app's control socket and prints the fields of
 * its answer, unless `quiet`. */
export async function control(request: string, { quiet = false } = {}): Promise<void> {
  await must(controlCommand(request), { stdout: quiet ? "null" : undefined });
}

export async function controlOutput(request: string): Promise<string> {
  return output(controlCommand(request));
}

/** The size of the PNG at `path`, as "WIDTH HEIGHT". */
export async function pngSize(path: string): Promise<{ status: number; out: string }> {
  if (linux) return capture(["magick", "-regard-warnings", `png:${path}`, "-format", "%w %h\\n", "info:"]);
  const { status, out } = await capture(["sips", "-g", "pixelWidth", "-g", "pixelHeight", path]);
  const field = (name: string) => out.match(new RegExp(`^\\s*${name}: (\\S+)`, "m"))?.[1] ?? "";
  return { status, out: `${field("pixelWidth")} ${field("pixelHeight")}` };
}
