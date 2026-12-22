// The scan of a fixture and its screenshots for the user's own strings. It
// prints how many were found, never which, keeps them in memory, and fails
// whenever a step of it does.
import { closeSync, lstatSync, openSync, readdirSync, readFileSync, readSync, statSync } from "node:fs";
import { join } from "node:path";
import { linux, uid } from "./env";
import { home, isDirectory, physical } from "./fixture";
import { die, print } from "./output";
import { capture, captureBytes, output, run } from "./proc";

/** What the scan looks for and how it reads the screenshots. */
export const sources = { needles, ocr };

type Json = { [key: string]: unknown };

function object(value: unknown): Json {
  if (typeof value !== "object" || value === null || Array.isArray(value)) throw new Error("no object");
  return value as Json;
}

/** The text of the first part of `content` with type `type`. */
function part(content: unknown, type: string): unknown {
  if (!Array.isArray(content)) return undefined;
  return content.find((item) => object(item).type === type)?.text;
}

const STORES: { root: string; depth: number; pick: (record: Json) => unknown }[] = [
  {
    root: ".claude/projects",
    depth: 1,
    pick(record) {
      if (record.type === "summary") return record.summary;
      const content = object(record.message || {}).content;
      return record.type === "user" && typeof content === "string" ? content : undefined;
    },
  },
  {
    root: ".codex/sessions",
    depth: 3,
    pick(record) {
      const payload = object(record.payload || {});
      return payload.type === "message" && payload.role === "user" ? part(payload.content, "input_text") : undefined;
    },
  },
  {
    root: ".pi/agent/sessions",
    depth: 1,
    pick(record) {
      const { role, content } = object(record.message || {});
      if (role !== "user") return undefined;
      return typeof content === "string" ? content : part(content, "text");
    },
  },
];

const codeOf = (error: unknown) => (error as NodeJS.ErrnoException).code ?? "";

/** The .jsonl files of a harness's store at `dir`, `depth` directories
 * below it. */
function stored(dir: string, depth: number): string[] {
  try {
    statSync(dir);
  } catch (error) {
    // A harness never used. One whose store can't be reached fails the scan,
    // without its path, which names the user.
    if (["ENOENT", "ENOTDIR", "ELOOP"].includes(codeOf(error))) return [];
    die(`scan: can't reach the agents' sessions (${codeOf(error)})`);
  }
  return sessions(dir, depth);
}

function sessions(dir: string, depth: number): string[] {
  let names: string[];
  try {
    names = readdirSync(dir);
  } catch (error) {
    // A file among the directories, or one that can't be read.
    if (["ENOENT", "ENOTDIR", "ELOOP", "EACCES"].includes(codeOf(error))) return [];
    die(`scan: can't list the agents' sessions (${codeOf(error)})`);
  }
  if (depth > 0) return names.flatMap((name) => sessions(join(dir, name), depth - 1));
  return names.filter((name) => name.endsWith(".jsonl")).map((name) => join(dir, name));
}

const SPACE = /[\t-\r\x1c-\x20\x85\xa0\u1680\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]+/;

/** The first `count` lines of `file`, reading no more of it than they need,
 * or those before an error reading it. */
function* lines(file: string, count: number): Generator<string> {
  const decoder = new TextDecoder("utf-8", { ignoreBOM: true });
  const chunk = Buffer.alloc(1 << 20);
  let fd: number | undefined;
  try {
    fd = attempt(() => openSync(file, "r"));
    let text = "";
    for (let size: number | undefined = 1; fd !== undefined && size; ) {
      const from = fd;
      size = attempt(() => readSync(from, chunk));
      if (size === undefined) return;
      // Where a line may end that didn't before: a \r last in the text may
      // be half of a \r\n.
      let at = Math.max(text.length - 1, 0);
      text += size ? decoder.decode(chunk.subarray(0, size), { stream: true }) : decoder.decode();
      for (;;) {
        const end = /\r\n|\r(?!$)|\n/g;
        end.lastIndex = at;
        const match = end.exec(text);
        if (!match) break;
        yield text.slice(0, match.index);
        if (--count === 0) return;
        text = text.slice(end.lastIndex);
        at = 0;
      }
    }
    if (text) yield text.replace(/\r$/, "");
  } finally {
    if (fd !== undefined) closeSync(fd);
  }
}

/** What `io` returns, or undefined if the system refuses it. */
function attempt<T>(io: () => T): T | undefined {
  try {
    return io();
  } catch (error) {
    if ((error as NodeJS.ErrnoException).syscall) return undefined;
    throw error;
  }
}

/** Parses JSON that may hold NaN and Infinity, as Python writes and reads it.
 * They become arrays, which are as true and as far from being text. */
function parse(line: string): unknown {
  try {
    return JSON.parse(line);
  } catch {
    return JSON.parse(line.replace(/"(?:[^"\\]|\\.)*"|-?Infinity|NaN/g, (token) => (token[0] === '"' ? token : "[1]")));
  }
}

/** Whether a record's `value` says something: not if it is empty. */
function says(value: unknown): boolean {
  return typeof value === "object" && value !== null ? Object.keys(value).length > 0 : Boolean(value);
}

/** The first prompt or title in session `file`, as far as the scan looks
 * for it. */
