// Runs chasm-app against fixture projects with fake agents; see usage.txt.
// scripts/demo-app starts it as `main.ts CHECKOUT STARTED ARG...` (see env.ts).
import { rmSync, writeFileSync } from "node:fs";
import { reap, teardown } from "./cleanup";
import { browser, cli, drive, page, takesArguments, trigger } from "./drive";
import { env, fileLimit, linux, root, shellVars } from "./env";
import { isDirectory, isolation, load, logical, physical, recordHasLine, takeDataRoot } from "./fixture";
import { inner } from "./inner";
import { limitFiles } from "./libc";
import { isDriving, parse, usage, type Options } from "./options";
import { die, exit } from "./output";
import { must, output } from "./proc";
import { scan } from "./privacy";
import { reapRouted, route } from "./routed";
import { checkScene, scene, undoScene } from "./scenes";
import { shoot } from "./shoot";
import { script } from "./signals";
import { up } from "./startup";

async function main(): Promise<void> {
  const given = process.argv.slice(4);
  limitFiles(fileLimit);
  shellVars();
  // On Linux a demo's binaries run from this checkout's target, and an
  // inherited channel is never the demo's. On macOS, an explicit
  // CARGO_TARGET_DIR is respected (see build.ts).
  if (given[0] !== "__inner") {
    if (linux) env.CARGO_TARGET_DIR = `${root}/target`;
    delete env.CHASM_CHANNEL;
    delete env.CHASM_SESSION;
  } else {
    // Only for Bun (see startup.ts).
    delete env.BUN_RUNTIME_TRANSPILER_CACHE_PATH;
  }
  // Only --control lets the app be driven.
  delete env.CHASM_DEV_CONTROL;
  const options = parse(given);
  // --visible shows the window on the user's screen.
  if (options.visible) await must([`${root}/scripts/agent-visible-guard`, "front --visible"]);
  takeDataRoot();
  if (!(await route(options))) await run(options);
}

/** Runs the command here. */
async function run(options: Options): Promise<void> {
  const { command, state, args } = options;
  if (isDriving(command)) {
    if (!state || !takesArguments(command, args.length)) usage();
    await load(state, options);
    return drive(command, options);
  }
  switch (command) {
    case "browser":
      return browser(options);
    case "page":
      return page(options);
    case "cli":
      return cli(options);
    case "trigger":
      return trigger(options);
    case "down":
      return down(options);
    case "reap":
      if (args.length > 0 || state) usage();
      if (options.leaving) {
        if (!isDirectory(options.leaving)) die(`no checkout ${options.leaving}`);
        options.leaving = logical(options.leaving);
      }
      if (await reap(options)) await reapRouted(options);
      return;
    case "scene":
    case "undo-scene":
      return showScene(options);
    case "scan-shots":
      if (state || args.length !== 1 || !args[0]) die("scan-shots needs SHOTS_DIR");
      return scan("", args[0], [], options.story);
    case "scan":
      if (!state || args.length > 1 || args[0] === "") usage();
      await load(state, options);
      return scan(physical(state), args[0] ?? "", [], options.story);
    case "shoot":
      return shoot(options);
    case "pause":
    case "play": {
      if (args.length > 0 || !state) usage();
      await load(state, options);
      const play = `${state}/fake/claude/play`;
      if (command === "play") writeFileSync(play, "");
      else rmSync(play, { force: true });
      return;
    }
    case "run":
      if (args.length > 0) usage();
      return up(options);
    case "__inner":
      if (args.length > 0) usage();
      return inner(options);
  }
}

async function down(options: Options): Promise<void> {
  if (!options.state || options.args.length > 0) usage();
  let fixture: string;
  if (linux) {
    fixture = await output(["realpath", "-m", "--", options.state]);
  } else {
    fixture = physical(options.state);
    await load(fixture, options);
  }
  if (!(await teardown(fixture, options.dryRun))) exit(1);
}

async function showScene(options: Options): Promise<void> {
  const { command, state, args } = options;
  if (!state || args.length !== 1) die(`${command} needs --state DIR NAME`);
  const name = args[0]!;
  checkScene(name);
  const dir = physical(state);
  const record = await load(dir, options);
  if (!recordHasLine(dir, "scenario=showcase")) die(`${command} requires a showcase`);
  return command === "scene" ? scene({ dir, iso: isolation(dir), record }, name) : undoScene(name);
}

await script(main);
