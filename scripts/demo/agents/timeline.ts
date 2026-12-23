// The lead's fake-claude script: a story laid out in time and cut into
// steps, one per second at which something happens. Each step waits for
// `go-N` in the fake's directory and ends by writing `done-N`.
import { assistant, endTurn, init, replay, toolResult, type Json } from "../claude";
import { die } from "../output";
import { spacedJson } from "../text";
import { findStory, MODELS, type Agent, type Step, type Story } from "./stories";

/** When the lead's first prompt is sent: the prototype's 14:20:00. */
export const T0 = Date.UTC(2026, 11, 12, 14, 20);
const LEAD_MODEL = "claude-fable-5-2";
const LEAD_TOOLS = ["Agent", "Bash", "Read", "Edit", "Write", "Grep", "Glob", "TodoWrite"];

/** What the user does in a step instead of its waiting for `go-N`: the fake
 * goes on once it reads that. `on` is the prompt or the agent's id. */
export interface Action {
  kind: "send" | "allow" | "stop";
  on: string;
}

/** A line of the script. A change of the running agents becomes the
 * `background_tasks_changed` record that lists those running then. */
type Line = string | { agent: Agent; running: boolean };

/** What happens at a second, in the order of `order` within it. */
interface Moment {
  at: number;
  order: number;
  lines: Line[];
  action?: Action;
}

export interface TimelineStep {
  at: number;
  lines: string[];
  action?: Action;
}

/** The subagent that a record belongs to, by its launch. */
interface Scope {
  agent: Agent;
  call: string;
}

/** The records of one session, which numbers them. */
export class Records {
  private n = 0;
  private prompts = 0;

  constructor(readonly cwd: string, readonly session: string) {}

  next(): number {
    return ++this.n;
  }

  /** A tool call's id. */
  call(): string {
    return `toolu_${String(this.next()).padStart(3, "0")}`;
  }

  init(): string {
    return spacedJson(init(this.session, this.cwd, `init-${this.next()}`, LEAD_MODEL, LEAD_TOOLS));
  }

  /** Reads the prompt chasm sends, and starts its turn. */
  prompt(text: string): string[] {
    const uuid = `00000000-0000-4000-8000-${String(++this.prompts).padStart(12, "0")}`;
    return [`### prompt ${uuid}`, this.init(), spacedJson(replay(this.session, uuid, text))];
  }

  assistant(block: Json, scope?: Scope): string {
    const model = scope ? modelId(scope.agent) : LEAD_MODEL;
    const message = {
      id: `msg_${this.next()}`, type: "message", role: "assistant", content: [block],
      usage: {
        input_tokens: 3, cache_creation_input_tokens: 600, cache_read_input_tokens: 9000, output_tokens: 60,
      },
      model,
    };
    return spacedJson({ ...assistant(this.session, message, scope?.call), ...named(scope) });
  }

  text(text: string, scope?: Scope): string {
    return this.assistant({ type: "text", text }, scope);
  }

  result(call: string, content: unknown, { error = false, scope, own }: {
    error?: boolean;
    scope?: Scope;
    /** Claude's own account of it. */
    own?: Json;
  } = {}): string {
    const record = toolResult(this.session, `r${this.next()}`, { tool: call, content, error, parent: scope?.call });
    return spacedJson({ ...record, ...named(scope), tool_use_result: own });
  }

  endTurn(text = "", origin?: Json): string {
    return spacedJson({ ...endTurn(this.session, text), origin });
  }

  /** What Claude reports of background agent `agent`. */
  task(agent: Agent, subtype: string, fields: Json): string {
    return spacedJson({
      type: "system", subtype, task_id: agent.id, run_id: `run-${agent.id}`, session_id: this.session,
      uuid: `s${this.next()}`, ...fields,
    });
  }

  running(id: string, agents: Agent[]): string {
    return spacedJson({
      type: "system", subtype: "background_tasks_changed", session_id: this.session, uuid: `tasks-${id}`,
      tasks: agents.map((agent) => ({
        task_id: agent.id, run_id: `run-${agent.id}`, task_type: "local_agent", subagent_type: agent.kind,
        description: agent.title,
      })),
    });
  }
}

