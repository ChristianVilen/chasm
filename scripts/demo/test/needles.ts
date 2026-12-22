// Collects the scan's needles without printing them, for scripts/ui_test.py.
// Says how many there are.
import { print } from "../output";
import { sources } from "../privacy";
import { script } from "../signals";

await script(async () => {
  print(String((await sources.needles()).length));
});
