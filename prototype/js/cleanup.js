// ---------- clean up worktrees ----------
// One sheet for a project's stale worktrees, grouped by why they look done, with what each holds on disk and what
// removing it would lose; selected ones are removed in one pass. chasmd computes the reasons and holds, and runs the
// same hold check again under the removal fence, so a row that changed after you looked comes back instead of going.
const DAY = 1440;
// why each worktree looks stale, as chasmd's candidate pass reports it. act: minutes since the latest activity; mb:
// checkout disk usage; cache: what a top-level link to a folder outside the checkout (target, a build tool's
// cache) points to, measured apart; chasm doesn't know which tool owns it, and removal deletes only the link;
// lost: where its commits live, after merge evidence; note: evidence its group doesn't already imply; hold: a hard hold from the light pass; soft: soft holds.
const CLEAN = {
  'b-pdf': { why: 'merged', ev: 'HEAD is the head of merged PR #476', lost: '4 commits, in merged PR #476', act: 2 * DAY, mb: 412, cache: 6250 },
  'b-retry': { why: 'merged', ev: 'in merged PR #480; GitHub\'s Update branch added a merge on top', lost: '2 commits, in merged PR #480', note: 'GitHub\'s Update branch added a merge on top', act: 3 * DAY, mb: 1130, cache: 8600, soft: ['ignored: .env.local'] },
  'b-dec': { why: 'merged', ev: 'HEAD is the head of merged PR #474', lost: '1 commit, in merged PR #474', act: 5 * DAY, mb: 186, cache: 3900 },
  'b-cents': { why: 'merged', ev: 'HEAD is the head of merged PR #488', lost: '1 commit, in merged PR #488', act: 95, mb: 150, cache: 2300 },
  'b-dep': { why: 'auto', ev: 'made by Weekly dependency bump · in origin/main', lost: 'nothing beyond origin/main', note: 'made by Weekly dependency bump', act: DAY + 200, mb: 98, cache: 0 },
  'b-scratch': { why: 'base', ev: 'HEAD is in origin/main', lost: 'nothing beyond origin/main', act: 4 * DAY, mb: 240, cache: 2100 },
  'b-grpc': { why: 'closed', ev: 'PR #461 closed without merging', lost: '5 commits, on origin/spike/grpc-gateway', act: 9 * DAY, mb: 680, cache: 5200 },
  'b-fx': { why: 'gone', ev: 'origin/fix/fx-rate-cache was deleted · no PR', lost: '3 commits, in origin/main', act: 6 * DAY, mb: 320, cache: 4400 },
  'b-perf': { why: 'idle', ev: 'no activity for 19 days', lost: '1 commit, on origin/perf/batch-inserts', act: 19 * DAY, mb: 2048, partial: true, cache: 7300, soft: ['ignored: data/'] },
  'b-vat': { why: 'merged', ev: 'PR #483 merged', act: DAY + 300, mb: 140, cache: 2900, hold: '2 changed files, 1 with a merge conflict' },
  'b-audit': { why: 'merged', ev: 'HEAD differs from merged PR #469', act: 2 * DAY, mb: 260, cache: 3100, hold: '2 commits not in merged PR #469' },
  'c-tip': { why: 'merged', ev: 'HEAD is the head of merged PR #1198', lost: '2 commits, in merged PR #1198', act: 3 * DAY, mb: 1460, cache: 0 },
  'c-theme': { why: 'gone', ev: 'origin/try/dark-theme-tokens was deleted · no PR', lost: '1 commit, in origin/main', act: 8 * DAY, mb: 1210, cache: 0 },
  'w-tabs': { why: 'merged', ev: 'HEAD is the head of merged PR #205', lost: '3 commits, in merged PR #205', act: 4 * DAY, mb: 96, cache: 2600 },
  'w-kitty': { why: 'idle', ev: 'no activity for 31 days', lost: '2 commits, on origin/try/kitty-backend', act: 31 * DAY, mb: 88, cache: 1900 },
};
const CL_GROUPS = [['merged', 'PR merged'], ['auto', 'Automation runs, nothing changed'], ['base', 'Nothing beyond base'], ['closed', 'PR closed'], ['gone', 'Remote branch gone'], ['idle', 'Idle for 14 days or more'], ['held', 'Held'], ['other', 'Other worktrees']];
const CL_PRESEL = ['merged', 'auto'];
// the prototype's answers to the design's open questions, switched from Simulate › Worktree cleanup
S.clo = { hook: false, idle: true, unseen: 'hold', brDef: true, fail: true };
S.rom = {}; S.intent = {};
// removed worktrees' snapshots, as the refs under refs/chasm/removed/ record them, with their Chasm-Reason trailer
const RMMETA = { 'b-sqlx': ['merged', DAY, 'nothing beyond merged PR #471'], 'b-ledger': ['manual', 3 * DAY, '3 changed files, 2 commits'], 'b-tax': ['cleanup', 6 * DAY, 'nothing beyond merged PR #455'], 'c-flags': ['cleanup', 2 * DAY, 'nothing beyond merged PR #1151'], 'w-zellij': ['manual', 12 * DAY, '1 untracked file'], 'a-tz': ['merged', 4 * DAY, 'nothing beyond merged PR #88'] };
for (const [id, [why, ago, kept]] of Object.entries(RMMETA)) WORKTREES.find(w => w.id === id).rm = { why, at: Date.now() - ago * 60e3, kept };