function modelId({ model }: Agent): string | undefined {
  return model ? MODELS[model].id : undefined;
}

/** The fields that name the agent of a record. */
function named(scope?: Scope): Json {
  if (!scope) return {};
  const { id, kind, title } = scope.agent;
  return { agent_id: id, subagent_type: kind, task_description: title };
}

export function readOutput(path: string): string {
  return `1\t// ${path}\n2\t\n3\t(content elided in the demo)\n`;
}

/** How a step's tool call shows. */
interface ToolCall {
  name: string;
  input: Json;
  /** What the agent's progress says meanwhile. */
  doing: string;
  output: string;
  failed: boolean;
}

function toolCall(step: Exclude<Step, ["say", ...unknown[]]>, cwd: string): ToolCall {
  const [kind, what] = step;
  const file = what.slice(what.lastIndexOf("/") + 1);
  switch (kind) {
    case "read":
      return {
        name: "Read", input: { file_path: `${cwd}/${what}` }, doing: `Reading ${file}`, output: readOutput(what),
        failed: false,
      };
    case "grep": {
      const [pattern = "", path] = what.split(" in ");
      return {
        name: "Grep", input: { pattern: pattern.replace(/^"+|"+$/g, ""), path: path && `${cwd}/${path}` },
        doing: `Searching for ${pattern}`, output: step[3], failed: false,
      };
    }
    case "run":
      return {
        name: "Bash", input: { command: what, description: what }, doing: `Running ${what}`, output: step[3],
        failed: step[4] ?? false,
      };
    case "edit": {
      // One line both sides keep, so a line diff counts exactly what the
      // step says was added and removed.
      const lines = (which: string, count: number) =>
        ["// keep", ...Array.from({ length: count }, (_, i) => `${which} line ${i}`)].join("\n");
      return {
        name: "Edit",
        input: { file_path: `${cwd}/${what}`, old_string: lines("old", step[4]), new_string: lines("new", step[3]) },
        doing: `Editing ${file}`, output: `The file ${cwd}/${what} has been updated successfully.`, failed: false,
      };
    }
  }
}

/** How an agent ended by itself. */
interface End {
  at: number;
  agent: Agent;
  /** Seconds since its launch. */
  took: number;
  failed: boolean;
}

/** `story` as its lead session in `cwd` has it, in steps. */
export function timeline(story: Story, cwd: string, session: string): TimelineStep[] {
  const records = new Records(cwd, session);
  const moments: Moment[] = [];
  const at = (second: number, order: number, lines: Line[], action?: Action) =>
    void moments.push({ at: second, order, lines, action });

  for (const event of story.events) {
    if (event.kind === "work") {
      const { files, until } = event;
      const gap = (until - event.at) / files.length;
      for (const [i, file] of files.entries()) {
        const call = records.call();
        const start = event.at + Math.round(i * gap);
        const input = { file_path: `${cwd}/${file}` };
        at(start, 1, [records.assistant({ type: "tool_use", id: call, name: "Read", input })]);
        const end = i + 1 < files.length ? start + Math.max(1, Math.round(gap)) : until;
        at(end, 0, [records.result(call, readOutput(file))]);
      }
    } else if (event.kind === "user") {
      at(event.at, 0, records.prompt(event.text), { kind: "send", on: event.text });
    } else {
      at(event.at, 2, [records.text(event.text)]);
    }
  }
  for (const [, end] of story.turns) at(end, 9, [records.endTurn()]);

  const ends = story.agents.flatMap((agent) => playAgent(records, at, agent, story) ?? []);
  // Claude relays each report in a turn of its own once no turn is open, in
  // the order they ended.
  let free = 0;
  for (const { at: end, agent, took, failed } of ends.sort((a, b) => a.at - b.at)) {
    let start = Math.max(end, free);
    for (const [from, to] of story.turns) if (from <= start && start < to) start = to;
    const text = agent.relayText?.(took, { failed, alone: story.agents.length === 1 }) ??
      `${agent.title}: ${agent.report}`;
    const reader = agent.model ? MODELS[agent.model].name : "the agent";
    at(start, 7, [records.init(), records.assistant({ type: "thinking", thinking: `Reading ${reader}'s report.` })]);
    free = start + agent.relay;
    const origin = { kind: "task-notification", producer: "session-task", runId: `run-${agent.id}` };
    at(free, 8, [records.text(text), records.endTurn(text, origin)]);
  }
  return cut(records, moments);
}

