// The agents scenario's stories: what the lead session is asked, says and
// hands out, and what its subagents do, in seconds from the lead's first
// prompt. They are the native subagents prototype's.
import { die } from "../output";

export const C = "crates/chasm-app/src/chat/";
const SPEC = "history/2026-12-12-question-dialogs.html";

/** What an agent does next, and for how many seconds. */
export type Step =
  | [kind: "say", text: string, seconds: number]
  | [kind: "read", path: string, seconds: number]
  /** `"PATTERN" in PATH`, or a pattern alone. */
  | [kind: "grep", what: string, seconds: number, found: string]
  | [kind: "run", command: string, seconds: number, printed: string, failed?: boolean]
  | [kind: "edit", path: string, seconds: number, added: number, removed: number];

export const MODELS = {
  sonnet: { id: "claude-sonnet-5-5", name: "Sonnet 5.5" },
  haiku: { id: "claude-haiku-5-5", name: "Haiku 5.5" },
  opus: { id: "claude-opus-5-5", name: "Opus 5.5" },
};

export interface Agent {
  id: string;
  title: string;
  /** None if its launch doesn't name one. */
  model: keyof typeof MODELS | null;
  effort?: string;
  kind: string;
  /** When it is launched. */
  launch: number;
  /** How long it takes to its first step. */
  warm: number;
  /** How long the lead takes to relay its report. */
  relay: number;
  /** The tokens it starts with, and uses a second. */
  tok0: number;
  rate: number;
  brief: string;
  steps: Step[];
  /** The step after those that needs an approval, and the ones that follow
   * it, in a story that allows it. */
  hold?: Step;
  allow?: Step[];
  /** How it ends in a story where it fails, in seconds after its launch. */
  fail?: { after: number; why: string };
  report: string;
  /** What the lead says of it, `took` seconds after its launch. Its title
   * and report if not given. */
  relayText?(took: number, outcome: { failed: boolean; alone: boolean }): string;
}

export function duration(seconds: number): string {
  return seconds >= 60 ? `${Math.floor(seconds / 60)}m ${seconds % 60}s` : `${seconds}s`;
}

