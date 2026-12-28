// The lab scenario's fixture: repositories with worktrees, past sessions,
// stand-ins for what chasmd asks outside itself, and a scripted agent in
// each worktree.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { AgentScript, user } from "./agent-script";
import { seedSubagents } from "./agy-store";
import { CAUSES, env, linux, root } from "./env";
import { home } from "./fixture";
import { writeHistory } from "./history";
import { die, exit } from "./output";
import { capture, must } from "./proc";
import { installReviews } from "./reviews/install";
import { LOGIN_CODE, LOGIN_FILE, labPulls } from "./reviews/login";
import { appears, write, writeRecord } from "./setup";
import { basename, quote, values } from "./text";

const PROMPTS = {
  main: "say hello",
  login: "add a login form",
  sidebar: "list the files",
  jobs: "start the dev server in the background",
  flaky: "run the tests",
  atlas: "tidy the parser",
  forms: "set up the release workflow",
  ask: "run the migrations",
};

function writeExecutable(path: string, lines: string[]): void {
  write(path, `#!/usr/bin/env bash\n${lines.join("\n")}\n`, 0o700);
}

export interface Lab {
  /** Sets the fixture up in its empty directory and starts its agents,
   * writing demo.env last. */
  setUp(): Promise<void>;
  /** Leaves fake-claude signed in, or signs it out if asked to. */
  signIn(): void;
}

/** Writes the lab's stand-ins into `fixture` and points chasmd at them. */
export function prepareLab(fixture: string): Lab {
  const fake = `${fixture}/fake`;
  const fakeAgy = `${fixture}/fake-agy`;
  const at = (name: string) => quote(`${fake}/${name}`);
  mkdirSync(fake, { recursive: true });

  env.CHASM_CLAUDE_BIN = `${fixture}/claude`;
  // Stands for `claude -p` asked for a session's title (see usage.txt).
  env.CHASM_TITLE_BIN = `${fixture}/title`;
  writeExecutable(env.CHASM_TITLE_BIN, [
    "cat >/dev/null",
    `[[ -s ${at("title")} ]] || { echo 'no demo title' >&2; exit 1; }`,
    `head -n 1 ${at("title")}`,
  ]);
  // Stands for `claude -p` asked for a new worktree's branch name.
  env.CHASM_NAMING_BIN = `${fixture}/namer`;
  writeExecutable(env.CHASM_NAMING_BIN, [
    `while [[ -e ${at("name-hold")} ]]; do sleep 0.1; done`,
    `[[ -s ${at("name")} ]] || { echo 'no demo name' >&2; exit 1; }`,
    `head -n 1 ${at("name")}`,
  ]);
  // Stands for the model that checks watches: every check's first record
  // matches. The fixture's `issues` is a lookup program to add watches
  // with, by its full path; it always lists the same one record, so a watch
  // shows a match only with the FirstQualifying trigger. To show other
  // checks, write the fixture's `fake/watch-feed` (the lookup's output) and
  // `fake/watch-judge` (the model's reply, one item per record by index;
  // with the default reply a feed of other than one record fails its
  // checks), or create `fake/watch-signed-out` to have the lookup ask for a
  // sign-in; drive checks with `chasm ctl watches --now-ms`.
  env.CHASM_WATCH_BIN = `${fixture}/watch-judge`;
  const verdict = {
    outcome: "ok",
    items: [{
      index: 0,
      verdict: "yes",
      summary: "Crash when config file is missing",
      reason: "Open bug report with the crash label",
    }],
  };
  writeExecutable(env.CHASM_WATCH_BIN, [
    "cat >/dev/null",
    `if [[ -e ${at("watch-judge")} ]]; then cat ${at("watch-judge")}; exit; fi`,
    `echo '${JSON.stringify(verdict)}'`,
  ]);
  const feed = {
    results: [{
      id: "1",
      title: "Crash when config file is missing",
      labels: ["bug", "crash"],
      url: "https://example.com/issues/1",
    }],
  };
  writeExecutable(`${fixture}/issues`, [
    `if [[ -e ${at("watch-signed-out")} ]]; then echo 'Error: not logged in; run issues login' >&2; exit 1; fi`,
    `if [[ -e ${at("watch-feed")} ]]; then cat ${at("watch-feed")}; exit; fi`,
    `echo '${JSON.stringify(feed)}'`,
  ]);
  // chasmd runs agy's agents against fake-agy, unless agy is to be missing.
  env.CHASM_DEMO_AGY ||= "ready";
  if (env.CHASM_DEMO_AGY === "ready") env.CHASM_AGY_BIN = `${fixture}/agy`;
  else if (env.CHASM_DEMO_AGY === "missing") env.CHASM_AGY_BIN = `${fixture}/no-agy`;
  else die(`CHASM_DEMO_AGY=${env.CHASM_DEMO_AGY}: ready or missing`);
  // fake-claude signed in, or signed out until the app signs it in.
  env.CHASM_DEMO_CLAUDE ||= "ready";
  if (!["ready", "signed-out", "missing"].includes(env.CHASM_DEMO_CLAUDE)) {
    die(`CHASM_DEMO_CLAUDE=${env.CHASM_DEMO_CLAUDE}: ready, signed-out or missing`);
  }
  // Missing, it is looked for on the demo's PATH, which has none until a
  // demo puts one in the fixture's bin.
  if (env.CHASM_DEMO_CLAUDE === "missing") delete env.CHASM_CLAUDE_BIN;
  // Where fake-claude would keep transcripts, away from the real ones.
  env.CLAUDE_CONFIG_DIR = fake;
  // History reads the other harnesses' stores from the fixture too.
  env.PI_CODING_AGENT_DIR = `${fixture}/history/pi`;
  env.CODEX_HOME = `${fixture}/history/codex`;
  env.CHASM_AGY_STORE = `${fixture}/history/agy`;
  // By its path, so that none on the system stands in when it is away.
  env.CHASM_GH_BIN = `${fixture}/bin/gh`;

  return {
    setUp: () => setUp(fixture, fake, fakeAgy),
    signIn() {
      if (env.CHASM_DEMO_CLAUDE === "signed-out") writeFileSync(`${fake}/signed-out`, "");
    },
  };
}

