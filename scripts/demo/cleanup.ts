// Taking demos and other leftover channels down: `down`, `reap`, and what a
// demo does when it ends. Only processes proven to be a channel's are
// signaled. On Linux demo_linux.py does all of it.
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { env, linux, root, runtimeRoot, uid } from "./env";
import { dataRoot, isDirectory, isFile, linuxFixture } from "./fixture";
import { die, print, say } from "./output";
import { capture, run, sleep } from "./proc";
import { dirname, leaf, pairs, values } from "./text";

/** In a demo channel's data directory: the worktree it was started from
 * and its fixture. */
export const OWNER_FILE = "demo-owner";
/** In a fixture's bin: the channel its staged binaries run on. */
export const STAGE_MARK = ".channel";
export const CHASM_BINS = [
  "chasm-app", "chasmd", "chasm-shim", "fake-claude", "fake-agy", "fake-pi", "fake-codex",
];
const MAX_SIGNALS = 60;
let signals = 0;

type Role = "app" | "chasmd" | "agent" | "shim";
type Pid = string;

interface Process {
  pid: Pid;
  parent: Pid;
  exe: string;
}

/** A look at the processes there are. */
interface Look {
  processes: Process[];
  /** The arguments and environment of each of chasm's processes and shims'
   * children, after its pid: all of those that can be a channel's. */
  commands: string[];
}

/** What a reap knows before it signals anything. */
interface Survey {
  look: Look;
  /** The channels chasm's processes name. */
  named: string[];
}

/** What `down` and `reap` are asked for. */
export interface Cleanup {
  dryRun: boolean;
  /** A checkout to treat as gone already, or "". */
  leaving: string;
}

const isBin = (exe: string) => CHASM_BINS.includes(leaf(exe));

// Where chasm's worktrees and the checkouts beside the main one live.
const beside = dirname(root);
const worktrees = beside.endsWith("__worktrees") ? beside : `${root}__worktrees`;
const mainCheckout = worktrees.slice(0, -"__worktrees".length);
const checkouts = dirname(mainCheckout);

/** Whether `channel` may be torn down: a valid name, and not one of the
 * user's own. */
function reapable(channel: string): boolean {
  return /^[a-z0-9][a-z0-9_-]*$/.test(channel) && channel !== "stable" && channel !== "dev-chasm";
}

/** The fixture that demo channel `channel`'s pointer names, or "". */
function pointerFixture(channel: string): string {
  const pointer = `${dataRoot()}/${channel}/${OWNER_FILE}`;
  return isFile(pointer) ? values(readFileSync(pointer, "utf8"), "fixture") : "";
}

function stagedFor(exe: string): string | undefined {
  const mark = `${dirname(exe)}/${STAGE_MARK}`;
  return isFile(mark) ? readFileSync(mark, "utf8").replace(/\n+$/, "") : undefined;
}

/** The target directory of `exe` that mbx manages (a checkout's `target`
 * links to <cache>/mbx/targets/vN/<key>/, and a process runs from there). */
function mbxTarget(exe: string): string | undefined {
  return exe.match(/^(.*\/mbx\/targets\/v[0-9]+\/[0-9a-f]{64})\//s)?.[1];
}

/** The chasm checkout that mbx's record of `exe`'s target names, if it is
 * one's and mbx hasn't removed the record. */
function mbxHome(exe: string): string | undefined {
  const target = mbxTarget(exe);
  if (!target || !isFile(`${target}.json`)) return undefined;
  const named = readFileSync(`${target}.json`, "utf8").split("\n").flatMap((line) => {
    const match = line.match(/.*"workspace_root"\s*:\s*"([^"]*)"/);
    return match ? [match[1]!] : [];
  });
  const workspace = named.join("\n");
  return workspace.includes("/chasm__worktrees/") || workspace === mainCheckout ? workspace : undefined;
}

/** Whether mbx has removed `exe`'s target with its record: whose checkout
 * it was is unknown, and mbx also removes a live checkout's unused target,
 * so it proves nothing about the channel. */
function mbxGone(exe: string): boolean {
  const target = mbxTarget(exe);
  return target !== undefined && !existsSync(target) && !existsSync(`${target}.json`);
}

const soakChannel = (dir: string) => `soak-${dir.toLowerCase()}`;

/** Whether `exe` may be one of `channel`'s processes: a chasm binary built
 * in a chasm worktree (also from mbx's cache), a demo's copy, or one under
 * /tmp in a directory of the channel's. */