const minAgo = m => m < 1 ? 'just now' : fmtAgo(m) + ' ago';
const plural = (n, t, ts = t + 's') => `${n} ${n === 1 ? t : ts}`;
const gb = fmtMem;
// a worktree's checkout disk usage and what its links point to; ones without sample numbers get a stable made-up size
const sizeOf = w => CLEAN[w.id] || { mb: hashN(w.id, 90, 900), cache: projOf(w).id === 'billing' ? hashN(w.id + 'c', 2000, 7000) : 0 };
const linksOf = w => projOf(w).id === 'billing' ? ['history', 'target'] : ['history'];
const lossOf = w => LOSS[w.id] || { files: w.diff && w.diff[0] ? [['M', 'src/lib.rs', `+${w.diff[0]} −${w.diff[1]}`]] : [], ahead: [] };
// hard holds: what keeps a worktree out of the one-pass removal. They come from the same evaluator the removal runs
// again under its fence. unattended adds remove on merge's stricter rules: any open terminal, and soft holds.
function holdOf(w, unattended) {
  const c = CLEAN[w.id] || {}, L0 = lossOf(w), ss = SESSIONS.filter(s => s.wt === w.id && live(s) && !s.draft);
  if (c.hold) return c.hold;
  if (ss.some(busy)) return 'an agent is mid-turn';
  if (ss.some(s => s.state === 'approval')) return 'an agent is waiting on you';
  if (ss.some(s => (s.queue || []).length)) return 'a prompt is queued for an agent';
  if (ss.some(s => s.bg || (s.kids || []).length)) return 'an agent left a process running';
  const t = termsOf(w).find(x => x.run && !x.dead); if (t) return `${t.run.cmd} is running in a terminal`;
  if (STRAY.some(p => p.wt === w.id)) return 'a process outside chasm is working in it';
  const ch = L0.files.filter(f => f[0] !== '!').length; if (ch) return plural(ch, 'changed file');
  if (L0.ahead.length && !L0.in) return plural(L0.ahead.length, 'commit') + ' on no other branch or remote';
  if (!unattended) return '';
  // a worktree goes on its own only once you've left it, so nothing vanishes while you read its last reply
  if (curWt() && curWt().id === w.id) return 'you have it open';
  if (termsOf(w).length) return 'a terminal is open in it';
  const soft = softOf(w); return soft.length ? soft[0] : '';
}
// soft holds: shown on the row, don't stop the sheet's removal
function softOf(w) {
  const c = CLEAN[w.id] || {}, out = [...(c.soft || [])];
  if (SESSIONS.some(s => s.wt === w.id && live(s) && s.done)) out.push('an agent has output you haven\'t read');
  if (c.act !== undefined && c.act < 60) out.push('active in the last hour');
  return out;
}
// what a removed worktree's snapshot keeps beyond what is published, for Recently removed
function keptOf(w) {
  const L0 = lossOf(w), n = L0.files.filter(f => f[0] !== '!').length, own = L0.in ? 0 : L0.ahead.length, m = (CLEAN[w.id]?.lost || '').match(/, (in|on) (.*)$/);
  if (n || own) return [n ? plural(n, 'changed file') : '', own ? plural(own, 'commit') : ''].filter(Boolean).join(', ');
  return m ? 'nothing beyond ' + m[2] : 'nothing beyond its upstream';
}
const stopsOf = w => {
  const na = SESSIONS.filter(s => s.wt === w.id && live(s) && !s.draft).length, nt = termsOf(w).length;
  return [na ? `archives ${plural(na, 'agent')}` : '', nt ? `closes ${plural(nt, 'terminal')}` : ''].filter(Boolean).join(', ');
};
// a worktree's group in the sheet: its reason, Held, or Other worktrees; null when it isn't listed at all
function groupOf(w) {
  if (w.main || w.deleted || w.setup) return null;
  const c = CLEAN[w.id];
  const why = c && !(c.why === 'merged' && w.pr?.state !== 'merged') && !(c.why === 'idle' && !S.clo.idle) ? c.why : 'other';
  return why !== 'other' && holdOf(w) ? 'held' : why;
}

