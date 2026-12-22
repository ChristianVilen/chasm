import { expect, test } from "bun:test";
import { constants } from "node:os";
import { join } from "node:path";

const CLEAN = ["cleaning", "cleaned"];

/** Runs traps.ts, sends it a signal once it has started its child, alone
 * or with its process group, and returns how it ended. */
async function signaled(
  signal: NodeJS.Signals, group: boolean, args: string[], prefix: string[] = [],
): Promise<{ status: number | string; said: string[] }> {
  const script = Bun.spawn([...prefix, process.execPath, join(import.meta.dir, "traps.ts"), ...args], {
    detached: true, stdin: "ignore", stdout: "pipe", stderr: "inherit",
  });
  const reader = script.stdout.getReader();
  let said = "";
  while (!said.includes("ready\n")) {
    const { value, done } = await reader.read();
    if (done) break;
    said += Buffer.from(value).toString();
  }
  await Bun.sleep(300);
  process.kill(group ? -script.pid : script.pid, constants.signals[signal]);
  for (;;) {
    const { value, done } = await reader.read();
    if (done) break;
    said += Buffer.from(value).toString();
  }
  await script.exited;
  return { status: script.signalCode ?? script.exitCode!, said: said.trim().split("\n").slice(1) };
}

const SLEEP = ["sleep", "0.8"];
/** Outlives the test's patience, and the script, whose output it leaves. */
const LINGER = ["bash", "-c", "exec sleep 6 >/dev/null 2>&1"];
/** Takes an interrupt and ends as it likes. */
const catching = (status: number) => ["bash", "-c", `trap 'exit ${status}' INT; sleep 0.8; exit 9`];

const cases: [string, NodeJS.Signals, boolean, string[], number | string, string[]][] = [
  ["an untrapped interrupt ends the script with its child", "SIGINT", true, ["none", "run", ...SLEEP], "SIGINT", []],
  ["and in a capture", "SIGINT", true, ["none", "capture", ...SLEEP], "SIGINT", []],
  ["but not one only the script gets", "SIGINT", false, ["none", "run", ...SLEEP], 0, ["after"]],
  ["nor one the child takes", "SIGINT", true, ["none", "run", ...catching(0)], 0, ["after"]],
  ["whose status counts", "SIGINT", true, ["none", "run", ...catching(3)], 3, []],
  ["it cleans up first", "SIGINT", true, ["exit", "run", ...SLEEP], "SIGINT", CLEAN],
  ["SIGTERM doesn't wait for the child", "SIGTERM", false, ["exit", "run", ...LINGER], "SIGTERM", CLEAN],
  ["nor does SIGHUP", "SIGHUP", false, ["exit", "run", ...LINGER], "SIGHUP", CLEAN],
  ["a trapped interrupt gives 130", "SIGINT", true, ["all", "run", ...SLEEP], 130, CLEAN],
  ["once the child has ended", "SIGINT", false, ["all", "run", ...SLEEP], 130, CLEAN],
  ["and a trapped SIGTERM 143", "SIGTERM", false, ["all", "run", ...SLEEP], 143, CLEAN],
  ["SIGUSR1 cleans up too", "SIGUSR1", false, ["exit", "run", ...LINGER], "SIGUSR1", CLEAN],
  ["a quit ends the child, whose status counts", "SIGQUIT", true, ["exit", "run", ...SLEEP], 131, CLEAN],
  ["but not the script", "SIGQUIT", false, ["exit", "run", ...SLEEP], 0, ["after", ...CLEAN]],
  ["also to the group", "SIGTERM", true, ["all", "capture", ...SLEEP], 143, CLEAN],
];
for (const [name, signal, group, args, status, said] of cases) {
  test.concurrent(name, async () => {
    expect(await signaled(signal, group, args)).toEqual({ status, said });
  });
}

test("nothing starts once a signal has begun the cleanup", async () => {
  const script = Bun.spawn(
    [process.execPath, join(import.meta.dir, "traps.ts"), "exit", "race", "echo", "child"], { stdout: "pipe" },
  );
  expect(await new Response(script.stdout).text()).toBe("ready\ncleaning\ncleaned\n");
  await script.exited;
  expect(script.signalCode).toBe("SIGHUP");
});

test.concurrent("a signal ignored from the start stays ignored, by children too", async () => {
  const ended = await signaled("SIGINT", true, ["all", "run", ...SLEEP], ["bash", "-c", `trap '' INT; exec "$@"`, "bash"]);
  expect(ended).toEqual({ status: 0, said: ["after", ...CLEAN] });
});

test.concurrent("a gone reader ends the script as SIGPIPE does, after its cleanup", async () => {
  const run = `set +o pipefail; "$@" | true; echo "\${PIPESTATUS[0]}"`;
  const script = Bun.spawn(
    ["bash", "-c", run, "bash", process.execPath, join(import.meta.dir, "traps.ts"), "none", "run", "sleep", "0.3"],
    { stdout: "pipe" },
  );
  expect(await new Response(script.stdout).text()).toBe("141\n");
});
