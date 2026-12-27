// The showcase's stand-in for gh, and the pull requests and issues it
// reports.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { write } from "../setup";
import { asciiJson } from "../text";

type Person = "mira" | "jun" | "sol";
type CheckState = "SUCCESS" | "FAILURE" | "PENDING";
type Check = [name: string, status: "COMPLETED" | "IN_PROGRESS" | "QUEUED", conclusion: string | null];

/** A pull request of a branch. `more` is the rest of what the hover card
 * shows. */
type Pull = [
  number: number, title: string, state: "OPEN" | "MERGED", draft: boolean, checks: CheckState, author: Person,
  daysOpen: number, more: {
    review: "REVIEW_REQUIRED" | "APPROVED" | "CHANGES_REQUESTED" | null;
    mergeable: "MERGEABLE" | "CONFLICTING" | "UNKNOWN";
    /** Hours since. */
    updated: number;
    checks: Check[];
    /** REQUESTED is a review asked for. */
    reviews: [Person, "REQUESTED" | "APPROVED" | "CHANGES_REQUESTED"][];
  },
];

const passed = (...names: string[]): Check[] => names.map((name) => [name, "COMPLETED", "SUCCESS"]);

const WINTER_HUTS =
  "Winter huts: mark the ones that stay open, show their beds and stoves, and hide the summer-only paths between them";

/** By repository and branch. */
const PULLS: Record<string, Record<string, Pull>> = {
  "fernhill/yard-portal": {
    "feature/passkey-login": [214, "Sign in with passkeys", "OPEN", false, "FAILURE", "mira", 2, {
      review: "REVIEW_REQUIRED", mergeable: "MERGEABLE", updated: 1,
      checks: [
        ["e2e (webkit)", "COMPLETED", "FAILURE"], ["e2e (chromium)", "COMPLETED", "FAILURE"],
        ["typecheck", "COMPLETED", "FAILURE"], ["unit (node 22)", "COMPLETED", "TIMED_OUT"],
        ["deploy-preview", "IN_PROGRESS", null],
        ...passed("lint / eslint", "lint / stylelint", "lint / prettier", "unit (node 20)", "build"),
      ],
      reviews: [["jun", "REQUESTED"], ["sol", "REQUESTED"]],
    }],
    "fix/invoice-rounding": [219, "Round invoice totals to whole cents", "OPEN", true, "SUCCESS", "mira", 0, {
      review: null, mergeable: "MERGEABLE", updated: 0,
      checks: passed("build", "unit (node 22)", "typecheck"),
      reviews: [],
    }],
    "chore/upgrade-vite": [207, "Upgrade Vite to 7.2", "MERGED", false, "SUCCESS", "jun", 3, {
      review: "APPROVED", mergeable: "UNKNOWN", updated: 30,
      checks: passed("build"),
      reviews: [["mira", "APPROVED"]],
    }],
  },
  "fernhill/buoy-fw": {
    "feature/compact-packets": [88, "Pack readings into smaller packets", "OPEN", false, "SUCCESS", "sol", 4, {
      review: "APPROVED", mergeable: "MERGEABLE", updated: 5,
      checks: [
        ...passed("build (rev-b)", "build (rev-c)", "build (devkit)", "clippy", "fmt"),
        ["bench rig", "COMPLETED", "SKIPPED"],
      ],
      reviews: [["mira", "APPROVED"], ["jun", "APPROVED"]],
    }],
    "fix/gps-noise": [91, "Skip GPS sentences with line noise", "OPEN", false, "PENDING", "mira", 1, {
      review: "REVIEW_REQUIRED", mergeable: "MERGEABLE", updated: 0,
      checks: [
        ["build (rev-c)", "IN_PROGRESS", null], ["bench rig", "QUEUED", null], ...passed("test", "clippy", "fmt"),
      ],
      reviews: [["sol", "APPROVED"]],
    }],
  },
  "fernhill/trail-tiles": {
    "feature/winter-huts": [41, WINTER_HUTS, "OPEN", false, "SUCCESS", "sol", 6, {
      review: "CHANGES_REQUESTED", mergeable: "CONFLICTING", updated: 26,
      checks: passed("edges", "pytest"),
      reviews: [["mira", "CHANGES_REQUESTED"], ["jun", "APPROVED"]],
    }],
  },
};

