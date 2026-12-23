// What the showcase's terminals play, by worktree: a command and its output.
import { write } from "../setup";

const TERMINALS: Record<string, { command: string; output: string; /** Whether it keeps running. */ holds?: boolean }> = {
  "gps-noise": {
    command: "cargo test",
    output: `   Compiling buoy-fw v0.9.2 (~/code/buoy-fw__worktrees/gps-noise)
    Finished \`test\` profile [unoptimized + debuginfo] target(s) in 2.84s
     Running unittests src/lib.rs (target/debug/deps/buoy_fw-3f9c2a1e)

running 14 tests
test gps::tests::reads_a_fix ... ok
test gps::tests::south_and_west_are_negative ... ok
test gps::tests::ignores_other_sentences ... ok
test gps::tests::needs_every_field ... ok
test packet::tests::fits_one_frame ... ok
test packet::tests::keeps_two_decimals ... ok
test waves::tests::flat_water ... ok
test waves::tests::steady_swell ... ok
test waves::tests::short_chop ... ok
test waves::tests::ignores_the_mooring_tug ... ok
test waves::tests::period_from_crossings ... ok
test battery::tests::full ... ok
test battery::tests::sags_when_cold ... ok
test battery::tests::warns_when_low ... ok

test result: \x1b[32mok\x1b[0m. 14 passed; 0 failed; 0 ignored; finished in 0.04s

     Running tests/gps_noise.rs (target/debug/deps/gps_noise-8b1d07c4)

running 2 tests
test skips_a_sentence_with_line_noise ... ok
test reads_the_sentence_after_it ... ok

test result: \x1b[32mok\x1b[0m. 2 passed; 0 failed; 0 ignored; finished in 0.01s
`,
  },
  "passkey-login": {
    command: "npm run dev",
    output: `
> yard-portal@0.1.0 dev
> vite


  \x1b[32m\x1b[1mVITE\x1b[0m \x1b[32mv7.2.4\x1b[0m  ready in \x1b[1m412\x1b[0m ms

  \x1b[32m➜\x1b[0m  \x1b[1mLocal\x1b[0m:   \x1b[36mhttp://localhost:\x1b[1m5173\x1b[0m\x1b[36m/\x1b[0m
  \x1b[32m➜\x1b[0m  \x1b[2mNetwork\x1b[0m: \x1b[2muse --host to expose\x1b[0m
  \x1b[32m➜\x1b[0m  \x1b[2mpress h + enter to show help\x1b[0m
\x1b[2m3:39:12 PM\x1b[0m \x1b[36m\x1b[1m[vite]\x1b[0m \x1b[32mhmr update\x1b[0m \x1b[2m/src/auth/passkey.ts\x1b[0m
\x1b[2m3:40:47 PM\x1b[0m \x1b[36m\x1b[1m[vite]\x1b[0m \x1b[32mhmr update\x1b[0m \x1b[2m/src/auth/SignIn.tsx, /src/auth/passkey.ts\x1b[0m
`,
    holds: true,
  },
};

/** Writes them where the demo's shell (the file `shell`) looks. */
export function terminals(home: string): void {
  const dir = `${home}/.demo-terminals`;
  write(`${dir}/prompt`, "\x1b[36m@DIR@\x1b[0m \x1b[35m❯\x1b[0m ");
  for (const [name, { command, output, holds }] of Object.entries(TERMINALS)) {
    write(`${dir}/${name}.cmd`, command);
    write(`${dir}/${name}.out`, output);
    if (holds) write(`${dir}/${name}.hold`, "");
  }
}
