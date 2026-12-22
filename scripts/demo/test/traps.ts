// A script for signals.test.ts: `traps.ts TRAPS HOW ARG...` sets TRAPS up,
// waits as HOW says, and tells how far it gets. `run` and `capture` wait for
// the child ARG... `race SIGNALS ARG...` gets SIGNALS (separated by commas)
// just before it starts the child, and `pause SIGNALS` gets them while it
// waits without one.
import { print } from "../output";
import { capture, must } from "../proc";
import { onExit, pause, script, SHELL_STATUSES, trap } from "../signals";

/** Gets all of `signals` before the script can act on the first. */
function raise(signals: string): void {
  for (const signal of signals.split(",")) process.kill(process.pid, signal as NodeJS.Signals);
}

const [traps, how, ...args] = process.argv.slice(2);
await script(async () => {
  if (traps !== "none") {
    onExit(async () => {
      print("cleaning");
      await must(["sleep", "0.1"]);
      print("cleaned");
    });
  }
  if (traps === "all") trap(SHELL_STATUSES);
  if (how === "race") raise(args.shift()!);
  if (how === "pause") {
    setTimeout(() => raise(args[0]!), 100);
    await pause(10_000);
  } else if (how === "capture") await capture(args);
  else await must(args);
  print("after");
});