function openClean(proj) {
  const scope = proj && PROJECTS.some(p => p.id === proj && p.profile === S.profile && !p.temp) ? proj : 'all';
  if (!S.cl || !S.cl.run || S.cl.run.done) S.cl = { scope, sel: {}, br: {}, chk: {}, open: { held: true }, run: null };
  else S.cl.scope = scope;
  S.cl.on = true; clPreselect(); $('cleandlg').classList.add('on'); renderClean();
}
function closeClean() { if (!S.cl) return; S.cl.on = false; $('cleandlg').classList.remove('on'); if (S.cl.run && S.cl.run.done) S.cl = null; }
// a scope from another profile (the profile was switched under the sheet) falls back to all of this profile's projects
const clProjs = () => { const ps = PROJECTS.filter(p => p.profile === S.profile && !p.temp); if (!ps.some(p => p.id === S.cl.scope)) S.cl.scope = 'all'; return ps.filter(p => S.cl.scope === 'all' || p.id === S.cl.scope); };
// while a removal runs, the sheet lists the rows it removes, in the groups they had when it started
const clRows = () => S.cl.run ? WORKTREES.filter(w => w.id in S.cl.run.g) : WORKTREES.filter(w => clProjs().some(p => p.id === w.project) && groupOf(w));
// a project's stale worktrees, held and unfolded ones aside: the count the scope menu shows
const clCount = pid => WORKTREES.filter(w => w.project === pid && !['held', 'other', null].includes(groupOf(w))).length;
function clScopeMenu() {
  const ps = PROJECTS.filter(p => p.profile === S.profile && !p.temp), opt = (v, t, n) => `<button class="mrow" data-mact="clScope" data-v="${v}"><span class="ck">${S.cl.scope === v ? mi(MI.check, 12) : ''}</span><span class="t">${t}</span><span class="r">${n || 'none'}</span></button>`;
  return opt('all', 'All projects', ps.reduce((n, p) => n + clCount(p.id), 0)) + '<hr>' + ps.map(p => opt(p.id, esc(projLabel(p)), clCount(p.id))).join('');
}
const clGroup = w => S.cl.run ? S.cl.run.g[w.id] : groupOf(w);
// verified merged rows and automation runs are selected, unless removing one deletes ignored files for good; their branches are deleted by default (open question 4)
function clPreselect() {
  if (S.cl.run) return;
  for (const w of clRows()) {
    if (w.id in S.cl.sel) continue;
    const g = groupOf(w); S.cl.sel[w.id] = CL_PRESEL.includes(g) && !softOf(w).some(x => x === 'active in the last hour' || x.startsWith('ignored: '));
    S.cl.br[w.id] = g === 'merged' && S.clo.brDef;
  }
}
// background inspections: a chasmd pool of two workers sizes rows and takes a full inspection with a token,
// selected rows first. Held rows are sized but get no token; Other worktrees wait until unfolded.
function clInspect() {
  const C = S.cl; if (!C || !C.on || C.freeze) return;
  const todo = clRows().filter(w => !C.chk[w.id] && (groupOf(w) !== 'other' || C.open.other)).sort((a, b) => !!C.sel[b.id] - !!C.sel[a.id] || (groupOf(a) === 'held') - (groupOf(b) === 'held'));
  if (!todo.length) return;
  todo.slice(0, 2).forEach(w => C.chk[w.id] = true); renderClean();
}

