// A script for proc.test.ts: locks directory `DIR` and becomes `COMMAND`.
import { env } from "../env";
import { exec, holdLock } from "../proc";

const [dir, ...command] = process.argv.slice(2);
holdLock(dir!);
env.GIVEN = "given";
await exec(command);