async function setUp(fixture: string, fake: string, fakeAgy: string): Promise<void> {
  if (env.CHASM_DEMO_CLAUDE === "missing") {
    die("CHASM_DEMO_CLAUDE=missing: set up with ready, then start DIR again");
  }
  // Its agy agents can start only while agy is ready.
  if (env.CHASM_DEMO_AGY !== "ready") {
    die(`CHASM_DEMO_AGY=${env.CHASM_DEMO_AGY}: set up with ready, then start DIR again`);
  }
  // Git names its user in commits, rebases and reflogs.
  writeFileSync(`${fixture}/home/.gitconfig`, "[user]\n\tname = demo\n\temail = demo@example.invalid\n");
  if (linux) {
    // A working turn can stay paused indefinitely on a shared worker.
    write(`${home()}/.config/chasm/config.yaml`, "power: { keep_awake: off }\n");
  }
  await repositories(fixture);
  writeHistory(fixture);
  scripts(fixture, fake);
  await agyScripts(fixture, fakeAgy);
  for (const [name, dir, bin] of [["claude", fake, "fake-claude"], ["agy", fakeAgy, "fake-agy"]] as const) {
    // chasmd hands an agent a filtered environment.
    writeExecutable(`${fixture}/${name}`, [
      `${bin === "fake-claude" ? "FAKE_CLAUDE_DIR" : "FAKE_AGY_DIR"}=${quote(dir)} exec ${quote(`${fixture}/bin/${bin}`)} "$@"`,
    ]);
  }
  await startAgents(fixture, fake, fakeAgy);
}

