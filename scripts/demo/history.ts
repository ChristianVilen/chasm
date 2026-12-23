// Past sessions of Claude, Pi and Codex for History to list.
import { appendFileSync, mkdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { write } from "./setup";

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;

export interface PastSession {
  harness: string;
  id: string;
  cwd: string;
  turns: Turn[];
}

interface Turn {
  role: "user" | "assistant";
  /** In milliseconds since 1970. */
  at: number;
  text: string;
}

/** The directory each harness keeps its sessions in. */
export interface Stores {
  claude: string;
  pi: string;
  codex: string;
}

/** The id of the `n`th past session. */
export function pastId(n: number): string {
  const hex = n.toString(16);
  return `7d3c${hex.padStart(4, "0")}-5a1e-4b2f-9c6d-${hex.padStart(12, "0")}`;
}

/** The time `ms` as the harnesses write it. */
function stamp(ms: number): string {
  return new Date(ms).toISOString().replace(/\.\d+Z$/, "Z");
}

/** Writes `session` in its harness's store, each record as `json` has it. */
export function writeSession(
  stores: Stores, { harness, id, cwd, turns }: PastSession, json: (record: unknown) => string = JSON.stringify,
): void {
  const started = stamp(turns[0]!.at);
  let file: string;
  let records: unknown[];
  if (harness === "claude") {
    file = `${stores.claude}/${cwd.replace(/[/.]/g, "-")}/${id}.jsonl`;
    records = turns.map(({ role, at, text }, turn) => ({
      type: role, sessionId: id, uuid: `${id}-${turn + 1}`, cwd, timestamp: stamp(at), message: { role, content: text },
    }));
  } else if (harness === "pi") {
    file = `${stores.pi}/-${cwd.replaceAll("/", "-")}--/${started.replaceAll(":", "-")}_${id}.jsonl`;
    records = [
      { type: "session", version: 3, id, timestamp: started, cwd },
      ...turns.map(({ role, at, text }) => ({
        type: "message", timestamp: stamp(at), message: { role, content: [{ type: "text", text }] },
      })),
    ];
  } else {
    const day = started.slice(0, "YYYY-MM-DD".length).replaceAll("-", "/");
    file = `${stores.codex}/${day}/rollout-${started.replace("Z", "").replaceAll(":", "-")}-${id}.jsonl`;
    records = [
      { timestamp: started, type: "session_meta", payload: { id, cwd } },
      ...turns.map(({ role, at, text }) => ({
        timestamp: stamp(at), type: "response_item",
        payload: { type: "message", role, content: [{ type: `${role === "user" ? "input" : "output"}_text`, text }] },
      })),
    ];
  }
  write(file, records.map((record) => `${json(record)}\n`).join(""));
}

/** Writes the lab's, in its worktrees and one elsewhere, over the last six
 * weeks. history.txt has one a line: harness, hours ago, directory, prompt,
 * reply, and maybe a follow-up and its answer, as the insides of JSON
 * strings. */
export function writeHistory(fixture: string): void {
  const now = Date.now() - 30 * MINUTE;
  const stores = {
    claude: `${fixture}/fake/projects`, pi: `${fixture}/history/pi/sessions`, codex: `${fixture}/history/codex/sessions`,
  };
  const rows = readFileSync(join(import.meta.dir, "history.txt"), "utf8").trimEnd().split("\n");
  for (const [i, row] of rows.entries()) {
    const [harness = "", hours = "", dir = "", ...texts] = row.split("|");
    const [prompt = "", reply = "", follow = "", answer = ""] = texts.map((text) => JSON.parse(`"${text}"`) as string);
    const id = pastId(i + 1);
    const ended = now - Number(hours) * HOUR;
    writeSession(stores, {
      harness, id, cwd: `${fixture}/${dir}`,
      turns: [
        { role: "user", at: ended - 10 * MINUTE, text: prompt },
        { role: "assistant", at: ended - 9 * MINUTE, text: reply },
        ...(follow ? [
          { role: "user" as const, at: ended - 2 * MINUTE, text: follow },
          { role: "assistant" as const, at: ended, text: answer },
        ] : []),
      ],
    });
    // consult-llm logs the sessions it starts; History hides them.
    if (prompt.startsWith("You are an expert software engineering consultant.")) {
      const log = `${fixture}/home/.local/state/consult-llm/sessions`;
      mkdirSync(log, { recursive: true });
      const call = { ts: stamp(ended), backend: `${harness}_cli`, thread_id: id, success: true };
      appendFileSync(`${log}/history.jsonl`, `${JSON.stringify(call)}\n`);
    }
  }
  mkdirSync(`${fixture}/scratch`, { recursive: true });
  mkdirSync(`${fixture}/history/agy`, { recursive: true });
}
