// The showcase's scripts for fake-claude, a session each.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import {
  assistant, assistantMessage, endTurn, init, rateLimit, replay, streamEvent, toolResult, type Json,
} from "../claude";
import { spacedJson } from "../text";
import { words } from "./recordings";
import { GPS_DOC } from "./repositories";

const MIN = 60_000;
const HOUR = 60 * MIN;
const DAY = 24 * HOUR;

const MODEL = "claude-opus-5-5";
const TOOLS = ["Bash", "Read", "Edit", "Write", "Grep", "Glob", "TodoWrite", "Task"];

/** A hunk of an edit, as a unified diff has its lines. */
interface Hunk {
  start: number;
  lines: string[];
}

type Todo = [content: string, activeForm: string, status: "completed" | "in_progress" | "pending"];

/** Tokens a model call used: input, written to the cache, read from it, and
 * output. */
type Tokens = [input: number, written: number, read: number, output: number];

function sum(a: Tokens, b: Tokens): Tokens {
  return [a[0] + b[0], a[1] + b[1], a[2] + b[2], a[3] + b[3]];
}

/** Tokens as Claude reports them. */
function usageOf([input, written, read, output]: Tokens): Json {
  return {
    input_tokens: input, cache_creation_input_tokens: written, cache_read_input_tokens: read, output_tokens: output,
  };
}

/** One session's script. */
class Script {
  private lines: string[] = [];
  /** Numbers messages, tool calls and results. */
  private n = 0;
  private prompts = 0;
  /** The context of the latest model call, in tokens, where calls report
   * what they use. */
  private context = 0;
  /** What the turn's calls and all calls used. */
  private turnUsed: Tokens = [0, 0, 0, 0];
  private used: Tokens = [0, 0, 0, 0];

  constructor(private cwd: string, private session: string) {}

  toString(): string {
    return `${this.lines.join("\n")}\n`;
  }

  private record(record: Json): void {
    this.lines.push(spacedJson(record));
  }

  directive(text: string): void {
    this.lines.push(`### ${text}`);
  }

  /** Leaves file `name` in the fake's directory. */
  mark(name: string): void {
    this.directive(`write $FAKE_CLAUDE_DIR/${name} "1"`);
  }

  /** Reads the prompt chasm sends, and starts its turn. */
  prompt(text: string): void {
    const n = ++this.prompts;
    const uuid = `00000000-0000-4000-8000-${String(n).padStart(12, "0")}`;
    this.directive(`prompt ${uuid}`);
    this.record(init(this.session, this.cwd, `init-${n}`, MODEL, TOOLS));
    this.record(replay(this.session, uuid, text));
  }

  /** Has each model call from now on report its usage, starting with a
   * context of `tokens`. */
  reportsUsage(tokens: number): void {
    this.context = tokens;
  }

  private assistant(block: Json): void {
    const message = assistantMessage(MODEL, `msg_${++this.n}`, [block]);
    if (this.context > 0) {
      const output = 150 + Math.ceil(JSON.stringify(block).length / 3);
      const call: Tokens = [4, 1_800, this.context, output];
      this.context += 1_800 + output;
      this.turnUsed = sum(this.turnUsed, call);
      this.used = sum(this.used, call);
      message.usage = usageOf(call);
    }
    this.record(assistant(this.session, message));
  }

  text(text: string): void {
    this.assistant({ type: "text", text });
  }

  thinking(text: string): void {
    this.assistant({ type: "thinking", thinking: text });
  }

  /** A tool call and what it returned; `result` is Claude's own account of
   * it. */
  tool(name: string, input: Json, content: string, result: Json | null = null): void {
    const tool = `toolu_${String(++this.n).padStart(2, "0")}`;
    this.assistant({ type: "tool_use", id: tool, name, input });
    this.record(toolResult(this.session, `r${this.n}`, { tool, content, error: false, result }));
  }

  edit(path: string, from: string, to: string, hunks: Hunk[]): void {
    const structuredPatch = hunks.map(({ start, lines }) => ({
      oldStart: start, oldLines: lines.filter((line) => !line.startsWith("+")).length,
      newStart: start, newLines: lines.filter((line) => !line.startsWith("-")).length, lines,
    }));
    this.tool(
      "Edit", { file_path: path, old_string: from, new_string: to }, "The file was updated.",
      { filePath: path, structuredPatch },
    );
  }

  todos(todos: Todo[]): void {
    this.tool(
      "TodoWrite", { todos: todos.map(([content, activeForm, status]) => ({ content, status, activeForm })) },
      "Todos have been modified successfully.",
    );
  }

