import { expect, test } from "bun:test";
import { constants } from "node:os";
import { join } from "node:path";

const CLEAN = ["cleaning", "cleaned"];

/** Runs traps.ts, sends it signals once its child says it has started,
 * alone or with its process group, and returns how it ended. */
async function signaled(
  signals: NodeJS.Signals[], group: boolean, args: string[], prefix: string[] = [],
): Promise<{ status: number | string; said: string[] }> {
  const script = Bun.spawn([...prefix, process.execPath, join(import.meta.dir, "traps.ts"), ...args], {
    detached: true, stdin: "ignore", stdout: "pipe", stderr: "pipe",
  });
  const said = new Response(script.stdout).text();
  let announced = "";
  for await (const chunk of script.stderr) {
    announced += Buffer.from(chunk).toString();
    if (announced !== "started\n") continue;
    for (const signal of signals) process.kill(group ? -script.pid : script.pid, constants.signals[signal]);
  }
  expect(announced).toBe("started\n");
  await script.exited;
  return { status: script.signalCode ?? script.exitCode!, said: (await said).split("\n").slice(0, -1) };
}

// The children say on stderr that they have started, once they are ready for
// signals and the script, which is told nothing of it, waits for them.
const child = (code: string) => ["perl", "-e", code];
const STARTED = `select undef, undef, undef, 0.2; print STDERR "started\\n";`;
const SLEEP = child(`${STARTED} select undef, undef, undef, 0.8`);
/** Outlives the test's patience, and the script, whose output it leaves. */
const LINGER = child(`${STARTED} close STDOUT; close STDERR; sleep 6`);
/** Takes an interrupt and ends as it likes, but not before the script has got
 * its own: an interrupt seen after the child's end is the script's alone. */
const catching = (status: number) =>
  child(`$SIG{INT} = sub { select undef, undef, undef, 0.2; exit ${status} }; ${STARTED} sleep 1; exit 9`);

/** Takes a quit and ends as a shell says a quit does, but only if the script
 * hasn't left it ignoring quits. One that dies of it would leave a crash
 * report or a core dump behind, whose handler the script then waits for. */
const QUIT = child(
  `exit 9 if ($SIG{QUIT} // "") eq "IGNORE"; $SIG{QUIT} = sub { exit 131 }; ${STARTED} select undef, undef, undef, 0.8`,
);

const cases: [string, NodeJS.Signals | NodeJS.Signals[], boolean, string[], number | string, string[]][] = [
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
  ["a quit ends the child, whose status counts", "SIGQUIT", true, ["exit", "run", ...QUIT], 131, CLEAN],
  ["but not the script", "SIGQUIT", false, ["exit", "run", ...SLEEP], 0, ["after", ...CLEAN]],
  ["a child that dies of a signal has a shell's status", [], false, ["none", "run", ...child(`${STARTED} kill "TERM", $$; sleep 1`)], 143, []],
  ["also to the group", "SIGTERM", true, ["all", "capture", ...SLEEP], 143, CLEAN],
  ["an interrupt and a SIGTERM clean up once", ["SIGINT", "SIGTERM"], false, ["all", "run", ...SLEEP], 130, CLEAN],
  ["in either order", ["SIGTERM", "SIGINT"], false, ["all", "run", ...SLEEP], 130, CLEAN],
  ["and to the group", ["SIGINT", "SIGTERM"], true, ["all", "run", ...SLEEP], 130, CLEAN],
  ["in either order too", ["SIGTERM", "SIGINT"], true, ["all", "run", ...SLEEP], 130, CLEAN],
];
for (const [name, signal, group, args, status, said] of cases) {
  test.concurrent(name, async () => {
    expect(await signaled([signal].flat(), group, args)).toEqual({ status, said });
  });
}

/** Runs traps.ts, which sends itself the signals its arguments name. */
async function raising(...args: string[]): Promise<{ status: number | string; said: string[] }> {
  const script = Bun.spawn([process.execPath, join(import.meta.dir, "traps.ts"), ...args], { stdout: "pipe" });
  const said = (await new Response(script.stdout).text()).split("\n").slice(0, -1);
  await script.exited;
  return { status: script.signalCode ?? script.exitCode!, said };
}

test("nothing starts once a signal has begun the cleanup", async () => {
  expect(await raising("exit", "race", "SIGHUP", "echo", "child")).toEqual({ status: "SIGHUP", said: CLEAN });
});

for (const both of ["SIGINT,SIGTERM", "SIGTERM,SIGINT"]) {
  test.concurrent(`${both} together clean up once, without a child or before one`, async () => {
    expect(await raising("all", "pause", both)).toEqual({ status: 130, said: CLEAN });
    expect(await raising("all", "race", both, "echo", "child")).toEqual({ status: 130, said: CLEAN });
  });
}

test.concurrent("a signal ignored from the start stays ignored, by children too", async () => {
  const ended = await signaled(["SIGINT"], true, ["all", "run", ...SLEEP], ["bash", "-c", `trap '' INT; exec "$@"`, "bash"]);
  expect(ended).toEqual({ status: 0, said: ["after", ...CLEAN] });
});

test.concurrent("a gone reader ends the script as SIGPIPE does", async () => {
  const run = `set +o pipefail; "$@" | true; echo "\${PIPESTATUS[0]}"`;
  const script = Bun.spawn(
    ["bash", "-c", run, "bash", process.execPath, join(import.meta.dir, "traps.ts"), "none", "run", "sleep", "0.3"],
    { stdout: "pipe" },
  );
  expect(await new Response(script.stdout).text()).toBe("141\n");
});
