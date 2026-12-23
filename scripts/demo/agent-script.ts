// The lab's scripts for fake-claude: the records Claude Code's stream has, one
// a line, and lines starting ### that direct the fake.
import {
  assistant, assistantMessage, endTurn, init, rateLimit, replay, streamEvent, toolResult, type Json,
} from "./claude";

const MODEL = "claude-haiku-5-5";
const PROMPT_ID = "c4a7e915-0f3b-4d68-a2c1-7e9b5d03f4a2";

/** The message that sends `prompt` to Claude Code. */
export function user(prompt: string): string {
  return JSON.stringify({
    type: "user", session_id: "", parent_tool_use_id: null, uuid: PROMPT_ID,
    message: { role: "user", content: prompt },
  });
}

interface Usage {
  /** The share used of 1. */
  used: number;
  /** In seconds. */
  resetsIn: number;
}

/** Builds one script after another. */
export class AgentScript {
  /** The claude session id of the agent whose script this is. */
  session = "";
  private lines: string[] = [];
  /** Numbers messages, tool calls and results, on through every script. */
  private n = 0;

  next(): number {
    return ++this.n;
  }

  /** The script built since the last. */
  take(): string {
    return `${this.lines.splice(0).join("\n")}\n`;
  }

  record(record: Json): void {
    this.lines.push(JSON.stringify(record));
  }

  directive(text: string): void {
    this.lines.push(`### ${text}`);
  }

  /** Waits for `prompt` and starts the turn that answers it. */
  begin(session: string, cwd: string, prompt: string): void {
    this.session = session;
    this.lines.push(`>>> ${user(prompt)}`);
    this.turn(cwd, prompt, "0e7d9a51-3b6f-4c22-8f14-6a0b9d2c7e31", PROMPT_ID);
  }

  /** A turn claude reports a prompt for, as it does for one sent by another
   * client. */
  replayedTurn(cwd: string, prompt: string): void {
    const n = String(this.n);
    this.turn(cwd, prompt, `init-${n}`, `0000${n.padStart(4, "0")}-0000-4000-8000-000000000000`);
  }

  private turn(cwd: string, prompt: string, start: string, uuid: string): void {
    this.record(init(this.session, cwd, start, MODEL, ["Bash", "Read", "Edit"]));
    this.record(replay(this.session, uuid, prompt));
  }

  endTurn(): void {
    this.record(endTurn(this.session));
  }

  /** An assistant message with one content block, in the subagent scope of
   * tool call `agent` if given. */
  assistant(block: Json, agent: string | null = null): void {
    this.message(`msg_${this.next()}`, block, agent);
  }

  message(id: string, block: Json, agent: string | null = null): void {
    this.record(assistant(this.session, assistantMessage(MODEL, id, [block]), agent));
  }

  text(text: string, agent: string | null = null): void {
    this.assistant({ type: "text", text }, agent);
  }

  /** A tool call and what it returned; `agent` is the subagent's tool call
   * it is in, and `result` Claude's own account of it. */
  tool(
    name: string, input: Json, content: string,
    { error = false, agent = null, result = null }: { error?: boolean; agent?: string | null; result?: Json | null } = {},
  ): void {
    const id = `toolu_${this.next()}`;
    this.assistant({ type: "tool_use", id, name, input }, agent);
    this.record(toolResult(this.session, `r${this.n}`, { tool: id, content, error, parent: agent, result }));
  }

  toolResult(id: string, content: string, uuid: string): void {
    this.record(toolResult(this.session, uuid, { tool: id, content }));
  }

  streamEvent(event: Json, uuid: string): void {
    this.record(streamEvent(this.session, uuid, event));
  }

  /** A report of the plan's five-hour and weekly usage. */
  rateLimit(five: Usage, week: Usage): void {
    const now = Math.floor(Date.now() / 1000);
    const window = ({ used, resetsIn }: Usage) => ({ used, resetsAt: now + resetsIn });
    this.record(rateLimit(this.session, `rl-${this.n}`, window(five), window(week)));
  }
}