/** Puts the launch and steps of `agent` on the timeline. Returns its end,
 * unless the user ends it. */
function playAgent(
  records: Records, at: (second: number, order: number, lines: Line[], action?: Action) => void, agent: Agent,
  story: Story,
): End | undefined {
  const { id, title, kind, brief, launch, warm } = agent;
  const allowedAt = story.allowed?.agent.id === id ? story.allowed.at : undefined;
  const failure = story.failing?.id === id ? agent.fail : undefined;
  const stoppedAt = story.stopped?.agent.id === id ? story.stopped.at : undefined;
  const hold = allowedAt === undefined ? undefined : agent.hold;

  const call = records.call();
  const scope = { agent, call };
  const output = `/private/tmp/claude-demo/-code-chasm/${records.session}/tasks/${id}.output`;
  const tool = (block: Json, scope?: Scope) => records.assistant({ type: "tool_use", ...block }, scope);
  at(launch, 3, [
    tool({
      id: call, name: "Agent", input: {
        description: title, prompt: brief, subagent_type: kind, run_in_background: true,
        model: agent.model ?? undefined, effort: agent.effort,
      },
    }),
    records.task(agent, "task_started", {
      tool_use_id: call, description: title, subagent_type: kind, is_backgrounded: true, spawn_depth: 1,
      task_type: "local_agent", prompt: brief,
    }),
    { agent, running: true },
    records.result(call, [{
      type: "text",
      text: `Async agent launched successfully.\nagentId: ${id} (internal ID - do not mention to user.)\n` +
        "The agent is working in the background. You will be notified automatically when it completes.\n" +
        `output_file: ${output}`,
    }], {
      own: {
        isAsync: true, status: "async_launched", agentId: id, description: title, prompt: brief, outputFile: output,
        canReadOutputFile: true, canContinueAgent: true, resolvedModel: modelId(agent),
      },
    }),
  ]);

  const heldAt = warm + agent.steps.reduce((sum, [, , seconds]) => sum + seconds, 0);
  /** The story's second at the agent's own `local`, which stands still while
   * it waits for an approval. */
  const second = (local: number) =>
    hold && allowedAt !== undefined && local > heldAt ? allowedAt + local - heldAt : launch + local;
  /** Reports the agent's end to the lead. */
  const ended = (end: number, update: Json, notification: Json): Line[] => [
    records.task(agent, "task_updated", { patch: { ...update, end_time: T0 + end * 1000 } }),
    records.task(agent, "task_notification", { tool_use_id: call, ...notification }),
    { agent, running: false },
  ];

  let local = warm;
  let calls = 0;
  for (const step of hold ? [...agent.steps, hold, ...agent.allow ?? []] : agent.steps) {
    const [start, finish] = [local, local + step[2]];
    if (failure && start >= failure.after) break;
    const now = second(start);
    if (stoppedAt !== undefined && now >= stoppedAt) break;
    local = finish;
    if (step[0] === "say") {
      at(now, 4, [records.text(step[1], scope)]);
      continue;
    }
    const use = records.call();
    const { name, input, doing, output, failed } = toolCall(step, records.cwd);
    calls++;
    const lines = [
      tool({ id: use, name, input }, scope),
      records.task(agent, "task_progress", {
        tool_use_id: call, description: doing, subagent_type: kind, last_tool_name: name,
        usage: { total_tokens: agent.tok0 + agent.rate * start, tool_uses: calls, duration_ms: start * 1000 },
      }),
    ];
    if (step === hold) {
      const request_id = `req-${id}`;
      lines.push(spacedJson({
        type: "control_request", request_id, request: {
          subtype: "can_use_tool", tool_name: name, input, tool_use_id: use, agent_id: id,
          permission_suggestions: [{
            type: "addRules", rules: [{ toolName: name, ruleContent: input.command }], behavior: "allow",
            destination: "localSettings",
          }],
        },
      }));
      const answer = spacedJson({
        type: "control_response",
        response: { subtype: "success", request_id, response: { behavior: "allow", updatedInput: input } },
      });
      // Claude prints the answer it was given; the daemon closes the request
      // on it.
      at(allowedAt!, 10, [`>>> ${answer}`, answer], { kind: "allow", on: id });
    }
    at(now, 5, lines);
    const done = second(finish);
    if (failure && finish > failure.after) break;
    if (stoppedAt !== undefined && done > stoppedAt) break;
    at(done, 1, [records.result(use, output, { error: failed, scope })]);
  }

  if (stoppedAt !== undefined) {
    const request_id = `stop-${id}`;
    at(stoppedAt, 10, [
      `>>> ${spacedJson({ type: "control_request", request_id, request: { subtype: "stop_task", task_id: id } })}`,
      spacedJson({ type: "control_response", response: { subtype: "success", request_id, response: {} } }),
      ...ended(stoppedAt, { status: "killed" }, { status: "stopped", output_file: output, summary: title }),
    ], { kind: "stop", on: id });
    return undefined;
  }
  if (failure) {
    const { after, why } = failure;
    const end = launch + after;
    at(end, 6, ended(end, { status: "failed", error: why }, { status: "failed", output_file: output, summary: why }));
    return { at: end, agent, took: after, failed: true };
  }
  const end = second(local);
  const took = end - launch;
  at(end, 6, [
    records.text(agent.report, scope),
    ...ended(end, { status: "completed" }, {
      status: "completed", output_file: output, summary: agent.report,
      usage: { total_tokens: agent.tok0 + agent.rate * local, tool_uses: calls, duration_ms: took * 1000 },
    }),
  ]);
  return { at: end, agent, took, failed: false };
}