export const CARDS: Agent = {
  id: "a7f3c1e09b2d4",
  title: "Implement redesigned question cards",
  model: "sonnet",
  effort: "high",
  kind: "general-purpose",
  launch: 16, warm: 5, relay: 11, tok0: 14200, rate: 148,
  brief: `Implement the redesigned question cards in chasm-app.

Spec: history/2026-12-12-question-dialogs.html. Read it first; build the section named "Chosen".

Change
- ${C}async_questions.rs: the open card. Options become full-width rows, key cap leading, description under the label.
- ${C}dock.rs: the dock entry for a pending question.

Keep
- An answered question folds to one receipt line. Don't touch that path.
- Text goes through style::ty roles; colours and radii come from chasm_ui::tokens.

Done when \`just check\` and the question tests pass. Report what you changed, anything that departs from the spec, and anything you left.`,
  steps: [
    ["say", "I'll read the spec first, then the two files it names.", 2],
    ["read", "history/2026-12-12-question-dialogs.html", 6], ["read", `${C}async_questions.rs`, 7],
    ["read", `${C}dock.rs`, 5], ["grep", '"QuestionCard" in crates/chasm-app/src', 4, "9 matches in 4 files"],
    ["read", "crates/chasm-ui/src/tokens.rs", 5], ["read", "docs/ui.md", 4],
    ["say", "The card builds every option in `option_row`. I'll restructure that first, then the dock entry.", 3],
    ["edit", `${C}async_questions.rs`, 14, 38, 21], ["edit", `${C}async_questions.rs`, 12, 27, 9],
    ["run", "cargo check -p chasm-app", 22, "E0308 mismatched types", true],
    ["edit", `${C}async_questions.rs`, 8, 4, 4], ["run", "cargo check -p chasm-app", 19, "ok"],
    ["read", `${C}rows.rs`, 6], ["edit", `${C}async_questions.rs`, 13, 31, 12],
    ["edit", `${C}dock.rs`, 11, 22, 14], ["run", "scripts/check-text-roles", 5, "ok"],
    ["say", "The open card is restructured. Next: the key cap column and the description line, then tests.", 2],
    ["edit", `${C}async_questions.rs`, 10, 19, 6], ["grep", '"key_cap" in crates/chasm-app/src', 3, "6 matches"],
    ["read", "crates/chasm-app/src/tooltip.rs", 5], ["edit", `${C}async_questions.rs`, 9, 12, 3],
    ["run", "cargo check -p chasm-app", 18, "ok"], ["read", `${C}async_questions/tests.rs`, 6],
    ["edit", `${C}async_questions/tests.rs`, 15, 44, 0],
    ["run", "cargo nextest run -p chasm-app question", 31, "11 passed, 1 failed", true],
    ["edit", `${C}async_questions.rs`, 9, 6, 2],
    ["run", "cargo nextest run -p chasm-app question", 29, "12 passed"],
    ["edit", `${C}async_questions/tests.rs`, 10, 21, 0],
    ["run", "cargo nextest run -p chasm-app question", 28, "14 passed"], ["edit", `${C}dock.rs`, 8, 9, 4],
    ["run", "just check", 30, "ok"], ["run", "git diff --stat", 2, "3 files"],
    ["say", "Everything passes. Writing the report.", 6],
  ],
  fail: { after: 234, why: "The API stayed overloaded through 3 retries." },
  report: `Implemented the redesigned open question card and its dock entry.

**Changed**
- \`async_questions.rs\`: options are full-width rows; the key cap leads and the description sits under the label. \`option_row\` is split into \`option_row\` and \`option_cap\`.
- \`dock.rs\`: the pending entry shows the question and its position, "2 of 3".
- \`async_questions/tests.rs\`: 3 new tests for row layout, cap order and the receipt fold.

**Departs from the spec**
- The card's maximum width is 560 px, not 520. "Always allow for this worktree" clipped at 520.

**Left alone**
- The answered receipt path, as instructed.

\`just check\` passes. \`cargo nextest run -p chasm-app question\`: 14 passed.`,
  relayText(took, { failed, alone }) {
    if (failed) {
      return `Sonnet 5.5 failed ${duration(took)} in: the API stayed overloaded through three retries.\n\n` +
        "It had restructured the open card and the dock entry and written the first tests, but the test " +
        "run never finished, so none of it is verified. The edits are on disk: 3 files, uncommitted.\n\n" +
        "I can finish from here myself or start a fresh agent on what's left. Which do you want?";
    }
    return `Sonnet 5.5 finished the question cards in ${duration(took)}.\n\n` +
      "- Open cards use full-width option rows with the key cap leading, as the spec has it.\n" +
      "- Answered questions still fold to one receipt line.\n" +
      "- `just check` passes and 14 question tests pass, 3 of them new.\n\n" +
      "One thing for you to decide: it made the card 560 px wide where the spec says 520, because the " +
      "longest option label clipped. Keep 560, or have long labels wrap?" +
      (alone ? "" : "\n\nThe two callers Haiku found outside `chat/` still build the old card. I'll update those next.");
  },
};