// one-pass removal: at most one removal in flight per project, two overall, as removals in one repository share
// .git/config and refs. A row waiting its turn isn't fenced, so its checkout stays usable meanwhile.
const CL_FAIL = { 'b-retry': ['check', 'Changed since you looked: a prompt was queued for an agent'], 'b-dep': ['hook', 'pre_remove failed with exit 1: mbx: cache lock held by another build'], 'b-dec': ['branch', 'Checkout removed, branch kept: it is the base of open PR #490'] };
// what Remove removes: selected rows that are listed, not held, and inspected (Other worktrees only once unfolded)
const clSelected = () => clRows().filter(w => S.cl.sel[w.id] && groupOf(w) !== 'held' && !holdOf(w) && (groupOf(w) !== 'other' || S.cl.open.other));
function clStart() {
  const C = S.cl, ids = clSelected().map(w => w.id);
  if (!ids.length) return;
  C.run = { rows: Object.fromEntries(ids.map(id => [id, { st: 'wait' }])), g: Object.fromEntries(ids.map(id => [id, groupOf(WORKTREES.find(w => w.id === id))])), done: false };
  renderClean();
}
function clSteps(w, br) {
  const st = ['Checking nothing changed'], na = SESSIONS.filter(s => s.wt === w.id && live(s) && !s.draft).length;
  if (na || termsOf(w).length) st.push(na ? `Archiving ${plural(na, 'agent')}` : 'Closing terminals');
  st.push('Running pre_remove', 'Saving a snapshot', 'Deleting the checkout');
  if (br) st.push('Deleting the branch');
  return st;
}
function clAdvance() {
  const C = S.cl; if (!C || !C.run || C.run.done || C.freeze) return;
  const R = C.run.rows, ent = Object.entries(R), fly = ent.filter(([, r]) => r.st === 'run');
  for (const [id, r] of fly) {
    const w = WORKTREES.find(x => x.id === id), f = S.clo.fail && !r.retried && CL_FAIL[id], step = r.steps[r.i];
    if (f && ((f[0] === 'check' && r.i === 0) || (f[0] === 'hook' && step === 'Running pre_remove'))) { r.st = f[0] === 'check' ? 'changed' : 'failed'; r.msg = f[1]; continue; }
    if (++r.i < r.steps.length) continue;
    r.st = f && f[0] === 'branch' && C.br[id] ? 'kept' : 'done'; if (r.st === 'kept') r.msg = f[1];
    w.rm = { why: 'cleanup', at: Date.now(), kept: keptOf(w), br: C.br[id] && r.st === 'done' }; dropWt(id);
  }
  // start what may start: one per project, two overall, in the sheet's order
  for (const [id, r] of ent) {
    if (r.st !== 'wait' || ent.filter(([, x]) => x.st === 'run').length >= 2) continue;
    const p = WORKTREES.find(x => x.id === id).project;
    if (ent.some(([j, x]) => x.st === 'run' && WORKTREES.find(y => y.id === j).project === p)) continue;
    Object.assign(r, { st: 'run', i: 0, steps: clSteps(WORKTREES.find(x => x.id === id), C.br[id]) });
  }
  if (!ent.some(([, r]) => r.st === 'wait' || r.st === 'run')) C.run.done = true;
  render(); if (C.on) renderClean();
}
const clFreed = () => Object.entries(S.cl.run.rows).filter(([, r]) => r.st === 'done' || r.st === 'kept').reduce((n, [id]) => n + sizeOf(WORKTREES.find(w => w.id === id)).mb, 0);

