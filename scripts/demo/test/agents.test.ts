// The agents scenario's stories, without a demo.
import { expect, test } from "bun:test";
import { AGENT_SCENES } from "../agents/scenes";
import { STORIES } from "../agents/stories";
import { endOf, scriptOf, timeline } from "../agents/timeline";

test("stories end where the prototype's do", () => {
  // Its endOf for its scenarios: one, one failing, multi.
  for (const [name, end] of Object.entries({ one: 402, fail: 264, three: 401 })) expect(endOf(STORIES[name]!)).toBe(end);
});

test.each(Object.entries(STORIES))("the steps of %s are in order and reach its moments", (_, story) => {
  const seconds = timeline(story, "/x", "x").map(({ at }) => at);
  expect(seconds).toEqual(seconds.toSorted((a, b) => a - b));
  for (const moment of Object.values(story.moments)) {
    if (moment !== "end") expect(moment).toBeLessThanOrEqual(seconds.at(-1)!);
  }
});

test("an action is a step of its own, also in a second with others", () => {
  const steps = timeline(STORIES.three!, "/x", "x").filter(({ at }) => at === 150);
  expect(steps.map(({ action }) => action?.kind)).toEqual([undefined, "allow"]);
});

test.each(Object.entries(STORIES))("the script of %s is well formed", (_, story) => {
  const script = scriptOf(timeline(story, "/x", "x"));
  expect(script).toEndWith("### hang\n");
  let step = "";
  let action: string | undefined;
  for (const line of script.trimEnd().split("\n")) {
    const start = line.match(/^# step (\d+) at \d+s(?:: (\w+))?$/);
    if (start) {
      [, step = "", action] = start;
      expect([undefined, "send", "allow", "stop"]).toContain(action);
    } else if (line.startsWith("### await ")) {
      expect(action).toBeUndefined();
      expect(line).toEndWith(`/go-${step}`);
    } else if (line.startsWith("### write ")) {
      expect(line).toContain(`/done-${step} `);
    } else if (!/^### (prompt |hang)/.test(line)) {
      JSON.parse(line.replace(/^>>> /, ""));
    }
  }
});

test("shoot has agents scenes", () => {
  expect(AGENT_SCENES).not.toBeEmpty();
});

test.each(AGENT_SCENES.map((scene) => [scene.name, scene] as const))("scene %s shows a moment of its story", (_, scene) => {
  const story = STORIES[scene.story]!;
  expect(Object.keys(story.moments)).toContain(scene.moment);
  expect(["lead", "main"]).toContain(scene.worktree);
  expect(scene.proto).not.toBeEmpty();
  if (scene.pane) expect(scene.click).toBeDefined();
  if (scene.click) expect(story.agents.map(({ id }) => id)).toContain(scene.click.slice(scene.click.lastIndexOf("-") + 1));
});
