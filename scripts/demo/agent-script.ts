// Scripts for fake-claude: the records Claude Code's stream has, one a line,
// and lines starting ### that direct the fake.

type Json = Record<string, unknown>;

const MODEL = "claude-haiku-5-5";
const PROMPT_ID = "c4a7e915-0f3b-4d68-a2c1-7e9b5d03f4a2";

/** The message that sends `prompt` to Claude Code. */
export function user(prompt: string): string {
  return JSON.stringify({
    type: "user", session_id: "", parent_tool_use_id: null, uuid: PROMPT_ID,
    message: { role: "user", content: prompt },
  });
}

interface UsageWindow {
  /** The share used of 1. */
  used: number;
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

  private turn(cwd: string, prompt: string, init: string, uuid: string): void {
    this.record({
      type: "system", subtype: "init", cwd, session_id: this.session, tools: ["Bash", "Read", "Edit"], model: MODEL,
      permissionMode: "default", uuid: init,
    });
    this.record({
      type: "user", message: { role: "user", content: prompt }, session_id: this.session, parent_tool_use_id: null,
      uuid, isReplay: true,
    });
  }

  endTurn(): void {
    this.record({
      type: "result", subtype: "success", is_error: false, result: "", terminal_reason: "completed",
      stop_reason: "end_turn", num_turns: 1, session_id: this.session,
    });
  }

  /** An assistant message with one content block, in the subagent scope of
   * tool call `agent` if given. */
  assistant(block: Json, agent: string | null = null): void {
    this.message(`msg_${this.next()}`, block, agent);
  }

  message(id: string, block: Json, agent: string | null = null): void {
    this.record({
      type: "assistant", message: { model: MODEL, id, type: "message", role: "assistant", content: [block] },
      parent_tool_use_id: agent, session_id: this.session, uuid: `${id}-u`,
    });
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
    this.record({
      type: "user",
      message: { role: "user", content: [{ tool_use_id: id, type: "tool_result", content, is_error: error }] },
      parent_tool_use_id: agent, tool_use_result: result, session_id: this.session, uuid: `r${this.n}`,
    });
  }

  toolResult(id: string, content: string, uuid: string): void {
    this.record({
      type: "user", message: { role: "user", content: [{ tool_use_id: id, type: "tool_result", content }] },
      parent_tool_use_id: null, session_id: this.session, uuid,
    });
  }

  streamEvent(event: Json, uuid: string): void {
    this.record({ type: "stream_event", event, parent_tool_use_id: null, session_id: this.session, uuid });
  }

  /** Claude's report of the plan's five-hour and weekly usage. */
  rateLimit(five: UsageWindow, week: UsageWindow): void {
    const now = Math.floor(Date.now() / 1000);
    const window = ({ used, resetsIn }: UsageWindow) => ({
      utilization: used, resetsAt: now + resetsIn, status: "allowed",
    });
    this.record({
      type: "rate_limit_event",
      rate_limit_info: {
        status: "allowed", resetsAt: now + five.resetsIn, rateLimitType: "five_hour",
        unifiedWindows: { five_hour: window(five), seven_day: window(week) },
      },
      session_id: this.session, uuid: `rl-${this.n}`,
    });
  }
}