/** An open issue or pull request, for the sidebar's inbox. The signed-in
 * user is the repositories' owner, so everything counts. */
type InboxItem = [
  number: number, isPull: boolean, title: string, author: Person, ageInMinutes: number, more: {
    /** Reported only after `demo-app trigger inbox`. */
    later?: true;
    draft?: true;
    /** How it involves the user. */
    involves?: "mentioned" | "assigned" | "review";
    checks?: CheckState;
  },
];

const DAY = 24 * 60;

const INBOX: Record<string, InboxItem[]> = {
  "fernhill/yard-portal": [
    [214, true, "Sign in with passkeys", "mira", 2 * DAY, { checks: "FAILURE" }],
    [219, true, "Round invoice totals to whole cents", "mira", 40, { draft: true, checks: "SUCCESS" }],
    [203, false, "Invoices show the wrong currency for Swiss accounts", "jun", 9 * DAY, {}],
    [198, false, "Session expires while a payment is being confirmed", "sol", 12 * DAY, {}],
    [226, false, "Export invoices as CSV", "sol", 6, { later: true }],
    [225, false, "Rate limit headers are missing on 429 responses", "jun", 9, { later: true, involves: "mentioned" }],
    [224, false, "Passkey prompt opens twice on Safari", "sol", 14, { later: true, involves: "assigned" }],
    [223, true, "Retry webhooks that fail with a 5xx", "jun", 18, { later: true, checks: "FAILURE" }],
    [222, true, "Move billing emails to the new templates", "sol", 25, { later: true, draft: true, checks: "PENDING" }],
    [221, true, "Cache the pricing table", "jun", 31, { later: true, involves: "review", checks: "SUCCESS" }],
  ],
  "fernhill/buoy-fw": [
    [88, true, "Pack readings into smaller packets", "sol", 4 * DAY, { checks: "SUCCESS" }],
    [91, true, "Skip GPS sentences with line noise", "mira", DAY, { checks: "PENDING" }],
    [87, false, "Buoy resets when the GPS line is noisy", "jun", 3 * DAY, {}],
    [79, false, "Clock drifts after a week without a GPS fix", "sol", 15 * DAY, {}],
  ],
  "fernhill/trail-tiles": [
    [41, true, WINTER_HUTS, "sol", 6 * DAY, { checks: "SUCCESS" }],
    [38, false, "Contour lines disappear at zoom 12", "jun", 8 * DAY, {}],
    [35, false, "Add the new ferry stops", "mira", 20 * DAY, {}],
  ],
};

/** Closed issues and pull requests that no worktree has, which only a lookup
 * by number or title finds. */
const DONE: Record<string, [number: number, isPull: boolean, title: string, state: "CLOSED" | "MERGED"][]> = {
  "fernhill/yard-portal": [
    [187, true, "Show invoice totals in the customer's currency", "MERGED"],
    [171, false, "Invoice PDF cuts off long addresses", "CLOSED"],
    [164, true, "Number invoices per customer", "CLOSED"],
    [123, true, "Keep the session alive during checkout", "MERGED"],
  ],
};

/** Writes the stand-in to `path`: fake-gh.py with the tables, and `now` for
 * its time, in place of the names __PULLS__, __INBOX__, __DONE__ and
 * __NOW__. */
export function fakeGh(path: string, now: number): void {
  const table = (value: unknown) => `'${asciiJson(value).replace(/[\\']/g, "\\$&")}'`;
  const values: Record<string, string> = { PULLS: table(PULLS), INBOX: table(INBOX), DONE: table(DONE), NOW: String(now) };
  const program = readFileSync(join(import.meta.dir, "fake-gh.py"), "utf8");
  write(path, program.replace(/__(PULLS|INBOX|DONE|NOW)__/g, (_, name: string) => values[name]!), 0o755);
}
