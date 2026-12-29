import { mkdirSync } from "node:fs";
import { resolve } from "node:path";
import { env, linux, root, type Env } from "./env";
import { acquireLock, capture, must, mustAll } from "./proc";

export interface TargetDirs {
  /** Base target directory (and shared build lock directory on macOS). */
  base: string;
  /** Core binaries' target dir and output dir. */
  coreTarget: string;
  coreBin: string;
  /** `chasm-app`'s target dir and output dir. */
  appTarget: string;
  appBin: string;
}

let cachedCommonDir: string | null | undefined;

async function gitCommonDir(): Promise<string | null> {
  if (cachedCommonDir !== undefined) return cachedCommonDir;
  const { status, out } = await capture(["git", "-C", root, "rev-parse", "--path-format=absolute", "--git-common-dir"], {
    stderr: "null",
  });
  cachedCommonDir = status === 0 && out ? out : null;
  return cachedCommonDir;
}

/** Where `build` places the core binaries (shared with `scripts/nextest` on
 * Linux) and `chasm-app` (its own target dir so both build in parallel).
 * On macOS, worktrees share `<git-common-dir>/chasm-demo-target` unless
 * `CARGO_TARGET_DIR` is explicitly set. */
export async function targetDirs(): Promise<TargetDirs> {
  let base: string;
  if (linux) {
    base = `${root}/target`;
  } else if (env.CARGO_TARGET_DIR) {
    base = resolve(env.CARGO_TARGET_DIR);
  } else {
    const common = await gitCommonDir();
    base = common ? `${common}/chasm-demo-target` : `${root}/target`;
  }
  const coreTarget = `${base}/test`;
  const appTarget = `${base}/demo-app`;
  return {
    base,
    coreTarget,
    coreBin: `${coreTarget}/debug`,
    appTarget,
    appBin: `${appTarget}/debug`,
  };
}

/** Acquires the shared macOS build lock so two worktrees don't build into or
 * stage from the shared target directory at the same time. */
export async function lockBuild(): Promise<void> {
  if (linux) return;
  const { base } = await targetDirs();
  mkdirSync(base, { recursive: true });
  await acquireLock(base, `waiting for another demo build to finish (${base})`);
}

/** Environment matching `scripts/nextest` and `scripts/clippy` so demo builds
 * hit the shared cache and don't rebuild every binary on an app-only edit. */
function buildEnv(): Env {
  const vars: Env = { ...env };
  if (!vars.CHASM_BUILD_ID) vars.CHASM_BUILD_ID = "check";
  if (!vars.CHASM_BUILD_SEQ) vars.CHASM_BUILD_SEQ = "1";
  if (linux) {
    vars.PATH = `${root}/scripts/lib/bin:${vars.PATH ?? ""}`;
    vars.PKG_CONFIG = "chasm-pkg-config";
  }
  if (env.RROUTE_SIDE === "remote") {
    vars.RUSTC_BOOTSTRAP = "1";
    if (!/(?:^|\s)-Zthreads=/.test(vars.RUSTFLAGS ?? "")) {
      vars.RUSTFLAGS = vars.RUSTFLAGS ? `${vars.RUSTFLAGS} -Zthreads=8` : "-Zthreads=8";
    }
  }
  return vars;
}

/** Builds the binaries a demo runs, and the app with `app` as Cargo's
 * arguments. Two builds in parallel: one with chasm-app would unify the GPUI
 * graph's dependency features into chasmd's. Core binaries build with the
 * test profile and `chasm-check-features` in `<base>/test`. */
export async function build(app?: string[]): Promise<void> {
  const { coreTarget, appTarget } = await targetDirs();
  const cargo = ["cargo", "build", "--manifest-path", `${root}/Cargo.toml`];
  const packages = ["chasm-check-features", "chasm", "chasm-daemon", "chasm-shim", "chasm-fake"];
  if (!linux) packages.push("chasm-device-shim");
  const core = [
    ...cargo, "--profile", "test", "--target-dir", coreTarget,
    ...packages.flatMap((name) => ["-p", name]),
  ];
  const options = { env: buildEnv() };
  if (!app) return must(core, options);
  const appBuild = [...cargo, "--target-dir", appTarget, ...app];
  await mustAll([[core, options], [appBuild, options]]);
}
