// ---------- data ----------
// A profile sets the harness directories its agents and shells get; gh's directory is optional, since one gh login
// can hold an account per host. `agy: false` turns agy off in the profile, as agy has one login for every profile.
// `missing` names a configured directory that doesn't exist (the Simulate menu sets it).
const PROFILES = {
  work: { label: 'Work', color: '#7aa2f7', roots: ['~/work'], agy: true, env: { CLAUDE_CONFIG_DIR: '~/.claude-work', PI_CODING_AGENT_DIR: '~/.pi-work/agent', CODEX_HOME: '~/.codex-work' } },
  hobby: { label: 'Hobby', color: '#5cc8dc', roots: ['~/code'], agy: true, env: { CLAUDE_CONFIG_DIR: '~/.claude', PI_CODING_AGENT_DIR: '~/.pi/agent', CODEX_HOME: '~/.codex' } },
};
const PROJECTS = [
  { id: 'billing', profile: 'work', name: 'billing-api', path: '~/work/billing-api', icon: 'svg-billing',
    github: { newIssues: 2, newPrs: 1, openIssues: 14, openPrs: 4 } },
  { id: 'console', profile: 'work', name: 'web-console', path: '~/work/web-console', icon: 'svg-console',
    github: { newIssues: 0, newPrs: 0, openIssues: 9, openPrs: 3 } },
  { id: 'infra', profile: 'work', name: 'infra', path: '~/work/infra', muted: true,
    prErr: 'the gh login for this profile has no access to this repo',
    github: { newIssues: 0, newPrs: 0, openIssues: 5, openPrs: 1 } },
  { id: 'workmux', profile: 'hobby', name: 'workmux', path: '~/code/workmux', icon: 'svg-workmux',
    github: { newIssues: 1, newPrs: 0, openIssues: 12, openPrs: 2 } },
  { id: 'aven', profile: 'hobby', name: 'aven', path: '~/code/aven',
    github: { newIssues: 0, newPrs: 0, openIssues: 4, openPrs: 1 } },
  { id: 'blog', profile: 'hobby', name: 'blog', path: '~/code/blog',
    github: { newIssues: 0, newPrs: 0, openIssues: 2, openPrs: 0 } },
];
const WORKTREES = [
  { id: 'b-main', project: 'billing', name: 'main', main: true,
    upstream: { name: 'origin/main', behind: 3, ahead: 0 },
    landedMerges: { into: 'main', merges: [
      { id: 'm1', branch: 'fix/vat-rounding', title: 'Fix VAT rounding on credit notes', commits: 2, head: '7a1f3c2' },
      { id: 'm2', branch: 'feat/invoice-pdf-v2', title: 'Render invoices with the v2 PDF template', commits: 1, head: '8a4f2c1' },
    ] } },
  { id: 'b-round', project: 'billing', name: 'fix/invoice-rounding', base: 'main', issue: 412, pr: {
    n: 482, state: 'open', checks: 'fail', title: 'Fix off-by-one-cent rounding in 3-way invoice splits',
    base: 'main', headBranch: 'fix/invoice-rounding', updatedAgo: '12m',
    checkCounts: { fail: 1, running: 0, pass: 2 },
    checkRuns: [
      { name: 'test (ubuntu-latest)', state: 'fail', url: 'https://github.com/acme/billing-api/actions/runs/48201' },
      { name: 'lint', state: 'pass', url: 'https://github.com/acme/billing-api/actions/runs/48202' },
      { name: 'build', state: 'pass', url: 'https://github.com/acme/billing-api/actions/runs/48203' },
    ],
    review: 'waiting', reviewers: ['maya'], reviewComments: 3, mergeable: true,
    watch: { sid: '7f3a9c21', title: 'Fix off-by-one-cent in split invoices', status: 'watching' },
  } },
  { id: 'b-export', project: 'billing', name: 'feat/usage-export', base: 'main', pr: {
    n: 479, state: 'draft', checks: 'pending', title: 'Add CSV usage export endpoint with streaming threshold',
    base: 'main', headBranch: 'feat/usage-export', updatedAgo: '42m',
    checkCounts: { fail: 0, running: 2, pass: 1 },
    checkRuns: [
      { name: 'test (ubuntu-latest)', state: 'running', url: 'https://github.com/acme/billing-api/actions/runs/47901' },
      { name: 'sqlx-check', state: 'running', url: 'https://github.com/acme/billing-api/actions/runs/47902' },
      { name: 'lint', state: 'pass', url: 'https://github.com/acme/billing-api/actions/runs/47903' },
    ],
    review: null, mergeable: true,
  } },
  { id: 'b-sqlx', project: 'billing', name: 'chore/sqlx-upgrade', base: 'main', deleted: true, removedBy: 'chasm', snapshot: true, canRecreate: true, pr: { n: 471, state: 'merged', checks: 'pass', title: 'Upgrade sqlx to 0.9 and regenerate query cache', base: 'main', headBranch: 'chore/sqlx-upgrade', updatedAgo: '3d' } },
  { id: 'b-ledger', project: 'billing', name: 'spike/ledger-v2', base: 'main', deleted: true, removedBy: 'external', canRecreate: true },
  { id: 'b-tax', project: 'billing', name: 'feat/tax-ids', base: 'main', deleted: true, removedBy: 'chasm', snapshot: false, canRecreate: false, pr: { n: 455, state: 'merged', checks: 'pass', title: 'Validate EU VAT IDs on customer update', base: 'main', headBranch: 'feat/tax-ids', updatedAgo: '2mo' } },
  { id: 'b-hooks', project: 'billing', name: 'feat/webhook-retries', base: 'main', pr: { n: 485, state: 'draft', checks: 'pending', title: 'Retry failed webhook deliveries with exponential backoff', base: 'main', headBranch: 'feat/webhook-retries', updatedAgo: '6m', checkCounts: { fail: 0, running: 1, pass: 2 }, checkRuns: [{ name: 'test (ubuntu-latest)', state: 'running' }, { name: 'lint', state: 'pass' }, { name: 'build', state: 'pass' }], mergeable: true } },
  // stale worktrees a week of agent work leaves behind, for Clean up worktrees (cleanup.js)
  { id: 'b-pdf', project: 'billing', name: 'feat/invoice-pdf-v2', base: 'main', ahead: 0, behind: 4, merged: true, lastCommit: '2d', sitsOn: { sha: '8a4f2c1', subject: 'Merge pull request #476 from acme/feat/invoice-pdf-v2', age: '2d' }, pr: { n: 476, state: 'merged', checks: 'pass', title: 'Render invoices with the v2 PDF template', base: 'main', headBranch: 'feat/invoice-pdf-v2', updatedAgo: '2d' } },
  { id: 'b-retry', project: 'billing', name: 'fix/stripe-retry-jitter', base: 'main', ahead: 0, behind: 6, merged: true, lastCommit: '3d', sitsOn: { sha: '6d1b90e', subject: 'Add jitter to Stripe webhook retry timer', age: '3d' }, pr: { n: 480, state: 'merged', checks: 'pass', title: 'Add jitter to Stripe retry backoff', base: 'main', headBranch: 'fix/stripe-retry-jitter', updatedAgo: '3d' } },
  { id: 'b-dec', project: 'billing', name: 'chore/rust-decimal-1.36', base: 'main', ahead: 0, behind: 8, merged: true, lastCommit: '5d', pr: { n: 474, state: 'merged', checks: 'pass' } },
  { id: 'b-dep', project: 'billing', name: 'auto/dep-bump-1207', base: 'main', ahead: 2, behind: 3, lastCommit: '4d', commits: [{ sha: 'c91a3f0', subject: 'chore(deps): bump axum from 0.7.7 to 0.7.9', age: '4d' }, { sha: '4f20b8d', subject: 'chore(deps): regenerate Cargo.lock', age: '4d' }] },
  { id: 'b-scratch', project: 'billing', name: 'try/sqlx-offline', base: 'main', ahead: 1, behind: 12, lastCommit: '6d', commits: [{ sha: '1e8d44a', subject: 'WIP: test sqlx offline cache in CI matrix', age: '6d' }] },
  { id: 'b-grpc', project: 'billing', name: 'spike/grpc-gateway', base: 'main', ahead: 3, behind: 14, lastCommit: '1w', pr: { n: 461, state: 'closed', checks: 'pass', title: 'Spike: gRPC gateway for internal ledger calls', base: 'main', headBranch: 'spike/grpc-gateway', updatedAgo: '1w' } },
  { id: 'b-fx', project: 'billing', name: 'fix/fx-rate-cache', base: 'main', ahead: 2, behind: 1, lastCommit: '1d', commits: [{ sha: '9b22f0c', subject: 'Invalidate FX cache on ECB midnight refresh', age: '1d' }, { sha: '5e11c8a', subject: 'Add regression test for EUR/GBP rounding', age: '1d' }] },
  { id: 'b-perf', project: 'billing', name: 'perf/batch-inserts', base: 'main', ahead: 4, behind: 2, lastCommit: '2d' },
  { id: 'b-vat', project: 'billing', name: 'fix/vat-rounding', base: 'main', ahead: 0, behind: 3, merged: true, lastCommit: '2d', pr: { n: 483, state: 'merged', checks: 'pass' } },
  { id: 'b-audit', project: 'billing', name: 'feat/audit-log-export', base: 'main', ahead: 0, behind: 9, merged: true, lastCommit: '1w', pr: { n: 469, state: 'merged', checks: 'pass' } },
  { id: 'b-cents', project: 'billing', name: 'fix/cents-display', base: 'main', ahead: 2, behind: 0, lastCommit: '1h', commits: [{ sha: 'a3b71e9', subject: 'Format sub-cent invoice amounts as <$0.01', age: '1h' }, { sha: '7c4e01d', subject: 'Cover sub-cent formatting in PDF snapshot', age: '2h' }], pr: { n: 488, state: 'open', checks: 'pass', title: 'Show amounts under one cent as <$0.01', base: 'main', headBranch: 'fix/cents-display', updatedAgo: '1h', checkCounts: { fail: 0, running: 0, pass: 3 }, checkRuns: [{ name: 'test (ubuntu-latest)', state: 'pass' }, { name: 'lint', state: 'pass' }, { name: 'build', state: 'pass' }], review: 'approved', reviewers: ['alex'], mergeable: true } },
  { id: 'c-tip', project: 'console', name: 'fix/chart-tooltip-overflow', base: 'main', merged: true, pr: { n: 1198, state: 'merged', checks: 'pass' } },
  { id: 'c-theme', project: 'console', name: 'try/dark-theme-tokens', base: 'main', ahead: 1, behind: 5, lastCommit: '3d' },
  { id: 'w-tabs', project: 'workmux', name: 'tab-titles', base: 'main', merged: true, pr: { n: 205, state: 'merged', checks: 'pass' } },
  { id: 'w-kitty', project: 'workmux', name: 'try/kitty-backend', base: 'main', ahead: 2, behind: 4, lastCommit: '5d' },
  { id: 'c-flags', project: 'console', name: 'chore/remove-old-flags', base: 'main', deleted: true, removedBy: 'chasm', snapshot: true, canRecreate: true, pr: { n: 1151, state: 'merged', checks: 'pass' } },
  { id: 'c-main', project: 'console', name: 'main', main: true },
  { id: 'c-charts', project: 'console', name: 'feat/usage-charts', base: 'main', pr: { n: 1203, state: 'open', checks: 'pass', title: 'Add stacked area chart for usage by product', base: 'main', headBranch: 'feat/usage-charts', updatedAgo: '8m', checkCounts: { fail: 0, running: 0, pass: 4 }, checkRuns: [{ name: 'vitest', state: 'pass' }, { name: 'typecheck', state: 'pass' }, { name: 'eslint', state: 'pass' }, { name: 'build', state: 'pass' }], review: 'approved', reviewers: ['sam'], reviewComments: 1, mergeable: true } },
  { id: 'c-login', project: 'console', name: 'fix/login-redirect', base: 'main' },
  { id: 'i-main', project: 'infra', name: 'main', main: true },
  { id: 'i-creds', project: 'infra', name: 'chore/rotate-db-creds', base: 'main' },
  { id: 'w-main', project: 'workmux', name: 'main', main: true },
  { id: 'w-json', project: 'workmux', name: 'list-json-pr-info', base: 'main', pr: { n: 212, state: 'open', checks: 'pass', title: 'Include pr_info and has_unmerged in list --json', base: 'main', headBranch: 'list-json-pr-info', updatedAgo: '18m', checkCounts: { fail: 0, running: 0, pass: 2 }, checkRuns: [{ name: 'cargo test', state: 'pass' }, { name: 'clippy', state: 'pass' }], review: 'approved', reviewers: ['jules'], mergeable: true } },
  { id: 'w-core', project: 'workmux', name: 'core-extract', base: 'main' },
  { id: 'w-zellij', project: 'workmux', name: 'zellij-status', base: 'main', deleted: true, removedBy: 'chasm', snapshot: true, canRecreate: true, pr: { n: 198, state: 'merged', checks: 'pass' } },
  { id: 'a-main', project: 'aven', name: 'main', main: true },
  { id: 'a-tz', project: 'aven', name: 'recur-time-zone', base: 'main', deleted: true, removedBy: 'external', canRecreate: false, pr: { n: 88, state: 'merged', checks: 'pass' } },
  { id: 'g-main', project: 'blog', name: 'main', main: true },
];

