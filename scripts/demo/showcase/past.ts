// The showcase's past sessions, for History and ⌘K.
import { mkdirSync } from "node:fs";
import { pastId, writeSession } from "../history";
import { asciiJson } from "../text";

const MIN = 60_000;
const DAY = 24 * 60 * MIN;

const PAST: [harness: "claude" | "codex" | "pi", daysAgo: number, directory: string, prompt: string, reply: string][] = [
  ["claude", 0.3, "yard-portal", "Why does the invoice PDF render the logo twice?",
    "The template includes the header partial and the layout adds it again. I removed the include from `invoice.hbs`."],
  ["codex", 0.8, "invoice-rounding", "write a failing test for the rounding bug",
    "Added `invoice.test.ts`: three days at 189.99 with 20% tax should total 683.96 and currently give 683.964."],
  ["pi", 1.2, "upgrade-vite", "Upgrade Vite and fix whatever breaks",
    "Vite 7.2 needed `resolve.conditions` for the auth package; the build and tests pass."],
  ["claude", 2, "passkey-login", "Sketch how passkeys would fit next to passwords",
    "A passkey button above the password form, a `passkeys` table, and two endpoints for the WebAuthn ceremony."],
  ["claude", 3.5, "buoy-fw", "Add a bench command that prints raw sensor values",
    "Send `raw` over the debug serial port and the buoy prints motion, temperature and battery ten times a second."],
  ["codex", 4, "compact-packets", "survey how other LoRa sensors pack their readings",
    "Most use a fixed layout per firmware version. Cayenne LPP tags each value with a type; CBOR is larger but can grow."],
  ["pi", 5.5, "winter-huts", "Which huts publish their winter opening times?",
    "41 of 63 do, in the club's hut register. The other 22 need a phone call, so I listed them with their numbers."],
  ["claude", 8, "trail-tiles", "Build the tiles every night in CI",
    "A `nightly` job rebuilds only the regions whose source data changed and publishes them once `make check` passes."],
  ["claude", 12, "buoy-fw", "Why does the battery drain faster in rough weather?",
    "Each wave over the threshold wakes the radio as well as the chip. Waking only the chip saves about a third."],
  ["codex", 17, "yard-portal", "migrate the date formatting to Intl",
    "Replaced `moment` with `Intl.DateTimeFormat` in 14 places; the bundle is 64 KB smaller."],
  ["pi", 24, "trail-tiles", "Draft a legend for the printed map",
    "Paths by difficulty first, then huts, water and viewpoints, each with the symbol exactly as the tiles draw it."],
  ["claude", 33, "yard-portal", "Plan the billing page redesign",
    "Three sections: machines on hire, what is due this month, and past invoices, with payment details as a side sheet."],
];

/** Writes them in the harnesses' stores in `home`, as of `now`. `directories`
 * has the paths of repositories and worktrees by name. */
export function pastSessions(home: string, directories: Map<string, string>, now: number): void {
  const stores = {
    claude: `${home}/.claude/projects`, pi: `${home}/.pi/agent/sessions`, codex: `${home}/.codex/sessions`,
  };
  for (const [i, [harness, daysAgo, directory, prompt, reply]] of PAST.entries()) {
    const at = now - Math.trunc(daysAgo * DAY);
    writeSession(stores, {
      harness,
      id: pastId(i + 1),
      cwd: directories.get(directory)!,
      turns: [{ role: "user", at, text: prompt }, { role: "assistant", at: at + 2 * MIN, text: reply }],
    }, asciiJson);
  }
  mkdirSync(`${home}/.agy`, { recursive: true });
}
