// The pull requests of yard-portal that come with a case, and the review with
// 14 threads that CodeRabbit leaves on #219.
import { codeRabbit, type Finding } from "./bots";
import type { Thread } from "./install";

const CODE = "src/billing/invoice.ts";
const TEST = "src/billing/invoice.test.ts";
const GUIDE = "docs/billing.md";
const INVOICING = "docs/invoicing.md";

type Remark = [path: string, line: number, severity: Finding["severity"], title: string, text: string, ask: string];

const REMARKS: Remark[] = [
  [CODE, 7, "Trivial", "Say which way zero goes.", "Nitpick: the comment leaves out what happens to `-0`.",
    "Say in the comment that -0 stays -0."],
  [CODE, 8, "Major", "Reject amounts that aren't finite.", "`roundCents(NaN)` is `NaN`, which then prints on an invoice.",
    "Throw a RangeError when amount isn't finite."],
  [CODE, 9, "Minor", "Name the 100.", "The factor appears twice on this line.", "Move 100 into a constant CENTS."],
  [CODE, 10, "Trivial", "Leave a blank line after the function.", "Nitpick: the style guide asks for it.",
    "Check the blank line after roundCents."],
  [CODE, 13, "Major", "Negative quantities pass.", "A return with a negative quantity gives a negative line without a word.",
    "Decide whether lineTotal takes negative quantities, and test it."],
  [CODE, 18, "Major", "The tax is rounded once for all rates.", "Invoices with two tax rates need a rounded amount for each.",
    "Round the tax of each rate by itself."],
  [TEST, 1, "Trivial", "Import only what the file uses.", "Nitpick: `describe` can go with one flat list of tests.",
    "Flatten the tests."],
  [TEST, 4, "Trivial", "Name the block after the behaviour.", "Nitpick: `rounding` says more than the function's name.",
    "Rename the describe block."],
  [TEST, 6, "Minor", "Test an amount that isn't exact in binary.", "0.125 is exact; 1.005 isn't, and is the case that fails.",
    "Add an expectation for 1.005."],
  [TEST, 7, "Minor", "Test zero too.", "`Math.sign(0)` is 0, so the whole product is.", "Add an expectation for 0."],
  [TEST, 13, "Minor", "Use more than one line.", "With one item the rounding of the lines and of the total can't be told apart.",
    "Add a second item to the test."],
  [TEST, 14, "Major", "The expected total is worked out by hand.", "Say how, or the next change of a price is a guess.",
    "Write the sum out in the test."],
  [GUIDE, 14, "Trivial", "Match the other headings.", "Nitpick: they are nouns in the plural.", "Rename the heading."],
  [GUIDE, 16, "Minor", "Say what happens to half a cent.", "The guide doesn't say that it goes away from zero.",
    "Add how half a cent is rounded."],
];

export const BOT_REVIEW: Thread[] = REMARKS.map(([path, line, severity, title, text, ask], i) => ({
  path, line, side: "RIGHT", by: "coderabbitai", ago: 0,
  body: codeRabbit({
    severity, kind: severity === "Trivial" ? "Maintainability" : "Functional Correctness", title, text,
    prompt: { at: `@${path} at line ${line}`, text: ask }, hash: `14${String(i).padStart(2, "0")}c7d2e9a05b38f6417c`,
  }),
}));

/** A pull request that isn't there until its case is on. */
export interface Coming {
  case: "second" | "other" | "fork" | "renamed";
  number: number;
  title: string;
  branch: string;
  author: string;
  /** The repository its branch is in, if not the one it is for. */
  fork?: string;
  /** The number of its first thread. */
  first: number;
  /** What its commit changes in main, and the file's new name if it gets
   * one; without it, its branch is there. */
  commit?: { path: string; from: string; to: string; renamed?: string };
  threads: Thread[];
}

const said = (path: string, line: number, by: string, ago: number, body: string): Thread =>
  ({ path, line, side: "RIGHT", by, ago, body });

export const COMING: Coming[] = [
  {
    case: "second", number: 227, title: "Round invoice totals, second try", branch: "fix/invoice-rounding", author: "mira", first: 301,
    threads: [
      said(CODE, 8, "maria-lind", 10, "SECOND: this one reads better. Can `amount` be called `value`, as in the export?"),
      said(CODE, 18, "jonas-berg", 8, "SECOND: is the total rounded again when the credit note is made?"),
      said(TEST, 14, "coderabbitai", 5, "SECOND: say how 683.96 comes about."),
    ],
  },
  {
    case: "other", number: 229, title: "Allow longer bursts for signed-in customers", branch: "feat/longer-bursts", author: "mira",
    first: 401,
    commit: { path: "src/api/limits.ts", from: "  burst: 20,\n", to: "  burst: 20,\n  signedInBurst: 60,\n" },
    threads: [
      said("src/api/limits.ts", 4, "maria-lind", 30, "OTHER: 60 is three times as many. Did you measure it?"),
      said("src/api/limits.ts", 4, "coderabbitai", 25, "OTHER: say what a burst is counted over."),
    ],
  },
  {
    case: "fork", number: 231, title: "Say when a late invoice costs more", branch: "docs/late-fees", author: "rosa-lind",
    fork: "rosa-lind/yard-portal", first: 501,
    commit: {
      path: GUIDE, from: "Invoices are due within 14 days.\n",
      to: "Invoices are due within 14 days.\nAfter that, a fee of 2% is added every month.\n",
    },
    threads: [
      said(GUIDE, 17, "maria-lind", 40, "FORK: thanks! It is 1.5% since May."),
      said(GUIDE, 17, "coderabbitai", 35, "FORK: say whether the fee adds up over the months."),
      { ...said(GUIDE, 1, "jonas-berg", 20, "FORK: does the website say the same?"), file: true },
    ],
  },
  {
    case: "renamed", number: 233, title: "Call the guide what it is about", branch: "docs/invoicing", author: "mira", first: 601,
    commit: {
      path: GUIDE, from: "Amounts on an invoice are exact.\n", to: "Amounts on an invoice are rounded to whole cents.\n",
      renamed: INVOICING,
    },
    threads: [
      said(INVOICING, 12, "maria-lind", 30, "RENAMED: say that half a cent goes away from zero."),
      { ...said(INVOICING, 12, "jonas-berg", 25, "RENAMED: the contract still says exact. Is that all right?"), side: "LEFT" },
      said(INVOICING, 11, "coderabbitai", 20, "RENAMED: name the countries with more than one rate."),
      { ...said(INVOICING, 1, "maria-lind", 15, "RENAMED: the website links to the old name."), file: true },
    ],
  },
];
