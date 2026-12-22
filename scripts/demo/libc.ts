// The system calls Bun has no API for.
import { dlopen, FFIType as T, ptr } from "bun:ffi";
import { constants } from "node:os";

const { symbols } = dlopen(process.platform === "darwin" ? "/usr/lib/libSystem.B.dylib" : "libc.so.6", {
  dup2: { args: [T.i32, T.i32], returns: T.i32 },
  execve: { args: [T.ptr, T.ptr, T.ptr], returns: T.i32 },
  pipe: { args: [T.ptr], returns: T.i32 },
  sigaction: { args: [T.i32, T.ptr, T.ptr], returns: T.i32 },
  signal: { args: [T.i32, T.i64], returns: T.i64 },
});

const SIG_DFL = 0n;
const SIG_IGN = 1n;

function cstring(text: string): Buffer {
  return Buffer.from(`${text}\0`);
}

/** A null-terminated vector of C strings, and what must outlive its use. */
function vector(texts: string[]): { vector: BigUint64Array; strings: Buffer[] } {
  const strings = texts.map(cstring);
  const pointers = new BigUint64Array(strings.length + 1);
  strings.forEach((string, i) => (pointers[i] = BigInt(ptr(string))));
  return { vector: pointers, strings };
}

/** Makes `to` a copy of descriptor `from` that an exec keeps open. */
export function dup2(from: number, to: number): void {
  if (symbols.dup2(from, to) !== to) throw new Error(`cannot duplicate descriptor ${from}`);
}

/** A pipe's read and write ends. Bun's own "pipe" is a socket, which
 * can't be opened again through /dev/fd. */
export function pipe(): [number, number] {
  const ends = new Int32Array(2);
  if (symbols.pipe(ptr(ends)) !== 0) throw new Error("cannot make a pipe");
  return [ends[0]!, ends[1]!];
}

export function ignoresSignal(signal: NodeJS.Signals): boolean {
  // The handler comes first in struct sigaction on both systems.
  const action = new BigUint64Array(32);
  symbols.sigaction(constants.signals[signal], null, ptr(action));
  return action[0] === SIG_IGN;
}

export function setSignal(signal: NodeJS.Signals, action: "default" | "ignore"): void {
  symbols.signal(constants.signals[signal], action === "default" ? SIG_DFL : SIG_IGN);
}

/** Replaces this process, keeping its pid and the descriptors dup2 made.
 * Returns only if that fails. */
export function execve(path: string, argv: string[], env: string[]): void {
  const args = vector(argv);
  const vars = vector(env);
  symbols.execve(ptr(cstring(path)), ptr(args.vector), ptr(vars.vector));
}