/** The timeline's steps, in order. What happens by itself in one second is
 * one step; each action of the user is one of its own. */
function cut(records: Records, moments: Moment[]): TimelineStep[] {
  const steps: TimelineStep[] = [];
  let running: Agent[] = [];
  for (const { at, lines, action } of moments.sort((a, b) => a.at - b.at || a.order - b.order)) {
    const written = lines.map((line) => {
      if (typeof line === "string") return line;
      running = line.running ? [...running, line.agent] : running.filter((agent) => agent !== line.agent);
      return records.running(`${at}-${line.agent.id}`, running);
    });
    const last = steps.at(-1);
    if (last && last.at === at && !action && !last.action) last.lines.push(...written);
    else steps.push({ at, lines: written, action });
  }
  return steps;
}

/** The script that plays `steps`. */
export function scriptOf(steps: TimelineStep[]): string {
  const lines = steps.flatMap(({ at, lines, action }, i) => [
    `# step ${i} at ${at}s${action ? `: ${action.kind}` : ""}`,
    ...(action ? [] : [`### await $FAKE_CLAUDE_DIR/agents/go-${i}`]),
    ...lines,
    `### write $FAKE_CLAUDE_DIR/agents/done-${i} "1"`,
  ]);
  return `${[...lines, "### hang"].join("\n")}\n`;
}

/** The story's last second: its last relay done, plus 3, as the prototype
 * has it. */
export function endOf(story: Story): number {
  return Math.max(...timeline(story, "/x", "x").map(({ at }) => at)) + 3;
}

/** The second of the moment `moment` of story `name`. */
export function momentSecond(name: string, moment: string): number {
  const story = findStory(name);
  if (!Object.hasOwn(story.moments, moment)) {
    die(`story ${name} has no moment ${moment}; its moments: ${Object.keys(story.moments).join(", ")}`);
  }
  const second = story.moments[moment]!;
  return second === "end" ? endOf(story) : second;
}
