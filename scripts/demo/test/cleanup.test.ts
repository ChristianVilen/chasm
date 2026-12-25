import { afterEach, beforeEach, expect, test } from "bun:test";
import { chmodSync, mkdirSync, mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { devChannel, knownCheckouts, leftover, type Look } from "../cleanup";
import { env } from "../env";

const path = env.PATH;
let dir = "";

beforeEach(() => {
  dir = realpathSync(mkdtempSync(join(tmpdir(), "demo-cleanup.")));
});

afterEach(() => {
  rmSync(dir, { recursive: true, force: true });
});

/** Makes a repository `dir`/chasm with a worktree beside it, `theirs`. */
async function repository(): Promise<string> {
  const main = `${dir}/code/chasm`;
  const git = (...args: string[]) =>
    Bun.spawnSync(["git", "-c", "user.name=t", "-c", "user.email=t@example.com", ...args], {
      env: { PATH: path, HOME: dir }, stdout: "ignore",
    }).exitCode;
  mkdirSync(main, { recursive: true });
  expect(git("init", "-q", main)).toBe(0);
  expect(git("-C", main, "commit", "-q", "--allow-empty", "-m", "first")).toBe(0);
  expect(git("-C", main, "worktree", "add", "-q", "--detach", `${main}__worktrees/theirs`)).toBe(0);
  return main;
}

const none: Look = { processes: [], commands: [] };

function running(channel: string, exe: string): Look {
  return {
    processes: [{ pid: "4000000", parent: "1", exe }],
    commands: [`4000000 ${exe} CHASM_CHANNEL=${channel} HOME=/none`],
  };
}

const why = (channel: string, checkouts: string[], look = none, leaving = "") =>
  leftover(channel, leaving, { look, named: [channel], checkouts });

test("every checkout knows of the others", async () => {
  const main = await repository();
  mkdirSync(`${dir}/code/clone`);
  for (const from of [main, `${main}__worktrees/theirs`]) {
    const names = await knownCheckouts(from, "");
    expect(names).toContain("theirs");
    expect(names).toContain("chasm");
    expect(names).toContain("clone");
    expect(await why("dev-theirs", names as string[])).toBeUndefined();
  }
  expect(await knownCheckouts(main, `${main}__worktrees/theirs`)).not.toContain("theirs");
});

test("a copy of the code inside a checkout knows of none", async () => {
  const main = await repository();
  mkdirSync(`${main}/history/kit`, { recursive: true });
  expect(await knownCheckouts(`${main}/history/kit`, "")).toContain("is no checkout of its own");
});

test("a copy outside any repository knows of none", async () => {
  mkdirSync(`${dir}/kit`);
  expect(await knownCheckouts(`${dir}/kit`, "")).toContain("is in no git repository");
});

test("without the main checkout none is known", async () => {
  const main = await repository();
  rmSync(main, { recursive: true });
  expect(typeof (await knownCheckouts(`${main}__worktrees/theirs`, ""))).toBe("string");
});

test.skipIf(process.geteuid!() === 0)("worktrees that can't be listed are not taken for gone", async () => {
  const main = await repository();
  chmodSync(`${main}__worktrees`, 0o300);
  try {
    expect(await knownCheckouts(main, "")).toContain("can't be read");
  } finally {
    chmodSync(`${main}__worktrees`, 0o700);
  }
});

test("a channel is left over once its checkout is gone", async () => {
  expect(await why("dev-gone", ["theirs"])).toContain("no checkout");
  expect(await why("dev-theirs", ["theirs"])).toBeUndefined();
});

// As chasm_core::channel::dev_channel names them.
test("a checkout whose name is no channel's keeps its channel", async () => {
  expect(devChannel("feature-v2")).toBe("dev-feature-v2");
  expect(devChannel("feature.v2")).toMatch(/^dev-feature-v2-[0-9a-f]{8}$/);
  expect(devChannel("a")).toBe("dev-a");
  expect(devChannel("")).toBe("dev-local-811c9dc5");
  expect(devChannel("x".repeat(44))).toBe(`dev-${"x".repeat(44)}`);
  expect(devChannel("x".repeat(60))).toHaveLength(48);
  expect(await why(devChannel("Feature.v2"), ["Feature.v2"])).toBeUndefined();
});

test("a channel in use is never left over", async () => {
  mkdirSync(`${dir}/target/debug`, { recursive: true });
  for (const name of ["chasmd", "chasm-app"]) {
    expect(await why("dev-gone", [], running("dev-gone", `${dir}/target/debug/${name}`))).toBeUndefined();
  }
  // Started as target/debug/chasm-app, which says nothing of where it is.
  expect(await why("dev-gone", [], running("dev-gone", "target/debug/chasm-app"))).toBeUndefined();
  // Another channel's process, and one whose directory is gone.
  expect(await why("dev-gone", [], running("dev-gone-too", `${dir}/target/debug/chasmd`))).toBeDefined();
  expect(await why("dev-gone", [], running("dev-gone", `${dir}/removed/debug/chasmd`))).toBeDefined();
});

test("a checkout about to be removed takes its channel along", async () => {
  const leaving = `${dir}/chasm__worktrees/mine`;
  mkdirSync(`${leaving}/target/debug`, { recursive: true });
  const look = running("dev-mine", `${leaving}/target/debug/chasmd`);
  expect(await why("dev-mine", ["theirs"], look, leaving)).toContain("is leaving");
  expect(await why("dev-theirs", ["theirs"], running("dev-theirs", `${dir}/x/chasmd`), leaving)).toBeUndefined();
});