export const TESTS: Agent = {
  id: "b19d04c7e5a61",
  title: "Port the question dock tests",
  model: "sonnet",
  effort: "xhigh",
  kind: "general-purpose",
  launch: 15, warm: 6, relay: 9, tok0: 12800, rate: 131,
  brief: `Port the question dock's tests to the new harness in chasm-app.

The old tests are in ${C}dock/tests_legacy.rs. Write their replacements in ${C}dock/tests.rs against the dock as it is today; another agent is changing the open card, so assert on the dock entry only.

Done when the new tests pass. Report the count, and which tests will need a touch once the new card lands.`,
  steps: [
    ["say", "Reading the legacy tests to see what they cover.", 2], ["read", `${C}dock/tests_legacy.rs`, 7],
    ["read", `${C}dock.rs`, 6], ["read", `${C}dock/tests.rs`, 4],
    ["grep", `"fn question_" in ${C}dock`, 3, "9 matches"], ["read", "crates/chasm-app/src/test_support.rs", 6],
    ["say", "Nine legacy tests. Five port directly; four build the card by hand and need the fixture instead.", 3],
    ["edit", `${C}dock/tests.rs`, 16, 58, 0], ["edit", `${C}dock/tests.rs`, 14, 47, 3],
    ["run", "cargo check -p chasm-app --tests", 24, "ok"], ["edit", `${C}dock/tests.rs`, 13, 39, 6],
    ["edit", "crates/chasm-app/src/test_support.rs", 8, 12, 0],
  ],
  hold: ["run", "cargo nextest run -p chasm-app question_dock", 27, "8 passed, 1 failed", true],
  allow: [
    ["edit", `${C}dock/tests.rs`, 9, 5, 3],
    ["run", "cargo nextest run -p chasm-app question_dock", 25, "9 passed"],
    ["edit", `${C}dock/tests_legacy.rs`, 5, 0, 212], ["run", "cargo check -p chasm-app --tests", 17, "ok"],
    ["say", "All nine pass. Writing the report.", 5],
  ],
  report: `Ported the question dock tests to the new harness.

**Result**
- 9 tests in \`dock/tests.rs\`, all passing. \`dock/tests_legacy.rs\` is removed.
- 4 of them use a new \`pending_question\` fixture in \`test_support.rs\`.

**Will need a touch**
- \`question_entry_shows_position\` and \`question_entry_truncates\` assert on the entry's text. Both change by one line when the new card lands.`,
  relayText: (took) =>
    `The tests agent ported all nine dock tests in ${duration(took)} and they pass against today's dock. Two assert ` +
    "on text that the new card changes; it named them, and I'll update both when the card lands.",
};

export const CALLERS: Agent = {
  id: "c52e8f10a93b7",
  title: "Find callers of the old question card",
  model: "haiku",
  kind: "Explore",
  launch: 15, warm: 3, relay: 8, tok0: 9100, rate: 96,
  brief: `Find every place that builds or renders the old QuestionCard in this repository.

Search the whole workspace, not only crates/chasm-app/src/chat. For each caller give the file, the line and whether it goes through async_questions::card or builds the card itself. Read-only: don't change anything.`,
  steps: [
    ["grep", '"QuestionCard" in crates', 3, "14 matches in 6 files"], ["read", `${C}async_questions.rs`, 4],
    ["grep", '"async_questions::card"', 3, "5 matches"], ["read", "crates/chasm-app/src/sidebar/workers.rs", 5],
    ["read", "crates/chasm-app/src/palette.rs", 5], ["grep", '"question_card(" in crates', 3, "2 matches"],
    ["read", `${C}recall.rs`, 4], ["read", `${C}dock.rs`, 4],
    ["grep", '"QuestionCard" in prototype docs', 3, "no matches"], ["say", "Seven callers. Writing them up.", 4],
  ],
  report: `Seven callers of the old card, in four files.

**Through \`async_questions::card\`**
- \`chat/dock.rs\`: lines 219, 248 and 301.
- \`chat/recall.rs\`: lines 77 and 134.

**Build the card themselves**
- \`sidebar/workers.rs:412\`: a compact card for a worker's pending question.
- \`palette.rs:562\`: the preview row.

Nothing in the prototype or docs refers to it by name.`,
  relayText: (took) =>
    `Haiku 5.5 found seven callers in four files, in ${duration(took)}.\n\n` +
    "Five go through `async_questions::card` and are covered by the cards agent's brief. Two build the card " +
    "themselves, outside `chat/`: `sidebar/workers.rs` and `palette.rs`. Neither agent has those, so I'll update " +
    "them once the new card is in.",
};

/** Quick reads and edits, so the tape passes 21 steps early. */
function sweepSteps(): Step[] {
  const files = ["rows.rs", "dock.rs", "composer.rs", "model.rs", "async_questions.rs", "recall.rs", "side_chat.rs"];
  const steps: Step[] = [["say", "Checking every text role in chat/ against docs/ui.md.", 2]];
  for (let i = 0; i < 40; i++) {
    const file = `${C}${files[i % files.length]}`;
    if (i % 5 === 4) steps.push(["edit", file, 3, 2, 2]);
    else if (i % 14 === 13) steps.push(["run", "scripts/check-text-roles", 4, "1 violation", true]);
    else if (i % 7 === 6) steps.push(["run", "scripts/check-text-roles", 4, "ok"]);
    else steps.push(["read", file, 2]);
  }
  return steps;
}