/** Creates the fixture's repositories, with initial commits, and their
 * worktrees. */
async function repositories(fixture: string): Promise<void> {
  const git = (dir: string, ...args: string[]) => must(["git", "-C", dir, ...args]);
  const [acme, beacon, atlas] = [`${fixture}/acme`, `${fixture}/beacon`, `${fixture}/atlas`];
  for (const repo of [acme, beacon, atlas]) {
    await must(["git", "init", "-q", "-b", "main", repo]);
    writeFileSync(`${repo}/README.md`, `# ${basename(repo)}\n`);
    await git(repo, "add", "README.md");
    await git(
      repo, "-c", "user.name=demo", "-c", "user.email=demo@example.invalid", "commit", "-q", "-m", "initial commit",
    );
  }
  const worktree = (repo: string, branch: string, name: string) =>
    git(repo, "worktree", "add", "-q", "-b", branch, `${fixture}/${name}`);
  await git(acme, "remote", "add", "origin", "git@github.com:acme/acme.git");
  // Answers chasmd's pull request queries about acme's branches.
  writeExecutable(`${fixture}/bin/gh-tables`, [
    `fixture=${quote(fixture)}`,
    readFileSync(join(import.meta.dir, "fake-gh"), "utf8").trimEnd(),
  ]);
  await worktree(acme, "feature/login", "acme-login");
  write(`${fixture}/acme-login/${LOGIN_FILE}`, LOGIN_CODE);
  await git(`${fixture}/acme-login`, "add", LOGIN_FILE);
  await git(`${fixture}/acme-login`, "commit", "-q", "-m", "add the login form's fields");
  await worktree(acme, "fix/sidebar", "acme-sidebar");
  await worktree(acme, "chore/jobs", "acme-jobs");
  await worktree(acme, "fix/flaky", "acme-flaky");
  // Quiet: no agents.
  for (const name of ["docs", "deps", "ci", "perf", "i18n", "cleanup"]) {
    await worktree(acme, `quiet/${name}`, `acme-${name}`);
  }
  const now = Date.now();
  await installReviews(
    { fixture, env }, { viewer: "jun", bots: ["coderabbitai", "chatgpt-codex-connector"], repos: { "acme/acme": "acme" }, pulls: labPulls(now) },
    now,
  );
  for (const cause of CAUSES) await worktree(beacon, `cause/${cause}`, `beacon-${cause}`);
  await worktree(atlas, "feature/forms", "atlas-forms");
  await worktree(atlas, "chore/ask", "atlas-ask");
  await worktree(atlas, "fix/auth", "atlas-auth");
}