Object.entries({ 'b-round': [57, 13], 'c-charts': [143, 12], 'w-json': [18, 2], 'b-export': [0, 0], 'w-core': [0, 0], 'b-hooks': [64, 9], 'c-login': [12, 3], 'i-creds': [8, 8] }).forEach(([k, d]) => WORKTREES.find(w => w.id === k).diff = d);

const T = {};
// a long build log, for tool output that is cut to its tail
const BUILDLOG = Array.from({ length: 340 }, (_, i) => `   Compiling ${['serde', 'tokio', 'sqlx-core', 'hyper', 'axum', 'tracing', 'chrono', 'rust_decimal', 'reqwest', 'billing-model'][i % 10]}${i > 9 ? '-' + (i >> 3) : ''} v0.${i % 17}.${i % 5}`).join('\n') + '\n    Finished `dev` profile [unoptimized + debuginfo] target(s) in 48.07s';
const ROUND_TODO = st => [['Reproduce the 3-way split', 'done'], ['Find where the cent is lost', st[0]], ['Fix allocate without changing its signature', st[1]], ['Add a property test', st[2]], ['Run the invoice tests', st[3]]];
T.rounding = [
  { user: 'Why is CI failing on #482?', secs: 38 },
  { tool: 'Bash', arg: 'gh pr checks 482', exit: 1, ms: 2100, out: 'test (ubuntu-latest)\tfail\t4m12s\nlint\tpass\t52s\nbuild\tpass\t3m01s' },
  { tool: 'Bash', arg: 'gh run view --log-failed', exit: 0, ms: 3400, out: '---- invoice_snapshots::three_way stdout ----\nSnapshot mismatch for three_way.snap\n-    total: 100.00\n+    total: 99.99' },
  { md: 'One snapshot fails: `invoice_snapshots::three_way`. The invoice total comes out as `99.99` instead of `100.00`, so a 3-way split loses a cent before the snapshot is taken.' },
  { user: 'Add a failing test to @crates/billing/tests/invoice_split.rs that reproduces the off-by-one-cent on 3-way splits. The split logic is in @crates/billing/src/invoice/', secs: 74 },
  { tool: 'Grep', arg: 'fn allocate', res: '2 matches', out: 'crates/billing/src/invoice/allocate.rs\ncrates/billing/src/invoice/mod.rs' },
  { tool: 'Edit', arg: 'crates/billing/tests/allocate_split.rs', res: '+18', out: '@@ -0,0 +1,6 @@\n+#[test]\n+fn three_way_split_sums_to_total() {\n+    let shares = allocate(Cents(10_000), &[1, 1, 1]);\n+    assert_eq!(shares.iter().map(|c| c.0).sum::<i64>(), 10_000);\n+}' },
  { tool: 'Bash', arg: 'cargo test -p billing three_way', exit: 101, ms: 6200, out: "running 1 test\ntest three_way_split_sums_to_total ... FAILED\n\nthread 'three_way_split_sums_to_total' panicked at tests/allocate_split.rs:4:5:\nassertion `left == right` failed\n  left: 9999\n right: 10000\n\ntest result: FAILED. 0 passed; 1 failed" },
  { md: 'Added `three_way_split_sums_to_total`. It fails as expected: three shares of `33.33` sum to `99.99`.' },
  { compact: [187000, 39000] },
  { user: 'Invoices with a 3-way split are off by a cent on the last line. Find it and fix it, keep the public API the same.' },
  { think: 'The new test pins it to allocate(). Each share is rounded on its own and the remainders are never handed back, so the fix belongs there rather than in the invoice totals.', secs: 9 },
  { md: "I'll start from the split logic in `invoice/allocate.rs`, since that's the only place line totals are derived from a parent amount." },
  { todo: ROUND_TODO(['now', 'todo', 'todo', 'todo']) },
  { tool: 'Task', arg: 'Find every caller of allocate', ms: 41000, sub: { role: 'Explore', title: 'Callers of allocate', msgs: [
    { user: 'Find every caller of `allocate` in crates/billing. For each one, give the file and line, and say whether it relies on shares being rounded independently.' },
    { tool: 'Grep', arg: 'allocate(', res: '6 matches', out: 'crates/billing/src/invoice/split.rs:88\ncrates/billing/src/refund.rs:41\ncrates/billing/src/credit.rs:120\ncrates/billing/src/tax.rs:17\ncrates/billing/src/invoice/allocate.rs:9\ncrates/billing/tests/allocate_split.rs:3' },
    { tool: 'Read', arg: 'crates/billing/src/invoice/split.rs', res: 'lines 70–110', out: '…' },
    { tool: 'Read', arg: 'crates/billing/src/refund.rs', res: 'lines 30–60', out: '…' },
    { tool: 'Read', arg: 'crates/billing/src/credit.rs', res: 'lines 100–140', out: '…' },
    { tool: 'Read', arg: 'crates/billing/src/tax.rs', res: 'lines 1–40', out: '…' },
    { md: 'Four callers outside the function itself:\n\n| Caller | Line | Relies on rounding |\n| --- | --- | --- |\n| `invoice/split.rs` | 88 | no, it sums the shares |\n| `refund.rs` | 41 | no |\n| `credit.rs` | 120 | no |\n| `tax.rs` | 17 | no, it rounds again itself |\n\nChanging how `allocate` hands out the remainder is safe for all of them.' },
  ] } },
  { tool: 'Task', arg: 'Check the invoice snapshots for 3-way splits', ms: 28000, sub: { role: 'Explore', title: 'Snapshots with 3-way splits', msgs: [
    { user: 'List the invoice snapshots that cover a 3-way split and the totals they record.' },
    { tool: 'Grep', arg: 'three_way', res: '4 matches', out: 'crates/billing/tests/snapshots/three_way.snap\ncrates/billing/tests/snapshots/three_way_tax.snap\ncrates/billing/tests/invoice_snapshots.rs:44\ncrates/billing/tests/invoice_snapshots.rs:61' },
    { tool: 'Read', arg: 'crates/billing/tests/snapshots/three_way.snap', res: '38 lines', out: '…' },
    { tool: 'Read', arg: 'crates/billing/tests/snapshots/three_way_tax.snap', res: '44 lines', out: '…' },
    { md: 'Two snapshots cover 3-way splits: `three_way.snap` and `three_way_tax.snap`. Both record the total as `99.99`, so both need updating once the fix lands.' },
  ] } },
  { tool: 'Read', arg: 'crates/billing/src/invoice/allocate.rs', res: '148 lines', out: "pub fn allocate(total: Cents, weights: &[u32]) -> Vec<Cents> {\n    let sum: u32 = weights.iter().sum();\n    weights\n        .iter()\n        .map(|w| Cents((total.0 as f64 * *w as f64 / sum as f64).round() as i64))\n        .collect()\n}" },
  { md: "## Cause\n\n`allocate` rounds every share independently, so the shares don't have to add up to the total. For `100` split three ways each share rounds to `33` and a cent disappears; for `200` each rounds to `67` and a cent is invented.\n\n## Fix\n\nUse largest-remainder allocation: floor every share, then hand the leftover cents to the lines with the largest fractional parts. The signature stays the same.\n\n```rust\npub fn allocate(total: Cents, weights: &[u32]) -> Vec<Cents> {\n    let sum = weights.iter().sum::<u32>() as i64;\n    let mut shares: Vec<(i64, i64)> = weights\n        .iter()\n        .map(|w| (total.0 * *w as i64 / sum, total.0 * *w as i64 % sum))\n        .collect();\n    let mut left = total.0 - shares.iter().map(|s| s.0).sum::<i64>();\n    // distribute by descending remainder, stable on index\n    ...\n}\n```\n\nI also added a property test asserting `allocate(t, w).sum() == t` for arbitrary inputs." },
  { tool: 'Edit', arg: 'crates/billing/src/invoice/allocate.rs', res: '+21 −6', out: "@@ -9,10 +9,25 @@\n pub fn allocate(total: Cents, weights: &[u32]) -> Vec<Cents> {\n-    let sum: u32 = weights.iter().sum();\n-    weights\n+    let sum = weights.iter().sum::<u32>() as i64;\n+    let mut shares: Vec<(i64, i64)> = weights\n         .iter()\n-        .map(|w| Cents((total.0 as f64 * *w as f64 / sum as f64).round() as i64))\n-        .collect()\n+        .map(|w| (total.0 * *w as i64 / sum, total.0 * *w as i64 % sum))\n+        .collect();\n+    let mut left = total.0 - shares.iter().map(|s| s.0).sum::<i64>();\n+    let mut by_rem: Vec<usize> = (0..shares.len()).collect();\n+    by_rem.sort_by_key(|&i| (Reverse(shares[i].1), i));\n+    for i in by_rem {\n+        if left == 0 { break; }\n+        shares[i].0 += 1;\n+        left -= 1;\n+    }\n+    shares.into_iter().map(|s| Cents(s.0)).collect()\n }" },
  { tool: 'Edit', arg: 'crates/billing/tests/allocate_prop.rs', res: '+34', out: "+proptest! {\n+    #[test]\n+    fn shares_sum_to_total(total in 0i64..10_000_000, w in vec(1u32..1000, 1..12)) {\n+        prop_assert_eq!(allocate(Cents(total), &w).iter().map(|c| c.0).sum::<i64>(), total);\n+    }\n+}" },
  { tool: 'Bash', arg: 'cargo build -p billing', exit: 0, ms: 48100, out: BUILDLOG },
  { todo: ROUND_TODO(['done', 'done', 'done', 'now']) },
  { md: 'The edit is in place. Next I want to run the invoice tests to confirm the existing snapshots still hold.' },
  { approval: 'Bash', cmd: 'cargo test -p billing invoice:: allocate_prop' },
];
T.charts = [
  { user: 'Add a stacked area chart for usage by product to the Usage page. Reuse the existing chart wrapper. The design notes are pasted below.', paste: { lines: 212, kb: 9 } },
  { tool: 'Grep', arg: 'ChartFrame', res: '7 matches', out: 'src/charts/ChartFrame.tsx\nsrc/pages/usage/DailySpend.tsx\nsrc/pages/usage/index.tsx\n…' },
  { tool: 'Read', arg: 'src/pages/usage/DailySpend.tsx', res: '92 lines', out: '…' },
  { md: '' },
];
T.chartsPending = "`DailySpend` already wraps `ChartFrame` with the shared axis and tooltip config, so the new chart can follow the same shape.\n\n## Plan\n\n1. Add `UsageByProduct.tsx` next to `DailySpend.tsx`, rendering one stacked area per product.\n2. Extend the `useUsage` hook with a `groupBy: 'product'` option; the endpoint already supports it.\n3. Place the chart below Daily spend and share the date-range picker state.\n\nColors come from the categorical scale in `charts/palette.ts`, so the legend order matches the table underneath. Writing the component now.";
T.json = [
  { user: 'workmux list --json should include pr_info and has_unmerged. What does it take?' },
  { tool: 'Read', arg: 'src/command/list.rs', res: 'lines 280–350', out: 'struct JsonWorktree {\n    branch: String,\n    path: PathBuf,\n    is_main: bool,\n    agent_status: Option<String>,\n}' },
  { md: "`JsonWorktree` is built from the same rows as the table output, but it drops two columns the table already computes.\n\n| Field | Table | JSON today | Change |\n| --- | --- | --- | --- |\n| `pr_info` | shown with `--pr` | omitted | serialize when `--pr` is passed |\n| `has_unmerged` | shown | omitted | always serialize |\n| `agent_status` | shown | present | none |\n\n### Notes\n\n- `pr_info` stays behind `--pr`, because fetching it calls GitHub.\n- Both fields are additive, so existing consumers keep working.\n\n> The PR cache is a single shared file keyed by repo. That is fine for the CLI and worth revisiting for multi-profile callers." },
  { tool: 'Edit', arg: 'src/command/list.rs', res: '+18 −2', out: '@@ -284,6 +284,9 @@\n     path: PathBuf,\n     is_main: bool,\n     agent_status: Option<String>,\n+    #[serde(skip_serializing_if = "Option::is_none")]\n+    pr_info: Option<JsonPr>,\n+    has_unmerged: bool,\n }' },
  { receipt: 'allowed', cmd: 'cargo test list::' },
  { tool: 'Bash', arg: 'cargo test list::', res: 'exit 0', out: 'running 9 tests\n.........\ntest result: ok. 9 passed; 0 failed' },
  { raw: 'hook_progress', json: '{\n  "type": "hook_progress",\n  "hook": "PostToolUse",\n  "elapsed_ms": 412\n}' },
  { md: 'Done. `workmux list --json --pr` now emits `pr_info` and `has_unmerged`, and the snapshot test covers both.' },
];
T.export = [
  { user: 'Add a CSV export endpoint for usage records. Same filters as the list endpoint.' },
  { tool: 'Read', arg: 'crates/billing/src/api/usage.rs', res: '212 lines', out: 'pub async fn list_usage(Query(f): Query<UsageFilter>, State(db): State<Db>) -> Json<Page<UsageRecord>> { … }' },
  { md: 'The list endpoint pages through `usage_records` with a keyset cursor, so an export can reuse the same query. The largest tenant has about 40M rows per month, which decides how the file should be delivered.' },
  { ask: 'How should large exports be delivered?', opts: [
    { l: 'Stream the response', d: 'One request, rows streamed as they are read. Simple, but a 40M-row export holds a connection open for minutes.' },
    { l: 'Background job with a download link', d: 'Returns immediately with a job id; the file lands in object storage. Needs a job table and a status endpoint.' },
    { l: 'Stream below 1M rows, job above', d: 'Both paths, picked by a row-count estimate. Most code, best experience for small exports.' },
  ] },
];
function generic(title, summary) {
  return [{ user: title + '.' }, { tool: 'Bash', arg: 'git status --short', res: 'exit 0', out: ' M src/lib.rs' }, { md: summary }];
}
// a long working session: one short turn per [prompt, reply], every third with an edit
const longChat = turns => turns.flatMap(([u, a], i) => [{ user: u, secs: 20 + (i * 37) % 160 }, ...(i % 3 === 1 ? [{ tool: 'Edit', arg: 'src/auth/sso.ts', res: `+${4 + i % 7} −${i % 4}`, out: `@@ -${40 + i},3 +${40 + i},4 @@\n   const state = sign(payload);\n+  payload.next = safeNext(next);\n   return redirect(idp, state);` }] : []), { md: a }]);