function renderClean() {
  const C = S.cl; if (!C) return;
  const rows = clRows(), R = C.run && C.run.rows, all = C.scope === 'all';
  const by = Object.fromEntries(CL_GROUPS.map(([g]) => [g, rows.filter(w => clGroup(w) === g)]));
  const cands = rows.filter(w => !['held', 'other'].includes(groupOf(w))), sel = C.run ? [] : clSelected();
  const pend = sel.filter(w => !C.chk[w.id]).length;
  const mb = sel.reduce((n, w) => n + sizeOf(w).mb, 0), cache = sel.reduce((n, w) => n + (sizeOf(w).cache || 0), 0);
  const part = sel.some(w => sizeOf(w).partial && C.chk[w.id]) ? 'more than ' : 'about ';
  // one button for the scope, however many projects the profile has; its menu lists them with their candidates
  const scopeName = all ? 'All projects' : esc(clProjs()[0].name);
  const picker = `<button class="clscope" data-cl="scopeMenu" ${C.run ? 'disabled' : ''} title="Which projects to clean up">${scopeName}<span class="cv">${mi(MI.updown, 11)}</span></button>`;
  let sum;
  if (C.run && C.run.done) {
    const n = st => Object.values(R).filter(r => r.st === st).length, gone = n('done') + n('kept');
    sum = `<div class="clsum end">${mi(MI.check, 13)}<span>${[`Removed ${gone}`, `freed about ${gb(clFreed())}`, n('changed') ? `${n('changed')} changed since you looked` : '', n('failed') ? `${n('failed')} failed` : '', n('kept') ? `${plural(n('kept'), 'branch', 'branches')} kept` : ''].filter(Boolean).join(' · ')}</span><span class="sp"></span><button class="btn" data-cl="restore">Restore checkout…</button></div>`;
  } else if (C.run) {
    const left = Object.values(R).filter(r => r.st === 'wait' || r.st === 'run').length;
    sum = `<div class="clsum"><span class="st running"></span><span>Removing ${plural(Object.keys(R).length, 'worktree')}: ${left} to go${clFreed() ? ` · freed about ${gb(clFreed())} so far` : ''}</span></div>`;
  } else {
    sum = `<div class="clsum"><span>${plural(cands.length, 'candidate')} · ${sel.length} selected · <b>frees ${pend ? '…' : part + gb(mb)}</b></span>${cache ? `<span class="dim" title="Removing a checkout deletes its links, not what they point to">${gb(cache)} more in linked folders isn't counted${S.clo.hook ? '; pre_remove runs <span class="mono">mbx clean</span> in each' : ''}</span>` : ''}</div>`;
  }
  const head = `<div class="auh"><h2>Clean up worktrees</h2>${picker}<span class="sp"></span><button class="ib" data-cl="close" title="Close (esc)">${mi(MI.x, 14)}</button></div>`;
  const cols = `<div class="clcols"><span></span><span>Worktree</span><span>Notes</span><span class="rt">Active</span><span>${C.run ? 'Status' : ''}</span><span class="rt">Size</span></div>`;
  let list = '';
  for (const [g, label] of CL_GROUPS) {
    const ws = by[g]; if (!ws.length) continue;
    const fold = g === 'other' || g === 'held', open = !fold || C.open[g], selable = ws.filter(w => groupOf(w) !== 'held' && !R);
    const nOn = selable.filter(w => C.sel[w.id]).length, allOn = selable.length && nOn === selable.length;
    const gmb = ws.reduce((n, w) => n + sizeOf(w).mb, 0);
    const hint = g === 'other' ? (open ? '' : 'not checked until you unfold it') : g === 'held' ? 'remove these one at a time, after a look' : '';
    const lead = fold ? `<span class="gc">${chev(open)}</span>` : selable.length ? `<label class="cbx"><input type="checkbox" data-clg="${g}" ${allOn ? 'checked' : ''} ${nOn && !allOn ? 'data-mixed="1"' : ''}></label>` : '<span></span>';
    list += `<div class="clg ${fold ? 'fold' : selable.length ? 'pick' : ''}" ${fold ? `data-cl="fold" data-v="${g}"` : selable.length ? `data-clgrow="${g}"` : ''}>${lead}`
      + `<span class="gt">${label}${ws.length > 1 ? `<span class="cn">${ws.length}</span>` : ''}${hint ? `<span class="gh">${hint}</span>` : ''}</span>`
      + `<span class="gs">${fold || ws.length < 2 ? '' : ws.every(w => C.chk[w.id]) ? gb(gmb) : '…'}</span></div>`;
    if (open) list += ws.map(w => clRow(w, g)).join('');
  }
  if (!list) list = `<div class="empty">No worktrees to clean up${all ? '' : ' in ' + esc(clProjs()[0].name)}.</div>`;
  const rom = all ? PROJECTS.filter(p => p.profile === S.profile && !p.temp).every(p => S.rom[p.id]) : !!S.rom[C.scope];
  const foot = `<div class="clfoot"><label class="cbx" title="worktree.remove_on_merge in config.yaml. A worktree is removed when the PR it had open merges, once nothing holds it; only PRs that merge from now on count.">`
    + `<input type="checkbox" data-clrom="1" ${rom ? 'checked' : ''}>Remove ${all ? 'worktrees' : esc(clProjs()[0].name) + '\'s worktrees'} when their PR merges</label><span class="sp"></span>`
    + (C.run && C.run.done ? `<button class="btn pri" data-cl="close">Done<kbd>esc</kbd></button>`
      : C.run ? `<button class="btn quiet" data-cl="close" title="Removals go on; each shows on its worktree in the sidebar">Hide<kbd>esc</kbd></button><button class="btn danger" disabled>Removing…</button>`
        : `<button class="btn quiet" data-cl="close">Cancel<kbd>esc</kbd></button><button class="btn danger" data-cl="go" ${!sel.length || pend ? 'disabled' : ''} title="${pend ? 'Waiting for every selected worktree\'s inspection' : ''}">${pend ? `<span class="st running"></span>Checking ${pend}…` : sel.length ? `Remove ${plural(sel.length, 'worktree')}` : 'Remove'}</button>`) + '</div>';
  const sc = $('clBody').querySelector('.cllist')?.scrollTop || 0;
  $('clBody').innerHTML = head + sum + cols + `<div class="aulist cllist">${list}</div>` + foot;
  $('clBody').querySelector('.cllist').scrollTop = sc;
  // a group with some rows selected shows a dash; clicking it selects the rest
  $('clBody').querySelectorAll('[data-mixed]').forEach(x => x.indeterminate = true);
}
function clRow(w, g) {
  const C = S.cl, c = CLEAN[w.id] || {}, z = sizeOf(w), R = C.run && C.run.rows, r = R && R[w.id], held = g === 'held', other = g === 'other';
  const hold = held ? holdOf(w) : other && C.chk[w.id] ? holdOf(w) : '', chk = C.chk[w.id], soft = softOf(w), I = S.intent[w.id];
  const prj = C.scope === 'all' ? `<span class="pj">${esc(projOf(w).name)}</span>` : '';
  const prLink = w.pr ? `<a class="prl ${w.pr.state}" data-cl="pr" data-v="${w.pr.n}" title="Open PR #${w.pr.n} on GitHub">#${w.pr.n}</a>` : '';
  const link = t => /#\d+/.test(t) ? t.replace(/#(\d+)/, () => prLink) : t + (prLink ? ` · PR ${prLink}` : '');
  // line two says where the work lives; the group already says why the row is listed, and its evidence is the title
  const where = other ? (w.pr ? `PR ${prLink} ${w.pr.state}` : 'no reason to remove it') : held ? esc(c.ev || '').replace(/#(\d+)/, () => prLink) : link(esc(c.lost || 'nothing beyond its upstream'));
  const name = `<div class="cn1"><span class="mono">${esc(w.name)}</span>${prj}</div><div class="cn2" title="${esc(other || held ? '' : c.ev || '')}">${where}</div>`;
  // notes: only what needs a look, so a row without any leaves the column empty
  const stops = stopsOf(w), notes = [
    hold && `<div class="hold">${mi(MI.warn, 12)}${esc(hold)}</div>`,
    other && !chk && C.open.other && '<div class="dim">checking…</div>',
    ...soft.filter(x => x.startsWith('ignored: ')).map(x => `<div class="gone" title="Ignored files aren't in the snapshot, so Restore can't bring them back">${mi(MI.warn, 12)}${esc(x.slice(9))} deleted permanently</div>`),
    I && I.st === 'waiting' && '<div><span class="soft rom" title="Remove on merge checks again when its hold clears and gives up after 24 hours">remove on merge is waiting</span></div>',
    ...soft.filter(x => !x.startsWith('ignored: ')).map(x => `<div><span class="soft" title="Soft hold: shown, doesn't stop removal">${esc(x)}</span></div>`),
    c.note && `<div>${esc(c.note)}</div>`,
    stops && `<div>${stops}</div>`,
  ].filter(Boolean).join('');
  const sz = !chk ? `<span class="st running"></span>` : `<span title="${z.cache ? `Checkout disk usage. Its link target points to ${gb(z.cache)} outside the checkout, which removal doesn't touch or count` : 'Checkout disk usage'}">${gb(z.mb)}${z.partial ? '+' : ''}</span>`;
  const act = `<div class="ca">${c.act !== undefined ? fmtAgo(c.act) : '—'}</div>`;
  let cb, last;
  if (r) {
    const label = { wait: '<span class="dim">Waiting its turn</span>', run: `<span class="st running"></span>${r.steps && r.steps[r.i]}`, done: `${mi(MI.check, 12)}Removed`, kept: `${mi(MI.check, 12)}Branch kept`, changed: `${mi(MI.warn, 12)}Changed`, failed: `${mi(MI.xcirc, 12)}Failed` }[r.st];
    cb = `<span class="clst ${r.st}">${r.st === 'done' || r.st === 'kept' ? mi(MI.check, 13) : ''}</span>`;
    last = `<div class="clout ${r.st}">${label}${r.st === 'changed' ? `<button class="btn sm" data-cl="review" data-v="${w.id}">Review…</button>` : r.st === 'failed' ? `<button class="btn sm" data-cl="retry" data-v="${w.id}">Retry</button>` : ''}</div>`;
    return `<div class="clr run ${r.st}">${cb}<div class="cn">${name}${r.msg ? `<div class="clmsg">${esc(r.msg)}</div>` : ''}</div><div class="cl">${notes}</div>${act}${last}<div class="cz">${sz}</div></div>`;
  }
  const canSel = !held && !(other && (!chk || hold));
  cb = `<label class="cbx"><input type="checkbox" data-clsel="${w.id}" ${C.sel[w.id] && canSel ? 'checked' : ''} ${canSel ? '' : 'disabled'}></label>`;
  last = held || (other && hold) ? `<div class="cb"><button class="btn sm" data-cl="review" data-v="${w.id}" title="Open the remove sheet for this worktree, with its files and processes">Review…</button></div>`
    : `<div class="cb"><label class="cbx sm" title="${w.pr?.state === 'merged' ? 'The commits stay in the snapshot for 30 days' : 'Kept by default: the branch has no merged PR'}"><input type="checkbox" data-clbr="${w.id}" ${C.br[w.id] ? 'checked' : ''} ${canSel ? '' : 'disabled'}>Delete branch</label></div>`;
  return `<div class="clr ${held || hold ? 'held' : ''} ${C.sel[w.id] && canSel ? 'on' : ''} ${canSel ? 'pick' : ''}" ${canSel ? `data-clrow="${w.id}"` : ''}>${cb}<div class="cn">${name}</div><div class="cl">${notes}</div>${act}${last}<div class="cz">${sz}</div></div>`;
}

$('cleandlg').addEventListener('click', e => {
  if (e.target.id === 'cleandlg') return closeClean();
  // a whole row or group header toggles its checkbox; links, buttons and the branch toggle keep their own click
  const pick = !e.target.closest('a, button, label, input') && e.target.closest('[data-clrow], [data-clgrow]');
  if (pick) { const b = pick.querySelector('[data-clsel], [data-clg]'); if (b && !b.disabled) b.click(); return; }
  const t = e.target.closest('[data-cl]'); if (!t || t.disabled) return;
  const C = S.cl, v = t.dataset.v;
  // the scope menu opens over the sheet; stop the document's handler closing it again
  if (t.dataset.cl === 'scopeMenu') { e.stopPropagation(); const r = t.getBoundingClientRect(); return openMenu('clscope', null, null, r.left, r.bottom + 4); }
  ({
    close: closeClean, go: clStart,
    fold: () => { C.open[v] = !C.open[v]; },
    pr: () => toast(`Opened PR #${v}`, 'in the default browser'),
    review: () => openRemove(v),
    retry: () => { Object.assign(C.run.rows[v], { st: 'wait', retried: true, msg: '' }); C.run.done = false; },
    restore: () => openRemoved(C.scope !== 'all' ? C.scope : WORKTREES.find(w => C.run.rows[w.id] && w.deleted)?.project),
  }[t.dataset.cl] || (() => {}))();
  if (S.cl) renderClean();
});
$('cleandlg').addEventListener('change', e => {
  const C = S.cl, d = e.target.dataset;
  if (d.clsel) C.sel[d.clsel] = e.target.checked;
  if (d.clbr) C.br[d.clbr] = e.target.checked;
  if (d.clg) clRows().filter(w => groupOf(w) === d.clg).forEach(w => C.sel[w.id] = e.target.checked);
  if (d.clrom) setRom(clProjs().map(p => p.id), e.target.checked);
  renderClean();
});

// ---------- recently removed ----------
// A project's removed worktrees, newest first, from the snapshot refs; each can come back as a new worktree with the
// changes and commits it had, for 30 days. The reason trailer tags the ones cleanup or a merge removed.
function openRemoved(proj) { S.rr = { proj: proj || curProj() }; $('rrdlg').classList.add('on'); renderRemoved(); }
function closeRemoved() { S.rr = null; $('rrdlg').classList.remove('on'); }
function renderRemoved() {
  const p = PROJECTS.find(x => x.id === S.rr.proj), ws = WORKTREES.filter(w => w.project === p.id && w.deleted && w.rm && Date.now() - w.rm.at < 30 * DAY * 60e3).sort((a, b) => b.rm.at - a.rm.at);
  const tag = { merged: '<span class="rtag merged">PR merged</span>', cleanup: '<span class="rtag">Cleanup</span>', manual: '' };
  $('rrBody').innerHTML = `<h2>Recently removed <span class="dim">in ${esc(projLabel(p))}</span></h2><div class="d">Restoring brings a worktree back immediately with the changes and commits it had, as a new worktree. Each snapshot is kept for 30 days.</div>`
    + (ws.length ? `<div class="loss rrl">${ws.map(w => {
      const hasSnap = w.snapshot !== false;
      const btn = hasSnap
        ? `<button class="btn sm" data-rr="${w.id}">Restore worktree</button>`
        : w.canRecreate
          ? `<button class="btn sm" data-rr-recreate="${w.id}">Recreate worktree…</button>`
          : `<span class="dim">Expired</span>`;
      return `<div class="lr rr"><span class="p">${esc(w.name)}</span>${tag[w.rm.why] || ''}${w.pr ? `<span class="r">#${w.pr.n}</span>` : ''}<span class="r kept" title="What the snapshot holds beyond the remote">${esc(hasSnap ? w.rm.kept : 'no snapshot kept')}</span><span class="r">${minAgo(Math.round((Date.now() - w.rm.at) / 60e3))}</span>${btn}</div>`;
    }).join('')}</div>`
      : '<div class="d">Nothing was removed in the last 30 days.</div>')
    + '<div class="mfoot"><button class="btn quiet" data-rr="close">Close<kbd>esc</kbd></button></div>';
}
function restoreWt(id) {
  const w = WORKTREES.find(x => x.id === id); w.deleted = false; delete w.rm; delete w.removedBy;
  toast(`Restored ${w.name}`, 'As a new worktree, with the changes and commits it had'); render();
  if (S.rr) renderRemoved(); if (S.cl && S.cl.on) renderClean();
}
$('rrdlg').addEventListener('click', e => {
  if (e.target.id === 'rrdlg') return closeRemoved();
  const rc = e.target.closest('[data-rr-recreate]');
  if (rc) return typeof openRecreateConfirm === 'function' ? openRecreateConfirm(rc.dataset.rrRecreate) : restoreWt(rc.dataset.rrRecreate);
  const t = e.target.closest('[data-rr]'); if (!t) return;
  if (t.dataset.rr === 'close') return closeRemoved();
  restoreWt(t.dataset.rr);
});
// esc closes the top sheet: Recently removed sits over Clean up worktrees when opened from its summary
function clEsc() { if (S.rr) closeRemoved(); else closeClean(); }

// ---------- remove on merge ----------
// worktree.remove_on_merge, per project. Arming happens when chasmd sees a worktree's PR open; a PR first seen already
// merged never arms. When the pinned PR merges, chasmd waits 2 minutes, then removes the worktree if nothing holds
// it, with the stricter unattended rules, which include not removing the worktree you have open. A held removal is checked again on its own schedule and early when the hold
// may have cleared (output seen, you leave it, a terminal closed), and gives up after 24 hours, leaving the row to the sheet.
function setRom(pids, on) {
  pids = [].concat(pids); pids.forEach(p => S.rom[p] = on);
  const names = pids.length > 1 ? 'all projects' : PROJECTS.find(p => p.id === pids[0]).name;
  toast(`Remove on merge is ${on ? 'on' : 'off'} for ${names}`, on ? 'Worktrees whose open PR merges from now on are removed; Restore brings one back' : 'Worktrees stay when their PR merges');
  render();
}
const armed = w => S.rom[w.project] && w.pr && (w.pr.state === 'open' || w.pr.state === 'draft') && !w.deleted;
function simMerge() {
  const w = WORKTREES.find(x => x.id === 'b-cents');
  if (w.deleted || w.pr.state === 'merged') return toast('PR #488 already merged', 'Reload the page to merge it again');
  const wasArmed = armed(w); w.pr.state = 'merged'; render();
  if (!wasArmed) return toast('PR #488 merged', 'Remove on merge is off for billing-api, so fix/cents-display stays; Clean up worktrees lists it');
  S.intent[w.id] = { st: 'waiting', since: Date.now(), hold: '' };
  // the two-minute quiet window after the merge, shortened
  setTimeout(() => mergeCheck(w), 1500);
}
function mergeCheck(w) {
  const I = S.intent[w.id]; if (!I || I.st !== 'waiting' || w.deleted) return;
  if (!S.rom[w.project]) { I.st = 'ended'; return render(); }
  const unseen = SESSIONS.find(s => s.wt === w.id && live(s) && s.done);
  I.hold = holdOf(w, true);
  if (I.hold && !(S.clo.unseen === 'remove' && unseen && I.hold === 'an agent has output you haven\'t read')) { render(); return; }
  w.rm = { why: 'merged', at: Date.now(), kept: keptOf(w) }; dropWt(w.id); I.st = 'removed';
  offerUndo(`Removed ${w.name} · PR #${w.pr.n} merged${unseen ? ' · its last reply is in History' : ''}`, () => restoreWt(w.id), 'Restore checkout');
  render();
}
// a held removal is checked again when what held it may have changed
setInterval(() => { for (const [id, I] of Object.entries(S.intent)) if (I.st === 'waiting' && I.hold) mergeCheck(WORKTREES.find(x => x.id === id)); }, 800);
// the sidebar's word on a worktree that's being removed by the sheet or waiting to be removed on merge
function wtTag(w) {
  const r = S.cl && S.cl.run && S.cl.run.rows[w.id];
  if (r && r.st === 'run') return `<span class="wtag">Removing…</span>`;
  const I = S.intent[w.id];
  if (I && I.st === 'waiting') return `<span class="wtag merge" title="PR #${w.pr.n} merged. Remove on merge is waiting${I.hold ? ': ' + esc(I.hold) : ''}. It checks again when that changes and gives up after 24 hours.">waiting to remove</span>`;
  return '';
}
let clTick = 0;
setInterval(() => { clInspect(); clTick = (clTick + 1) % 2; if (!clTick) clAdvance(); }, 220);
