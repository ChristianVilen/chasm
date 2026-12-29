// Routed demos, which run on the Linux worker (see the usage). On the Mac,
// DIR holds only `routed.env`, naming the worker, the fixture there and this
// checkout; the fixture is /tmp/chasm-routed-<id>/fixture on the worker,
// beside the launcher's log and uploaded files (see demo_linux.py).
import { randomBytes } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { demoApp, demoVars, env, linux, root } from "./env";
import { shotDirectory } from "./drive";
import { fullPath, isDirectory, isEmpty, isFile, logical, pngSize } from "./fixture";
import { usage, type Options } from "./options";
import { die, exit, print, say, write } from "./output";
import { capture, captureBytes, must, output, pipeline, run, type Options as RunOptions } from "./proc";
import { basename, dirname, pairs, quote } from "./text";

const HANDLE = "routed.env";
const MIRROR_MARK = "__chasm_mirror__=";
// The Linux worker suspends after 15 idle minutes and only rroute jobs count
// as activity; route one control call through rroute every 10 minutes.
const KEEPALIVE_MS = 10 * 60 * 1000;
const routeCheck = `${root}/scripts/route-check`;

/** Where a routed demo runs. */
interface Worker {
  host: string;
  fixture: string;
  mirror: string;
  touched: number;
  state: string;
}

/** In this checkout's git directory once it has routed a demo, for reap. */
async function routedMark(): Promise<string> {
  // Without one it names a file that isn't there and can't be made.
  return `${(await capture(["git", "-C", root, "rev-parse", "--absolute-git-dir"])).out}/chasm-demo-routed`;
}

/** The command that runs `argv` on the worker, in this checkout's mirror
 * there. */
function onWorker(worker: Worker, argv: string[]): [string[], RunOptions] {
  return [
    [routeCheck, "exec", "--exclude", "history", "--", ...argv],
    { cwd: root, env: { ...env, RROUTE: "1", RROUTE_HOST: worker.host } },
  ];
}

const shQuote = (text: string) => `'${text.replaceAll("'", "'\\''")}'`;

/** The command that runs `argv` straight over SSH in this checkout's mirror
 * on the worker, skipping rroute's mirror sync and slot wait. */
function onWorkerDirect(worker: Worker, argv: string[]): [string[], RunOptions] {
  const cmd = `cd ${shQuote(worker.mirror)} && RROUTE_SIDE=remote exec ${argv.map(shQuote).join(" ")}`;
  return [
    ["ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=5", "-T", "--", worker.host, cmd],
    { cwd: root, stdin: "null" },
  ];
}

const hasHandle = (state: string) => state !== "" && isFile(`${state}/${HANDLE}`);

function writeHandle(state: string, { host, fixture, mirror, touched }: Worker): void {
  const lines = [`host=${host}`, `fixture=${fixture}`, `root=${root}`];
  if (mirror) lines.push(`mirror=${mirror}`);
  if (touched > 0) lines.push(`touched=${touched}`);
  const mask = process.umask(0o077);
  mkdirSync(state, { recursive: true });
  writeFileSync(`${state}/${HANDLE}`, `${lines.join("\n")}\n`);
  process.umask(mask);
}

function load(state: string): Worker {
  const handle = new Map(pairs(readFileSync(`${state}/${HANDLE}`, "utf8")));
  const [host = "", fixture = "", owner = "", mirror = "", touched = ""] =
    ["host", "fixture", "root", "mirror", "touched"].map((key) => handle.get(key));
  if (!/^\/tmp\/chasm-routed-[0-9a-f]{16}\/fixture$/.test(fixture) || !host || host.startsWith("-")) {
    die(`${state}/${HANDLE} names no routed demo`);
  }
  if (mirror && (!mirror.startsWith("/") || /[\r\n]/.test(mirror))) {
    die(`${state}/${HANDLE} has an invalid mirror path`);
  }
  if (owner !== root) die(`${state} is a demo of ${owner}; use its scripts/demo-app`);
  return { host, fixture, mirror, touched: Number(touched) || 0, state };
}

