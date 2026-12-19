S.sel.work = '7f3a9c21'; S.sel.hobby = 'f4419b0c'; S.fopen.billing = S.fopen.workmux = true;
if (PROFILES[location.hash.slice(1)]) S.profile = location.hash.slice(1);
window.applyTheme?.(S.theme);
render();
// one worktree starts with a terminal under its chat, as if left there earlier
{ const w = WORKTREES.find(x => x.id === 'b-export'), t = newTerm(w); WINS[w.id] = { list: [{ root: { k: 'split', dir: 'col', ratio: .62, a: { k: 'chat', sid: SESSIONS.find(s => s.wt === w.id && live(s)).id }, b: { k: 'term', id: t.id } }, focus: 'chat', zoom: false }], cur: 0, prev: 0 }; t.input = 'cargo test'; termEnter(t); termFlush(t); }

// Shells left running: an API server with two ports beside the agents fixing invoices, a webhook replay that keeps
// growing, and a Storybook stuck rebuilding.
{
  const shell = (wid, cmd, run, out) => {
    const w = WORKTREES.find(x => x.id === wid), t = newTerm(w);
    out.forEach(l => termPrint(t, l)); t.run = { cmd, q: [], at: Date.now(), exit: 0, hold: true, ...run }; termInput(t); termHead(t);
    winsOf(w).list.push({ root: { k: 'term', id: t.id }, focus: t.id, zoom: false });
  };
  shell('b-round', 'cargo run --bin billing-api', { name: 'billing-api', pid: 47702, cpu: .4, cpu5: .5, mb: 142, tree: [{ pid: 47702, cmd: 'cargo run --bin billing-api', mb: 38 }, { pid: 47731, cmd: 'target/debug/billing-api', mb: 104 }], ports: [{ port: 8080, http: true, namedUrl: 'billing-api.invoice-rounding.localhost:8080' }, { port: 9090, http: false }], since: Date.now() - 40 * 60e3 }, [tc('g', '    Finished') + esc(' `dev` profile [unoptimized + debuginfo] target(s) in 1.51s'), tc('g', '     Running') + esc(' `target/debug/billing-api`'), esc('INFO billing_api: listening on 127.0.0.1:8080'), esc('INFO billing_api: metrics on 127.0.0.1:9090')]);
  { const w = WORKTREES.find(x => x.id === 'b-round'), t = newTerm(w); winsOf(w).list.push({ root: { k: 'term', id: t.id }, focus: t.id, zoom: false }); }
  shell('b-hooks', 'node scripts/replay-webhooks.mjs', { name: 'node', pid: 51234, cpu: 99, cpu5: 97, mb: 8600, grow: true, since: Date.now() - 26 * 60e3, hotSince: Date.now() - 9 * 60e3 }, [esc('replaying 412,880 events from fixtures/webhooks-2026-11.jsonl'), esc('… 201,400 / 412,880')]);
  shell('c-charts', 'pnpm storybook', { name: 'node', pid: 49870, cpu: 412, cpu5: 396, mb: 1850, ports: [{ port: 6006, http: true, namedUrl: 'web-console.usage-charts.localhost:6006' }], since: Date.now() - 38 * 60e3, hotSince: Date.now() - 14 * 60e3 }, [esc('storybook v8.4.2 started'), esc('Local: http://localhost:6006/'), tc('y', '[vite] page reload src/charts/UsageByProduct.tsx'), tc('y', '[vite] page reload src/charts/UsageByProduct.tsx'), tc('y', '[vite] page reload src/charts/UsageByProduct.tsx')]);
  render();
}
