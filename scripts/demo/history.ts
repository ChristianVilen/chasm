// Past sessions of Claude, Pi and Codex for History to list, in the lab's
// worktrees and one elsewhere, over the last six weeks. history.txt has one
// a line: harness, hours ago, directory, prompt, reply, and maybe a follow-up
// and its answer, as the insides of JSON strings.
import { appendFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";

const HOUR = 3600;

export function writeHistory(fixture: string): void {
  const now = Math.floor(Date.now() / 1000) - 1800;
  /** The time `ago` seconds before now, as the harnesses write it. */
  const stamp = (ago: number) => new Date((now - ago) * 1000).toISOString().replace(".000Z", "Z");
  const rows = readFileSync(join(import.meta.dir, "history.txt"), "utf8").trimEnd().split("\n");
  for (const [i, row] of rows.entries()) {
    const [harness = "", hours = "", dir = "", prompt = "", reply = "", follow = "", answer = ""] = row.split("|");
    const n = (i + 1).toString(16);
    const id = `7d3c${n.padStart(4, "0")}-5a1e-4b2f-9c6d-${n.padStart(12, "0")}`;
    const cwd = `${fixture}/${dir}`;
    const ended = Number(hours) * HOUR;
    const started = ended + 600;
    const turns = [
      { role: "user", ago: started, text: prompt },
      { role: "assistant", ago: ended + 540, text: reply },
      ...(follow ? [
        { role: "user", ago: ended + 120, text: follow },
        { role: "assistant", ago: ended, text: answer },
      ] : []),
    ];
    let file: string;
    let lines: string[];
    if (harness === "claude") {
      file = `${fixture}/fake/projects/${cwd.replace(/[/.]/g, "-")}/${id}.jsonl`;
      lines = turns.map(({ role, ago, text }, turn) =>
        `{"type":"${role}","sessionId":"${id}","uuid":"${id}-${turn + 1}","cwd":"${cwd}","timestamp":"${stamp(ago)}",` +
        `"message":{"role":"${role}","content":"${text}"}}`);
    } else if (harness === "pi") {
      const name = `${stamp(started).replaceAll(":", "-")}_${id}.jsonl`;
      file = `${fixture}/history/pi/sessions/-${cwd.replaceAll("/", "-")}--/${name}`;
      lines = [
        `{"type":"session","version":3,"id":"${id}","timestamp":"${stamp(started)}","cwd":"${cwd}"}`,
        ...turns.map(({ role, ago, text }) =>
          `{"type":"message","timestamp":"${stamp(ago)}",` +
          `"message":{"role":"${role}","content":[{"type":"text","text":"${text}"}]}}`),
      ];
    } else {
      const time = stamp(started);
      const day = time.slice(0, "YYYY-MM-DD".length).replaceAll("-", "/");
      const name = `rollout-${time.replace("Z", "").replaceAll(":", "-")}-${id}.jsonl`;
      file = `${fixture}/history/codex/sessions/${day}/${name}`;
      lines = [
        `{"timestamp":"${time}","type":"session_meta","payload":{"id":"${id}","cwd":"${cwd}"}}`,
        ...turns.map(({ role, ago, text }) =>
          `{"timestamp":"${stamp(ago)}","type":"response_item","payload":{"type":"message","role":"${role}",` +
          `"content":[{"type":"${role === "user" ? "input" : "output"}_text","text":"${text}"}]}}`),
      ];
    }
    mkdirSync(dirname(file), { recursive: true });
    writeFileSync(file, `${lines.join("\n")}\n`);
    // consult-llm logs the sessions it starts; History hides them.
    if (prompt.startsWith("You are an expert software engineering consultant.")) {
      const log = `${fixture}/home/.local/state/consult-llm/sessions`;
      mkdirSync(log, { recursive: true });
      appendFileSync(
        `${log}/history.jsonl`,
        `{"ts":"${stamp(ended)}","backend":"${harness}_cli","thread_id":"${id}","success":true}\n`,
      );
    }
  }
  mkdirSync(`${fixture}/scratch`, { recursive: true });
  mkdirSync(`${fixture}/history/agy`, { recursive: true });
}