function needsRoute(worker: Worker): boolean {
  return !worker.mirror || Date.now() - worker.touched >= KEEPALIVE_MS;
}

function touch(worker: Worker): void {
  worker.touched = Date.now();
  if (hasHandle(worker.state)) writeHandle(worker.state, worker);
}

/** Wakes the worker if it is asleep, or ends the script with why it can't be
 * reached. */
async function wakeWorker(worker: Worker): Promise<void> {
  const { status, out: why } = await capture(
    [routeCheck, "gate-status"],
    { cwd: root, env: { ...env, RROUTE: "1", RROUTE_HOST: worker.host } },
  );
  if (status !== 0) {
    die(`cannot reach ${worker.host}: ${why || `route-check gate-status exited ${status}`}`);
  }
}

/** Runs a control command on the worker, straight over SSH when its mirror is
 * known and rroute activity is recent, falling back to rroute to refresh idle
 * activity or wake a sleeping worker. */
async function runControl(worker: Worker, argv: string[]): Promise<void> {
  if (needsRoute(worker)) {
    await must(...onWorker(worker, argv));
    touch(worker);
    return;
  }
  const status = await run(...onWorkerDirect(worker, argv));
  if (status === 0) return;
  if (status === 255) {
    await wakeWorker(worker);
    await must(...onWorker(worker, argv));
    touch(worker);
    return;
  }
  exit(status);
}

async function captureControl(worker: Worker, argv: string[]): Promise<{ status: number; bytes: Buffer }> {
  if (needsRoute(worker)) {
    const result = await captureBytes(...onWorker(worker, argv));
    if (result.status === 0) touch(worker);
    return result;
  }
  const result = await captureBytes(...onWorkerDirect(worker, argv));
  if (result.status === 255) {
    await wakeWorker(worker);
    const retry = await captureBytes(...onWorker(worker, argv));
    if (retry.status === 0) touch(worker);
    return retry;
  }
  return result;
}

/** The arguments as given, for the worker: --state names the fixture
 * there, without --remote. */
function forwarded({ given }: Options, { fixture }: Worker): string[] {
  const args: string[] = [];
  for (let i = 0; i < given.length; i++) {
    if (given[i] === "--") return [...args, ...given.slice(i)];
    if (given[i] === "--state") {
      args.push("--state", fixture);
      i++;
    } else if (given[i] !== "--remote") {
      args.push(given[i]!);
    }
  }
  return args;
}

/** Runs the command on the worker, if it is one for a routed demo. Returns
 * whether it did. */
export async function route(options: Options): Promise<boolean> {
  const { command, state } = options;
  if (linux || env.RROUTE_SIDE) return false;
  const routed = hasHandle(state);
  if (command !== "run") {
    if (!routed) return false;
    await dispatch(options, load(state));
    return true;
  }
  if (options.local && routed) die(`${state} is a routed demo; omit --local`);
  if (!options.control && !options.headless) return false;
  const wanted = env.RROUTE !== "0" && !options.local && !options.foreground &&
    (options.remote || env.RROUTE === "1" || (state !== "" && !isFile(`${state}/demo.env`)));
  return (routed || wanted) && up(options);
}

async function dispatch(options: Options, worker: Worker): Promise<void> {
  const { command, args, state } = options;
  const there = (...argv: string[]) => runControl(worker, ["scripts/demo-app", ...argv]);
  switch (command) {
    case "shot":
      return shot(options, worker);
    case "frames":
      return die("frames runs on a local demo only");
    case "film":
      return film(options, worker);
    case "paste":
    case "drop":
    case "pick":
      return upload(options, worker, there);
    case "scan":
      await there("scan", "--state", worker.fixture);
      if (args.length > 0) await must([demoApp, "scan-shots", args[0]!]);
      return;
    case "down":
      await there(...forwarded(options, worker));
      if (options.dryRun) return;
      rmSync(`${state}/${HANDLE}`, { force: true });
      if ((await run(["rmdir", state], { stderr: "null" })) !== 0) say(`kept ${state}, which holds other files`);
      return;
    default:
      return there(...forwarded(options, worker));
  }
}

