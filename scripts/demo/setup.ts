// What setting up the scenarios' fixtures shares.
import { chmodSync, existsSync, mkdirSync, renameSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import { pause } from "./signals";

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
