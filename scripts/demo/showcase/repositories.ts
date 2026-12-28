// The showcase's three invented projects under ~/code, with icons, git
// history and worktrees.
import { readFileSync } from "node:fs";
import { root } from "../env";
import { run, write, type Stage } from "../setup";
import { basename } from "../text";

const MIN = 60_000;
const HOUR = 60 * MIN;
const DAY = 24 * HOUR;

/** Texts by path. */
type Files = Record<string, string>;

const PEOPLE = {
  mira: { name: "Mira Okafor", email: "mira@fernhill.example" },
  jun: { name: "Jun Takeda", email: "jun@fernhill.example" },
  sol: { name: "Sol Brandt", email: "sol@fernhill.example" },
};

const YARD = {
  "README.md": `# Yard Portal

The rental yard's customer portal: hires, invoices and sign-in.

\`\`\`sh
npm install
npm run dev
\`\`\`
`,
  "package.json": `{
  "name": "yard-portal",
  "private": true,
  "type": "module",
  "scripts": {
    "dev": "vite",
    "build": "vite build",
    "test": "vitest run"
  },
  "dependencies": {
    "react": "^19.2.0",
    "react-dom": "^19.2.0"
  },
  "devDependencies": {
    "vite": "^7.1.0",
    "vitest": "^3.2.0",
    "typescript": "^5.9.0"
  }
}
`,
  "src/auth/session.ts": `import { cookies } from "../http/cookies";

export interface Session {
  userId: string;
  expiresAt: number;
}

export async function signIn(email: string, password: string): Promise<Session> {
  const res = await fetch("/api/session", {
    method: "POST",
    body: JSON.stringify({ email, password }),
  });
  if (!res.ok) throw new Error("Sign-in failed");
  return res.json();
}

export function signOut() {
  cookies.clear("session");
}
`,
  "src/billing/invoice.ts": `export interface LineItem {
  description: string;
  quantity: number;
  unitPrice: number;
}

export function lineTotal(item: LineItem): number {
  return item.quantity * item.unitPrice;
}

export function invoiceTotal(items: LineItem[], taxRate: number): number {
  const subtotal = items.reduce((sum, item) => sum + lineTotal(item), 0);
  return subtotal * (1 + taxRate);
}
`,
  "src/api/limits.ts": `export const limits = {
  publicRequestsPerMinute: 120,
};
`,
  "docs/billing.md": `# Billing

An invoice covers a calendar month and is sent on its last working day.

## Lines

Each machine on hire has a line: its days, and the price of a day.

## Amounts

Prices are without tax. The tax rate is that of the yard's country.
Amounts on an invoice are exact.

## Payment

Invoices are due within 14 days.
`,
};

export const BUOY = {
  "README.md": `# buoy-fw

Firmware for the wave buoys: motion, water temperature and GPS over LoRa.

\`\`\`sh
cargo run --release  # flash and attach
cargo test           # on this machine
\`\`\`
`,
  "Cargo.toml": `[package]
name = "buoy-fw"
version = "0.9.2"
edition = "2024"

[dependencies]
embassy-executor = "0.9"
embassy-nrf = { version = "0.8", features = ["nrf52840"] }
heapless = "0.9"
serde = { version = "1", default-features = false, features = ["derive"] }
serde-json-core = "0.6"
`,
  "src/main.rs": `#![no_std]
#![no_main]

use buoy_fw::{board::Board, gps};
use embassy_executor::Spawner;

#[embassy_executor::main]
async fn main(_spawner: Spawner) {
    let mut board = Board::new(embassy_nrf::init(Default::default()));
    loop {
        let line = board.gps.read_line().await;
        if let Some(fix) = gps::parse(&line) {
            board.radio.send(&fix).await;
        }
    }
}
`,
  "src/gps.rs": `/// A position in degrees, north and east positive.
pub struct Fix {
    pub lat: f32,
    pub lon: f32,
}

pub fn parse(line: &[u8]) -> Option<Fix> {
    let text = core::str::from_utf8(line).unwrap();
    let mut fields = text.strip_prefix("$GPGGA,")?.split(',').skip(1);
    let lat = degrees(fields.next()?, fields.next()?)?;
    let lon = degrees(fields.next()?, fields.next()?)?;
    Some(Fix { lat, lon })
}

/// \`value\` is degrees and minutes run together, as in 5321.68.
fn degrees(value: &str, side: &str) -> Option<f32> {
    let raw: f32 = value.parse().ok()?;
    let whole = (raw / 100.0) as i32 as f32;
    let degrees = whole + (raw - whole * 100.0) / 60.0;
    Some(if matches!(side, "S" | "W") { -degrees } else { degrees })
}
`,
  "src/packet.rs": `use heapless::String;

#[derive(serde::Serialize)]
pub struct Reading {
    pub wave_height_m: f32,
    pub wave_period_s: f32,
    pub water_temp_c: f32,
    pub battery_v: f32,
}

pub fn encode(reading: &Reading) -> String<128> {
    serde_json_core::to_string(reading).unwrap()
}
`,
};