let SESSIONS = [
  { id: 'cx91e322', wt: 'c-main', harness: 'codex', model: 'gpt-6-astra', title: 'Choose a chart library', state: 'idle', ago: 7, msgs: [
    { user: 'Compare chart libraries for the usage page.' },
    { md: 'The current charts only need a scale and a small set of SVG paths.' },
    { inline: 'Which tradeoff matters most?', opts: [{ l: 'Bundle size', d: 'Keep our existing SVG renderer.' }, { l: 'More chart types', d: 'Try a chart library.' }] },
    { md: 'I also checked the test fixtures. Both options support the date range we use.' },
  ] },
  { id: '7f3a9c21', wt: 'b-round', harness: 'claude', model: 'opus', title: 'Fix off-by-one-cent in split invoices', state: 'approval', ago: 1, ctx: 148000, msgs: T.rounding },
  { id: 'c81e02aa', wt: 'c-charts', harness: 'pi', model: 'gpt-5.2', title: 'Stacked area chart for usage by product', state: 'running', ago: 0, seen: 2, ctx: 61000, msgs: T.charts, steps: [
    { tool: 'Bash', arg: 'pnpm vitest run src/charts', ms: 26000, exit: 0, out: [' RUN  v2.1.8 web/', '', ...['DailySpend renders one bar per day', 'DailySpend shares the date range', 'ChartFrame formats the y axis in dollars', 'ChartFrame hides the legend under 2 series', 'palette keeps product order stable', 'useUsage groups by product', 'useUsage refetches on range change', 'tooltip sums stacked values'].map((t, i) => ` ✓ src/charts/${['DailySpend', 'DailySpend', 'ChartFrame', 'ChartFrame', 'palette', 'useUsage', 'useUsage', 'tooltip'][i]}.test.tsx > ${t} ${40 + i * 13}ms`), '', ' Test Files  5 passed (5)', '      Tests  8 passed (8)', '   Duration  4.81s'].join('\n') },
  ], pending: T.chartsPending },
  { id: '19be77d0', wt: 'b-export', harness: 'claude', model: 'sonnet', title: 'CSV export endpoint for usage records', state: 'approval', ago: 4, msgs: T.export },
  { id: '2d40f1b6', wt: 'b-round', harness: 'claude', model: 'opus', title: 'Why do snapshot tests differ on CI?', state: 'closed', ago: 95, origin: 'cli', msgs: generic('Why do the invoice snapshot tests differ on CI', 'CI runs with `TZ=UTC` and the snapshots embed a local date. Pinning the clock in the fixture makes them stable.') },
  { id: '5aa3e9f4', wt: 'c-login', harness: 'claude', model: 'sonnet', title: 'Login redirect loses the return URL', state: 'closed', ago: 260, msgs: generic('The login redirect loses the return URL after SSO', 'The `next` parameter was dropped when the SSO callback rebuilt the URL. It is now carried through the state token.') },
  { id: 'e07c5b13', wt: 'b-main', harness: 'pi', model: 'gpt-5.2', title: 'Explain the dunning retry schedule', state: 'closed', ago: 1500, origin: 'cli', msgs: generic('Explain how the dunning retry schedule is computed', 'Retries follow `1d, 3d, 5d, 7d` after the first failure, then the subscription moves to `past_due`.') },
  { id: '90d1c3e8', wt: 'b-sqlx', harness: 'claude', model: 'opus', title: 'Upgrade sqlx to 0.9 and fix query macros', state: 'closed', ago: 4300, msgs: generic('Upgrade sqlx to 0.9 and fix the query macros', 'All 41 `query!` call sites compile against 0.9. The offline cache was regenerated with `cargo sqlx prepare`.') },
  { id: '3b6f8a70', wt: 'i-main', harness: 'claude', model: 'sonnet', title: 'Terraform plan drift in staging VPC', state: 'closed', ago: 2900, msgs: generic('Find the source of the terraform plan drift in the staging VPC', 'The drift comes from a manually added route table entry. Importing it into state clears the plan.') },
  { id: 'aa12d9e5', wt: 'c-main', harness: 'pi', model: 'gpt-5.2', title: 'Audit bundle size regressions since March', state: 'closed', ago: 7200, msgs: generic('Audit bundle size regressions since March', 'Two dependencies account for most of the growth: the date library locale bundle and a duplicated charting runtime.') },
  { id: 'd2a6b7c1', wt: 'b-ledger', harness: 'pi', model: 'gpt-5.2', title: 'Spike: double-entry ledger tables', state: 'closed', ago: 17300, msgs: generic('Spike a double-entry ledger schema', 'The spike works for invoices and refunds. Credit notes need a third account type, so I stopped there.') },
  { id: '77e0f3a9', wt: 'b-tax', harness: 'claude', model: 'opus', title: 'Validate EU VAT IDs on customer update', state: 'closed', ago: 86400, msgs: generic('Validate EU VAT IDs on customer update', 'Validation runs against the VIES format rules locally and defers the remote check to a background job.') },
  { id: '5c1b9d44', wt: 'b-tax', harness: 'claude', model: 'sonnet', title: 'Backfill tax_id_type for existing customers', state: 'closed', ago: 89000, origin: 'cli', msgs: generic('Backfill tax_id_type for existing customers', 'The backfill migration is idempotent and runs in batches of 1,000.') },
  { id: 'e8f2a016', wt: 'c-flags', harness: 'claude', model: 'sonnet', title: 'Remove feature flags older than six months', state: 'closed', ago: 61000, msgs: generic('Remove feature flags older than six months', 'Removed 14 flags and their dead branches. Two flags are still read by the mobile client and were left in place.') },

  { id: 'a1f09e33', wt: 'b-hooks', harness: 'claude', model: 'opus', title: 'Retry failed webhooks with backoff', state: 'running', ago: 0, seen: 3, ctx: 86000, msgs: [
    { user: "Failed webhook deliveries are dropped after one attempt. Retry them with exponential backoff, capped at 24 hours.\n\nThis is what production logs show today:\n\n09:14:02 WARN webhooks::deliver endpoint=ep_8f2 status=503 attempt=1 dropped\n09:14:02 WARN webhooks::deliver endpoint=ep_31c status=503 attempt=1 dropped\n09:14:03 WARN webhooks::deliver endpoint=ep_8f2 status=502 attempt=1 dropped\n09:14:05 WARN webhooks::deliver endpoint=ep_0a9 status=timeout attempt=1 dropped\n09:14:05 WARN webhooks::deliver endpoint=ep_31c status=503 attempt=1 dropped\n\nCustomers notice because invoice.paid never arrives and their own dunning emails still go out. Keep the event payloads unchanged; integrators parse them strictly." },
    { tool: 'Read', arg: 'crates/billing/src/webhooks/deliver.rs', res: '176 lines', out: '…' },
    { tool: 'Grep', arg: 'retry_after', res: '3 matches', out: 'crates/billing/src/webhooks/deliver.rs\ncrates/billing/src/dunning/schedule.rs\n…' },
    { todo: [['Add a deliveries table', 'done'], ['Move the HTTP call into a worker', 'now'], ['Back off with a 24h cap', 'todo'], ['Port the existing tests', 'todo']] },
  ], steps: [
    { tool: 'Read', arg: 'crates/billing/src/dunning/schedule.rs', res: '204 lines', ms: 2600, out: '…', think: 'Checking whether the dunning scheduler can host webhook retries' },
    { tool: 'Bash', arg: 'cargo build -p billing', ms: 12000, exit: 0, out: BUILDLOG },
    { tool: 'Edit', arg: 'crates/billing/src/webhooks/worker.rs', res: '+64 −9', ms: 1800, out: '@@ -0,0 +1,8 @@\n+pub async fn run(db: Db) {\n+    loop {\n+        for d in due_deliveries(&db).await? {\n+            deliver(&db, d).await;\n+        }\n+        sleep(POLL).await;\n+    }\n+}', todo: [['Add a deliveries table', 'done'], ['Move the HTTP call into a worker', 'done'], ['Back off with a 24h cap', 'now'], ['Port the existing tests', 'todo']] },
    { tool: 'Bash', arg: 'cargo build -p billing', ms: 9000, exit: 0, out: BUILDLOG, think: 'Building before porting the tests' },
    { tool: 'Bash', arg: 'cargo test -p billing webhooks::', ms: 3500, exit: 101, out: 'running 4 tests\ntest webhooks::retries_after_503 ... ok\ntest webhooks::gives_up_after_12 ... ok\ntest webhooks::gone_disables_endpoint ... FAILED\ntest webhooks::cap_is_24h ... ok\n\ntest result: FAILED. 3 passed; 1 failed', todo: [['Add a deliveries table', 'done'], ['Move the HTTP call into a worker', 'done'], ['Back off with a 24h cap', 'done'], ['Port the existing tests', 'now']] },
    { tool: 'Edit', arg: 'crates/billing/src/webhooks/worker.rs', res: '+6 −1', ms: 1500, out: '@@ -41,7 +41,9 @@\n-        Err(e) => retry(d, e),\n+        Err(e) if e.status() == Some(410) => disable(&db, d.endpoint).await,\n+        Err(e) => retry(d, e),', think: '410 Gone should disable the endpoint instead of retrying' },
    { tool: 'Bash', arg: 'cargo test -p billing webhooks::', ms: 3200, exit: 0, out: 'running 4 tests\n....\ntest result: ok. 4 passed; 0 failed', todo: [['Add a deliveries table', 'done'], ['Move the HTTP call into a worker', 'done'], ['Back off with a 24h cap', 'done'], ['Port the existing tests', 'done']] },
  ], pending: "Deliveries were sent inline from the event handler, so a failure had nowhere to wait. They now go through a `webhook_deliveries` table and a worker, the same shape as the dunning scheduler.\n\n## What changed\n\n1. `webhook_deliveries` stores `attempt`, `next_attempt_at` and the last response status.\n2. A worker picks up due rows with the same advisory-lock pattern as dunning.\n3. Back-off is `min(2^attempt minutes, 24h)` with jitter, and it gives up after 12 attempts.\n4. `410 Gone` disables the endpoint instead of retrying.\n\nAll four webhook tests pass, and the event payloads are unchanged." },
  // agy sessions: one working, one with a question form, one asking for approval, one signed out, one stopped
  { id: 'ag01c4e7', wt: 'b-round', harness: 'agy', model: 'gemini-4-neon-high', title: 'Port the rounding fix to refunds and credits', state: 'running', ago: 0, seen: 4, ctx: 212000, kids: [{ pid: 52240, cmd: 'cargo test -p billing refunds:: credits::', name: 'cargo', cpu: 640, cpu5: 140, mb: 2150, since: Date.now() - 70e3 }], msgs: [
    { user: 'allocate() now uses largest-remainder rounding. Port the same fix to @crates/billing/src/refund.rs and @crates/billing/src/credit.rs, which still round each share on its own.' },
    // agy's subagents: steps are [done, arg, while running]
    { sub: { role: 'Allocation Scout', model: 'Gemini 4 Neon · medium', prompt: 'Find every caller that splits an amount into shares itself instead of calling allocate().', steps: [['Searched', 'round( in crates/billing', 'Searching'], ['Read', 'refunds/partial.rs:40–96', 'Reading'], ['Read', 'credits/apply.rs:70–120', 'Reading'], ['Read', 'subscription/prorate.rs', 'Reading']],
      report: 'Searched `crates/billing` for amounts split by hand:\n\n1. **`refunds::partial`** rounds each share on its own (`refunds/partial.rs:61`).\n2. **`credits::apply_across_lines`** does the same per line.\n3. The proration credit in `subscription/prorate.rs` rounds once at the end, so it already sums correctly.' }, ms: 155400 },
    { sub: { role: 'Credit Reviewer', model: 'Gemini 4 Neon · medium', prompt: 'Review crates/billing/src/credits for rounding that drifts across lines. Report findings by message.', since: Date.now() - 40e3, steps: [['Read', 'credits/apply.rs', 'Reading'], ['Searched', 'fn expire', 'Searching'], ['Read', 'credits/expire.rs:1–60', 'Reading']] }, ms: 0 },
    { md: 'Three paths split amounts themselves instead of calling `allocate`: `refunds::partial`, `credits::apply_across_lines` and the proration credit in `subscription/prorate.rs`.' },
    { tool: 'Read', arg: 'crates/billing/src/refunds/partial.rs', res: '148 lines', out: '…' },
  ], steps: [
    { tool: 'Edit', arg: 'crates/billing/src/refunds/partial.rs', res: '+9 −14', ms: 2400, out: '@@ -61,14 +61,9 @@\n-    let share = (total * w / sum).round();\n+    let shares = allocate(total, &weights);', think: 'Replacing the per-share rounding with allocate()' },
    { tool: 'Edit', arg: 'crates/billing/src/credits/apply.rs', res: '+7 −11', ms: 2000, out: '@@ -88,11 +88,7 @@\n-        line.credit = (amount * line.weight).round();\n+    for (line, c) in lines.iter_mut().zip(allocate(amount, &weights)) { line.credit = c; }' },
    { tool: 'Bash', arg: 'cargo test -p billing refunds:: credits::', ms: 9000, exit: 0, out: ['running 22 tests', ...['refunds::partial::splits_three_ways', 'refunds::partial::rounds_once', 'refunds::partial::keeps_currency', 'refunds::full::reverses_every_line', 'credits::apply::across_lines', 'credits::apply::sums_to_amount', 'credits::apply::zero_weight_line', 'credits::expire::after_a_year', 'credits::expire::keeps_partial'].map(t => `test ${t} ... ok`), '', 'test result: ok. 22 passed; 0 failed'].join('\n') },
  ], pending: "Refunds and credits now split through `allocate`, so a partial refund across three lines sums to the refunded amount to the cent.\n\n- `refunds::partial` and `credits::apply_across_lines` call `allocate` with the line weights.\n- The proration credit already rounded once at the end, so it is unchanged.\n\nAll 22 refund and credit tests pass." },
  { id: 'ag02b911', wt: 'b-main', harness: 'agy', model: 'gemini-4-neon-high', title: 'Ledger tables for credits and refunds', state: 'approval', ago: 3, ctx: 96000, msgs: [
    { user: 'Sketch the double-entry tables for credits and refunds. Ask me anything you need to decide first.' },
    { tool: 'Read', arg: 'crates/billing/migrations/0031_ledger.sql', res: '64 lines', out: '…' },
    { md: 'The spike has `ledger_accounts` and `ledger_entries` already. Before adding credit and refund postings I need three decisions.' },
    { form: [
      { q: 'Where should customer credit balances live?', opts: [{ l: 'A ledger account per customer', d: 'Balances are sums over entries. Exact, but every balance read is an aggregate.' }, { l: 'A cached balance column', d: 'Fast reads; a trigger keeps it equal to the entries.' }] },
      { q: 'Which postings should refunds create?', multi: true, opts: [{ l: 'Reverse the original revenue entry' }, { l: 'Move the amount to a refunds-payable account' }, { l: 'Record the payment processor fee' }] },
      { q: 'Should entries ever be edited after they are posted?', opts: [{ l: 'Never, corrections are new entries', d: 'The usual double-entry rule. History is append-only.' }, { l: 'Within the same day', d: 'Simpler for support fixes, harder to audit.' }] },
    ], fi: 1, fa: [{ pick: [0], other: '' }, { pick: [0, 1], other: '' }], reply: "Going with per-customer ledger accounts, reversal plus refunds-payable postings, and append-only entries.\n\n1. `0032_credit_accounts.sql` adds a `customer_credit` account type.\n2. Refunds post two entry pairs in one transaction.\n3. A check constraint keeps every transaction balanced.\n\nStarting with the migration." },
  ] },
  { id: 'ag03d5a2', wt: 'c-charts', harness: 'agy', model: 'gemini-4-neon-high', askAppr: true, title: 'Lazy-load the chart bundle on the usage page', state: 'approval', ago: 1, ctx: 74000, msgs: [
    { user: 'The usage page ships the whole chart library up front. Lazy-load it and show me the bundle difference.' },
    { tool: 'Read', arg: 'src/pages/usage/index.tsx', res: '211 lines', out: '…' },
    { md: 'The chart import is static at the top of the page. To measure the change I want a bundle report first.' },
    { approval: 'run_command', cmd: 'pnpm add -D rollup-plugin-visualizer' },
  ] },
  { id: 'ag04e0f3', wt: 'i-main', harness: 'agy', model: 'gemini-4-neon-high', title: 'Tag untagged S3 buckets in staging', state: 'idle', ago: 9, end: 'failed', msgs: [
    { user: 'List the S3 buckets in staging that have no owner tag, and draft the Terraform to tag them.' },
    { signin: true },
  ] },
  { id: 'ag05a8b6', wt: 'w-main', harness: 'agy', model: 'gemini-4-neon-high', title: 'Profile list --json with 300 worktrees', state: 'idle', ago: 27, end: 'stopped', msgs: [
    { user: 'Profile `workmux list --json` with 300 worktrees and find what dominates.' },
    { tool: 'Bash', arg: 'hyperfine --warmup 2 "workmux list --json"', exit: -1, cancelled: true, ms: 14000, out: 'Command was terminated by signal or canceled.\n\nNo output from the command.' },
    { note: 'Interrupted' },
    { user: 'Use the fixture in tests/fixtures/many-worktrees instead of the real repo.' },
    { unsup: { method: 'fs/read_text_file', what: 'agy asked chasm to read a file for it' } },
    { tool: 'Read', arg: 'tests/fixtures/many-worktrees/setup.sh', res: '38 lines', out: '…' },
    { md: 'With the fixture, `list --json` takes 1.9 s and 1.6 s of it is `git status` per worktree, run one after another. Running them in parallel is the obvious next step.' },
  ] },
  { id: 'b77c1d02', wt: 'b-main', harness: 'pi', model: 'gpt-5.2', title: 'Where is proration computed?', state: 'idle', ago: 95, off: { why: 'idle', at: '13:05' }, allow: ['cargo test', 'cargo clippy', 'rg'], msgs: generic('Where is proration computed when a plan changes mid-cycle', 'Proration lives in `subscription/prorate.rs`. It works in whole seconds of the billing period and rounds once, at the end.') },
  { id: 'c3d81f6a', wt: 'c-login', harness: 'claude', model: 'sonnet', title: 'Carry the return URL through the SSO state token', state: 'idle', done: true, ago: 3, seen: 1, msgs: longChat([
    ['Carry the return URL through the SSO state token instead of a query parameter', 'The `next` URL now travels inside the signed state token.'],
    ['Where is the state token signed?', '`src/auth/state.ts`, with the session secret and a 10-minute expiry.'],
    ['Add next to the signed payload', 'Added; the payload is now `{ nonce, next, iat }`.'],
    ['Reject next values that point off-site', '`safeNext` keeps only same-origin paths and drops anything else.'],
    ['What happens to protocol-relative URLs like //evil.com?', 'They were accepted. `safeNext` now requires a single leading slash.'],
    ['Write tests for safeNext', 'Eleven cases: paths, query strings, fragments, `//`, `\\\\`, `javascript:` and encoded slashes.'],
    ['Run the auth tests', 'All 64 pass.'],
    ['Does Okta preserve the state parameter untouched?', 'Yes, it round-trips byte for byte.'],
    ['And Azure AD?', 'Also untouched, but it caps state at 2 KB. Ours is about 300 bytes.'],
    ['Remove the old next query parameter handling', 'Removed from the callback and the login page.'],
    ['Keep accepting next for one release so open tabs still work', 'The callback falls back to the query parameter when the token has no `next`.'],
    ['Log when the fallback is used', 'It logs `sso.next_fallback` with the provider.'],
    ['Check the login page passes next through on first load', 'It does; the button posts it with the form.'],
    ['What about deep links into /settings?', 'They land on /settings after login now. Before, they went to /.'],
    ['Add an end-to-end test for a deep link', 'Added `login-deep-link.spec.ts` against the mock IdP.'],
    ['The e2e test is flaky on CI', 'The mock IdP started after the test. It now waits on its health check.'],
    ['Run it ten times', '10 of 10 pass.'],
    ['Update the auth docs', 'Documented `next` handling and the fallback in `docs/auth.md`.'],
    ['Is the state token size logged anywhere?', 'No. Added it to the `sso.redirect` debug log.'],
    ['Lower the token expiry to 5 minutes', 'Done; the tests use a fake clock.'],
    ['What if a user takes longer than 5 minutes at the IdP?', 'They get "Sign-in expired, try again" and keep their `next`.'],
    ['Show that message on the login page, not a blank error', 'The login page now shows it above the button.'],
    ['Screenshot the login page with the message', 'Saved to `docs/img/login-expired.png`.'],
    ['Squash the fixup commits', 'Four commits now, one per concern.'],
    ['Rebase on main', 'Rebased; one conflict in `docs/auth.md`, resolved.'],
    ['Run the full suite', '412 pass, 0 fail.'],
    ['Write the PR description', 'Drafted: what changed, the fallback, and how to test with the mock IdP.'],
    ['Open the PR', 'Opened #212 against main.'],
  ]) },
  { id: 'd90b2e41', wt: 'i-creds', harness: 'claude', model: 'sonnet', title: 'Rotate staging database credentials', state: 'idle', ago: 48, end: 'limited', reset: '15:00', msgs: [...generic('Rotate the staging database credentials', 'New credentials are in the secret store and the plan shows two in-place updates. Nothing is applied yet.'), { user: 'Apply it, then check the app still connects.' }, { note: 'Usage limit · resets 15:00' }] },
  { id: '2e9f6d18', wt: 'i-main', harness: 'claude', model: 'sonnet', title: 'Find IAM roles unused for 90 days', state: 'idle', ago: 35, end: 'failed', msgs: [
    { user: 'List the IAM roles in the staging account that have not been used for 90 days.' },
    { tool: 'Bash', arg: 'aws iam list-roles --profile staging --output json', exit: 0, ms: 2300, out: '{\n  "Roles": [ … 214 roles … ]\n}' },
    { note: 'API Error: 529 {"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}', failedTurn: true },
  ] },
  { id: 'e5a17c30', wt: 'c-main', harness: 'claude', model: 'sonnet', title: 'Check the usage page renders', state: 'idle', ago: 2, bg: { cmd: 'pnpm dev', name: 'pnpm dev', pid: 48119, cpu: 85, cpu5: 42, tree: [{ pid: 48119, cmd: 'pnpm', mb: 62 }, { pid: 48121, cmd: 'node vite', mb: 520 }, { pid: 48133, cmd: 'esbuild', mb: 58 }], url: 'localhost:5173', t0: Date.now() - 134000, log: '> web-console@4.12.0 dev\n> vite\n\n  VITE v6.0.3  ready in 812 ms\n\n  ➜  Local:   http://localhost:5173/\n  ➜  Network: use --host to expose\n10:41:07 [vite] page reload src/pages/usage/index.tsx\n10:41:09 [vite] hmr update /src/charts/UsageByProduct.tsx' }, msgs: [
    { user: 'Start the dev server and check the usage page renders with the new chart.' },
    { tool: 'Bash', arg: 'pnpm dev', res: 'running in the background', out: '  VITE v6.0.3  ready in 812 ms\n\n  ➜  Local:   http://localhost:5173/' },
    { tool: 'Bash', arg: 'curl -s localhost:5173/usage -o /dev/null -w "%{http_code}"', exit: 0, ms: 600, out: '200' },
    { md: 'The dev server is up on `localhost:5173` and the Usage page renders with no console errors. I left the server running so you can look at the chart yourself.' },
  ] },

  { id: 'pdf2a0c1', wt: 'b-pdf', harness: 'claude', model: 'sonnet', title: 'Render invoices with the v2 PDF template', state: 'idle', ago: 2900, msgs: generic('Render invoices with the v2 PDF template', 'Switched the renderer to the v2 template. PR #476 is up.') },
  { id: 'cnt488aa', wt: 'b-cents', harness: 'claude', model: 'opus', title: 'Show amounts under one cent instead of $0.00', state: 'idle', done: true, ago: 95, msgs: generic('Show amounts under one cent as <$0.01 instead of $0.00', 'Done. Amounts under one cent render as `<$0.01` in the invoice list and the PDF; PR #488 is ready for review.') },
  { id: 'f4419b0c', wt: 'w-json', harness: 'claude', model: 'opus', title: 'Include pr_info and has_unmerged in list --json', state: 'idle', ago: 6, msgs: T.json },
  { id: '6c2e7d55', wt: 'w-core', harness: 'pi', model: 'gpt-5.2', title: 'Sketch a TUI-free workmux-core crate boundary', state: 'running', ago: 0, msgs: [{ user: 'Sketch which modules would move into a TUI-free workmux-core crate.' }, { md: '' }], pending: "Starting from the dependency graph, three groups fall out.\n\n- **Moves cleanly:** `workflow::create`, `workflow::remove`, `git`, `config`. None of them import `ratatui` or `crossterm`.\n- **Needs a seam:** `github` holds a process-global `OnceLock` for repo metadata, which should become an explicit handle.\n- **Stays in the binary:** `command::*`, dashboard, table rendering.\n\nI'll draft the `Cargo.toml` split next." },
  { id: 'f1b7c3a2', wt: 'a-main', harness: 'claude', model: 'opus', title: 'Speed up aven list on large databases', state: 'idle', ago: 15, end: 'failed', off: { why: 'crash', at: '14:12', sig: 'killed, signal 9', lost: 'turn' }, msgs: [
    { user: 'aven list takes two seconds on a database with 40k tasks. Find out why.' },
    { tool: 'Read', arg: 'src/store/query.rs', res: '312 lines', out: '…' },
    { tool: 'Bash', arg: 'cargo bench --bench list -- --save-baseline before', exit: 0, ms: 52000, out: BUILDLOG },
    { note: 'Agent was killed' },
  ] },
  { id: 'b93a0e17', wt: 'w-main', harness: 'claude', model: 'sonnet', title: 'Release notes for v0.1.120', state: 'closed', ago: 180, origin: 'cli', msgs: generic('Draft release notes for v0.1.120', 'Drafted notes covering the headless create path and the zellij status fix.') },
  { id: '0d7e4c92', wt: 'a-main', harness: 'claude', model: 'opus', title: 'Conflict resolution UX for description edits', state: 'closed', ago: 1300, msgs: generic('Propose a conflict resolution UX for description edits', 'A three-pane diff is more than this needs. Showing both variants with a token to pick one keeps the CLI scriptable.') },
  { id: '8e5521fd', wt: 'a-tz', harness: 'claude', model: 'opus', title: 'Recurring tasks ignore --time-zone at DST', state: 'closed', ago: 5200, msgs: generic('Recurring tasks ignore --time-zone at DST boundaries', 'Occurrences were projected in UTC and converted afterwards. They are now computed in the series time zone.') },
  { id: 'bb07e5d3', wt: 'w-zellij', harness: 'claude', model: 'opus', title: 'Status icons not updating under zellij', state: 'closed', ago: 66000, msgs: generic('Status icons are not updating under zellij', 'The pane id was read before the plugin finished loading. Reading it lazily fixes the update.') },
  { id: '5e93a0c4', wt: 'w-main', profile: 'work', harness: 'claude', model: 'opus', title: 'Check workmux against the monorepo layout', state: 'closed', ago: 2900, origin: 'cli', msgs: generic('Check that workmux handles the monorepo worktree layout we use at work.', 'workmux finds every package worktree; only the post_create hook assumes one root.') },
  { id: '41c09ab2', wt: 'g-main', harness: 'pi', model: 'gpt-5.2', title: 'Post outline: leaving tmux for agents', state: 'closed', ago: 8600, origin: 'cli', msgs: generic('Outline a post about leaving tmux for agent sessions', 'Outline drafted in four sections, opening with the lost-session problem.') },
];

