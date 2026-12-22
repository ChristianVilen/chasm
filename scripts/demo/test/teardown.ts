// Takes down the channel in the environment, with fixture `teardown.ts DIR`,
// for scripts/ui_test.py.
import { teardown } from "../cleanup";
import { takeDataRoot } from "../fixture";
import { exit } from "../output";
import { script } from "../signals";

takeDataRoot();
await script(async () => {
  if (!(await teardown(process.argv[2]!, false))) exit(1);
});