  /** Reports the shares used of the five-hour and weekly limits, which reset
   * 2 h 18 min and 4 days 6 h after `now`. */
  usage(five: number, week: number, now: number): void {
    const at = (left: number) => Math.floor((now + left) / 1000);
    this.record(rateLimit(
      this.session, `rl-${this.n}`, { used: five, resetsAt: at(2 * HOUR + 18 * MIN) },
      { used: week, resetsAt: at(4 * DAY + 6 * HOUR) },
    ));
  }

  /** Ends the turn, with an error if given. */
  end(error?: string): void {
    const end = endTurn(this.session, error, error !== undefined);
    if (this.context > 0) {
      const [input, written, read, output] = this.used;
      const cost = (5 * input + 6.25 * written + 0.5 * read + 25 * output) / 1e6;
      end.usage = usageOf(this.turnUsed);
      end.total_cost_usd = cost;
      end.modelUsage = {
        [MODEL]: {
          inputTokens: input, cacheCreationInputTokens: written, cacheReadInputTokens: read, outputTokens: output,
          costUSD: cost, contextWindow: 200_000,
        },
      };
      this.turnUsed = [0, 0, 0, 0];
    }
    this.record(end);
  }

  /** Streams a reply in chunks, the ones from `held` on only while `play`
   * exists. */
  stream(chunks: string[], held: number): void {
    const n = ++this.n;
    const event = (event: Json) => this.record(streamEvent(this.session, `e${n}-${this.lines.length}`, event));
    event({ type: "message_start", message: assistantMessage(MODEL, `msg_s${n}`, []) });
    event({ type: "content_block_start", index: 0, content_block: { type: "text", text: "" } });
    for (const [i, text] of chunks.entries()) {
      if (i === held) this.mark("streaming");
      if (i >= held) {
        this.directive("await $FAKE_CLAUDE_DIR/play");
        this.directive("sleep 90");
      }
      event({ type: "content_block_delta", index: 0, delta: { type: "text_delta", text } });
    }
    event({ type: "content_block_stop", index: 0 });
    this.text(chunks.join(""));
  }
}

export const RATE_LIMIT_PROMPTS = [
  "The public API's rate limit is a flat 120/min. Make it per API key and return the standard headers.",
  "Document the headers in the API reference.",
] as const;