// ?oneprofile shows chasm with no profiles configured: everything is in one profile and the switcher is gone
if (new URLSearchParams(location.search).has('oneprofile')) {
  delete PROFILES.hobby; PROFILES.work.label = 'Default';
  PROJECTS.forEach(p => { p.profile = 'work'; }); SESSIONS.forEach(s => { delete s.profile; });
}
// two agents archived earlier today wait in the sidebar footer's Archived menu
[['2d40f1b6', 90], ['5aa3e9f4', 250]].forEach(([id, m]) => { SESSIONS.find(s => s.id === id).archived = Date.now() - m * 60e3; });

// Sample project roots, release notes, and file-viewer documents for Settings, Updates and File Viewer parity
const PROJECT_ROOTS = [
  { path: '~/work', profile: 'work', repos: ['billing-api', 'web-console', 'infra', 'payments-sdk', 'ledger-cli'] },
  { path: '~/code', profile: 'hobby', repos: ['workmux', 'aven', 'blog', 'dotfiles'] },
];

const RELEASE_NOTES = {
  current: '0.1.5',
  previous: '0.1.4',
  available: '0.1.6',
  date: '2026-12-19',
  items: [
    'New: 21 built-in dark and light themes with live preview and cycling commands.',
    'New: File viewer mode in the Changes panel with rendered Markdown, media preview, find and go to line.',
    'New: Sort sidebar by activity, multi-select sessions, and drag-to-reorder worktrees and tabs.',
    'UX: Answer questions inline in the transcript, fold long coordinator reports into cards, and mark up composer images before sending.',
    'UX: In-app Diagnostics page with privacy-safe report previews and contextual config links.',
  ],
};

