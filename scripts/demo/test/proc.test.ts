import { expect, test } from "bun:test";
import { join } from "node:path";
import { capture, captureBytes, pipeline, run, runFor } from "../proc";

/** Prints the signals a program starts with ignored. */
const IGNORED = ["perl", "-e", `print join " ", grep { ($SIG{$_} // "") eq "IGNORE" } qw(HUP INT PIPE QUIT TERM USR1 XFSZ)`];

test("a child gets a shell's statuses", async () => {
  expect(await run(["bash", "-c", "exit 3"])).toBe(3);
  expect(await run(["bash", "-c", "kill -TERM $$"])).toBe(143);
  expect(await run(["no-such-command"], { stderr: "null" })).toBe(127);
  expect(await run(["/no/such/file"], { stderr: "null" })).toBe(127);
  expect(await run(["/etc/passwd"], { stderr: "null" })).toBe(126);
});

test("a capture drops the newlines at its end", async () => {
  expect(await capture(["printf", "a\\n\\nb\\n\\n\\n"])).toEqual({ status: 0, out: "a\n\nb" });
});

test("children start with no signal ignored", async () => {
  expect(await capture(IGNORED)).toEqual({ status: 0, out: "" });
});

test("a deadline kills the child", async () => {
  expect(await runFor(0.1, ["sleep", "30"])).toBeUndefined();
  expect(await runFor(30, ["true"])).toEqual({ status: 0, signal: null });
});

test("a pipeline fails with its last failure", async () => {
  const shell = (script: string): [string[]] => [["bash", "-c", script]];
  expect(await pipeline(shell("exit 2"), shell("cat"))).toBe(2);
  expect(await pipeline(shell("exit 2"), shell("cat >/dev/null; exit 3"))).toBe(3);
  expect(await pipeline(shell("yes"), shell("head -c 1 >/dev/null"))).toBe(141);
});

test("a fed descriptor is a pipe holding all the data", async () => {
  const data = Buffer.alloc(300_000, "x");
  const { status, bytes } = await captureBytes(
    ["bash", "-c", "[[ -p /dev/fd/4 ]] && cat /dev/fd/4"], { feed: { fd: 4, data } },
  );
  expect([status, bytes.length]).toEqual([0, data.length]);
});

test("exec keeps the pid, the lock and the environment, and resets signals", async () => {
  const script = `echo $$ $GIVEN; [[ -d /dev/fd/9 || -d /proc/self/fd/9 ]] && echo locked; "$@"`;
  const child = Bun.spawn(
    [process.execPath, join(import.meta.dir, "exec.ts"), import.meta.dir, "bash", "-c", script, "bash", ...IGNORED],
    { stdout: "pipe", stderr: "inherit" },
  );
  const out = await new Response(child.stdout).text();
  expect(out).toBe(`${child.pid} given\nlocked\n`);
});

test("the lock is held whatever descriptors are open", async () => {
  for (const open of ["{3..6}", "{3..8}", "{3..9}"]) {
    const script = `for fd in ${open}; do eval "exec $fd</dev/null"; done; exec "$@"`;
    const child = Bun.spawn([
      "bash", "-c", script, "bash", process.execPath, join(import.meta.dir, "exec.ts"), import.meta.dir,
      "bash", "-c", "[[ -d /dev/fd/9 || -d /proc/self/fd/9 ]] && echo locked",
    ], { stdout: "pipe", stderr: "inherit" });
    expect([open, await new Response(child.stdout).text()]).toEqual([open, "locked\n"]);
  }
});