/** Two turns that are over, with diffs, todos and usage as of `now`. */
export function rateLimits(cwd: string, now: number): string {
  const c = new Script(cwd, "6b1f0c3e-2d4a-4e8b-9f17-3c5a7e9d1b20");
  c.reportsUsage(61_000);
  c.prompt(RATE_LIMIT_PROMPTS[0]);
  c.thinking("Find where the limit is enforced, then where keys are resolved. " +
    "A token bucket per key fits the existing `burst` setting.");
  c.text("I'll find where the limit is enforced first.");
  c.tool("Grep", { pattern: "publicRequestsPerMinute", path: "src" },
    "src/api/limits.ts:2:  publicRequestsPerMinute: 120,\n" +
      "src/api/middleware.ts:14:  if (count > limits.publicRequestsPerMinute) {");
  c.tool("Read", { file_path: "src/api/middleware.ts" },
    'import { limits } from "./limits";\n\nconst counts = new Map<string, number>();\n\n' +
      'export function rateLimit(req: Request) {\n  const ip = req.headers.get("x-forwarded-for") ?? "local";\n' +
      "  const count = (counts.get(ip) ?? 0) + 1;\n  counts.set(ip, count);\n" +
      '  if (count > limits.publicRequestsPerMinute) {\n    return new Response("Too many requests", { status: 429 });\n  }\n}');
  c.todos([
    ["Key the limiter by API key", "Keying the limiter by API key", "completed"],
    ["Replace the counter with a token bucket", "Replacing the counter with a token bucket", "completed"],
    ["Send RateLimit headers", "Sending RateLimit headers", "completed"],
    ["Test bursts and refills", "Testing bursts and refills", "completed"],
  ]);
  c.edit("src/api/middleware.ts",
    "const counts = new Map<string, number>();", "const buckets = new Map<string, TokenBucket>();", [
      {
        start: 1, lines: [
          ' import { limits } from "./limits";', '+import { TokenBucket } from "./bucket";', " ",
          "-const counts = new Map<string, number>();", "+const buckets = new Map<string, TokenBucket>();",
        ],
      },
      {
        start: 6, lines: [
          '-  const ip = req.headers.get("x-forwarded-for") ?? "local";',
          "-  const count = (counts.get(ip) ?? 0) + 1;",
          "-  counts.set(ip, count);",
          "-  if (count > limits.publicRequestsPerMinute) {",
          '-    return new Response("Too many requests", { status: 429 });',
          '+  const key = req.headers.get("x-api-key") ?? clientAddress(req);',
          "+  const bucket = buckets.get(key) ?? bucketFor(key);",
          "+  const headers = rateLimitHeaders(bucket);",
          "+  if (!bucket.take()) {",
          '+    return new Response("Too many requests", { status: 429, headers });',
          "   }",
        ],
      },
    ]);
  c.tool("Bash", { command: "npm test -- api", description: "Run the API tests" },
    " RUN  v3.2.4 ~/code/yard-portal\n\n ✓ src/api/bucket.test.ts (6 tests) 4ms\n" +
      " ✓ src/api/middleware.test.ts (9 tests) 11ms\n\n" +
      " Test Files  2 passed (2)\n      Tests  15 passed (15)\n   Duration  412ms");
  c.text("Rate limiting is now **per API key**, with a token bucket instead of a fixed counter.\n\n" +
    "| Setting | Value |\n|---|---|\n| Refill | 120 tokens / minute |\n| Burst | 20 |\n| Unkeyed clients | by address |\n\n" +
    "Every response carries the standard headers:\n\n" +
    "```http\nRateLimit-Limit: 120\nRateLimit-Remaining: 97\nRateLimit-Reset: 23\n```\n\n" +
    "All 15 API tests pass, including a new one for a burst followed by a refill.");
  c.usage(0.41, 0.23, now);
  c.end();
  c.mark("turn-1");
  c.prompt(RATE_LIMIT_PROMPTS[1]);
  c.tool("Read", { file_path: "docs/api.md" }, "# API\n\n## Authentication\n\nSend your key in `x-api-key`.\n");
  c.edit("docs/api.md", "## Authentication", "## Rate limits\n\n...\n\n## Authentication", [{
    start: 1, lines: [
      " # API", " ", "+## Rate limits", "+",
      "+Each key may make 120 requests a minute, with bursts of up to 20.",
      "+Responses say where you stand:", "+",
      "+- `RateLimit-Limit`: requests per minute",
      "+- `RateLimit-Remaining`: what is left now",
      "+- `RateLimit-Reset`: seconds until the bucket is full", "+",
      " ## Authentication",
    ],
  }]);
  c.text("Added a **Rate limits** section above Authentication in `docs/api.md`, describing the three headers.");
  c.usage(0.44, 0.24, now);
  c.end();
  c.mark("turn-2");
  c.directive("exit 0");
  return String(c);
}

export const PASSKEY_PROMPT = "Finish passkey sign-in on this branch and get CI green again.";

/** A turn that streams its reply. */
export function passkeys(cwd: string): string {
  const c = new Script(cwd, "1c9e4a7b-5f20-4d3c-8e61-9a2b7d4f0c58");
  c.prompt(PASSKEY_PROMPT);
  c.text("Let me look at the stub and the failing check.");
  c.tool("Read", { file_path: "src/auth/passkey.ts" },
    "// Passkey sign-in: WebAuthn assertion against the stored key.\n" +
      "export async function signInWithPasskey(): Promise<void> {}");
  c.tool("Bash", { command: "gh pr checks 214", description: "Show the PR's checks" },
    "build        pass   1m12s\nunit         pass   48s\ne2e          fail   3m05s\nlint         pass   21s");
  c.todos([
    ["Read the failing e2e check", "Reading the failing e2e check", "completed"],
    ["Plan the WebAuthn flow", "Planning the WebAuthn flow", "in_progress"],
    ["Add the passkeys table", "Adding the passkeys table", "pending"],
    ["Fix the sign-in selector", "Fixing the sign-in selector", "pending"],
  ]);
  const reply = readFileSync(join(import.meta.dir, "passkey-reply.md"), "utf8");
  // Held after the code block: the app highlights a block only once the
  // reply has moved past it.
  const held = reply.slice(0, reply.indexOf("a label. I'll switch"));
  c.stream(words(reply, 3), words(held, 3).length);
  c.end();
  c.directive("eof");
  return String(c);
}

export const SLEEP_PROMPT = "Measure the sleep current on the bench rig and find what keeps the chip awake.";

