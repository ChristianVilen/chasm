import { env, linux, root, type Env } from "./env";
import { must, mustAll } from "./proc";

/** Where `build` places the core binaries (shared with `scripts/nextest`) and
 * `chasm-app` (its own target dir so both build in parallel). */
export const coreBinDir = `${root}/target/test/debug`;
export const appBinDir = `${root}/target/demo-app/debug`;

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
 * test profile and `chasm-check-features` in `target/test`, sharing
 * `scripts/nextest`'s build. */
export async function build(app?: string[]): Promise<void> {
  const cargo = ["cargo", "build", "--manifest-path", `${root}/Cargo.toml`];
  const packages = ["chasm-check-features", "chasm", "chasm-daemon", "chasm-shim", "chasm-fake"];
  if (!linux) packages.push("chasm-device-shim");
  const core = [
    ...cargo, "--profile", "test", "--target-dir", `${root}/target/test`,
    ...packages.flatMap((name) => ["-p", name]),
  ];
  const options = { env: buildEnv() };
  if (!app) return must(core, options);
  const appBuild = [...cargo, "--target-dir", `${root}/target/demo-app`, ...app];
  await mustAll([[core, options], [appBuild, options]]);
}