const TRAIL = {
  "README.md": `# trail-tiles

Builds the hiking club's offline map tiles from open elevation and path data.

\`\`\`sh
make tiles REGION=north
make check
\`\`\`
`,
  "Makefile": "tiles:\n\tpython -m tiles.build $(REGION)\n\ncheck:\n\tpython -m tiles.check build\n",
  "tiles/build.py": `from .grid import tiles_in
from .render import render


def build(region, zooms=range(8, 16)):
    for zoom in zooms:
        for tile in tiles_in(region, zoom):
            render(tile, buffer=0).save(tile.path)
`,
  "tiles/huts.py": `def icon(hut):
    return "hut"
`,
};

/** What the fix in fix/gps-noise says above `parse`. */
export const GPS_DOC = [
  "/// The position in a GGA sentence. Line noise gives `None`:",
  "/// the receiver sends another within a second.",
];

/** The invoice code with every amount rounded to whole cents. */
const ROUNDED_INVOICE = YARD["src/billing/invoice.ts"]
  .replace("export function lineTotal", `/** Rounds to whole cents, half away from zero. */
export function roundCents(amount: number): number {
  return Math.sign(amount) * Math.round(Math.abs(amount) * 100) / 100;
}

export function lineTotal`)
  .replace("return item.quantity * item.unitPrice;", "return roundCents(item.quantity * item.unitPrice);")
  .replace("return subtotal * (1 + taxRate);", "return roundCents(subtotal * (1 + taxRate));");

const INVOICE_TEST = `import { describe, expect, it } from "vitest";
import { invoiceTotal, roundCents } from "./invoice";

describe("roundCents", () => {
  it("rounds half away from zero", () => {
    expect(roundCents(0.125)).toBe(0.13);
    expect(roundCents(-0.125)).toBe(-0.13);
  });
});

describe("invoiceTotal", () => {
  it("adds tax to the rounded lines", () => {
    const items = [{ description: "Mini excavator, day", quantity: 3, unitPrice: 189.99 }];
    expect(invoiceTotal(items, 0.2)).toBe(683.96);
  });
});
`;

/** The billing guide with a section that the pull request adds, and a later
 * commit here takes out again. */
const ROUNDED_GUIDE = YARD["docs/billing.md"]
  .replace("\n## Payment", "\n## Rounding\n\nEach line is rounded to whole cents, and so is the total.\n\n## Payment");

/** How many commits fix/invoice-rounding has that its pull request doesn't. */
export const INVOICE_UNPUSHED = { "fix/invoice-rounding": 1 };

const GPS_TEST = `use buoy_fw::gps::parse;

#[test]
fn skips_a_sentence_with_line_noise() {
    let noisy = b"$GPGGA,092751,53\xff1.68,N,00630.34,W,1,8";
    assert!(parse(noisy).is_none());
}

#[test]
fn reads_the_sentence_after_it() {
    let clean = b"$GPGGA,092752,5321.68,N,00630.34,W,1,8";
    let fix = parse(clean).unwrap();
    assert!((fix.lat - 53.3613).abs() < 0.001);
}
`;

const WINTER_HUTS = `def icon(hut):
    if hut.open_in_winter:
        return "hut-winter"
    return "hut"
`;

interface Commit {
  files: Files;
  message: string;
  /** In milliseconds since 1970. */
  at: number;
  who?: keyof typeof PEOPLE;
}

/** The paths of the repositories, and of the worktrees by a short name. */
export interface Repositories {
  yard: string;
  buoy: string;
  trail: string;
  worktrees: Record<"passkey" | "invoice" | "vite" | "packets" | "gps" | "fifo" | "huts", string>;
}

function writeAll(dir: string, files: Files): void {
  for (const [path, text] of Object.entries(files)) write(`${dir}/${path}`, text);
}