/** A turn that failed. */
export function sleepCurrent(cwd: string): string {
  const c = new Script(cwd, "4e7a2c91-0b3d-4f58-a6e2-7d1c9b3f5a04");
  c.prompt(SLEEP_PROMPT);
  c.text("Building in release mode first.");
  c.tool("Bash", { command: "cargo build --release", description: "Build the release firmware" },
    "   Compiling buoy-fw v0.9.2\n    Finished `release` profile [optimized] target(s) in 18.42s");
  c.tool("Bash", { command: "bench/measure --sleep 60", description: "Measure a minute of sleep" },
    "average   412 µA   (goal 40 µA)\npeak     14.2 mA\nwakeups   31 /s     uart0 29, rtc1 2");
  c.end('API Error: 529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}');
  c.mark("turn-1");
  c.directive("exit 0");
  return String(c);
}

export const GPS_PROMPT = "Noise on the GPS line makes the buoy panic and restart (issue #87). Fix it and add a test.";

/** A turn that fixed a bug, whose changes are in the worktree. */
export function gpsNoise(cwd: string): string {
  const c = new Script(cwd, "8d2b6f40-3a1e-4c97-b5d8-0e4f2a6c9b13");
  c.prompt(GPS_PROMPT);
  c.tool("Grep", { pattern: "from_utf8\\(.*unwrap", path: "src" },
    "src/gps.rs:8:    let text = core::str::from_utf8(line).unwrap();");
  c.text("`from_utf8` fails when noise flips a byte, and the `unwrap` panics, which restarts the board. " +
    "The receiver sends a sentence every second, so skipping the bad one loses nothing.");
  c.todos([
    ["Reproduce the panic", "Reproducing the panic", "completed"],
    ["Skip noisy sentences", "Skipping noisy sentences", "completed"],
    ["Add a regression test", "Adding a regression test", "completed"],
    ["Run the suite", "Running the suite", "completed"],
  ]);
  c.edit("src/gps.rs",
    "let text = core::str::from_utf8(line).unwrap();", "let text = core::str::from_utf8(line).ok()?;", [{
      start: 4, lines: [
        "     pub lon: f32,", " }", " ", ...GPS_DOC.map((line) => `+${line}`),
        " pub fn parse(line: &[u8]) -> Option<Fix> {",
        "-    let text = core::str::from_utf8(line).unwrap();",
        "+    let text = core::str::from_utf8(line).ok()?;",
        `     let mut fields = text.strip_prefix("$GPGGA,")?.split(',').skip(1);`,
      ],
    }]);
  c.tool("Write",
    { file_path: "tests/gps_noise.rs", content: "#[test]\nfn skips_a_sentence_with_line_noise() { … }\n" },
    "File created successfully at: tests/gps_noise.rs",
    { type: "create", filePath: "tests/gps_noise.rs", structuredPatch: [] });
  c.tool("Bash", { command: "cargo test", description: "Run the tests" },
    "running 14 tests\n..............\ntest result: ok. 14 passed; 0 failed\n\nrunning 2 tests\n" +
      "..\ntest result: ok. 2 passed; 0 failed");
  c.text("Fixed. `parse` gives up on a sentence that isn't UTF-8 instead of unwrapping it:\n\n" +
    "```rust\nlet text = core::str::from_utf8(line).ok()?;\n```\n\n" +
    "- A noisy sentence is now **skipped**, and the next one a second later gives the position\n" +
    "- `tests/gps_noise.rs` parses one with a flipped byte, then a clean one\n\n" +
    "All 16 tests pass. The PR description can reference #87.");
  c.end();
  c.mark("turn-1");
  c.directive("exit 0");
  return String(c);
}

export const FIFO_PROMPT = "Would letting the motion sensor buffer its samples save power?";

/** A short answer. */
export function motionFifo(cwd: string): string {
  const c = new Script(cwd, "2a5c8e13-7f4b-4d09-9c36-b1e0d7a4f285");
  c.prompt(FIFO_PROMPT);
  c.text("Yes, a good deal. The chip wakes for every sample now, 26 times a second, and each wake costs " +
    "more than the read itself. The sensor's FIFO holds 512 samples, so waking once it is " +
    "**half full** means one longer read every 10 seconds. " +
    "I'll measure both on the bench once the smaller packets land.");
  c.end();
  c.mark("turn-1");
  c.directive("exit 0");
  return String(c);
}

/** A Claude in `cwd` that answers one prompt and then takes no more: what is
 * sent to it next fails, though its process lives on. */
export function deaf(cwd: string): string {
  const c = new Script(cwd, "9d0b5f7e-6c21-4a3d-b8f4-2e7c1a9d5b36");
  c.prompt("Look at the invoice totals");
  c.text("They look right to me.");
  c.end();
  c.directive("close-stdin");
  c.directive("hang");
  return c.toString();
}
