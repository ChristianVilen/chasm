// ---------- remove worktree ----------
// what exists only in this worktree, as a status check would report it
const LOSS = {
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
  const r = S.rm, w = WORKTREES.find(x => x.id === r.wid), L0 = LOSS[w.id] || { files: w.diff && w.diff[0] ? [['M', 'src/lib.rs', `+${w.diff[0]} −${w.diff[1]}`]] : [], ahead: [] };
  const c = k => L0.files.filter(f => f[0] === k).length, pl = (n, t, ts = t + 's') => `${n} ${n === 1 ? t : ts}`, nlive = SESSIONS.filter(s => s.wt === w.id && live(s)).length, parts = [];
  if (c('M')) parts.push(`${c('M')} uncommitted`); if (c('?')) parts.push(`${c('?')} untracked`); if (c('!')) parts.push(pl(c('!'), 'ignored file')); if (L0.ahead.length) parts.push(pl(L0.ahead.length, 'unpushed commit'));
  const risky = parts.length > 0, kc = { M: 'm', '?': 'a', '!': 'i' };
  // what is running here: agents mid-turn, processes agents left running, and foreground commands in its shells
  const run = [...SESSIONS.filter(s => s.wt === w.id && live(s) && (busy(s) || s.state === 'approval')).map(s => [esc(s.title), s.state === 'approval' ? 'agent, waiting for approval' : 'agent, mid-turn']),
    ...SESSIONS.filter(s => s.wt === w.id && live(s) && s.bg).map(s => [esc(s.bg.cmd), `${esc(s.bg.url)} · started by an agent`]),
    ...termsOf(w).filter(t => t.run).map(t => [esc(t.run.cmd), 'in a shell'])];
  $('rmBody').innerHTML = `<h2>Remove worktree <span class="mono">${esc(w.name)}</span>?</h2><div class="d">The worktree directory is deleted. ${r.br ? 'The branch is deleted too.' : 'The branch is kept.'}</div>`
    + (r.checking ? '<div class="checking"><span class="st running"></span>Checking for work that exists only here…</div>'
      : risky ? `<div class="loss"><div class="lh">${mi(MI.warn, 13)}${parts.join(' · ')}</div>${L0.files.map(f => `<div class="lr"><span class="k ${kc[f[0]]}">${f[0]}</span><span class="p">${esc(f[1])}</span><span class="r">${f[2]}</span></div>`).join('')}${L0.ahead.length ? `<div class="lr"><span class="k">↑</span><span class="p">${pl(L0.ahead.length, 'commit')} not on origin</span><span class="r mono">${L0.ahead.join(', ')}</span></div>` : ''}</div>`
      : `<div class="loss"><div class="lh ok">${mi(MI.check, 13)}Nothing to lose: no local changes, and every commit is on origin.</div></div>`)
    + (run.length ? `<div class="loss"><div class="lh">${mi(MI.warn, 13)}Running here: ${pl(run.length, 'process', 'processes')} will be stopped</div>${run.map(x => `<div class="lr"><span class="k m">▶</span><span class="p">${x[0]}</span><span class="r">${x[1]}</span></div>`).join('')}</div>` : '')
    + (nlive ? `<div class="d">${pl(nlive, 'live agent')} in this worktree will be settled. Transcripts stay in History.</div>` : '')
    + (termsOf(w).length ? `<div class="d">${pl(termsOf(w).length, 'open terminal')} in this worktree will be closed.</div>` : '')
    + `<label class="cbx"><input type="checkbox" id="rmBr" ${r.br ? 'checked' : ''}>Also delete the branch</label>`
    + `<div class="mfoot"><button class="btn quiet" data-act="rmCancel">Cancel<kbd>esc</kbd></button>${risky && !r.checking ? `<button class="btn" data-term="${w.id}">${mi(MI.term, 13)}Open terminal</button>` : ''}<button class="btn danger" data-act="rmOk" ${r.checking ? 'disabled' : ''}>${run.length ? `Stop ${run.length} and remove` : risky && !r.checking ? 'Remove anyway' : 'Remove'}</button></div>`;
}