/** Creates them for a demo whose time is `now`. */
export async function repositories(stage: Stage, now: number): Promise<Repositories> {
  async function git(repo: string, args: string[], who: keyof typeof PEOPLE = "mira", at?: number): Promise<void> {
    const { name, email } = PEOPLE[who];
    const date = at === undefined ? undefined : `@${Math.floor(at / 1000)} +0000`;
    await run(stage, ["git", "-C", repo, ...args], {
      GIT_AUTHOR_NAME: name, GIT_AUTHOR_EMAIL: email, GIT_COMMITTER_NAME: name, GIT_COMMITTER_EMAIL: email,
      ...(date && { GIT_AUTHOR_DATE: date, GIT_COMMITTER_DATE: date }),
    });
  }

  async function commit(repo: string, { files, message, at, who }: Commit): Promise<void> {
    writeAll(repo, files);
    await git(repo, ["add", "-A"]);
    await git(repo, ["commit", "-q", "-m", message], who, at);
  }

  async function create(name: string, icon: string, files: Files, age: number): Promise<string> {
    const repo = `${stage.fixture}/home/code/${name}`;
    await run(stage, ["git", "init", "-q", "-b", "main", repo]);
    await git(repo, ["config", "core.hooksPath", "/dev/null"]);
    // Where the sidebar finds it.
    const svg = readFileSync(`${root}/scripts/demo_icons/${name}.svg`, "utf8");
    await commit(repo, { files: { ...files, [icon]: svg }, message: "initial commit", at: now - age });
    await git(repo, ["remote", "add", "origin", `git@github.com:fernhill/${name}.git`]);
    return repo;
  }

  /** A worktree of `repo` on a new `branch`, with a commit, one `later` and
   * uncommitted changes `dirty`, where workmux puts it. */
  async function worktree(
    repo: string, branch: string, { committed, later, dirty = {} }: { committed?: Commit; later?: Commit; dirty?: Files } = {},
  ): Promise<string> {
    const path = `${repo}__worktrees/${basename(branch)}`;
    await git(repo, ["worktree", "add", "-q", "-b", branch, path]);
    if (committed) await commit(path, committed);
    if (later) await commit(path, later);
    writeAll(path, dirty);
    return path;
  }

  const yard = await create("yard-portal", "public/favicon.svg", YARD, 40 * DAY);
  const buoy = await create("buoy-fw", "assets/icon.svg", BUOY, 90 * DAY);
  const trail = await create("trail-tiles", "docs/icon.svg", TRAIL, 20 * DAY);
  await commit(yard, {
    files: {
      "src/api/limits.ts": "export const limits = {\n  publicRequestsPerMinute: 120,\n  burst: 20,\n};\n",
    },
    message: "api: allow short bursts above the rate limit",
    at: now - 3 * DAY,
    who: "jun",
  });
  await commit(buoy, {
    files: { "CHANGELOG.md": "# Changelog\n\n## 0.9.2\n\n- Keep sampling while the radio is out of range.\n" },
    message: "release 0.9.2",
    at: now - 6 * DAY,
    who: "sol",
  });
  const worktrees = {
    passkey: await worktree(yard, "feature/passkey-login", {
      committed: {
        files: {
          "src/auth/passkey.ts": "// Passkey sign-in: WebAuthn assertion against the stored key.\n" +
            "export async function signInWithPasskey(): Promise<void> {}\n",
        },
        message: "auth: stub passkey sign-in",
        at: now - 2 * HOUR,
      },
    }),
    invoice: await worktree(yard, "fix/invoice-rounding", {
      committed: {
        files: {
          "src/billing/invoice.ts": ROUNDED_INVOICE,
          "src/billing/invoice.test.ts": INVOICE_TEST,
          "docs/billing.md": ROUNDED_GUIDE,
        },
        message: "billing: round invoice totals to whole cents",
        at: now - 5 * HOUR,
      },
      later: {
        files: { "docs/billing.md": YARD["docs/billing.md"] },
        message: "docs: leave the billing guide for its own change",
        at: now - 30 * MIN,
      },
    }),
    vite: await worktree(yard, "chore/upgrade-vite", {
      committed: {
        files: { "package.json": YARD["package.json"].replace("^7.1.0", "^7.2.4") },
        message: "deps: vite 7.2",
        at: now - DAY - 2 * HOUR,
        who: "jun",
      },
    }),
    packets: await worktree(buoy, "feature/compact-packets"),
    gps: await worktree(buoy, "fix/gps-noise", {
      dirty: {
        "src/gps.rs": BUOY["src/gps.rs"]
          .replace("pub fn parse", `${GPS_DOC.join("\n")}\npub fn parse`)
          .replace("from_utf8(line).unwrap()", "from_utf8(line).ok()?"),
        "tests/gps_noise.rs": GPS_TEST,
      },
    }),
    fifo: await worktree(buoy, "perf/motion-fifo"),
    huts: await worktree(trail, "feature/winter-huts", {
      committed: {
        files: { "tiles/huts.py": WINTER_HUTS },
        message: "mark huts that stay open in winter",
        at: now - 6 * DAY,
        who: "sol",
      },
    }),
  };
  return { yard, buoy, trail, worktrees };
}