export const SWEEP: Agent = {
  id: "d0b6e2a47f913",
  title: "Sweep text roles in chat",
  model: "haiku",
  kind: "general-purpose",
  launch: 15, warm: 3, relay: 8, tok0: 8800, rate: 90,
  brief: "Check that every piece of text under crates/chasm-app/src/chat goes through a style::ty role. Fix what " +
    "doesn't; run scripts/check-text-roles after each file.",
  steps: sweepSteps(),
  report: "All text in chat/ goes through a role now.",
};

export const LONG: Agent = {
  id: "e8c3a91d5b027",
  title: "Make every question, approval and plan card in the transcript, the dock and the side chat keyboard " +
    "reachable with visible focus rings and screen reader labels",
  model: "opus",
  kind: "general-purpose",
  launch: 16, warm: 4, relay: 10, tok0: 15100, rate: 160,
  brief: "Give every card that asks the user something a focus order, a visible focus ring from chasm_ui::tokens " +
    "and an accessible label. Start with the question card, then approvals, then plan cards.",
  steps: [
    ["say", "Starting with the question card's focus order.", 3], ["read", `${C}async_questions.rs`, 6],
    ["read", "crates/chasm-ui/src/focus.rs", 5],
    ["grep", '"track_focus" in crates/chasm-app/src', 4, "31 matches in 12 files"], ["read", `${C}dock.rs`, 6],
    ["edit", `${C}async_questions.rs`, 18, 24, 7], ["run", "cargo check -p chasm-app", 21, "ok"],
    ["read", `${C}side_chat.rs`, 7], ["edit", `${C}dock.rs`, 14, 16, 5],
    ["run", "cargo check -p chasm-app", 20, "ok"], ["read", `${C}plan_card.rs`, 6],
    ["edit", `${C}plan_card.rs`, 15, 19, 8],
  ],
  report: "Focus rings and labels are in on all three cards.",
};

export const NO_MODEL: Agent = {
  id: "f4a17c0e93d58",
  title: "Check the dock's empty states",
  model: null,
  kind: "general-purpose",
  launch: 17, warm: 5, relay: 9, tok0: 10400, rate: 110,
  brief: "List every state the dock can be in with nothing to show, and what it draws in each.",
  steps: [
    ["read", `${C}dock.rs`, 6], ["grep", `"is_empty()" in ${C}dock.rs`, 3, "7 matches"],
    ["read", `${C}composer.rs`, 5], ["say", "Seven empty checks; two draw a blank strip.", 3],
    ["read", `${C}dock/tests.rs`, 6], ["grep", `"empty" in ${C}dock`, 3, "12 matches"],
    ["read", `${C}model.rs`, 7], ["read", `${C}rows.rs`, 8],
    ["run", "cargo nextest run -p chasm-app dock", 30, "41 passed"], ["read", "docs/ui.md", 5],
    ["run", "cargo nextest run -p chasm-app empty", 30, "12 passed"],
  ],
  report: "Seven empty states; two draw a blank strip.",
};

const PROFILE: Agent = {
  id: "0c9e5d3b1a7f2",
  title: "Profile the question dock's render",
  model: "sonnet",
  kind: "general-purpose",
  launch: 17, warm: 6, relay: 9, tok0: 11900, rate: 120,
  brief: "Measure how long the dock takes to lay out with 1, 10 and 100 pending questions.",
  steps: [
    ["read", "scripts/bench", 5], ["read", `${C}dock.rs`, 6],
    ["run", "scripts/bench --scenario dock-questions", 60, "p50 1.8 ms, p99 4.1 ms"],
    ["read", `${C}dock/layout.rs`, 6], ["say", "The layout is linear in the questions.", 3],
    ["run", "scripts/bench --scenario dock-questions --count 100", 70, "p50 9.6 ms, p99 18.2 ms"],
  ],
  report: "The dock lays out in 1.8 ms with one question and 9.6 ms with a hundred.",
};

type Event =
  | { at: number; kind: "user" | "say"; text: string }
  /** The lead reads files. */
  | { at: number; kind: "work"; until: number; files: string[] };

