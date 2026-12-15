// ---------- worktree setup ----------
// A new worktree's session opens at once; the first prompt waits until setup finishes. The card lists chasmd's steps,
// the hook's by its command, with the running step's last lines of output. Stop interrupts it; a failed or
// interrupted setup says why, and offers Retry (Retry hook for a hook), Open terminal and Continue anyway.
// Every prompt, the first too, waits in the queue, which says when setup holds it; a failed setup needs you like a
// failed turn. Remove worktree… drops what was made and puts the prompts back in a draft. Simulate… can make the next hook fail.
function startSetup(s, o) {
  const js = wtOf(s).project === 'console', hook = js ? 'pnpm install' : 'cargo fetch --locked';
  const log = js ? ['Lockfile is up to date, resolution step is skipped', 'Progress: resolved 1184, reused 1160, downloaded 0, added 0', 'Progress: resolved 1184, reused 1160, downloaded 18, added 402', 'node_modules/.pnpm/esbuild@0.24.0/node_modules/esbuild: Running postinstall script...', 'node_modules/.pnpm/esbuild@0.24.0/node_modules/esbuild: Running postinstall script, done in 412ms', 'Progress: resolved 1184, reused 1160, downloaded 18, added 1184, done', 'dependencies: + react 19.0.0 + vite 6.0.3 (and 212 more)', 'Done in 6.8s']
    : ['    Updating crates.io index', '     Locking 0 packages to latest compatible versions', '  Downloaded tokio v1.42.0', '  Downloaded sqlx-core v0.9.1', '  Downloaded rust_decimal v1.36.0', '  Downloaded 41 crates (9.8 MB) in 2.91s', '  Downloaded proptest v1.5.0', '    Finished fetching dependencies'];
  const fails = S.setupFail; S.setupFail = false;
  s.setup = { t0: Date.now(), i: 0, hook, log, shown: [], fails, steps: [o && o.mode === 'pr' ? { t: `Fetch PR #${o.pr.n} into <code>${esc(o.br)}</code>`, ms: 900 } : o && o.reuse ? { t: `Check out <code>${esc(o.br)}</code>`, ms: 500 } : o ? { t: `Create <code>${esc(o.br)}</code> from <code>${esc(o.base)}</code>`, ms: 500 } : { t: 'Create worktree', ms: 500 }, { t: 'Copy and link files', ms: 400 }, { t: `<code>${esc(hook)}</code>`, ms: 7000, hook: true }, ...(o && o.named ? [{ t: 'Name the branch from your prompt', ms: 800 }] : []), ...(o ? [{ t: 'Start the agent', ms: 700 }] : [])] };
}
function setupHtml(s) {
  const u = s.setup, now = Date.now(), n = u.steps.length, at = Math.min(u.i, n), stopped = !!u.stop;
  const [title, tone] = u.stop === 'failed' ? ['Setup failed in', 'f'] : u.stop ? ['Setup interrupted in', 'w'] : ['Setting up', ''];
  const glyph = k => k < at ? mi(MI.check, 12) : k > at ? mi(MI.circ, 12) : u.stop === 'failed' ? mi(MI.x, 12) : u.stop ? mi(MI.warn, 12) : '<span class="st running"></span>';
  const log = u.shown.slice(stopped ? -10 : -4);
  const btns = (stopped ? `<button class="btn pri" data-act="setupRetry">${u.steps[at] && u.steps[at].hook ? 'Retry hook' : 'Retry'}</button>` : '')
    + `<button class="btn" data-act="term">${mi(MI.term, 13)}Open terminal</button>`
    + (stopped ? '<button class="btn" data-act="setupGoOn">Continue anyway</button><span class="sp"></span><button class="btn quiet danger" data-act="setupDrop">Remove worktree…</button>' : '<button class="btn quiet" data-act="setupStop">Stop</button>');
  const n0 = s.queue.length, ask = u.drop ? `<div class="rmask"><span>Remove <span class="mono">${esc(wtName(s))}</span> and its branch?${n0 ? ` Your ${n0 > 1 ? n0 + ' prompts go' : 'prompt goes'} back to a draft.` : ''}</span><span class="sp"></span><button class="btn" data-act="setupDropNo">Cancel</button><button class="btn pri" data-act="setupDropYes">Remove</button></div>` : '';
  return `<div class="wsetup ${u.stop === 'failed' ? 'bad' : ''}" id="setup"><div class="sth ${tone}">${title}<span class="mono">${esc(wtName(s))}</span><span class="sp"></span><span class="pc">${Math.min(at + 1, n)} of ${n}</span></div><div class="pbar ${u.stop === 'failed' ? 'bad' : ''}"><i style="width:${Math.round(at / n * 100)}%"></i></div>
    ${u.steps.map((x, k) => `<div class="s s-${k < at ? 'ok' : k === at ? (u.stop === 'failed' ? 'bad' : u.stop ? 'int' : 'now') : 'todo'}">${glyph(k)}<span class="t">${x.t}</span><span class="e">${x.dur ? fmtMs(x.dur) : k === at && x.t0 && !stopped ? fmtDur((now - x.t0) / 1000) : ''}</span></div>${k === at && log.length ? `<pre class="mono ${stopped ? 'long' : ''}">${esc(log.join('\n'))}</pre>` : ''}`).join('')}
    ${u.why ? `<div class="why">${esc(u.why)}</div>` : ''}${ask || `<div class="sbtn">${btns}</div>`}</div>`;
}
function stepSetup(s, now) {
  const u = s.setup, st = u.steps[u.i], vis = current() === s;
  if (u.stop) return;
  if (!st.t0) st.t0 = now;
  if (st.hook && u.shown.length < u.log.length && now - st.t0 > (u.shown.length + 1) * st.ms / (u.log.length + 1)) u.shown.push(u.log[u.shown.length]);
  if (st.hook && u.fails && u.shown.length >= 4) {
    u.shown.push(u.hook === 'pnpm install' ? 'ERR_PNPM_FETCH_401  GET https://npm.internal.example/@console%2fui: Unauthorized - 401' : 'error: failed to get `billing-proto` as a dependency of package `billing v0.4.0`', u.hook === 'pnpm install' ? 'No authorization header was set for the request.' : 'Caused by: failed to authenticate when downloading repository: ssh://git@git.internal.example/billing-proto.git');
    u.stop = 'failed'; u.why = 'post_create exited with status 1'; renderList(); renderChrome(); if (vis) renderMain(); else toast(`Setup failed in ${wtName(s)}`, u.why + (s.queue.length ? ` · ${plural(s.queue.length, 'prompt')} held` : '')); return;
  }
  if (now - st.t0 >= st.ms) { st.dur = now - st.t0; if (++u.i >= u.steps.length) return finishSetup(s, vis); }
  if (vis && tick % 6 === 0 && $('setup')) $('setup').outerHTML = setupHtml(s);
}
function setupStop(s) { const u = s.setup; u.stop = 'interrupted'; u.why = 'Stopped before it finished'; renderList(); renderChrome(); renderMain(); }
// Retry runs the step it stopped at again; Continue anyway skips it and goes on with the rest
function setupRetry(s) { const u = s.setup, st = u.steps[u.i]; Object.assign(u, { stop: null, why: '', fails: false, shown: [] }); st.t0 = null; renderList(); renderChrome(); renderMain(); }
function setupGoOn(s) { const u = s.setup; u.steps[u.i].dur = 0; Object.assign(u, { stop: null, why: '', shown: [] }); if (++u.i >= u.steps.length) return finishSetup(s, true); renderList(); renderChrome(); renderMain(); }
// Removing a worktree whose setup stopped: the session never ran, so it goes too, and its prompts come back as a blank
// session's draft in the main checkout, the first in the composer and the rest stashed.
function setupDrop(s) {
  const w = wtOf(s), main = WORKTREES.find(x => x.project === w.project && x.main), q = s.queue.splice(0);
  s.setup = null; dropWt(w.id); SESSIONS.splice(SESSIONS.indexOf(s), 1);
  newAdhoc(main.id);
  const b = current(); locOf(b).mode = 'new'; // the worktree form is on again, so sending makes it anew
  q.slice(1).reverse().forEach(x => b.stash.unshift({ t: x.user, at: Date.now(), attachments: x.attachments, paste: x.paste }));
  if (q[0]) { $('input').value = S.drafts[b.id] = q[0].user; S.attachments = q[0].attachments || []; S.paste = q[0].paste; }
  toast(`Removed ${w.name} and its branch`, q.length ? 'Your prompts are back in this draft' : 'Nothing had run in it');
  render(); $('input').focus();
}
function finishSetup(s, vis) {
  s.setup = null;
  const held = s.msgs.find(m => m.held);
  if (!held && s.queue.length) s.msgs.push(s.queue.shift());
  if (held || s.msgs.some(m => m.user !== undefined)) { if (held) held.held = false; reply(s, "I'll start by reading the project layout and recent commits on `main`, then come back with a short plan before changing anything."); }
  renderList(); renderChrome(); if (vis) renderMain();
}