/** A new handle in `state` for a demo on the worker, or undefined on a
 * machine without one, where RROUTE lets the demo run here. Ends the script
 * if there is a worker that can't be reached. */
async function newHandle(state: string): Promise<Worker | undefined> {
  if (existsSync(state) && !(isDirectory(state) && isEmpty(state))) {
    die(`--state ${state}: a routed demo needs a new or empty directory`);
  }
  const { status, out: why } = await capture([routeCheck, "gate-status"]);
  if (status === 1) {
    if (env.RROUTE === "1") die("RROUTE=1: no Linux worker is configured");
    say("no Linux worker is configured; running the demo on this Mac");
    return undefined;
  }
  if (status !== 0) {
    die(`NOT STARTED: the Linux worker can't be reached: ${why || `route-check gate-status exited ${status}`}. ` +
      "Nothing ran on this Mac; --local runs the demo here, only if the user asks for that");
  }
  const host = await output([routeCheck, "host"]);
  if (!host) die("no Linux worker is configured");
  const fixture = `/tmp/chasm-routed-${randomBytes(8).toString("hex")}/fixture`;
  const worker: Worker = { host, fixture, mirror: "", touched: 0, state };
  writeHandle(state, worker);
  return worker;
}

/** Starts the demo on the worker and ends the script with its status, or
 * returns false to run it here. */
async function up(options: Options): Promise<false> {
  const { state } = options;
  if (!state) die("a routed demo needs --state DIR");
  const worker = hasHandle(state) ? load(state) : await newHandle(state);
  if (!worker) return false;
  writeFileSync(await routedMark(), "");
  let args = forwarded(options, worker);
  if (args[0] !== "up") args = ["up", ...args];
  say(`routed to ${worker.host}, where the demo runs until down --state ${state}`);
  const [argv, runOptions] = onWorker(worker, [
    "sh", "-c", `printf '${MIRROR_MARK}%s\\n' "$PWD"; exec env "$@"`, "routed-up",
    ...demoVars(), "scripts/demo-app", ...args, "--detach",
  ]);
  // Not forced, so that scripts/routed.py waits for a busy worker. It never
  // runs the demo here.
  runOptions.env = {
    ...runOptions.env, RROUTE: "auto",
    CHASM_ROUTE_ADVICE: "--local with another --state DIR runs the demo on this Mac, only if the user asks for that.",
  };
  // Its hints name the handle, not the fixture there. Bytes pass as they
  // are, a line at a time.
  const here = Buffer.from(`--state ${quote(state)}`).toString("latin1");
  let partial = "";
  let sawMirror = false;
  const { status } = await captureBytes(argv, runOptions, (chunk) => {
    const lines = (partial + Buffer.from(chunk).toString("latin1")).split("\n");
    partial = lines.pop()!;
    for (const line of lines) {
      if (!sawMirror && line.startsWith(MIRROR_MARK)) {
        sawMirror = true;
        worker.mirror = line.slice(MIRROR_MARK.length);
        continue;
      }
      write(1, Buffer.from(`${line.replaceAll("\0", "").replaceAll(`--state ${worker.fixture}`, () => here)}\n`, "latin1"));
    }
  });
  if (status === 0 || worker.mirror) {
    worker.touched = Date.now();
    writeHandle(state, worker);
  }
  if (status !== 0) say(`if it left anything there: scripts/demo-app down --state ${state}`);
  exit(status);
}