const SAMPLE_FILES = {
  'docs/rounding.md': {
    kind: 'md',
    content: '# Largest-Remainder Allocation\n\nWhen an invoice total is split across weighted lines, rounding each share independently can lose or gain cents.\n\n## Algorithm\n\n1. Compute `floor(total * weight / sum)` for each line.\n2. Track the exact remainder `total * weight % sum`.\n3. Distribute the remaining cents to the lines with the largest remainders, breaking ties by line order.\n\n> Every call satisfies `allocate(total, weights).sum() == total` without changing the public signature.\n\n## Callers\n\n- `crates/billing/src/invoice/split.rs:88`\n- `crates/billing/src/refunds/partial.rs:61`\n- `crates/billing/src/credits/apply.rs:88`\n',
  },
  'crates/billing/src/invoice/allocate.rs': {
    kind: 'code',
    changed: true,
    content: 'use std::cmp::Reverse;\n\n#[derive(Debug, Clone, Copy, PartialEq, Eq)]\npub struct Cents(pub i64);\n\n/// Allocate `total` across `weights` using the largest-remainder method.\npub fn allocate(total: Cents, weights: &[u32]) -> Vec<Cents> {\n    if weights.is_empty() {\n        return Vec::new();\n    }\n    let sum = weights.iter().map(|&w| w as i64).sum::<i64>();\n    let mut shares: Vec<(i64, i64)> = weights\n        .iter()\n        .map(|&w| {\n            let num = total.0 * w as i64;\n            (num / sum, num % sum)\n        })\n        .collect();\n    let mut left = total.0 - shares.iter().map(|s| s.0).sum::<i64>();\n    let mut by_rem: Vec<usize> = (0..shares.len()).collect();\n    by_rem.sort_by_key(|&i| (Reverse(shares[i].1), i));\n    for i in by_rem {\n        if left == 0 {\n            break;\n        }\n        shares[i].0 += 1;\n        left -= 1;\n    }\n    shares.into_iter().map(|s| Cents(s.0)).collect()\n}\n',
  },
  'docs/img/usage-chart.png': {
    kind: 'image',
    width: 960,
    height: 540,
    bytes: '48 KB',
    caption: 'Usage by product — stacked area preview',
  },
};

// Coordinator message & folded long agent report sample on the main rounding session's history + inter-session link
T.rounding.splice(4, 0, {
  user: '[Agent invoice-split-tests finished its turn, sent through chasm.]\n\nFinished checking the 3-way split snapshots and callers across `crates/billing`.\n\n## Findings\n\n1. `crates/billing/tests/snapshots/three_way.snap` records `99.99` instead of `100.00`.\n2. `crates/billing/tests/snapshots/three_way_tax.snap` has the same off-by-one cent on the last tax line.\n3. `crates/billing/src/refunds/partial.rs:61` and `crates/billing/src/credits/apply.rs:88` both round per share instead of calling `allocate()`.\n4. All 41 callers in `invoice/split.rs`, `refund.rs`, `credit.rs`, and `tax.rs` are safe with largest-remainder allocation.\n\nSee chasm://session/ag01c4e7#1 for the follow-up refund port.',
  fromSession: 'ag01c4e7',
});