export interface Story {
  agents: Agent[];
  /** When the lead's turns start and end. */
  turns: [start: number, end: number][];
  events: Event[];
  /** The agent whose `hold` step asks, and when the user allows it. */
  allowed?: { agent: Agent; at: number };
  /** The agent that fails. */
  failing?: Agent;
  /** The agent the user stops, and when. */
  stopped?: { agent: Agent; at: number };
  /** What `trigger` plays on to, in order. "end" is the last relay's end. */
  moments: Record<string, number | "end">;
}

/** Sonnet 5.5 implements the question cards. */
const ONE: Story = {
  agents: [CARDS],
  turns: [[0, 19], [95, 110]],
  events: [
    {
      at: 0, kind: "user",
      text: "The question card spec is settled. Hand the implementation to Sonnet 5.5 so you stay free for " +
        "review. The spec is history/2026-12-12-question-dialogs.html.",
    },
    { at: 1, kind: "work", until: 13, files: [SPEC, `${C}async_questions.rs`, `${C}dock.rs`] },
    {
      at: 13, kind: "say",
      text: "The spec leaves nothing open, so this hands off cleanly. Sonnet 5.5 gets the spec, the two files " +
        "it has to change and one rule: an answered question keeps folding to a single receipt line.",
    },
    {
      at: 18, kind: "say",
      text: "Sonnet 5.5 has it. I'll go through its report when it comes back. Ask me anything in the " +
        "meantime; that won't interrupt its work.",
    },
    {
      at: 95, kind: "user",
      text: "While that runs: does the redesign change what the dock shows after I answer?",
    },
    { at: 96, kind: "work", until: 108, files: [`${C}dock.rs`] },
    {
      at: 108, kind: "say",
      text: `No. The dock keeps one line per answered question, with your answer at the right edge. The redesign only changes the open card.

Sonnet 5.5 is partway through \`dock.rs\` right now, so I read the version it hasn't touched.`,
    },
  ],
  moments: { "lead-idle": 60, "follow-up": 103, "report-back": "end" },
};

export const STORIES: Record<string, Story> = {
  one: ONE,
  // Three agents at once; the second asks to run its tests.
  three: {
    agents: [{ ...CARDS, launch: 15 }, TESTS, CALLERS],
    turns: [[0, 19]],
    events: [
      {
        at: 0, kind: "user",
        text: "Split the question card work three ways: Sonnet implements the cards, a second Sonnet ports the " +
          "dock tests, and Haiku finds every caller of the old card so nothing gets missed.",
      },
      { at: 1, kind: "work", until: 12, files: [SPEC, `${C}async_questions.rs`, `${C}dock.rs`, `${C}dock/tests_legacy.rs`] },
      {
        at: 12, kind: "say",
        text: "None of the three depends on another, so they can run side by side. Each agent gets the spec and " +
          "its own slice; the tests agent is told to stay off the card itself.",
      },
      { at: 18, kind: "say", text: "All three are running. Each report lands here as it comes back." },
    ],
    allowed: { agent: TESTS, at: 150 },
    moments: { "fan-out": 19, "needs-approval": 150, "all-reported": "end" },
  },
  // Six at once: one with a long title, one that names no model, one with a
  // tape of over 21 steps.
  many: {
    agents: [CARDS, SWEEP, LONG, NO_MODEL, PROFILE, TESTS],
    turns: [[0, 20]],
    events: [
      {
        at: 0, kind: "user",
        text: "Fan the dialog work out as wide as it goes: the cards, a text role sweep, keyboard focus for " +
          "every card, the dock's empty states, a dock profile and the dock tests.",
      },
      { at: 1, kind: "work", until: 12, files: [SPEC, `${C}dock.rs`] },
      { at: 19, kind: "say", text: "Six agents are running. Each report lands here as it comes back." },
    ],
    moments: { six: 100 },
  },
  fail: { ...ONE, failing: CARDS, moments: { failed: "end" } },
  stop: { ...ONE, stopped: { agent: CARDS, at: 150 }, moments: { stopped: 150 } },
};

/** The story called `name`, which the user may have mistyped. */
export function findStory(name: string): Story {
  if (!Object.hasOwn(STORIES, name)) die(`no story ${name}; one of: ${Object.keys(STORIES).join(", ")}`);
  return STORIES[name]!;
}