/** Takes the shot there and writes it to the PNG args[0] names here. */
async function shot({ args, size, scale }: Options, worker: Worker): Promise<void> {
  if (args.length !== 1) usage();
  const dest = fullPath(args[0]!);
  const sizes = [...(size ? ["--size", size] : []), ...(scale ? ["--scale", scale] : [])];
  const dir = await shotDirectory();
  // Its size on a line, then the PNG in base64.
  const script = `set -euo pipefail
    t="$(mktemp -d)"
    trap "rm -rf \\"\\$t\\"" EXIT
    line="$(scripts/demo-app shot --state "$@" "$t/shot.png")"
    printf "%s\\n" "\${line##* }"
    base64 -w0 "$t/shot.png"`;
  const { status, bytes } = await captureControl(
    worker, ["bash", "-c", script, "routed-shot", worker.fixture, ...sizes],
  );
  if (status !== 0) exit(status);
  const line = bytes.indexOf("\n");
  if (line < 0) die("no shot came back");
  const dims = bytes.subarray(0, line).toString().trim();
  const file = `${dir}/shot.png`;
  writeFileSync(file, Buffer.from(bytes.subarray(line + 1).toString("latin1"), "base64"));
  if (!/^[1-9][0-9]*x[1-9][0-9]*$/.test(dims) || (await pngSize(file)).out !== dims.replace("x", " ")) {
    die("invalid PNG");
  }
  await must(["mv", file, dest]);
  print(`${args[0]} ${dims}`);
}

/** Films there and unpacks the frames into the directory args[0] here. */
async function film({ args }: Options, worker: Worker): Promise<void> {
  if (args.length !== 4) usage();
  const [dir = "", ...how] = args;
  const script = `set -euo pipefail
    t="$(mktemp -d)"
    trap "rm -rf \\"\\$t\\"" EXIT
    scripts/demo-app film --state "$1" "$t/film" "\${@:2}" >/dev/null
    tar -C "$t/film" -cf - . | base64 -w0`;
  const { status, bytes } = await captureControl(
    worker, ["bash", "-c", script, "routed-film", worker.fixture, ...how],
  );
  if (status !== 0) exit(status);
  mkdirSync(dir, { recursive: true });
  await must(["tar", "-C", dir, "-xf", "-"], { stdin: Buffer.from(bytes.toString("latin1"), "base64") });
}

/** Copies the files paste, drop or pick names to the worker, then pastes,
 * drops or picks those copies there. */
async function upload(
  { command, args, asText }: Options, worker: Worker, there: (...argv: string[]) => Promise<void>,
): Promise<void> {
  if (command === "paste" ? args.length !== 1 : args.length < (command === "pick" ? 1 : 3)) usage();
  const files = command === "drop" ? args.slice(2) : args;
  const dir = `${dirname(worker.fixture)}/in/${randomBytes(4).toString("hex")}`;
  const names: string[] = [];
  const tarred: string[] = [];
  for (const file of files) {
    if (!existsSync(file)) die(`no file ${file}`);
    const name = basename(file);
    if (names.includes(name) || name.includes(" ")) die(`${file}: routed files need distinct names without spaces`);
    names.push(name);
    tarred.push("-C", logical(dirname(file)), name);
  }
  const send = () => pipeline(
    [["tar", "--format", "ustar", "-cf", "-", ...tarred], { env: { ...env, COPYFILE_DISABLE: "1" } }],
    [[
      "ssh", "-o", "BatchMode=yes", "-o", "ConnectTimeout=5", "-T", "--", worker.host,
      `umask 077 && mkdir -p '${dir}' && tar -C '${dir}' -xf -`,
    ]],
  );
  let copied = await send();
  if (copied === 255) {
    await wakeWorker(worker);
    copied = await send();
  }
  if (copied !== 0) die(`cannot copy the files to ${worker.host}`);
  const copies = names.map((name) => `${dir}/${name}`);
  const first = command === "drop" ? args.slice(0, 2) : command === "paste" && asText ? ["--as-text"] : [];
  await there(command, "--state", worker.fixture, ...first, ...copies);
}

/** Also reaps the routed demos on the worker, if this checkout has routed
 * any and the worker answers without waking it. */
export async function reapRouted({ dryRun, leaving }: Options): Promise<void> {
  if (linux || env.RROUTE_SIDE || env.RROUTE === "0" || !isFile(await routedMark())) return;
  const argv = [
    routeCheck, "exec", "--no-wake", "--exclude", "history", "--", "scripts/demo-app", "reap",
    ...(dryRun ? ["--dry-run"] : []), ...(leaving ? ["--leaving", leaving] : []),
  ];
  if ((await run(argv, { cwd: root, env: { ...env, RROUTE: "1" } })) !== 0) {
    say("could not reap the routed demos on the Linux worker");
  }
}