function opening(file: string, pick: (record: Json) => unknown): string | undefined {
  for (const line of lines(file, 41)) {
    let found: unknown;
    try {
      found = pick(object(parse(line)));
    } catch {
      continue;
    }
    if (!says(found)) continue;
    const words = (typeof found === "string" ? found : JSON.stringify(found)).split(SPACE).filter(Boolean).join(" ");
    const chars = [...words];
    if (chars.length < 16 || /^[<[{/]/.test(words)) return undefined;
    return chars.slice(0, 48).join("");
  }
  return undefined;
}

async function fullName(): Promise<string> {
  if (!linux) return (await capture(["id", "-F"], { stderr: "null" })).out;
  const entry = await output(["getent", "passwd", String(uid)]);
  return (entry.split(":")[4] ?? "").split(",")[0]!.trim();
}

/** The strings that would give away the user: their home, account and full
 * name, the machine's name, and the titles and first prompts of their real
 * Claude, Codex and Pi sessions. */
async function needles(): Promise<string[]> {
  const name = await fullName();
  const account = await output(["id", "-un"]);
  const machine = await output(["hostname", "-s"]);
  const found = new Set<string>();
  for (const { root, depth, pick } of STORES) {
    const files = stored(join(home(), root), depth).map((file) => ({
      file,
      time: attempt(() => statSync(file).mtimeMs) ?? die("scan: a session is out of reach"),
    }));
    for (const { file } of files.sort((a, b) => b.time - a.time).slice(0, 300)) {
      const text = opening(file, pick);
      if (text === undefined) continue;
      // It would be looked for as other bytes than the session has.
      if (!text.isWellFormed()) die("scan: a session's text isn't valid Unicode");
      found.add(text);
    }
  }
  return [...[home(), account, name, machine].filter((text) => Buffer.byteLength(text) >= 4), ...found];
}

/** The text in the PNGs `names` of `dir`, or in all below it if none are
 * named, or undefined if any can't be read or holds none. */
async function ocr(dir: string, names: string[]): Promise<string | undefined> {
  const swift = await capture(["xcrun", "--find", "swift"], { stderr: "null" });
  if (swift.status !== 0) return undefined;
  const { status, out } = await capture([swift.out, "-", dir, ...names], {
    stdin: readFileSync(join(import.meta.dir, "ocr.swift")),
    stderr: "null",
  });
  return status === 0 ? out : undefined;
}

/** What of `fixture` is the demo's data: repositories, chasm's database and
 * logs, the agents' stores and records. The staged binaries hold their
 * build's paths, and fontconfig's config and cache the user's font
 * directories (see startup.ts). */
function data(fixture: string): string[] {
  const within = (dir: string) => (isDirectory(join(fixture, dir)) ? readdirSync(join(fixture, dir)).sort() : [])
    .map((name) => join(dir, name));
  // The last three are listed by what they hold.
  const left = ["bin", "home/.config/fontconfig", "home/.cache/fontconfig", "home", "home/.config", "home/.cache"];
  return ["", "home", "home/.config", "home/.cache"].flatMap(within)
    .filter((path) => !left.includes(path))
    .map((path) => `${fixture}/${path}`)
    .filter((path) => !lstatSync(path).isSymbolicLink());
}

/** How many lines `grep flags` finds with `patterns` in `paths`. */
async function matches(
  flags: string, patterns: Uint8Array, paths: string[], error: string, text?: Uint8Array,
): Promise<string[]> {
  const { status, bytes } = await captureBytes(["grep", flags, "-f", "-", ...paths], {
    stdin: patterns,
    stderr: "null",
    feed: text && { fd: 4, data: text },
  });
  if (status > 1) die(`scan: ${error}`);
  return bytes.toString("latin1").split("\n").slice(0, -1);
}

/** Looks for the user in `fixture` and in the PNGs `captures` of `shots`,
 * or in all below it if none are named. Either may be "". `story` is the
 * demo's, if it plays one. Ends the script if anything is found. */
export async function scan(fixture: string, shots: string, captures: string[] = [], story = ""): Promise<void> {
  // The controls: the scan finds the demo's own names, of which acme is
  // the lab's.
  const [marker, names] = story
    ? ["question card", /question card|Tooltip hotkey|ui-dialog-redesign/i]
    : ["yard-portal|acme", /yard-portal|buoy-fw|trail-tiles|acme/i];
  let files: string[] = [];
  if (fixture) {
    files = data(fixture);
    if (files.length === 0) die("scan: empty fixture");
    if ((await run(["grep", "-rlaqE", marker, ...files], { stderr: "null" })) !== 0) {
      die(`scan: found no '${marker}' in ${fixture}; can't trust it`);
    }
  }
  let text = "";
  if (shots) {
    if (!isDirectory(shots)) die("scan: no shots directory");
    text = (await sources.ocr(physical(shots), captures)) ??
      die("scan: OCR failed (needs macOS Vision and Xcode's swift)");
    if (!names.test(text)) die("scan: OCR found none of the demo's own names in the shots; can't trust it");
  }

  const lines = (await sources.needles()).join("\n").split("\n").filter((line) => /[^ \t-\r]/.test(line));
  if (lines.length === 0) die("scan: found nothing to look for");
  const patterns = Buffer.from(`${lines.join("\n")}\n`);
  print(`scan: ${lines.length} strings from the real home`);
  let found = 0;
  if (files.length > 0) {
    found = (await matches("-rlaiF", patterns, files, "cannot read fixture")).length;
    print(`scan: found in ${found} fixture files`);
  }
  if (shots) {
    const counted = await matches("-ciF", patterns, ["/dev/fd/4"], "cannot check OCR", Buffer.from(`${text}\n`));
    const hits = Number.parseInt(counted[0] ?? "", 10);
    if (Number.isNaN(hits)) die("scan: cannot check OCR");
    print(`scan: found in ${hits} lines of text in the shots`);
    found += hits;
  }
  if (found > 0) die("scan: the demo holds the user's data");
  print("scan: clean");
}
