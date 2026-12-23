// The showcase's scripts for fake-codex, fake-pi and fake-agy: recordings
// from the harnesses' own tests, a step a line, with other texts in them.
import { readFileSync } from "node:fs";
import { root } from "../env";
import { asciiJson, basename, spacedJson } from "../text";
import { BUOY } from "./repositories";

/** A step of a recording, whose shape is its harness's own. */
type Step = any;

const EXIT = { do: "exit", code: 0 };

/** The steps of `file`, in crates/. */
function recording(file: string): Step[] {
  return readFileSync(`${root}/crates/${file}`, "utf8").trimEnd().split("\n").map((line) => JSON.parse(line));
}

function script(steps: Step[]): string {
  return steps.map((step) => `${spacedJson(step)}\n`).join("");
}

/** A copy of `value` in which every string has `to` for each `from`. */
function replaced(value: Step, ...changes: [from: string, to: string][]): Step {
  if (typeof value === "string") return changes.reduce((text, [from, to]) => text.replaceAll(from, () => to), value);
  if (Array.isArray(value)) return value.map((item) => replaced(item, ...changes));
  if (typeof value !== "object" || value === null) return value;
  return Object.fromEntries(Object.entries(value).map(([name, field]) => [name, replaced(field, ...changes)]));
}

/** `text` in chunks of `size` words, as a model streams it. */
export function words(text: string, size: number): string[] {
  const tokens = text.match(/[ \t]*\S+[ \t]*|\n+/g) ?? [];
  const chunks: string[] = [];
  for (let i = 0; i < tokens.length; i += size) chunks.push(tokens.slice(i, i + size).join(""));
  return chunks;
}

interface CodexTurn {
  prompt: string;
  intro: string;
  command: string;
  /** What the command prints and the reply after it, or none to wait for the
   * command's approval instead. */
  ran?: { output: string; final: string };
}

/** A Codex turn that runs a command, then exits. */
export function codex(home: string, cwd: string, { prompt, intro, command, ran }: CodexTurn): string {
  const recorded = recording("chasm-codex/fixtures/tool-approval.ndjson");
  // Each session its own thread, the same in every fixture.
  const thread = Bun.randomUUIDv5(`codex:${basename(cwd)}`, "url");
  const step = (i: number): Step => replaced(
    recorded[i], ["/home/u/.codex", `${home}/.codex`], ["01a24def-bd19-7ba1-b239-cfdfe316bbf7", thread],
    [recorded[13].msg.params.input[0].text, prompt],
  );
  const inCwd = (step: Step): Step =>
    JSON.parse(JSON.stringify(step).replaceAll('"/w"', () => JSON.stringify(cwd)));
  /** A step about the command. */
  const run = (i: number): Step =>
    inCwd(replaced(step(i), ["/bin/zsh -lc 'touch b.txt'", `/bin/zsh -lc '${command}'`], ["touch b.txt", command]));

  /** A message streamed from step `start` on and completed by `end`. */
  function message(start: number, end: number, text: string): Step[] {
    const started = step(start);
    const deltas = words(text, 4).map((chunk) => {
      const delta = step(start + 1);
      delta.msg.params.delta = chunk;
      delta.msg.params.itemId = started.msg.params.item.id;
      return delta;
    });
    const completed = step(end);
    completed.msg.params.item.text = text;
    return [started, ...deltas, completed];
  }

  const steps: Step[] = [];
  for (let i = 0; i < 20; i++) if (i !== 14) steps.push(inCwd(step(i)));
  steps.push(...message(20, 34, intro), step(36));
  if (!ran) {
    const request = run(40);
    const argv = command.split(" ");
    request.msg.params.reason = "Running the tests needs network access to fetch the test browsers. Allow it?";
    request.msg.params.proposedExecpolicyAmendment = argv;
    request.msg.params.availableDecisions = [
      "accept", { acceptWithExecpolicyAmendment: { execpolicy_amendment: argv } }, "cancel",
    ];
    steps.push(run(38), run(39), request, {
      // The active chat polls MCP status independently of the approval.
      dir: "in", msg: { id: request.msg.id, result: {} }, respond: { "mcpServerStatus/list": { data: [] } },
    }, step(42), EXIT);
    return script(steps);
  }
  const done = run(44);
  done.msg.params.item.aggregatedOutput = ran.output;
  const end = step(53);
  end.msg.params.turn.items[0].text = ran.final;
  steps.push(run(39), done, step(45), ...message(46, 49, ran.final), step(50), step(51), step(52), end, EXIT);
  return script(steps);
}

interface PiTurn {
  title: string;
  prompt: string;
  commands: { command: string; output: string }[];
  final: string;
}

