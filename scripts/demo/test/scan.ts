// The scan with made-up needles and screenshot text, for scripts/ui_test.py:
// `scan.ts FIXTURE SHOTS`, with PATTERN, STATUS and OCR in the environment.
import { env } from "../env";
import { exit } from "../output";
import { scan, sources } from "../privacy";
import { script } from "../signals";

sources.needles = async () => {
  if (env.STATUS !== "0") exit(Number(env.STATUS));
  return ["  ", env.PATTERN!];
};
sources.ocr = async () => `${" ".repeat(100_000)}\n${env.OCR}`;
const [fixture = "", shots = ""] = process.argv.slice(2);
await script(() => scan(fixture, shots));
