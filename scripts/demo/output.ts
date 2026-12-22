// Writing to the standard streams, and the ways the script ends itself.
import { writeSync } from "node:fs";
import { ignoresPipe } from "./env";

/** Ends the script with a status, once its exit handler has run. Code that
 * catches errors must let it pass. */
export class Exit extends Error {
  constructor(readonly status: number) {
    super(`exit ${status}`);
  }
}

/** The reader of a stream written to is gone, which ends the script as
 * SIGPIPE does. */
export class BrokenPipe extends Error {}

export function exit(status: number): never {
  throw new Exit(status);
}

let lenient = false;

/** Does `work`, which goes on when a write fails, unless SIGPIPE ends the
 * script. */
export async function leniently<T>(work: () => Promise<T>): Promise<T> {
  const before = lenient;
  lenient = true;
  try {
    return await work();
  } finally {
    lenient = before;
  }
}

/** Writes all of `data` before returning, so that it stays in order with
 * what child processes write to the same stream. Whether that worked. */
export function write(fd: 1 | 2, data: string | Uint8Array): boolean {
  let rest: Uint8Array = typeof data === "string" ? Buffer.from(data) : data;
  while (rest.length > 0) {
    try {
      rest = rest.subarray(writeSync(fd, rest));
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      if (code === "EPIPE" && !ignoresPipe) throw new BrokenPipe();
      if (code !== "EAGAIN") {
        if (lenient) return false;
        if (fd === 1) write(2, `demo-app: write error: ${(error as Error).message}\n`);
        exit(1);
      }
      Bun.sleepSync(5);
    }
  }
  return true;
}

export function print(line: string): boolean {
  return write(1, `${line}\n`);
}

export function say(message: string): void {
  write(2, `demo-app: ${message}\n`);
}

export function die(message: string): never {
  say(message);
  exit(1);
}