function chasmExe(exe: string, channel: string): boolean {
  if (!isBin(exe)) return false;
  // A demo's copies, in its fixture's bin, which names its channel, or
  // which the channel's pointer names, if the fixture is gone.
  if (exe.includes("/") && stagedFor(exe) === channel) return true;
  const fixture = pointerFixture(channel);
  if (fixture && exe === `${fixture}/bin/${leaf(exe)}`) return true;
  if (/\/chasm__worktrees\/.*\/target\//s.test(exe)) return true;
  if (mbxHome(exe) !== undefined || mbxGone(exe)) return true;
  if (!exe.startsWith("/tmp/") && !exe.startsWith("/private/tmp/")) return false;
  if (exe.includes(`/${channel}/`)) return true;
  // The soak's copies, in /private/tmp/chasm-soak.XXXXXX for soak-xxxxxx.
  const dir = exe.replace(/^\/private/, "").replace(/^\/tmp\//, "").replace(/\/.*$/s, "");
  return dir.startsWith("chasm-soak.") && soakChannel(dir.slice("chasm-soak.".length)) === channel;
}

async function ps(...args: string[]): Promise<string | undefined> {
  const { status, out } = await capture(["ps", ...args], { stderr: "null" });
  return status === 0 ? out : undefined;
}

/** Whether `pid`'s environment or arguments name `channel`. */
async function namesChannel(pid: Pid, channel: string): Promise<boolean> {
  const command = await ps("-ww", "-E", "-o", "command=", "-p", pid);
  if (command === undefined) return false;
  return (
    ` ${command} `.includes(` CHASM_CHANNEL=${channel} `) ||
    command.includes(`/chasm/${channel}/`) ||
    command.includes(`/chasm-${uid}/${channel}/`)
  );
}

async function exeOf(pid: Pid): Promise<string | undefined> {
  return (await ps("-o", "comm=", "-p", pid))?.replace(/^ +/, "");
}

const isPid = (pid: string) => /^[0-9]+$/.test(pid) && Number(pid) > 1;

/** Whether `pid` is `channel`'s: a chasm process naming the channel, or a
 * child of such a shim that names it too. */
async function owns(channel: string, pid: Pid): Promise<boolean> {
  if (!isPid(pid) || !reapable(channel)) return false;
  const exe = await exeOf(pid);
  if (exe === undefined || !(await namesChannel(pid, channel))) return false;
  if (chasmExe(exe, channel)) return true;
  const parent = (await ps("-o", "ppid=", "-p", pid))?.replaceAll(" ", "") ?? "";
  if (!isPid(parent)) return false;
  const shim = await exeOf(parent);
  return (
    shim !== undefined && leaf(shim) === "chasm-shim" && chasmExe(shim, channel) &&
    (await namesChannel(parent, channel))
  );
}

async function look(): Promise<Look> {
  const { status, out } = await capture(["ps", "-axo", "pid=,ppid=,comm="]);
  if (status !== 0) die(`ps exited ${status}`);
  const processes = out.split("\n").flatMap((line) => {
    const match = line.match(/^\s*(\d+)\s+(\d+)\s+(.*?)\s*$/);
    return match ? [{ pid: match[1]!, parent: match[2]!, exe: match[3]! }] : [];
  });
  const shims = processes.filter(({ exe }) => leaf(exe) === "chasm-shim").map(({ pid }) => pid);
  const pids = processes.filter(({ exe, parent }) => isBin(exe) || shims.includes(parent)).map(({ pid }) => pid);
  if (pids.length === 0) return { processes, commands: [] };
  const commands = await capture(["ps", "-ww", "-E", "-o", "pid=,command=", "-p", pids.join(",")], { stderr: "null" });
  return { processes, commands: commands.out.split("\n") };
}

/** `channel`'s live processes, each with its role: an agent is a shim's
 * child or a fake agent. */
async function channelProcesses(channel: string, seen?: Look): Promise<{ role: Role; pid: Pid }[]> {
  const { processes, commands } = seen ?? (await look());
  // Only those whose environment or arguments hold the channel's name can
  // be its, as owns() checks.
  const named = new Set(commands.filter((line) => line.includes(channel)).map((line) => line.trim().split(/\s/)[0]!));
  const roles: Record<string, Role> = { "chasm-app": "app", chasmd: "chasmd", "chasm-shim": "shim" };
  const found: { role: Role; pid: Pid }[] = [];
  const shims: Pid[] = [];
  for (const { pid, exe } of processes) {
    if (!isBin(exe) || !named.has(pid) || !(await owns(channel, pid))) continue;
    const role = roles[leaf(exe)] ?? "agent";
    if (role === "shim") shims.push(pid);
    found.push({ role, pid });
  }
  for (const { pid, parent, exe } of processes) {
    if (shims.includes(parent) && !isBin(exe) && named.has(pid) && (await owns(channel, pid))) {
      found.push({ role: "agent", pid });
    }
  }
  return found;
}

/** Sends `signal` to `pid` if it is still `channel`'s, or says it would. */
async function signalProcess(signal: "TERM" | "KILL", pid: Pid, channel: string, dryRun: boolean): Promise<void> {
  if (!(await owns(channel, pid))) return;
  const exe = (await exeOf(pid)) ?? "";
  if (dryRun) {
    print(`would send SIG${signal} to ${pid} ${exe}`);
    return;
  }
  if (signals >= MAX_SIGNALS) die(`stopping: ${MAX_SIGNALS} signals sent this run`);
  signals++;
  print(`SIG${signal} ${pid} ${exe}`);
  try {
    process.kill(Number(pid), `SIG${signal}`);
  } catch {
    // Gone since, which the caller waits for.
  }
}

/** Waits up to five seconds for `pids` of `channel` to be gone. */
async function waitGone(channel: string, pids: Pid[]): Promise<boolean> {
  for (let i = 0; i < 50; i++) {
    let left = false;
    for (const pid of pids) {
      if ((await owns(channel, pid)) && !(await exeOf(pid))?.startsWith("(")) left = true;
    }
    if (!left) return true;
    await sleep(0.1);
  }
  return false;
}

/** Ends `channel`'s processes: the app first, which would start chasmd
 * again, then chasmd, which would start agents again, then the agents and
 * the shims that ran them. SIGKILL for those outlasting SIGTERM. Whether
 * none are left. */
async function stopChannel(channel: string, dryRun: boolean, survey?: Survey): Promise<boolean> {
  // During reap, a channel no chasm process named has none to stop.
  if (survey && !survey.named.includes(channel)) return true;
  // Looked at again only once some were signaled.
  let listed = await channelProcesses(channel, survey?.look);
  for (const role of ["app", "chasmd", "agent", "shim"] as const) {
    const pids = listed.filter((process) => process.role === role).map(({ pid }) => pid);
    if (pids.length === 0) continue;
    for (const pid of pids) await signalProcess("TERM", pid, channel, dryRun);
    if (dryRun) continue;
    if (!(await waitGone(channel, pids))) {
      for (const pid of pids) await signalProcess("KILL", pid, channel, dryRun);
    }
    await waitGone(channel, pids);
    listed = await channelProcesses(channel);
  }
  return dryRun || listed.length === 0;
}

/** Removes `path`, or says it would. Whether that worked. */
async function remove(path: string, dryRun: boolean): Promise<boolean> {
  if (!existsSync(path)) return true;
  if (dryRun) {
    print(`would remove ${path}`);
    return true;
  }
  return (await run(["rm", "-rf", path])) === 0;
}

/** Ends `channel`'s processes and removes its directories, and `fixture`
 * if given. Keeps them all if processes are left. */
async function downChannel(channel: string, fixture: string, dryRun: boolean, survey?: Survey): Promise<boolean> {
  if (!reapable(channel)) die(`refusing to tear down channel ${channel}`);
  if (!(await stopChannel(channel, dryRun, survey))) {
    say(`processes of ${channel} are left; keeping its directories`);
    return false;
  }
  if (channel.startsWith("test-")) {
    // Its data directory is in the test's own temporary home. Asked again
    // just before: a live test's directory is never removed.
    const owner = testOwner(channel);
    if (owner === undefined || !gone(owner)) return false;
  } else {
    await remove(`${dataRoot()}/${channel}`, dryRun);
  }
  await remove(`${runtimeRoot}/${channel}`, dryRun);
  return fixture === "" || remove(fixture, dryRun);
}

/** Stops the current channel and deletes its directories and `fixture`.
 * Whether nothing of it is left. */
export async function teardown(fixture: string, dryRun: boolean): Promise<boolean> {
  if (linux) {
    await linuxFixture("down", fixture, String(dryRun));
    return true;
  }
  const channel = env.CHASM_CHANNEL ?? "";
  // Setup failed before choosing the channel: nothing runs on it.
  if (!channel.startsWith("demo-")) return remove(fixture, dryRun);
  return downChannel(channel, fixture, dryRun);
}

/** Why `channel` is left over, if it is: the worktree or soak directory it
 * belongs to is gone, or one of its processes runs a deleted executable. */
async function leftover(channel: string, leaving: string, survey: Survey): Promise<string | undefined> {
  // A test's channel names its process's pid first among its numbers
  // (test-gd-<pid>-<n>): it is left over once that process is gone, and
  // never otherwise.
  if (channel.startsWith("test-")) {
    const pid = testOwner(channel);
    return pid !== undefined && gone(pid) ? `its test process ${pid} is gone` : undefined;
  }
  const pointer = `${dataRoot()}/${channel}/${OWNER_FILE}`;
  if (isFile(pointer)) {
    const owner = new Map(pairs(readFileSync(pointer, "utf8")));
    const checkout = owner.get("root");
    const fixture = owner.get("fixture");
    if (checkout && departed(checkout, leaving)) return `its worktree ${checkout} is gone`;
    if (fixture && !isDirectory(fixture)) return `its fixture ${fixture} is gone`;
  } else if (channel.startsWith("dev-")) {
    const name = channel.slice("dev-".length);
    if (departed(`${worktrees}/${name}`, leaving) && departed(`${checkouts}/${name}`, leaving)) {
      return `no checkout ${name} in ${worktrees} or ${checkouts}`;
    }
  } else if (channel.startsWith("soak-")) {
    const dirs = list("/private/tmp").filter((name) => name.startsWith("chasm-soak."));
    if (!dirs.some((name) => soakChannel(name.slice("chasm-soak.".length)) === channel)) {
      return "its soak directory is gone";
    }
  }
  let found = false;
  // Whether every process runs from a target mbx has removed since.
  let stranded = true;
  if (survey.named.includes(channel)) {
    for (const { role, pid } of await channelProcesses(channel, survey.look)) {
      found = true;
      const exe = await exeOf(pid);
      if (exe === undefined) continue;
      // Not the executable itself: a build replaces it.
      const dir = exeHome(exe);
      if (dir !== undefined && departed(dir, leaving)) return `${role} ${pid} runs from ${dir}, which is gone`;
      if (isBin(exe) && !mbxGone(exe)) stranded = false;
    }
  }
  // A demo without its data directory, which a live demo always has.
  if (channel.startsWith("demo-") && !existsSync(`${dataRoot()}/${channel}`)) {
    if (!found) return "only its runtime directory is left";
    if (stranded) return "its data directory is gone and it runs from targets mbx removed";
  }
  return undefined;
}

/** Whether no process has pid `pid`: the system says so, and not that it
 * may not be signaled. */
function gone(pid: number): boolean {
  if (pid > 0x7fffffff) return false;
  try {
    process.kill(pid, 0);
    return false;
  } catch (error) {
    return (error as NodeJS.ErrnoException).code === "ESRCH";
  }
}

/** The pid test channel `channel` names: the first of its dash-separated
 * fields that is a number, if more than 1. */
function testOwner(channel: string): number | undefined {
  const field = channel.slice("test-".length).split("-").find((part) => /^[0-9]+$/.test(part));
  return field !== undefined && Number(field) > 1 ? Number(field) : undefined;
}

/** Whether checkout or directory `dir` is gone, or in the one leaving. */
function departed(dir: string, leaving: string): boolean {
  return !isDirectory(dir) || (leaving !== "" && (dir === leaving || dir.startsWith(`${leaving}/`)));
}

/** The worktree or /tmp directory that `exe` was put in. */
function exeHome(exe: string): string | undefined {
  if (exe.includes("/") && stagedFor(exe) !== undefined) return exe.slice(0, exe.lastIndexOf("/bin/"));
  return (
    exe.match(/^(.*\/chasm__worktrees\/[^/]+)\/target\//s)?.[1] ??
    mbxHome(exe) ??
    exe.match(/^((?:\/private)?\/tmp\/[^/]+)\//)?.[1]
  );
}

function list(dir: string): string[] {
  try {
    return readdirSync(dir).filter((name) => !name.startsWith(".")).sort();
  } catch {
    return [];
  }
}

/** Tears down every channel left over by a gone worktree. On Linux, `keep`
 * is a fixture to leave alone. */
export async function reap({ dryRun, leaving }: Cleanup, keep = ""): Promise<void> {
  if (linux) {
    await linuxFixture("reap", String(dryRun), leaving, keep);
    return;
  }
  // One look at the processes for every channel, until one is signaled.
  const seen = await look();
  const commands = seen.commands.join("\n");
  const names = (pattern: RegExp) => [...new Set([...commands.matchAll(pattern)].map((match) => match[1]!))].sort();
  const survey: Survey = {
    look: seen,
    named: names(new RegExp(`(?:CHASM_CHANNEL=|/chasm/|/chasm-${uid}/)([a-z0-9][a-z0-9_-]*)`, "g")),
  };
  const channels = new Set(
    [dataRoot(), runtimeRoot].flatMap((dir) => list(dir).filter((name) => isDirectory(`${dir}/${name}`))),
  );
  // Those whose directories are gone but whose processes run, too.
  for (const channel of names(/CHASM_CHANNEL=([a-z0-9][a-z0-9_-]*)/g)) channels.add(channel);
  for (const channel of channels) {
    if (!reapable(channel)) continue;
    const reason = await leftover(channel, leaving, survey);
    if (reason === undefined) continue;
    print(`reaping ${channel}: ${reason}`);
    let fixture = channel.startsWith("test-") ? "" : pointerFixture(channel);
    // Only a fixture that is this channel's.
    if (!isFile(`${fixture}/demo.env`) ||
        !readFileSync(`${fixture}/demo.env`, "utf8").split("\n").includes(`channel=${channel}`)) {
      fixture = "";
    }
    await downChannel(channel, fixture, dryRun, survey);
  }
}
