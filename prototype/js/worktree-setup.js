// ---------- worktree setup ----------
// a new worktree's session opens at once; the first prompt waits until setup finishes
function startSetup(s) {
  const js = wtOf(s).project === 'console', hook = js ? 'pnpm install' : 'cargo fetch --locked';
  const log = js ? ['Lockfile is up to date, resolution step is skipped', 'Progress: resolved 1184, reused 1160, downloaded 0, added 0', 'Progress: resolved 1184, reused 1160, downloaded 18, added 402', 'node_modules/.pnpm/esbuild@0.24.0/node_modules/esbuild: Running postinstall script...', 'node_modules/.pnpm/esbuild@0.24.0/node_modules/esbuild: Running postinstall script, done in 412ms', 'Progress: resolved 1184, reused 1160, downloaded 18, added 1184, done', 'dependencies: + react 19.0.0 + vite 6.0.3 (and 212 more)', 'Done in 6.8s']
    : ['    Updating crates.io index', '     Locking 0 packages to latest compatible versions', '  Downloaded tokio v1.42.0', '  Downloaded sqlx-core v0.9.1', '  Downloaded rust_decimal v1.36.0', '  Downloaded 41 crates (9.8 MB) in 2.91s', '  Downloaded proptest v1.5.0', '    Finished fetching dependencies'];
  s.setup = { t0: Date.now(), i: 0, hook, log, shown: [], steps: [{ t: 'Fetch <code>origin/main</code>', ms: 900 }, { t: 'Create worktree', ms: 500 }, { t: `Run post-create hook <code>${hook}</code>`, ms: 7000, hook: true }, { t: `Start ${hname(s.harness)}`, ms: 1100 }] };
}
function setupHtml(s) {
  const u = s.setup, now = Date.now(), total = u.steps.reduce((a, x) => a + x.ms, 0);
  const pct = Math.round(u.steps.reduce((a, x, k) => a + (x.dur ? x.ms : k === u.i && x.t0 ? Math.min(x.ms, now - x.t0) : 0), 0) / total * 100);
  return `<div class="wsetup" id="setup"><div class="sth">Setting up<span class="mono">${esc(wtName(s))}</span><span class="sp"></span><span class="pc">${pct}% · ${fmtDur((now - u.t0) / 1000)}</span></div><div class="pbar"><i style="width:${pct}%"></i></div>
    ${u.steps.map((x, k) => `<div class="s s-${x.dur ? 'ok' : k === u.i ? 'now' : 'todo'}">${x.dur ? mi(MI.check, 12) : k === u.i ? '<span class="st running"></span>' : mi(MI.circ, 12)}<span class="t">${x.t}</span><span class="e">${x.dur ? fmtMs(x.dur) : k === u.i && x.t0 ? fmtDur((now - x.t0) / 1000) : ''}</span></div>${x.hook && u.shown.length ? `<pre class="mono">${esc(u.shown.slice(-4).join('\n'))}</pre>` : ''}`).join('')}
    <div class="sbtn"><button class="btn" data-act="term">${mi(MI.term, 13)}Open terminal</button><button class="btn quiet" data-act="setupCancel">Cancel</button></div></div>`;
}
function stepSetup(s, now) {
  const u = s.setup, st = u.steps[u.i], vis = current() === s;
  if (!st.t0) st.t0 = now;
  if (st.hook && u.shown.length < u.log.length && now - st.t0 > (u.shown.length + 1) * st.ms / (u.log.length + 1)) u.shown.push(u.log[u.shown.length]);
  if (now - st.t0 >= st.ms) { st.dur = now - st.t0; if (++u.i >= u.steps.length) return finishSetup(s, vis); }
  if (vis && tick % 6 === 0 && $('setup')) $('setup').outerHTML = setupHtml(s);
}
function finishSetup(s, vis) {
  const hook = s.setup.hook; s.setup = null;
  s.msgs.push({ note: `Worktree ready · ${hook} exit 0` });
  const held = s.msgs.find(m => m.held);
  if (!held && s.queue.length) s.msgs.push(s.queue.shift());
  if (held || s.msgs.some(m => m.user !== undefined)) { if (held) held.held = false; reply(s, "I'll start by reading the project layout and recent commits on `main`, then come back with a short plan before changing anything."); }
  renderList(); renderChrome(); if (vis) renderMain();
}
