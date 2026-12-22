// Signals and exit handlers, which work as a shell's traps do: a trap runs
// once the foreground child has ended, without a trap an interrupt ends the
// script only if the child died of it too, and the exit handler runs once
// however the script ends.
import { ignoresSignal, setSignal } from "./libc";
import { BrokenPipe, Exit, say } from "./output";

type Trapped = "SIGINT" | "SIGTERM";
type Ending = Trapped | "SIGHUP";
type Handler = () => void | Promise<void>;

const ENDING: Ending[] = ["SIGINT", "SIGTERM", "SIGHUP"];

/** Signals ignored since before the script started, as a background job of
 * a shell ignores interrupts: they can't be trapped, and children ignore
 * them too. */
export const ignored: NodeJS.Signals[] = [...ENDING, "SIGQUIT" as const].filter(ignoresSignal);

const traps = new Map<Trapped, number>();
const pending = new Set<Trapped>();
let exitHandler: Handler | undefined;
let children = 0;
let interrupted = false;
let wake = () => {};
// Goes up once a signal is ending the script, which stops whatever was
// waiting for a child then.
let ending = 0;

const listeners = Object.fromEntries(ENDING.map((signal) => [signal, () => arrived(signal)])) as Record<
  Ending,
  () => void
>;

function arrived(signal: Ending): void {
  if (signal !== "SIGHUP" && traps.has(signal)) {
    pending.add(signal);
    wake();
  } else if (signal === "SIGINT" && children > 0) interrupted = true;
  else void endBy(signal);
}

/** Listens only for what differs from the default action, which also takes
 * effect while the script is busy. */
function listen(): void {
  for (const signal of ENDING) {
    if (ignored.includes(signal)) continue;
    const wanted =
      signal === "SIGINT" || exitHandler !== undefined || (signal === "SIGTERM" && traps.has(signal));
    process.off(signal, listeners[signal]);
    if (wanted) process.on(signal, listeners[signal]);
  }
}
listen();

/** Runs `handler` when the script ends, instead of any set before. */
export function onExit(handler: Handler | undefined): void {
  exitHandler = handler;
  listen();
}

/** Makes the given signals end the script with a status, and any other as
 * the signal does. */
export function trap(statuses: Partial<Record<Trapped, number>>): void {
  traps.clear();
  for (const [signal, status] of Object.entries(statuses)) traps.set(signal as Trapped, status);
  listen();
}

/** The statuses a shell gives a script ended by a signal. */
export const SHELL_STATUSES = { SIGINT: 130, SIGTERM: 143 };

function runTraps(): void {
  for (const signal of pending) {
    pending.delete(signal);
    const status = traps.get(signal);
    if (status !== undefined) throw new Exit(status);
  }
}

async function runExitHandler(): Promise<number | undefined> {
  const handler = exitHandler;
  exitHandler = undefined;
  try {
    await handler?.();
  } catch (error) {
    return statusOf(error);
  }
  return undefined;
}

function statusOf(error: unknown): number {
  if (error instanceof Exit) return error.status;
  if (error instanceof BrokenPipe) return 141;
  say(error instanceof Error ? error.message : String(error));
  return 1;
}

function never(): Promise<never> {
  return new Promise(() => {});
}

/** Ends the script by `signal`, after its exit handler. */
async function endBy(signal: NodeJS.Signals): Promise<never> {
  ending++;
  await runExitHandler();
  process.removeAllListeners(signal);
  setSignal(signal, "default");
  process.kill(process.pid, signal);
  return never();
}

/** Waits for a foreground child. `child` resolves to its result and to the
 * signal that ended it, if one did. */
export async function foreground<R>(
  child: () => Promise<{ result: R; signal: NodeJS.Signals | null }>,
): Promise<R> {
  // Takes a signal that has arrived already before starting another child.
  await Bun.sleep(0);
  runTraps();
  const before = ending;
  children++;
  let ended;
  try {
    ended = await child();
    // The child's end can be seen before the signal both of them got.
    await Bun.sleep(ended.signal ? 20 : 0);
  } finally {
    children--;
  }
  if (before !== ending) await never();
  const died = interrupted && ended.signal === "SIGINT";
  interrupted = false;
  runTraps();
  if (died) await endBy("SIGINT");
  return ended.result;
}

/** Waits without a child, so a trapped signal ends the wait. */
export async function pause(ms: number): Promise<void> {
  const woken = new Promise<void>((resolve) => (wake = resolve));
  runTraps();
  const timer = Bun.sleep(ms);
  await Promise.race([woken, timer]);
  runTraps();
}

/** Runs the script's `main` and ends the process with its status. */
export async function script(main: () => Promise<void>): Promise<never> {
  let status = 0;
  try {
    await main();
  } catch (error) {
    if (error instanceof BrokenPipe) await endBy("SIGPIPE");
    status = statusOf(error);
  }
  status = (await runExitHandler()) ?? status;
  process.exit(status);
}
