// A script for signals.test.ts: `traps.ts TRAPS CHILD...` runs a child under
// the given traps, saying how far it gets. With `race` a SIGHUP comes just
// before the child, in time for the script to see it and to start that.
import { print } from "../output";
import { capture, must } from "../proc";
import { onExit, script, SHELL_STATUSES, trap } from "../signals";

const [traps, how, ...child] = process.argv.slice(2);
await script(async () => {
  if (traps !== "none") {
    onExit(async () => {
      print("cleaning");
      await must(["sleep", "0.1"]);
      print("cleaned");
    });
  }
  if (traps === "all") trap(SHELL_STATUSES);
  print("ready");
  if (how === "race") process.kill(process.pid, "SIGHUP");
  if (how === "capture") await capture(child);
  else await must(child);
  print("after");
});