/** Writes fake-claude's scripts, one per process in start order. */
function scripts(fixture: string, fake: string): void {
  const script = new AgentScript();
  const finish = (n: number) => writeFileSync(`${fake}/script-${n}`, script.take());
  const begin = (session: string, worktree: string, prompt: string) =>
    script.begin(session, `${fixture}/${worktree}`, prompt);
  const PRINT_TODO = "pub fn run() {\n    todo!()\n}";

  // Idle after a long conversation: more items than the app shows at first,
  // with tool runs, thinking, a compaction, a subagent and a todo list.
  begin("3f6c2a8e-5b1d-4e7a-9c30-8d2f61b4a915", "acme", PROMPTS.main);
  script.text("Hello! What should we work on?");
  script.endTurn();
  for (let i = 1; i <= 18; i++) {
    script.replayedTurn(`${fixture}/acme`, `Step ${i}: tidy up module ${i} and run the tests`);
    script.assistant(i % 5 === 2
      // Newer models send a thought as its signature alone.
      ? { type: "thinking", thinking: "", signature: "EqQBCkYIBxgC" }
      : {
        type: "thinking",
        thinking: `Module ${i} first. I should read it, look for callers, then run the tests before and after the change.`,
      });
    script.text(`Looking at **module ${i}** before changing it.`);
    script.tool("Read", { file_path: `src/module_${i}.rs` }, PRINT_TODO);
    script.tool("Grep", { pattern: `module_${i}::run` }, `src/main.rs:12: module_${i}::run();`);
    if (i % 4 === 0) {
      script.tool(
        "Bash", { command: "cargo test" },
        "running 3 tests\ntest a ... ok\ntest b ... FAILED\ntest c ... ok\n\nfailures:\n    b: assertion failed\n\n" +
          "test result: FAILED. 2 passed; 1 failed",
        { error: true },
      );
    } else {
      script.tool(
        "Bash", { command: "cargo test" },
        "running 3 tests\ntest a ... ok\ntest b ... ok\ntest c ... ok\n\ntest result: ok. 3 passed; 0 failed",
      );
    }
    // Claude reports where each edit landed, as hunks of the file.
    const hunks = [{
      oldStart: 12, oldLines: 5, newStart: 12, newLines: 5,
      lines: [
        ` /// Runs module ${i}.`, " pub fn run() {", "-    todo!()", `+    println!("module ${i}");`, " }", " ",
      ],
    }];
    if (i === 18) {
      const file = "tests/module_18.rs";
      script.tool(
        "Write",
        {
          file_path: file,
          content: "use app::module_18;\n\n#[test]\nfn runs() {\n    // Prints its name and returns.\n" +
            "    module_18::run();\n}\n",
        },
        `File created successfully at: ${file}`,
        { result: { type: "create", filePath: file, structuredPatch: [] } },
      );
      hunks.push({
        oldStart: 40, oldLines: 3, newStart: 40, newLines: 4,
        lines: [" #[cfg(test)]", " mod tests {", '+    const NAME: &str = "module 18";', " }"],
      });
    }
    script.tool(
      "Edit",
      { file_path: `src/module_${i}.rs`, old_string: "    todo!()", new_string: `    println!("module ${i}");` },
      "The file was updated.",
      { result: { filePath: `src/module_${i}.rs`, structuredPatch: hunks } },
    );
    script.text(
      `## Module ${i}\n\nDone. The change:\n\n- replaced the \`todo!()\` with a print\n- kept the signature\n\n` +
        `\`\`\`rust\npub fn run() {\n    println!("module ${i}");\n}\n\`\`\`\n\nThe tests pass.`,
    );
    script.endTurn();
    if (i === 6) {
      script.record({
        type: "system", subtype: "compact_boundary",
        compact_metadata: { trigger: "auto", pre_tokens: 187412, post_tokens: 39120 },
        session_id: script.session, uuid: "cb1",
      });
    }
    if (i === 15) script.record({ type: "mystery_event", detail: "a frame chasm does not know" });
  }
  script.replayedTurn(`${fixture}/acme`, "Survey the remaining modules and plan the rest");
  script.tool(
    "TodoWrite",
    {
      todos: [
        { content: "Survey the modules", status: "completed", activeForm: "Surveying the modules" },
        { content: "Tidy module 19", status: "in_progress", activeForm: "Tidying module 19" },
        { content: "Tidy module 20", status: "pending", activeForm: "Tidying module 20" },
      ],
    },
    "Todos have been modified successfully.",
  );
  const agent = `toolu_${script.next()}`;
  const survey = "Survey the remaining modules";
  script.assistant({
    type: "tool_use", id: agent, name: "Task",
    input: { description: survey, prompt: "List the modules not tidied yet.", subagent_type: "Explore" },
  });
  script.record({
    type: "system", subtype: "task_started", task_id: "agent-1", tool_use_id: agent, description: survey,
    task_type: "local_agent", session_id: script.session, uuid: "ts1",
  });
  script.text("Listing the modules.", agent);
  script.tool("Glob", { pattern: "src/module_*.rs" }, "src/module_19.rs\nsrc/module_20.rs", { agent });
  script.tool("Read", { file_path: "src/module_19.rs" }, PRINT_TODO, { agent });
  script.text("Two modules remain: 19 and 20.", agent);
  script.record({
    type: "system", subtype: "task_notification", task_id: "agent-1", tool_use_id: agent, status: "completed",
    summary: survey, session_id: script.session, uuid: "tn1",
  });
  script.toolResult(agent, "Two modules remain: 19 and 20.", "ra1");
  script.text("Two modules are left, **19** and **20**. Shall I go on?");
  // Two hours of five left, 62% used: ahead of the pace.
  script.rateLimit({ used: 0.62, resetsIn: 7200 }, { used: 0.18, resetsIn: 432_000 });
  script.endTurn();
  script.directive("eof");
  finish(0);

  // Working: streams a long reply, a few words at a time.
  begin("9a41d7c2-6e08-4b3f-b215-c7d80e5f1a64", "acme-login", PROMPTS.login);
  script.tool("Read", { file_path: "src/routes.rs" }, "pub fn routes() -> Router {\n    Router::new()\n}");
  script.streamEvent({
    type: "message_start",
    message: { model: "claude-haiku-5-5", id: "msg_w1", type: "message", role: "assistant", content: [] },
  }, "e0");
  script.streamEvent({ type: "content_block_start", index: 0, content_block: { type: "text", text: "" } }, "e1");
  for (let i = 1; i <= 400; i++) {
    const chunks: Record<number, string> = {
      0: `\n\n## Part ${i / 40 + 1}\n\n`,
      13: ".\n\n- the form posts to `/login`\n- errors show inline\n\n",
      26: ".\n\n```rust\nlet form = LoginForm::new();\n```\n\n",
    };
    const text = chunks[i % 40] ?? `word${i} `;
    script.streamEvent({ type: "content_block_delta", index: 0, delta: { type: "text_delta", text } }, `d${i}`);
    script.directive("sleep 150");
  }
  script.directive("eof");
  finish(1);

  // Blocked: asks to run a tool and waits for the answer.
  begin("d25b8f13-47ca-49e6-8a0d-3e6f9b17c258", "acme-sidebar", PROMPTS.sidebar);
  script.message("msg_a1", { type: "tool_use", id: "toolu_a1", name: "Bash", input: { command: "ls" } });
  script.record({
    type: "control_request", request_id: "perm-1",
    request: { subtype: "can_use_tool", tool_name: "Bash", input: { command: "ls" }, tool_use_id: "toolu_a1" },
  });
  script.directive("eof");
  finish(2);

  // Background: a command left running after the turn.
  begin("5e2b9c41-7a3d-4f68-b0e1-9c4d2a7f3b85", "acme-jobs", PROMPTS.jobs);
  script.next();
  script.message("msg_b1", {
    type: "tool_use", id: "toolu_b1", name: "Bash",
    input: { command: "npm run dev", description: "Run the dev server", run_in_background: true },
  });
  script.record({
    type: "system", subtype: "task_started", task_id: "bash-1", tool_use_id: "toolu_b1", description: "npm run dev",
    is_backgrounded: true, task_type: "local_bash", session_id: script.session, uuid: "tb1",
  });
  script.toolResult("toolu_b1", "Command running in background with ID: bash-1.", "rb1");
  script.text("The dev server is starting in the background.");
  script.endTurn();
  script.directive("eof");
  finish(3);

  // Crashed: claude is killed partway through a record, a tool call open.
  begin("b7d41e29-3c8a-4f05-9e6b-2a1f8c5d7e43", "acme-flaky", PROMPTS.flaky);
  script.text("Running the test suite.");
  script.message("msg_c1", { type: "tool_use", id: "toolu_c1", name: "Bash", input: { command: "cargo test" } });
  script.directive(`raw ${JSON.stringify('{"type":"assistant","message":{"id":"msg_c2","content":[{"type":"te')}`);
  script.directive("kill");
  finish(4);

  // Every later process answers prompts.
  writeFileSync(`${fake}/script-default`, "### respond\n");
}

