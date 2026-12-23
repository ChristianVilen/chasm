// The records Claude Code's stream has, as the scenarios' fake-claude
// scripts print them. Each scenario orders them itself.

export type Json = Record<string, unknown>;

/** What a session starts, and each of its turns. */
export function init(session: string, cwd: string, uuid: string, model: string, tools: string[]): Json {
  return {
    type: "system", subtype: "init", cwd, session_id: session, tools, model, permissionMode: "default", uuid,
  };
}

/** The prompt that a turn answers. */
export function replay(session: string, uuid: string, prompt: string): Json {
  return {
    type: "user", message: { role: "user", content: prompt }, session_id: session, parent_tool_use_id: null, uuid,
    isReplay: true,
  };
}

/** An assistant message, in the subagent scope of tool call `parent` if
 * given. */
export function assistant(session: string, message: Json & { id: string }, parent: string | null = null): Json {
  return { type: "assistant", message, parent_tool_use_id: parent, session_id: session, uuid: `${message.id}-u` };
}

export function assistantMessage(model: string, id: string, content: Json[]): Json & { id: string } {
  return { model, id, type: "message", role: "assistant", content };
}

/** What tool call `tool` returned. */
export interface ToolResult {
  tool: string;
  content: unknown;
  error?: boolean;
  /** The subagent's tool call that this one is in. */
  parent?: string | null;
  /** Claude's own account of it. */
  result?: Json | null;
}

export function toolResult(
  session: string, uuid: string, { tool, content, error, parent = null, result }: ToolResult,
): Json {
  return {
    type: "user",
    message: { role: "user", content: [{ tool_use_id: tool, type: "tool_result", content, is_error: error }] },
    parent_tool_use_id: parent, ...(result !== undefined && { tool_use_result: result }), session_id: session, uuid,
  };
}

export function streamEvent(session: string, uuid: string, event: Json): Json {
  return { type: "stream_event", event, parent_tool_use_id: null, session_id: session, uuid };
}

export function endTurn(session: string, result = "", error = false): Json {
  return {
    type: "result", subtype: "success", is_error: error, result, terminal_reason: "completed",
    stop_reason: "end_turn", num_turns: 1, session_id: session,
  };
}

export interface UsageWindow {
  /** The share used of 1. */
  used: number;
  /** In seconds since 1970. */
  resetsAt: number;
}

/** Claude's report of the plan's five-hour and weekly usage. */
export function rateLimit(session: string, uuid: string, five: UsageWindow, week: UsageWindow): Json {
  const window = ({ used, resetsAt }: UsageWindow) => ({ utilization: used, resetsAt, status: "allowed" });
  return {
    type: "rate_limit_event",
    rate_limit_info: {
      status: "allowed", resetsAt: five.resetsAt, rateLimitType: "five_hour",
      unifiedWindows: { five_hour: window(five), seven_day: window(week) },
    },
    session_id: session, uuid,
  };
}
