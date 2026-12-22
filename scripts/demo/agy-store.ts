// The records agy keeps of the two subagents the atlas agent starts
// (demo-idle.ndjson): the Parser Scout, which read and searched for a minute
// and a half and reported, and the Lexer Reviewer, at work since 40s ago.
import { randomUUID } from "node:crypto";
import { mkdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";

const PARENT = "7c1e4b92-0d5a-4f3e-8b61-2a9d7e4c0f18";
const MODEL = "gemini-4-neon-medium";

/** A tool call that ended `ago` seconds ago, or, if negative, is running. */
type Step = [ago: number, tool: string, args: Record<string, unknown>];

interface Subagent {
  call: string;
  role: string;
  prompt: string;
  /** When it started, in seconds before now. */
  ago: number;
  steps: Step[];
  report?: { ago: number; text: string };
}

/** Writes them in agy store `store`, for files in checkout `work`. */
export function seedSubagents(store: string, work: string): void {
  const now = Date.now();
  const at = (ago: number) => new Date(now - ago * 1000).toISOString();
  const system = (conversation: string) => join(store, "brain", conversation, ".system_generated");

  function write(path: string, text: string): void {
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, text);
  }

  function message(to: string, sender: string, ago: number, text: string, tool: string, call: string): void {
    const id = randomUUID();
    write(join(system(to), "messages", `${id}.json`), JSON.stringify({
      id, recipient: to, sender, timestamp: at(ago), priority: "MESSAGE_PRIORITY_HIGH", content: text,
      sourceMetadata: {
        conversationId: sender, rootConversationId: PARENT,
        tool: { conversationId: sender, toolCall: { id: call, name: tool, argumentsJson: "{}" } },
      },
    }));
  }

  function subagent({ call, role, prompt, ago, steps, report }: Subagent): void {
    const child = randomUUID();
    write(join(system(PARENT), "subagents", `${child}.json`), JSON.stringify({
      conversationId: child, state: "SUBAGENT_STATE_ALIVE", subagentDescriptor: { typeName: "self", role },
    }));
    message(child, PARENT, ago, prompt, "invoke_subagent", call);
    const lines: Record<string, unknown>[] = [];
    const line = (source: string, type: string, when: number, rest: Record<string, unknown>) =>
      lines.push({ step_index: lines.length, source, type, status: "DONE", created_at: at(when), ...rest });
    line("SYSTEM", "SYSTEM_MESSAGE", ago, { content: `<SYSTEM_MESSAGE>[Message] content=${prompt}` });
    for (const [done, name, args] of steps) {
      line("MODEL", "PLANNER_RESPONSE", done + 2, { model: MODEL, tool_calls: [{ name, args }] });
      if (done >= 0) line("MODEL", "GENERIC", done, { content: "ok" });
    }
    if (report) {
      line("MODEL", "PLANNER_RESPONSE", report.ago, { model: MODEL, content: "Reported." });
      message(PARENT, child, report.ago, report.text, "send_message", `send-${call}`);
    }
    write(join(system(child), "logs", "transcript_full.jsonl"), lines.map((each) => `${JSON.stringify(each)}\n`).join(""));
  }

  const src = join(work, "src");
  subagent({
    call: "c2",
    role: "Parser Scout",
    prompt: "List the callers of parse, and say which of them handle its errors.",
    ago: 400,
    steps: [
      [380, "grep_search", { Query: "parse(", SearchPath: src }],
      [360, "read_file", { Path: join(src, "main.rs") }],
      [340, "read_file", { Path: join(src, "repl.rs"), StartLine: 12, EndLine: 40 }],
    ],
    report: {
      ago: 303,
      text: "Three callers use `parse`:\n\n" +
        "1. **`main`** unwraps its result, so a syntax error panics (`src/main.rs:8`).\n" +
        "2. **`repl`** prints the error and reads the next line.\n" +
        "3. **The parser tests** assert on `Ast::default()`.\n\n" +
        "Only `repl` handles the error; `main` should report it and exit.",
    },
  });
  subagent({
    call: "c10",
    role: "Lexer Reviewer",
    prompt: "Review src/lexer.rs for edge cases the parser relies on. Report findings by message.",
    ago: 40,
    steps: [
      [30, "read_file", { Path: join(src, "lexer.rs") }],
      [18, "grep_search", { Query: "fn lex", SearchPath: src }],
      [-1, "read_file", { Path: join(src, "parser.rs"), StartLine: 1, EndLine: 60 }],
    ],
  });
}
