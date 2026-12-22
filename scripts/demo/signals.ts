// Signals and exit handlers, which work as a shell's traps do: a trap runs
// once the foreground child has ended, without a trap an interrupt ends the
// script only if the child died of it too, and the exit handler runs once
// however the script ends.
import { ignoresPipe } from "./env";
import { ignoresSignal, setSignal } from "./libc";
import { BrokenPipe, Exit, say } from "./output";

type Trapped = "SIGINT" | "SIGTERM";
type Ending = Trapped | "SIGHUP" | "SIGALRM" | "SIGXCPU" | "SIGUSR1" | "SIGUSR2";
type Handler = () => void | Promise<void>;

const ENDING: Ending[] = ["SIGINT", "SIGTERM", "SIGHUP", "SIGALRM", "SIGXCPU", "SIGUSR1", "SIGUSR2"];

/** Signals ignored since before the script started, as a background job of
 * a shell ignores interrupts: they can't be trapped, and children ignore
 * them too. */
export const ignored: NodeJS.Signals[] = [
  ...[...ENDING, "SIGQUIT" as const].filter(ignoresSignal), ...(ignoresPipe ? ["SIGPIPE" as const] : []),
];
// A shell ignores it itself, but not for its children, one of which it ends.
setSignal("SIGQUIT", "ignore");

/** Lets SIGQUIT end the script at once, without its exit handler, as it does
 * a child that the script would otherwise wait for. */
export function endOnQuit(): void {
  if (!ignored.includes("SIGQUIT")) setSignal("SIGQUIT", "default");
}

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
  if (traps.has(signal as Trapped)) {
    pending.add(signal as Trapped);
    wake();
  } else if (signal === "SIGINT" && children > 0) interrupted = true;
  else void endBy(signal);
}

/** Listens for what differs from the default action, which also takes effect
 * while the script is busy. It never stops listening: a signal that has
 * arrived but wasn't seen yet would be lost. */
function listen(): void {
  for (const signal of ENDING) {
    if (ignored.includes(signal) || process.listeners(signal).includes(listeners[signal])) continue;
    if (signal === "SIGINT" || exitHandler !== undefined || (signal === "SIGTERM" && traps.has(signal))) {
      process.on(signal, listeners[signal]);
    }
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

/** Ends the script if trapped signals have arrived, an interrupt's status
 * first. It takes them all, or the next would end the exit handler. */
function runTraps(): void {
  const [status] = (["SIGINT", "SIGTERM"] as const).filter((signal) => pending.has(signal))
    .flatMap((signal) => traps.get(signal) ?? []);
  pending.clear();
  if (status !== undefined) throw new Exit(status);
}

/** Gives signals sent together the time to arrive. */
async function arrivals(more: boolean): Promise<void> {
  await Bun.sleep(0);
  if (more || pending.size > 0) await Bun.sleep(20);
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
  try {
    say(error instanceof Error ? error.message : String(error));
  } catch {
    // No one is left to tell.
  }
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

/** Stays here for good if a signal has begun to end the script since
 * `ending` was `before`: only its exit handler goes on then. */
async function settled(before: number): Promise<void> {
  if (before !== ending) await never();
}

/** Takes the signals that have arrived already. */
async function settle(before: number): Promise<void> {
  await arrivals(false);
  await settled(before);
  runTraps();
}

/** Gives the signals that end the script their default action, for its end or
 * a program that is to replace it, once those that have arrived are taken. */
export async function untrap(): Promise<void> {
  const before = ending;
  for (const signal of ENDING) if (!ignored.includes(signal)) setSignal(signal, "default");
  endOnQuit();
  await settle(before);
}

/** Waits for a foreground child. `child` resolves to its result and to the
 * signal that ended it, if one did. */
export async function foreground<R>(
  child: () => Promise<{ result: R; signal: NodeJS.Signals | null }>,
): Promise<R> {
  const before = ending;
  await settle(before);
  // An interrupt from before the child started is seen only after, and isn't
  // the child's to take.
  let counted = 0;
  const count = setTimeout(() => (children += counted = 1), 0);
  let ended;
  try {
    ended = await child();
    // The child's end can be seen before the signal both of them got.
    await arrivals(ended.signal !== null);
  } finally {
    clearTimeout(count);
    children -= counted;
  }
  await settled(before);
  const died = interrupted && ended.signal === "SIGINT";
  interrupted = false;
  runTraps();
  if (died) await endBy("SIGINT");
  return ended.result;
}

/** Waits without a child, so a trapped signal ends the wait. */
export async function pause(ms: number): Promise<void> {
  const before = ending;
  const woken = new Promise<void>((resolve) => (wake = resolve));
  if (pending.size === 0) await Promise.race([woken, Bun.sleep(ms)]);
  await arrivals(false);
  await settled(before);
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
  try {
    await untrap();
  } catch (error) {
    status = statusOf(error);
  }
  process.exit(status);
}
