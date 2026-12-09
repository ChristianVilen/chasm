// ---------- remove worktree ----------
// what exists only in this worktree, as a status check would report it. ahead: commits on no other branch and no
// remote; in: merge evidence that covers them (a merged PR whose head is HEAD, or the base ref HEAD is in), so they
// aren't lost: the snapshot keeps them anyway. U is a merge conflict, reported as a file rather than an error.
const LOSS = {
  'b-pdf': { files: [], ahead: ['c1a2e3f', '9d0b4e1', '5e6f7a8', '0b1c2d3'], in: 'merged PR #476' },
  'b-retry': { files: [['!', '.env.local', 'ignored, only here']], ahead: ['4f2a9b1', 'e7c3d05'], in: 'merged PR #480' },
  'b-dec': { files: [], ahead: ['8a7b6c5'], in: 'merged PR #474' },
  'b-vat': { files: [['U', 'crates/billing/src/tax/vat.rs', 'merge conflict'], ['M', 'crates/billing/tests/vat.rs', '+12 −3']], ahead: [] },
  'b-audit': { files: [], ahead: ['a9e0f13', '71c4b2e'], not: 'merged PR #469' },
  'b-perf': { files: [['!', 'data/', 'ignored, only here']], ahead: [] },
  'b-round': { files: [['M', 'crates/billing/src/invoice/allocate.rs', '+21 −6'], ['M', 'crates/billing/tests/allocate_split.rs', '+18'], ['?', 'crates/billing/tests/allocate_prop.rs', 'untracked'], ['!', '.env.local', 'ignored, only here']], ahead: ['a41c9e2', '7f3a9c2'] },
  'b-hooks': { files: [['M', 'crates/billing/src/webhooks/deliver.rs', '+38 −9'], ['?', 'crates/billing/src/webhooks/worker.rs', 'untracked']], ahead: [] },
  'b-export': { files: [], ahead: [] },
  'c-charts': { files: [], ahead: ['3e1f0a9'] },
  'c-login': { files: [['!', '.env.development.local', 'ignored, only here']], ahead: [] },
  'i-creds': { files: [['M', 'staging/rds.tf', '+8 −8']], ahead: [] },
};
function openRemove(wid) {
  S.rm = { wid, checking: true, br: false }; $('rmdlg').classList.add('on'); renderRemove();
  setTimeout(() => { if (S.rm && S.rm.wid === wid) { S.rm.checking = false; renderRemove(); } }, 700);
}
function renderRemove() {
  const r = S.rm, w = WORKTREES.find(x => x.id === r.wid), L0 = lossOf(w), z = sizeOf(w);
  const c = k => L0.files.filter(f => f[0] === k).length, nlive = SESSIONS.filter(s => s.wt === w.id && live(s) && !s.draft).length, parts = [];
  const own = L0.in ? [] : L0.ahead;
  if (c('U')) parts.push(`${c('U')} conflicted`); if (c('M')) parts.push(`${c('M')} uncommitted`); if (c('?')) parts.push(`${c('?')} untracked`); if (c('!')) parts.push(plural(c('!'), 'ignored file')); if (own.length) parts.push(plural(own.length, 'commit') + ' only here');
  const risky = parts.length > 0, kc = { M: 'm', '?': 'a', '!': 'i', U: 'u' };
  // what is running here: agents mid-turn or with queued prompts, then each process tree on its own, with a Stop for
  // the whole tree: what an agent left running, a shell's foreground job, or a process outside chasm working here
  const agents = SESSIONS.filter(s => s.wt === w.id && live(s) && (busy(s) || s.state === 'approval' || (s.queue || []).length))
    .map(s => [esc(s.title), s.state === 'approval' ? 'agent, waiting for approval' : busy(s) ? 'agent, mid-turn' : `agent, ${plural(s.queue.length, 'prompt')} queued`]);
  const trees = jobsIn(w).filter(j => !['runtime', 'shell'].includes(j.role)), origin = { command: 'started by an agent', foreground: 'in a shell', stray: 'outside chasm' };
  const nrun = agents.length + trees.length, conflict = c('U') > 0;
  const runHead = [agents.length ? plural(agents.length, 'agent') : '', trees.length ? plural(trees.length, 'command') : ''].filter(Boolean).join(' and ');
  const treeRows = trees.map(j => `<div class="lr pg"><span class="k m">▶</span><span class="p">${esc(j.cmd)}</span><span class="r">${j.tree.length > 1 ? `${j.tree.length} processes · ` : ''}${origin[j.role]}${j.ports.length ? ' · :' + j.ports.map(x => x.port).join(', :') : ''}</span><button class="btn sm" data-rmstop="${j.pid}">${j.tree.length > 1 ? 'Stop these' : 'Stop'}</button></div>`
    + (j.tree.length > 1 ? j.tree.map(p => `<div class="lr sub"><span class="k"></span><span class="p">${esc(p.cmd)}</span><span class="r mono">${p.pid}</span></div>`).join('') : '')).join('');
  const links = linksOf(w);
  if (r.run) { $('rmBody').innerHTML = `<h2>Remove worktree <span class="mono">${esc(w.name)}</span>?</h2><div class="d">The worktree directory is deleted. ${r.br ? 'The branch is deleted too.' : 'The branch is kept.'}</div>` + rmRunHtml(r); return; }
  $('rmBody').innerHTML = `<h2>Remove worktree <span class="mono">${esc(w.name)}</span>?</h2><div class="d">The worktree directory is deleted. ${r.br ? 'The branch is deleted too.' : 'The branch is kept.'} Its changes and commits are kept for 30 days in Recently removed${c('!') ? '; ignored files aren\'t' : ''}.</div>`
    + (r.checking ? '<div class="checking"><span class="st running"></span>Checking for work that exists only here…</div>'
      : (risky ? `<div class="loss"><div class="lh">${mi(MI.warn, 13)}${parts.join(' · ')}</div>${L0.files.map(f => `<div class="lr"><span class="k ${kc[f[0]]}">${f[0]}</span><span class="p">${esc(f[1])}</span><span class="r">${f[2]}</span></div>`).join('')}${own.length ? `<div class="lr"><span class="k">↑</span><span class="p">${plural(own.length, 'commit')} ${L0.not ? 'not in ' + L0.not : 'not on any other branch or remote'}</span><span class="r mono">${own.join(', ')}</span></div>` : ''}</div>`
        : `<div class="loss"><div class="lh ok">${mi(MI.check, 13)}Nothing to lose: no local changes, and every commit is ${L0.in ? 'in ' + L0.in : 'on another branch or a remote'}.</div>${L0.in ? `<div class="lr"><span class="k a">✓</span><span class="p">${plural(L0.ahead.length, 'commit')}, in ${L0.in}</span><span class="r mono">${L0.ahead.join(', ')}</span></div>` : ''}</div>`)
      + `<div class="d">Frees ${z.partial ? 'more than ' : 'about '}${gb(z.mb)} of checkout disk usage. ${links.map(x => `<span class="mono">${x}</span>`).join(' and ')} ${links.length === 1 ? 'is a link' : 'are links'}, so what ${links.length === 1 ? 'it points' : 'they point'} to isn't touched or counted${z.cache ? ` (<span class="mono">target</span>: ${gb(z.cache)})` : ''}${z.cache && S.clo.hook ? `; pre_remove runs <span class="mono">mbx clean</span> first` : ''}.</div>`)
    + (nrun && !r.checking ? `<div class="loss"><div class="lh">${mi(MI.warn, 13)}Running here: ${runHead} will be stopped</div>${agents.map(x => `<div class="lr"><span class="k m">▶</span><span class="p">${x[0]}</span><span class="r">${x[1]}</span></div>`).join('')}${treeRows}</div>` : '')
    + (nlive ? `<div class="d">${plural(nlive, 'live agent')} in this worktree will be settled. Transcripts stay in History.</div>` : '')
    + (termsOf(w).length ? `<div class="d">${plural(termsOf(w).length, 'open terminal')} in this worktree will be closed.</div>` : '')
    + (conflict && !r.checking ? `<div class="d warn">${mi(MI.warn, 13)}Resolve the merge conflict first: a worktree with conflicts can't be snapshotted, so it can't be removed.</div>` : '')
    + `<label class="cbx"><input type="checkbox" id="rmBr" ${r.br ? 'checked' : ''}>Also delete the branch</label>`
    + `<div class="mfoot"><button class="btn quiet" data-act="rmCancel">Cancel<kbd>esc</kbd></button>${risky && !r.checking ? `<button class="btn" data-term="${w.id}">${mi(MI.term, 13)}Open terminal</button>` : ''}<button class="btn danger" data-act="rmOk" ${r.checking || conflict ? 'disabled' : ''}>${nrun && !r.checking ? `Stop ${nrun} and remove` : risky && !r.checking && !conflict ? 'Remove anyway' : 'Remove'}</button></div>`;
}
// Stop these: one process tree, by its process group, from the sheet
$('rmdlg').addEventListener('click', e => { const t = e.target.closest('[data-rmstop]'); if (!t) return; stopJob(+t.dataset.rmstop); render(); renderRemove(); });
// Removing runs chasmd's steps in turn, and the sheet stays open on the step it is at: Close leaves it running. A
// project's pre_remove hook is a step of its own, named by its command's first line. When a step fails the sheet
// says which kind failed, why, and the step's output, with Check again to start over.
const RM_HOOK = { billing: 'mbx cache release' };
const rmSteps = (w, br) => ['Stop agents and terminals', 'Check for changes', 'Snapshot', ...(RM_HOOK[w.project] ? [RM_HOOK[w.project]] : []), 'Check again', 'Remove worktree', ...(br ? ['Delete branch'] : [])];
function rmRun(r) {
  const w = WORKTREES.find(x => x.id === r.wid);
  r.run = { steps: rmSteps(w, r.br), i: 0 }; renderRemove();
  const tick = () => {
    const R = r.run; if (!R || R.fail) return;
    if (R.steps[R.i] === RM_HOOK[w.project] && CL_FAIL[w.id] && CL_FAIL[w.id][0] === 'hook') {
      R.fail = { what: 'A pre-remove hook failed', msg: 'pre_remove exited with status 1', out: `$ ${RM_HOOK[w.project]}\nmbx: cache lock held by another build (pid 51022)\nmbx: retry once that build finishes` };
      if (S.rm === r) renderRemove(); else toast(`Couldn't remove ${w.name}`, R.fail.what); return;
    }
    if (++R.i < R.steps.length) { if (S.rm === r) renderRemove(); return setTimeout(tick, 550); }
    if (S.rm === r) { S.rm = null; $('rmdlg').classList.remove('on'); }
    removeWt(w.id, r.br);
  };
  setTimeout(tick, 550);
}
function rmRunHtml(r) {
  const R = r.run, f = R.fail;
  const body = f ? `<div class="d fail">${esc(f.what)}</div><div class="d">${esc(f.msg)}</div>${f.out ? `<pre class="rmlog">${esc(f.out)}</pre>` : ''}`
    : `<div class="checking"><span class="st running"></span>${R.i < R.steps.length ? `Step ${R.i + 1} of ${R.steps.length}: ${esc(R.steps[R.i])}` : 'Finishing…'}</div>`;
  return body + `<div class="mfoot"><button class="btn quiet" data-act="rmCancel">${f ? 'Cancel' : 'Close'}<kbd>esc</kbd></button>${f ? '<button class="btn" data-act="rmAgain">Check again</button>' : ''}</div>`;
}