/** Writes fake-agy's scripts, numbered in its own start order, for the
 * atlas agents. */
async function agyScripts(fixture: string, fakeAgy: string): Promise<void> {
  const scenarios = `${root}/crates/chasm-agy/scenarios`;
  const atlas = `${fixture}/atlas`;
  const copy = (name: string, script: string) =>
    must(["cp", `${scenarios}/${name}.ndjson`, `${fakeAgy}/script-${script}`]);
  mkdirSync(fakeAgy, { recursive: true });
  // Idle: a subagent, a request chasm refused, a command and reads in its
  // checkout, and an edit that failed.
  const idle = readFileSync(`${scenarios}/demo-idle.ndjson`, "utf8");
  writeFileSync(`${fakeAgy}/script-0`, idle.replaceAll('"/work', () => `"${atlas}`));
  seedSubagents(env.CHASM_AGY_STORE!, atlas);
  // A form: three questions, the second picking any number of answers.
  await copy("demo-form", "1");
  // Asks before running a command: its approvals are on.
  await copy("demo-approval", "2");
  // Signed out: agy refuses the session as it starts, so it gets no prompt.
  await copy("signed-out", "3");
  // Every later process answers a prompt.
  await copy("simple-turn", "default");
}

async function startAgents(fixture: string, fake: string, fakeAgy: string): Promise<void> {
  // chasmd and its agents outlive the setup that holds the lock.
  const ctl = (args: string[], quiet = true) =>
    must([`${fixture}/bin/chasm`, "ctl", ...args], { unlocked: true, stdout: quiet ? "null" : undefined });

  /** Starts an agent in `worktree` and waits for its fake, the `nth` of that
   * harness started. With `strict`, chasm's failure ends the script with its
   * status. */
  async function start(
    worktree: string, nth: number, harness: "claude" | "agy" = "claude",
    { options = [], strict = false }: { options?: string[]; strict?: boolean } = {},
  ): Promise<string> {
    const dir = `${fixture}/${worktree}`;
    const { status, out } = await capture(
      [`${fixture}/bin/chasm`, "ctl", "session", "new", "--cwd", dir, "--harness", harness, ...options],
      { unlocked: true },
    );
    if (strict && status !== 0) exit(status);
    const session = values(out, "session");
    if (!session) die(`no session started in ${dir}`);
    if (await appears(`${harness === "agy" ? fakeAgy : fake}/record-${nth}`, 5)) return session;
    return die(`the agent in ${dir} did not start`);
  }

  await ctl(["start"], false);
  for (const repo of ["acme", "beacon", "atlas"]) await ctl(["project", "add", `${fixture}/${repo}`]);

  const scripted = [
    ["acme", PROMPTS.main], ["acme-login", PROMPTS.login], ["acme-sidebar", PROMPTS.sidebar],
    ["acme-jobs", PROMPTS.jobs], ["acme-flaky", PROMPTS.flaky],
  ] as const;
  for (const [nth, [worktree, prompt]] of scripted.entries()) {
    await ctl(["send-raw", await start(worktree, nth), user(prompt)]);
  }
  const record = [`channel=${env.CHASM_CHANNEL}`, "scenario=lab"];
  for (const [i, cause] of CAUSES.entries()) {
    const session = await start(`beacon-${cause}`, scripted.length + i);
    if (cause === "plan") await ctl(["act", "set-mode", session, "plan"]);
    record.push(`session_${cause.replaceAll("-", "_")}=${session}`);
  }
  await ctl(["act", "send", await start("atlas", 0, "agy"), PROMPTS.atlas]);
  await ctl(["act", "send", await start("atlas-forms", 1, "agy"), PROMPTS.forms]);
  await ctl(["act", "send", await start("atlas-ask", 2, "agy", { options: ["--ask-approvals"] }), PROMPTS.ask]);
  await start("atlas-auth", 3, "agy", { strict: true });
  writeRecord(fixture, record);
}