/** A Pi turn that runs commands and answers `final`, then exits. */
export function pi(home: string, cwd: string, { title, prompt, commands, final }: PiTurn): string {
  const recorded = recording("chasm-pi/fixtures/tool-run.ndjson");
  const session = Bun.randomUUIDv5(`pi:${basename(cwd)}`, "url");
  const step = (i: number): Step => replaced(
    recorded[i], ["01a24d53-b347-76dd-9ac4-331793abb505", session], ["/home/user", home],
    [recorded[8].msg.message, prompt],
  );
  const steps: Step[] = [];
  for (let i = 0; i < 18; i++) {
    const next = step(i);
    if (i === 5 || i === 7) next.msg.title = title;
    steps.push(next);
  }
  for (const [n, { command, output }] of commands.entries()) {
    const run = (i: number): Step => replaced(
      step(i), [recorded[20].msg.assistantMessageEvent.id, `call_demo${n}`], ["cat a.txt", command], ["hello\n", output],
    );
    if (n > 0) steps.push(step(41));
    const input = run(21);
    input.msg.assistantMessageEvent.delta = asciiJson({ command, timeout: null });
    steps.push(run(19), run(20), input, ...[32, 33, 34, 37, 38, 39, 40].map(run));
  }
  steps.push(step(41), step(42), step(43));
  for (const chunk of words(final, 4)) {
    const delta = step(44);
    delta.msg.assistantMessageEvent.delta = chunk;
    steps.push(delta);
  }
  const reply: string = recorded[52].msg.assistantMessageEvent.content;
  steps.push(...[52, 53, 54, 55, 56].map((i) => replaced(step(i), [reply, final])), EXIT);
  return script(steps);
}

interface Question {
  question: string;
  options: string[];
  many?: boolean;
}

/** An agy turn that reads a file, then asks `questions` as a form and waits
 * for the answers. */
export function agy(prompt: string, intro: string, questions: Question[]): string {
  const session = "5f0d3b82-9e6a-4c1f-8a27-d4b9e1c6f730";
  const sent = (msg: Step) => ({ dir: "out", msg: { jsonrpc: "2.0", ...msg } });
  const received = (msg: Step) => ({ dir: "in", msg: { jsonrpc: "2.0", ...msg } });
  const update = (sessionUpdate: string, rest: Step) =>
    sent({ method: "session/update", params: { sessionId: session, update: { sessionUpdate, ...rest } } });
  const say = (text: string) => update("agent_message_chunk", { content: { type: "text", text } });

  const path = { Path: "src/packet.rs" };
  const read = { name: "view_file", args: path, kind: "read", title: "File packet.rs", rawInput: path };
  const output = BUOY["src/packet.rs"];
  const asked = {
    questions: questions.map(({ question, options, many = false }) => ({ is_multi_select: many, options, question })),
  };
  const ask = { name: "ask_question", args: asked, kind: "other", title: "Run ask_question", rawInput: asked };
  const properties: Record<string, unknown> = {};
  for (const [i, { question, options, many }] of questions.entries()) {
    const choices = options.map((title, n) => ({ const: String(n + 1), title }));
    properties[`q${i + 1}`] = many
      ? { type: "array", title: question, items: { anyOf: choices } }
      : { type: "string", title: question, oneOf: choices };
    properties[`q${i + 1}_other`] = {
      type: "string", title: "Other", description: `Optional free-form answer to: ${question}`,
    };
  }
  return script([
    // The handshake, with this session's id for the recorded one.
    ...recording("chasm-agy/scenarios/unsupported-request.ndjson").slice(0, 4)
      .map((step) => replaced(step, ["5c1f0e2a-7b44-4d0e-9a51-3f2d8c6b1e07", session])),
    received({ id: 3, method: "session/prompt", params: { sessionId: session, prompt: [{ type: "text", text: prompt }] } }),
    update("tool_call", { toolCallId: "c1", status: "in_progress", ...read }),
    update("tool_call_update", {
      toolCallId: "c1", status: "completed", ...read, rawOutput: { output },
      content: [{ type: "content", content: { type: "text", text: output } }],
    }),
    say(intro),
    update("tool_call", { toolCallId: "c2", status: "in_progress", ...ask }),
    update("tool_call_update", { toolCallId: "c2", status: "pending", ...ask }),
    sent({
      id: "1", method: "elicitation/create", params: {
        sessionId: session, toolCallId: "c2", mode: "form", message: `The agent has ${questions.length} questions.`,
        requestedSchema: { type: "object", properties },
      },
    }),
    // Once answered, the turn goes on to its end.
    received({ id: "1", result: {} }),
    update("tool_call_update", { toolCallId: "c2", status: "completed", ...ask }),
    say("Thanks, I'll start there."),
    sent({ id: 3, result: { stopReason: "end_turn" } }),
  ]);
}
