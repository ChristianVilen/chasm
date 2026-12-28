// The gh of a demo whose pull request has review threads: gh.py, in front of
// the scenario's own stand-in, and what it answers from.
import { chmodSync, copyFileSync, mkdirSync, symlinkSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { run, write, type Stage } from "../setup";

const MIN = 60_000;

/** Someone's words on GitHub. */
export interface Said {
  by: string;
  /** Minutes before now. */
  ago: number;
  body: string;
}

export interface Thread extends Said {
  path: string;
  /** Of the pull request's head, or of its base on the LEFT. For a whole
   * file, 1. */
  line: number;
  /** The first line, if there are several. */
  from?: number;
  side: "LEFT" | "RIGHT";
  file?: true;
  replies?: Said[];
}

/** The threads that cases add. */
export type Extra = Record<"thread" | "long" | "orders", Thread> & { review?: Thread[] };

export interface Pull {
  repo: string;
  number: number;
  title: string;
  branch: string;
  state: "OPEN" | "MERGED" | "CLOSED";
  draft: boolean;
  author: string;
  review: string | null;
  /** In milliseconds since 1970. */
  created: number;
  updated: number;
  threads?: Thread[];
  extra?: Extra;
  /** The case it comes with, the repository of its branch if that is a fork,
   * and the number of its first thread. */
  case?: string;
  fork?: string;
  first?: number;
}

export interface Reviews {
  /** Who is signed in. */
  viewer: string;
  bots: string[];
  /** Each repository's checkout, below the fixture. */
  repos: Record<string, string>;
  /** The same of those that have a remote standing for GitHub. */
  remotes?: Record<string, string>;
  /** The first with threads is the one the cases change. */
  pulls: Pull[];
}

/** Puts gh.py in as DIR/bin/gh. DIR/bin/gh-tables, the scenario's own, must
 * be there, and the repositories with their pull requests' commits. */
export async function installReviews(stage: Stage, reviews: Reviews, now: number): Promise<void> {
  const { fixture } = stage;
  const dir = `${fixture}/fake/review`;
  mkdirSync(`${dir}/on`, { recursive: true });
  copyFileSync(join(import.meta.dir, "gh.py"), `${dir}/gh.py`);
  chmodSync(`${dir}/gh.py`, 0o755);
  const dated = ({ ago, ...said }: Said) => ({ ...said, at: now - ago * MIN });
  const thread = (t: Thread) => ({ ...dated(t), replies: (t.replies ?? []).map(dated) });
  const pulls = reviews.pulls.map(({ threads, extra, ...pull }) => ({
    ...pull,
    ...(threads && {
      threads: threads.map(thread),
      ...(extra && {
        extra: Object.fromEntries(Object.entries(extra).map(([name, t]) => [name, Array.isArray(t) ? t.map(thread) : thread(t)])),
      }),
    }),
  }));
  writeFileSync(`${dir}/data.json`, JSON.stringify({ ...reviews, pulls }));
  await run(stage, [`${dir}/gh.py`, "demo-prepare"]);
  symlinkSync("../fake/review/gh.py", `${fixture}/bin/gh`);
}

/** Stands for ssh to GitHub in the demo's git, so that fetches and pushes
 * reach the bare repositories in DIR/github and never the network. */
export function githubSsh(fixture: string): string {
  const path = `${fixture}/bin/github-ssh`;
  write(path, `#!/bin/sh
# git runs this as: github-ssh [OPTION]... git@github.com "git-upload-pack 'OWNER/NAME.git'"
for last; do :; done
service=\${last%% *}
name=\${last#* }
name=\${name#\\'}
name=\${name%\\'}
name=\${name#/}
name=\${name%.git}
case "$service" in
  git-upload-pack | git-receive-pack) ;;
  *) exit 0 ;;
esac
[ -d '${fixture}/github/'"$name.git" ] || {
  echo "ERROR: Repository not found." >&2
  exit 1
}
exec git "\${service#git-}" '${fixture}/github/'"$name.git"
`, 0o755);
  return path;
}
