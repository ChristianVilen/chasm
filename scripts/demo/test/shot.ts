// demo-app's `shot`, killed while the app draws. scripts/ui_test.py runs it
// with demo-app's arguments, as `shot.ts shot --state DIR FILE`.
import { writeFileSync } from "node:fs";
import { app, shot } from "../drive";
import { parse } from "../options";
import { script } from "../signals";

app.control = async (request) => {
  const path = request.match(/^capture (.*)/)?.[1];
  if (!path) return;
  writeFileSync(path, "");
  process.kill(process.pid, "SIGKILL");
};
app.controlOutput = async () => "scale=2";
await script(() => shot(parse(process.argv.slice(2))));
