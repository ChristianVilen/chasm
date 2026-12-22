import { root } from "./env";
import { must } from "./proc";

/** Builds the binaries a demo runs, and the app with `app` as Cargo's
 * arguments. Two builds: one with chasm-app would unify the GPUI graph's
 * dependency features into chasmd's. */
export async function build(app?: string[]): Promise<void> {
  const cargo = ["cargo", "build", "--manifest-path", `${root}/Cargo.toml`];
  await must([...cargo, "-p", "chasm", "-p", "chasm-daemon", "-p", "chasm-shim", "-p", "chasm-fake"]);
  if (app) await must([...cargo, ...app]);
}
