// Sets up the agents scenario in an empty fixture: a lead Claude session that
// hands work to background subagents, as the native subagents prototype shows
// it. The fixture is the prototype's: a `chasm` project with the worktrees
// main, ui-dialog-redesign, memory-hover and phased-chasm-speed, a finished
// session in main and memory-hover, one working in phased-chasm-speed, and in
// ui-dialog-redesign the story's lead session, "Redesign question cards", on
// Fable 5.2, beside a zsh terminal.
//
// Everything is written from fixed content, so two fixtures differ only in
// their paths.
import { mkdirSync, renameSync, writeFileSync } from "node:fs";
import { env } from "../env";
import { ctl, homeConfig, newSession, run, setClock, waitExit, waitFor, write, type Stage } from "../setup";
import { pause } from "../signals";
import { quote } from "../text";
import { LEAD, play, windowOf } from "./play";
import { C, findStory } from "./stories";
import { readOutput, Records, scriptOf, T0, timeline } from "./timeline";

const MIN = 60_000;
const HOUR = 60 * MIN;
const DAY = 24 * HOUR;

const SHELL = `#!/bin/zsh -f
# The demo's terminal shell: an interactive zsh with a plain prompt and no
# history.
exec /bin/zsh -i
`;

const FILES = {
  "README.md": "# chasm\n\nAgents, worktrees and terminals in one app.\n",
  "Cargo.toml": '[workspace]\nmembers = ["crates/*"]\n',
  [`${C}async_questions.rs`]: "//! The open question card.\n",
  [`${C}dock.rs`]: "//! What waits above the composer.\n",
  "docs/ui.md": "# UI\n",
};

/** The script of a session that is over: one turn that reads `file` and
 * replies. */
function finished(cwd: string, session: string, prompt: string, reply: string, file: string): string {
  const records = new Records(cwd, session);
  const lines = records.prompt(prompt);
  const call = records.call();
  lines.push(
    records.assistant({ type: "tool_use", id: call, name: "Read", input: { file_path: `${cwd}/${file}` } }),
    records.result(call, readOutput(file)),
    records.text(reply),
    records.endTurn(reply),
  );
  return `${lines.join("\n")}\n`;
}

/** The script of a turn that stays at work. */
function working(cwd: string, session: string, prompt: string): string {
  const records = new Records(cwd, session);
  const lines = records.prompt(prompt);
  lines.push(records.text("Batching the publishes per tick. Measuring the before first."), "### hang");
  return `${lines.join("\n")}\n`;
}

/** Creates the project, with its worktrees beside it. */
async function repository(stage: Stage): Promise<{ repo: string; worktree: (branch: string) => string }> {
  const repo = `${stage.fixture}/home/code/chasm`;
  for (const [path, text] of Object.entries(FILES)) write(`${repo}/${path}`, text);
  const date = `@${(T0 - 3 * DAY) / 1000} +0000`;
  const git = (...args: string[]) =>
    run(stage, ["git", "-C", repo, ...args], { GIT_AUTHOR_DATE: date, GIT_COMMITTER_DATE: date });
  await git("init", "-q");
  await git("add", "-A");
  await git("commit", "-q", "-m", "start");
  const worktree = (branch: string) => `${repo}__worktrees/${branch}`;
  for (const branch of ["ui-dialog-redesign", "memory-hover", "phased-chasm-speed"]) {
    await git("worktree", "add", "-q", "-b", branch, worktree(branch));
  }
  return { repo, worktree };
}

/** Sets `fixture` up for story `name`, whose programs get this process's
 * environment, and plays it to its first moment. demo.env comes last. */
export async function setUp(fixture: string, name: string): Promise<void> {
  const story = findStory(name);
  const stage: Stage = { fixture, env };
  const fake = `${fixture}/fake/claude`;
  mkdirSync(`${fake}/agents`, { recursive: true });
  await setClock(stage, T0 - 2 * DAY);
  await homeConfig(stage, SHELL);
  write(
    `${fixture}/agents/claude`,
    `#!/bin/sh\nFAKE_CLAUDE_DIR=${quote(fake)} exec ${quote(`${fixture}/bin/fake-claude`)} "$@"\n`,
    0o755,
  );
  const { repo, worktree } = await repository(stage);

  await ctl(stage, "start");
  await ctl(stage, "project", "add", repo);

  let started = 0;
  /** Starts a session in `cwd` that plays `script`, at the time `at`. */
  async function start(cwd: string, title: string, script: string, at: number): Promise<string> {
    write(`${fake}/script-${started++}`, script);
    await setClock(stage, at);
    const session = await newSession(stage, cwd, "claude");
    await ctl(stage, "act", "rename-session", session, title);
    return session;
  }

  /** The same for one of the sessions beside the lead's, which gets its
   * prompt. */
  async function beside(cwd: string, title: string, prompt: string, script: string, at: number): Promise<void> {
    const session = await start(cwd, title, script, at);
    await ctl(stage, "act", "send", session, prompt);
    await waitFor(`${fake}/record-${started - 1}`, `the session in ${cwd}`);
    await pause(1000);
  }

  const tooltips = "Audit every tooltip that names a hotkey and show the hotkey in one key cap style.";
  await beside(repo, "Tooltip hotkey audit", tooltips, finished(
    repo, "1d4f6a08-7c2e-4b9a-8e35-0a6c9d2f1e74", tooltips,
    "Every tooltip with a hotkey now shows it in the same key cap style.", "crates/chasm-app/src/tooltip.rs",
  ), T0 - 2 * HOUR);
  await waitExit(fake, 0, "fake claude 0");
  const hover = worktree("memory-hover");
  const meter = "Show the memory meter's breakdown in a tooltip when it is hovered.";
  await beside(hover, "Memory tooltip on hover", meter, finished(
    hover, "8b3e1c5d-2f7a-4e09-b6d4-1a9c3e7f5b20", meter,
    "The memory meter shows its breakdown in a tooltip on hover.", "crates/chasm-app/src/status_bar.rs",
  ), T0 - 41 * MIN);
  await waitExit(fake, 1, "fake claude 1");
  const speed = worktree("phased-chasm-speed");
  const phase = "Phase 3 of the speed plan: batch the daemon's publishes per tick.";
  await beside(
    speed, "Phase 3: batch publishes", phase, working(speed, "3c7d9e2a-6b1f-4a58-9d03-e2f4b6a8c1d7", phase),
    T0 - 12 * MIN,
  );

  const cwd = worktree("ui-dialog-redesign");
  const lead = await start(cwd, "Redesign question cards", scriptOf(timeline(story, cwd, LEAD)), T0 - MIN);
  // The session's tab first, then the shell's, the session's selected.
  await ctl(stage, "act", "create-shell", cwd);
  await ctl(stage, "layout", "select", cwd, "--window", await windowOf(stage, cwd, lead));
  await setClock(stage, T0);
  writeFileSync(`${fixture}/setup.env`, [
    `channel=${env.CHASM_CHANNEL}`, "scenario=agents", `story=${name}`, `session_lead=${lead}`,
    `worktree_lead=${cwd}`, `worktree_main=${repo}`, "next_step=0", "",
  ].join("\n"));
  await play(stage, Object.keys(story.moments)[0]!, "setup.env");
  // demo-app takes demo.env for a fixture whose setup has finished.
  renameSync(`${fixture}/setup.env`, `${fixture}/demo.env`);
}
