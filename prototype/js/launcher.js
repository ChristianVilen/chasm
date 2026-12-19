// ---------- new-agent launcher ----------
const L = { stage: 1, mode: 'agent', i: 0, wt: null, here: null, newWt: false, harness: 'claude', items: [] };
const lMark = (text, q) => {
  if (!q) return esc(text);
  const m = typeof pickMatch === 'function' ? pickMatch(text, q) : null;
  if (!m || !m.at.length) return esc(text);
  const set = new Set(m.at);
  return [...text].map((c, i) => set.has(i) ? `<mark>${esc(c)}</mark>` : esc(c)).join('');
};
function rootDiscoveredRepos(q) {
  if (typeof PROJECT_ROOTS === 'undefined') return [];
  const out = [];
  for (const root of PROJECT_ROOTS) {
    if (root.profile && root.profile !== S.profile) continue;
    for (const name of (root.repos || [])) {
      const path = `${root.path}/${name}`;
      if (PROJECTS.some(p => p.path === path && p.profile)) continue;
      if (q && !fz(`${name} ${path}`, q)) continue;
      out.push({ rootRepo: { name, path, profile: root.profile || S.profile, root: root.path } });
    }
  }
  return out;
}
function openProjectWt(w) {
  $('launch').classList.remove('on');
  const pf = projOf(w).profile;
  if (pf && pf !== S.profile && typeof setProfile === 'function') setProfile(pf);
  S.proj[S.profile] = w.project; S.fopen[w.project] = true;
  const liveSs = profSessions().filter(s => wtOf(s).project === w.project && live(s)).sort(byRecency);
  if (liveSs.length) { S.q = $('q').value = ''; return select(liveSs[0].id); }
  return newAdhoc(w.id);
}
const slug = t => t.toLowerCase().split(/[^a-z0-9]+/).filter(Boolean).slice(0, 4).join('-');
const DIRS = ['~/work/billing-api', '~/work/web-console', '~/work/infra', '~/work/data-pipeline', '~/work/design-system', '~/code/workmux', '~/code/aven', '~/code/blog', '~/code/consult-llm', '~/code/claude-history', '~/code/dotfiles'].map(path => ({ path, git: true }))
  .concat(['~/notes', '~/Downloads', '~/tmp/scratch'].map(path => ({ path, git: false })));
// A directory belongs to the profile whose project it already is, else the profile whose root it's under, else the
// one you chose for it. A path is a project in one profile only.
const dirProject = path => PROJECTS.find(p => p.path === path && p.profile);
// a directory's profile: its project's, else the profile whose root it is under, else the one you chose for it
const DIRPROF = {};
// with one profile every directory is in it, so nothing is asked
const rootProfile = path => !multi() ? Object.keys(PROFILES)[0] : Object.keys(PROFILES).find(k => PROFILES[k].roots.some(r => path === r || path.startsWith(r + '/')));
const dirProfile = path => { const p = dirProject(path); return p ? p.profile : rootProfile(path) || DIRPROF[path] || S.profile; };
function askProfile(i, bg) {
  const it = L.items[i]; S.askProf = { i, bg, path: it.dir.path }; $('launch').classList.remove('on');
  $('apBody').innerHTML = `<h2>Which profile is <span class="mono">${esc(it.dir.path)}</span> in?</h2><div class="d">It's outside ${Object.values(PROFILES).map(P => `<span class="mono">${P.roots.join(', ')}</span>`).join(' and ')}. Agents and shells there use the profile's accounts. chasm remembers your choice.</div>`
    + `<div class="apopts">${Object.keys(PROFILES).map((k, j) => `<button class="btn" data-dprof="${k}"><span class="pdot" style="background:${PROFILES[k].color}"></span>${PROFILES[k].label}<kbd>${j + 1}</kbd></button>`).join('')}</div>`
    + '<div class="mfoot"><button class="btn quiet" data-act="apCancel">Cancel<kbd>esc</kbd></button></div>';
  $('apdlg').classList.add('on');
}
function answerProfile(k) {
  const a = S.askProf; S.askProf = null; $('apdlg').classList.remove('on'); if (!a) return;
  if (k) { DIRPROF[a.path] = k; $('launch').classList.add('on'); pickItem(a.i, a.bg); }
}
// a new worktree needs git: not in a folder project, nor in a directory without it
const canNewWt = () => L.dir ? L.dir.git : !noGit(WORKTREES.find(x => x.id === L.wt) || {});
function pickItem(i, bg) {
  const it = L.items[i]; if (!it) return;
  if (it.np) return npPick(i, bg);
  if (it.projAct === 'openFolder') {
    $('lQ').value = '~/'; L.i = 0; renderLauncher(); $('lQ').focus();
    return;
  }
  if (it.projAct === 'addRoot') {
    $('launch').classList.remove('on');
    if (typeof window.openRootSheet === 'function') return window.openRootSheet();
    return toast('Add project root', 'Open Settings → Projects to manage project roots');
  }
  if (it.rootRepo) {
    const p = npRegister(it.rootRepo.path, it.rootRepo.profile);
    const mw = WORKTREES.find(w => w.project === p.id && w.main);
    if (L.mode === 'project') return openProjectWt(mw);
    L.wt = mw.id; L.dir = null; L.newWt = false;
    if (L.harness === 'term') { $('lQ').value = ''; return launch(bg); }
    L.stage = 2; $('lQ').value = ''; renderLauncher(); return $('lQ').focus();
  }
  const known = it.dir && dirProject(it.dir.path);
  if (it.dir && !known && !rootProfile(it.dir.path) && !DIRPROF[it.dir.path]) return askProfile(i, bg);
  if (known) { L.wt = WORKTREES.find(w => w.project === known.id && w.main).id; L.dir = null; } else if (it.dir) { L.dir = it.dir; L.wt = null; } else { L.wt = it.w.id; L.dir = null; }
  if (L.dir && !L.dir.git) L.newWt = false;
  if (L.mode === 'project' && L.harness !== 'term') {
    if (L.wt) return openProjectWt(WORKTREES.find(w => w.id === L.wt));
    if (L.dir) {
      const p = npRegister(L.dir.path, dirProfile(L.dir.path));
      return openProjectWt(WORKTREES.find(w => w.project === p.id && w.main));
    }
  }
  if (L.harness === 'term') { $('lQ').value = ''; return launch(bg); }
  L.stage = 2; $('lQ').value = ''; renderLauncher(); $('lQ').focus();
}
function openLauncher(wtId, newWt, harness) {
  const cur = current();
  if (wtId === 'project') { L.mode = 'project'; wtId = null; } else L.mode = 'agent';
  L.here = cur && !wtOf(cur).deleted ? cur.wt : null;
  L.stage = wtId ? 2 : 1; L.dir = null; NP.err = null; NP.busy = null; L.wt = wtId || null; L.i = 0; L.newWt = !!newWt; L.harness = harness || 'claude'; L.picked = !!harness;
  $('lQ').value = ''; $('launch').classList.add('on'); renderLauncher(); $('lQ').focus();
}
function renderLauncher() {
  const q = $('lQ').value.trim().toLowerCase(), one = L.stage === 1, all = profSessions();
  $('lList').style.display = one ? '' : 'none'; $('lChips').style.display = one ? 'none' : '';
  if (one) {
    const rawQ = $('lQ').value.trim(), isProjMode = L.mode === 'project';
    const isPath = /^[~\/.]/.test(q), mine = w => !w.deleted && projOf(w).profile === S.profile;
    L.items = isPath ? [] : WORKTREES.filter(w => mine(w) && w.main && (fz(projOf(w).name, q) || fz(projOf(w).name + ' ' + w.name, q)))
      .sort((a, b) => (b.project === curProj()) - (a.project === curProj())).map(w => ({ w, proj: true, sec: isProjMode ? 'Projects' : null }));
    if (q && !isPath) L.items.push(...WORKTREES.filter(w => mine(w) && !w.main && fz(projOf(w).name + ' ' + w.name, q)).map(w => ({ w, sec: isProjMode ? 'Worktrees' : null })));
    // directories that are not projects yet: matched by name, or by path prefix when the query looks like a path
    if (q) {
      const dirs = DIRS.filter(d => isPath ? d.path.toLowerCase().startsWith(q.replace(/\/$/, '')) : fz(d.path, q) && !PROJECTS.some(p => p.path === d.path && p.profile === S.profile));
      L.items.push(...dirs.map(d => ({ dir: d })));
      const typed = npNorm(rawQ);
      if (isPath && typed !== '~' && npDir(typed) && !dirs.some(d => d.path.toLowerCase() === q.replace(/\/$/, ''))) L.items.push({ dir: { path: typed, git: npGit(typed), typed: true } });
    }
    if (isProjMode) {
      const discovered = isPath ? [] : rootDiscoveredRepos(q).map(r => ({ ...r, sec: 'Discovered in project roots' }));
      L.items.push(...discovered);
    }
    // Home: first for ~, else after the matches; then what the query offers to create
    if (npHomeShown(q)) L.items[q.startsWith('~') ? 'unshift' : 'push']({ np: 'home' });
    L.items.push(...npOffers($('lQ').value));
    if (isProjMode) {
      if (!q || fz('open folder', q)) L.items.push({ projAct: 'openFolder', label: 'Open folder…', detail: 'browse by path', sec: 'More' });
      if (!q || fz('add project root', q)) L.items.push({ projAct: 'addRoot', label: 'Add project root…', detail: 'scan a directory for repos', sec: 'More' });
    }
    L.i = Math.max(0, Math.min(L.i, L.items.length - 1));
    $('lQ').placeholder = isProjMode ? 'Open project… name, branch or ~/path' : L.harness === 'term' ? 'Terminal in…  project, branch, or ~/path' : 'New agent in…  project, branch, or ~/path';
    let lastSec = null;
    $('lList').innerHTML = L.items.map((it, i) => {
      const hdr = it.sec && it.sec !== lastSec ? `<div class="sec">${esc(it.sec)}</div>` : '';
      if (it.sec) lastSec = it.sec;
      if (it.projAct) return `${hdr}<div class="prow ${i === L.i ? 'sel' : ''}" data-lpick="${i}"><span class="pic">${mi(it.projAct === 'openFolder' ? MI.folder : MI.plus)}</span><div class="sbody"><div class="stitle"><b>${lMark(it.label, rawQ)}</b></div></div><span class="tag c">${esc(it.detail)}</span></div>`;
      if (it.rootRepo) return `${hdr}<div class="prow ${i === L.i ? 'sel' : ''}" data-lpick="${i}"><span class="pic">${mi(MI.repo)}</span><div class="sbody"><div class="stitle"><b>${lMark(it.rootRepo.name, rawQ)}</b><span class="pp">${esc(it.rootRepo.path)}</span></div></div><span class="tag c">repo in ${esc(it.rootRepo.root)}</span></div>`;
      if (it.np) return hdr + npRow(it, i);
      if (it.dir) { const known = dirProject(it.dir.path); return `${hdr}<div class="prow ${i === L.i ? 'sel' : ''}" data-lpick="${i}"><span class="pic">${mi(MI.folder)}</span><div class="sbody"><div class="stitle"><span class="mono">${lMark(it.dir.path, rawQ)}</span></div></div><span class="tag c">${known && known.profile !== S.profile ? `${PROFILES[known.profile].label} project` : it.dir.typed ? 'use this path' : known ? 'project' : it.dir.git ? 'git repo' : 'folder · no worktrees'}</span></div>`; }
      const w = it.w, n = all.filter(s => (it.proj ? wtOf(s).project === w.project : s.wt === w.id) && live(s)).length; return `${hdr}<div class="prow ${i === L.i ? 'sel' : ''}" data-lpick="${i}"><span class="pic">${mi(noGit(w) ? MI.folder : it.proj ? MI.repo : MI.branch)}</span>
      <div class="sbody"><div class="stitle"><b>${lMark(projOf(w).name, rawQ)}</b>${noGit(w) ? `<span class="pp">${esc(projOf(w).path)}</span>` : it.proj ? `${mi(MI.chev, 10)}<span class="mono">${lMark(w.name, rawQ)}</span><span class="pp">${esc(projOf(w).path)}</span>` : `${mi(MI.chev, 10)}<span class="mono">${lMark(w.name, rawQ)}</span>`}</div></div>
      ${it.proj ? '' : prBadge(w)}${n ? `<span class="tag c">${n} live</span>` : ''}${it.proj && w.project === curProj() ? '<span class="tag cur">current</span>' : ''}</div>`; }).join('') || '<div class="empty">Nothing matches. Type a path such as ~/code/thing.</div>';
    $('lIcon').innerHTML = mi(MI.search, 15); $('lNote').innerHTML = npErrHtml();
    const mk = (L.items[L.i] || {}).np, make = mk === 'create' ? 'create' : mk === 'init' ? 'set up git' : '';
    $('lFoot').innerHTML = '<span class="kh"><kbd>↑</kbd><kbd>↓</kbd>choose</span>' + (mk === 'bad' ? '' : isProjMode ? '<span class="kh"><kbd>↵</kbd>open</span><span class="kh"><kbd>⌘↵</kbd>open terminal</span>' : make ? `<span class="kh"><kbd>↵</kbd>${make}, open terminal</span><span class="kh"><kbd>⌘↵</kbd>${make}, new agent session</span>` : L.harness === 'term' ? `<span class="kh"><kbd>↵</kbd>${make ? make + ', open terminal' : 'open terminal'}</span><span class="kh"><kbd>⌃↵</kbd>in background</span>` : (make ? `<span class="kh"><kbd>↵</kbd>${make}, open terminal</span><span class="kh"><kbd>⌘↵</kbd>${make}, new agent session</span>` : '<span class="kh"><kbd>↵</kbd>next</span><span class="kh"><kbd>⌘↵</kbd>open terminal</span>')) + '<span class="kh"><kbd>⇥</kbd>complete path</span><span class="kh end"><kbd>esc</kbd>close</span>';
  } else {
    const w = L.dir ? { name: L.dir.git ? 'main' : 'no git' } : WORKTREES.find(x => x.id === L.wt), p = L.dir ? { name: L.dir.path } : projOf(w);
    $('lQ').placeholder = L.newWt ? 'Prompt (required, it names the branch)' : 'Prompt, or leave empty for a blank session';
    const canWt = canNewWt(), br = slug($('lQ').value);
    if (!L.picked) L.harness = L.dir ? 'claude' : defHarness(w);
    $('lChips').innerHTML = `<span class="lproj">${mi(L.dir || noGit(w) ? MI.folder : MI.repo)}<span${L.dir ? ' class="mono"' : ''}>${esc(p.name)}</span></span><div class="seg"><button class="${L.newWt ? '' : 'on'}" data-lmode="here">${noGit(w) || (L.dir && !L.dir.git) ? 'folder · no worktrees' : w.main || L.dir ? 'main worktree' : `<span class="mono">${esc(w.name)}</span>`}</button>${canWt ? `<button class="${L.newWt ? 'on' : ''}" data-lmode="new">new worktree</button>` : ''}</div>
      ${L.newWt ? `<span class="lbr ${br ? '' : 'ph'}">${mi(MI.branch, 13)}<span class="${br ? 'mono' : ''}">${esc(br || 'branch from prompt')}</span></span>` : ''}<span class="lsp"></span>${harnSeg(w)}`;
    const lh = w && !L.dir && projOf(w).lastHarness;
    $('lNote').innerHTML = !L.picked && lh && lh !== L.harness && !harnOk(lh) ? `${mi(MI.warn, 13)}<span>${hname(lh)} was last used here, but ${harnWhy(lh)}, so this starts ${hname(L.harness)}. ${harnFix(lh)} to use ${hname(lh)}.</span>` : '';
    $('lIcon').innerHTML = mi(MI.chev, 15);
    $('lFoot').innerHTML = `<span class="kh"><kbd>↵</kbd>start and open</span><span class="kh"><kbd>⌃↵</kbd>start in background</span>${canWt ? '<span class="kh"><kbd>⇥</kbd>main / new worktree</span>' : ''}<span class="kh"><kbd>⇧⇥</kbd>agent</span><span class="kh end"><kbd>⌫</kbd>back</span>`;
  }
}
// The agent picker in the launcher: every harness named, so cycling with ⇧⇥ moves only the highlight. The default is
// what it starts on; its tooltip says why.
function harnSeg(w) {
  const def = L.dir ? 'claude' : defHarness(w), p = !L.dir && w && projOf(w), used = h => p && p.lastHarness === h;
  const b = h => { const off = !harnOk(h); return `<button class="${h === L.harness ? 'on' : ''} ${off ? 'off' : ''}" ${off ? '' : `data-lharn="${h}"`} title="${off ? esc(harnTip(h)) : hname(h) + (h === def ? (used(h) ? ` · last used in ${esc(p.name)}` : ' · the default') : '')}">${hbHtml(h)}<span>${hname(h)}</span></button>`; };
  return `<div class="lharn">${availHarnesses(L.harness).map(b).join('')}</div>`;
}
// A blank session's agent, from its form's buttons or ⇧⇥ in the composer; it becomes the project's default.
function setDraftHarness(s, h) {
  const ok = availHarnesses(s.harness).filter(x => harnOk(x));
  const next = h || ok[(ok.indexOf(s.harness) + 1) % Math.max(1, ok.length)] || s.harness;
  s.harness = projOf(wtOf(s)).lastHarness = next; s.model = DEFMODEL[next]; s.mode = S.modeDef[next] || 'default'; s.effort = s.speed = s.mcp = null; s.confirmedSpeeds = [];
  renderList(); renderMain();
}
const cycleHarn = () => {
  const ok = availHarnesses(L.harness).filter(h => harnOk(h));
  if (!ok.length) return;
  L.harness = ok[(ok.indexOf(L.harness) + 1) % ok.length]; L.picked = true;
};
function launch(bg) {
  const text = $('lQ').value.trim();
  const term = L.harness === 'term';
  const gone = L.dir && PROJECTS.find(p => p.path === L.dir.path && !p.profile && !p.temp);
  if (gone) { gone.profile = dirProfile(L.dir.path); L.wt = WORKTREES.find(w => w.project === gone.id && w.main).id; L.dir = null; }
  if (L.dir) { // a directory becomes a project when the first message is sent in it; until then it is temporary
    const pid = 'p' + Date.now(); PROJECTS.push({ id: pid, profile: dirProfile(L.dir.path), name: L.dir.path.split('/').pop(), path: L.dir.path, temp: true });
    WORKTREES.push({ id: pid + '-main', project: pid, name: L.dir.git ? 'main' : 'no git', main: true }); L.wt = pid + '-main'; L.dir = null;
  }
  let w = WORKTREES.find(x => x.id === L.wt);
  $('launch').classList.remove('on');
  if (L.newWt) { w = { id: 'n' + Date.now(), project: w.project, name: slug(text) || 'untitled' }; WORKTREES.push(w); }
  const pf = projOf(w).profile;
  if (pf !== S.profile) { if (bg) toast(`Opened in ${PROFILES[pf].label}`, `${projOf(w).name} › ${w.name}`); else setProfile(pf); }
  if (term) return openTerm(w, bg);
  projOf(w).lastHarness = L.harness; if (text) projOf(w).temp = false;
  if (!text && !L.newWt) return newAdhoc(w.id);
  const id = Math.random().toString(16).slice(2, 10);
  const s = sess({ id, wt: w.id, harness: L.harness, model: DEFMODEL[L.harness], title: text.slice(0, 60) || 'New session', state: 'idle', ago: 0, msgs: [] });
  SESSIONS.push(s);
  if (L.newWt) { if (text) s.queue.push({ user: text }); startSetup(s); }
  else if (text) { s.msgs.push({ user: text }); reply(s, "I'll start by reading the relevant code and recent commits, then come back with a short plan before changing anything.\n\n- Locating the files this touches\n- Checking how similar changes were made before\n- Running the existing tests to get a baseline\n\nThe baseline is green, so I'm starting on the change."); }
  if (bg) { toast('Started in the background', `${projOf(w).name} › ${w.name}`); return render(); }
  S.q = $('q').value = ''; select(id); $('input').focus();
}
// the agent runs its tool steps one after another, then streams its answer
// A turn's clock counts the agent's work, not the time it waited on you: answering an approval or a question in the
// same turn picks the clock up where it paused (`work`, in ms), and a new prompt starts it from zero.
function reply(s, text, steps = []) {
  const cont = s.state === 'approval' && s.work != null && lastMsg(s).user === undefined;
  s.pending = text; s.steps = steps.map(x => ({ ...x })); s.state = 'running'; s.ago = 0; s.t0 = Date.now() - (cont ? s.work : 0); s.work = s.waitT0 = s.endAt = null; s.stopping = null; s.esc = false; s.end = null;
  // an agent with no process starts again first; the conversation comes from its recorded runs
  if (s.off) { s.off = null; s.starting = true; setTimeout(() => { s.starting = false; if (current() === s) renderMain(true); }, 1600); }
}
// a steer is read the next time the agent is between steps
const readSteer = s => s.msgs.forEach(m => { if (m.steer && !m.read) m.read = true; });
const genericSteps = () => [{ tool: 'Bash', arg: 'git status --short', ms: 900, exit: 0, out: ' M src/lib.rs', think: 'Re-reading what changed earlier in this session' }, { tool: 'Bash', arg: 'git diff --stat', ms: 1400, exit: 0, out: ' src/lib.rs | 12 ++++++++----\n 1 file changed, 8 insertions(+), 4 deletions(-)' }, { tool: 'Bash', arg: 'cargo check --all-targets', ms: 7000, exit: 0, out: BUILDLOG, think: 'Checking the workspace still builds' }];
const FOLLOW = "Understood. I'll pick this up from the current state of the worktree.\n\n- Re-reading the files touched earlier in this session\n- Applying the change\n- Running the relevant tests before reporting back";
function closeTurn(s) { const u = [...s.msgs].reverse().find(m => m.user !== undefined), ms = s.state === 'approval' && s.work != null ? s.work : s.t0 ? Date.now() - s.t0 : null; if (u && !u.secs && ms != null) u.secs = ms / 1000; }
function finishTurn(s, vis) {
  closeTurn(s); readSteer(s); s.state = 'idle';
  if (s.auto) autoTurnEnd(s);
  if (s.nextModel) { s.model = s.nextModel; s.nextModel = null; s.msgs.push({ note: `Model changed to ${mname(s.harness, s.model)}` }); }
  modesTurnEnd(s); s.t0 = null; s.endAt = Date.now(); s.stopping = null; s.esc = false;
  if (s.queue.length && !s.qpaused) { s.msgs.push(s.queue.shift()); reply(s, FOLLOW, genericSteps()); }
  else s.done = !vis;
  renderList(); renderChrome(); if (vis) renderMain();
}
function stop(s = current()) {
  if (!s || !inTurn(s) || s.stopping) return;
  if (s.state === 'approval') { const m = s.msgs.pop(); if (m.approval) s.msgs.push({ receipt: 'denied', cmd: m.cmd }); if (m.nativeId) return nativeDecision(s, m, false); return finishStop(s); }
  if (s.harness === 'agy') return cancelAgy(s);
  if (s.harness === 'pi') return finishStop(s);
  s.stopping = Date.now(); renderChrome(); renderMain();
}
// agy's cancel lands at once: the running command is killed and fails, then the turn ends
function cancelAgy(s) {
  const st = s.steps[0];
  if (st && st.t0) s.msgs.push({ tool: st.tool, arg: st.arg, exit: -1, cancelled: true, ms: Date.now() - st.t0, out: st.tool === 'Bash' ? 'Command was terminated by signal or canceled.\n\nNo output from the command.' : 'Canceled before it finished.' });
  finishStop(s); render();
}
function finishStop(s) { s.pending = ''; s.steps = []; s.msgs.push({ note: 'Interrupted' }); if (s.queue.length) s.qpaused = true; s.end = 'stopped'; finishTurn(s, current() === s); }
function completeStep(s) {
  const st = s.steps.shift();
  s.msgs.push({ tool: st.tool, arg: st.arg, res: st.res, exit: st.exit, ms: st.ms, out: st.out || '' });
  if (st.todo) { s.msgs.push({ todo: st.todo }); for (const [t, x] of st.todo) x === 'now' ? stepT0(s, t, true) : x === 'done' && stepDur(s, t); }
  s.ctx += 1800; readSteer(s);
  // the harness compacts near the limit; the transcript marks where and by how much
  if (s.ctx > CTXMAX[s.harness] * .92) { s.msgs.push({ compact: [s.ctx, 38000] }); s.ctx = 38000; }
}
function answer(s, text) {
  const m = s.msgs.pop();
  s.msgs.push({ answered: m.ask, a: text, opts: m.opts }); S.qpick = null;
  reply(s, "Understood, going with that.\n\n1. Add `GET /v1/usage/export` reusing `UsageFilter` and the keyset query.\n2. Implement delivery as chosen, with the row-count estimate taken from the existing index statistics.\n3. Cover it with an endpoint test using a 10k-row fixture.\n\nStarting with the handler.", [{ tool: 'Read', arg: 'crates/billing/src/api/router.rs', res: '88 lines', ms: 1200, out: '…', think: 'Finding where the usage routes are registered' }]);
  render();
}
// A question form holds several questions; each is one choice, any number of choices, or text of your own. Answers
// stay editable until the form is submitted.
const fAns = (m, k) => (m.fa[k] = m.fa[k] || { pick: [], other: '' });
const fDone = (m, k) => { const a = m.fa[k]; return !!a && (a.pick.length > 0 || !!a.other); };
const fText = (m, k) => { const a = m.fa[k], q = m.form[k]; return [...a.pick.map(j => q.opts[j].l), ...(a.other ? [a.other] : [])].join(', '); };
const formSummary = m => m.form.length === 1 ? esc(m.form[0].q) : `${m.form.length} questions · ${esc(m.form[0].q)}`;
const formPlaceholder = m => `Type your own answer to question ${m.fi + 1}`;
function formHtml(m) {
  const n = m.form.length, all = m.form.every((_, k) => fDone(m, k)), q = m.form[m.fi], a = fAns(m, m.fi);
  const opt = (o, j) => `<button class="opt ${a.pick.includes(j) ? 'on' : ''}" data-fopt="${j}"><kbd>${j + 1}</kbd>${q.multi ? `<span class="box">${a.pick.includes(j) ? mi(MI.check, 10) : ''}</span>` : ''}<div><div class="ol">${esc(o.l)}</div>${o.d ? `<div class="od">${esc(o.d)}</div>` : ''}</div></button>`;
  const other = `<button class="opt other ${a.other ? 'on' : ''}" data-act="fother"><kbd>${q.opts.length + 1}</kbd><div class="ol">${a.other ? esc(a.other) : 'Something else'}<span class="oh">${a.other ? 'your own answer' : 'type it in the composer'}</span></div></button>`;
  const open = `<div class="qs on">${n > 1 ? `<div class="qq"><span class="qn">${m.fi + 1}</span><span>${esc(q.q)}${q.multi ? '<span class="qm">Pick any</span>' : ''}</span></div>` : q.multi ? '<div class="qq"><span class="qm">Pick any</span></div>' : ''}<div class="opts">${q.opts.map(opt).join('')}${other}</div></div>`;
  const line = (x, k) => k === m.fi ? open : fDone(m, k) ? `<div class="qs done" data-fgo="${k}" title="Change this answer">${mi(MI.check, 12)}<span class="qt">${esc(x.q)}</span><span class="qa">${esc(fText(m, k))}</span></div>` : `<div class="qs later" data-fgo="${k}"><span class="qn">${k + 1}</span><span class="qt">${esc(x.q)}</span></div>`;
  const keys = `Press<kbd>1</kbd>–<kbd>${q.opts.length + 1}</kbd>to ${q.multi ? 'toggle' : 'pick'}${n > 1 || q.multi ? `,<kbd>↵</kbd>${all ? 'to submit' : 'for the next question'}` : ''}, or type your own answer below`;
  return `<div class="appr k-ask qf"><div class="q"><span class="st approval"></span>${n === 1 ? esc(q.q) : `The agent has ${n} questions`}<span class="fcount">${m.form.filter((_, k) => fDone(m, k)).length} of ${n} answered</span></div>${m.form.map(line).join('')}
    <div class="foot"><div class="alt">${keys}</div>${n > 1 || q.multi ? `<div class="btns"><button class="btn pri" data-act="fsubmit" ${all ? '' : 'disabled'}>Submit answers<kbd>↵</kbd></button><span class="sp"></span><button class="btn" data-reject="1">Deny</button></div>` : ''}</div></div>`;
}
// the next question still open after this one, wrapping round; -1 when every question has an answer
const fNextOpen = m => { for (let d = 1; d <= m.form.length; d++) { const k = (m.fi + d) % m.form.length; if (!fDone(m, k)) return k; } return -1; };
function formPick(s, j) {
  const m = lastMsg(s), q = m.form[m.fi], a = fAns(m, m.fi);
  if (q.multi) { a.pick = a.pick.includes(j) ? a.pick.filter(x => x !== j) : [...a.pick, j].sort(); return renderMain(true); }
  a.pick = [j]; a.other = '';
  renderMain(true);
  // a single choice moves on; a lone single-choice question is answered outright, as a question card is
  setTimeout(() => { if (lastMsg(s) !== m) return; if (m.form.length === 1) return formSubmit(s); const k = fNextOpen(m); if (k >= 0) { m.fi = k; renderMain(true); } }, 180);
}
function formNext(s) {
  const m = lastMsg(s), k = fNextOpen(m);
  if (k < 0) return formSubmit(s);
  if (fDone(m, m.fi) || m.form[m.fi].multi) { m.fi = k; renderMain(true); }
}
function formOther(s, v) {
  const m = lastMsg(s), q = m.form[m.fi], a = fAns(m, m.fi);
  if (!v) return formNext(s);
  a.other = v; if (!q.multi) a.pick = [];
  if (m.form.length === 1 && !q.multi) return formSubmit(s);
  const k = fNextOpen(m); if (k >= 0) m.fi = k;
  renderMain(true);
}
function formSubmit(s) {
  const m = lastMsg(s);
  if (!m.form.every((_, k) => fDone(m, k))) return;
  s.msgs.pop(); m.form.forEach((q, k) => s.msgs.push({ answered: q.q, a: fText(m, k), opts: q.opts }));
  reply(s, m.reply || "Thanks, that settles it. Going ahead with those choices.", m.then || []);
  render();
}
function send(steer) {
  if (S.offline) return toast('Daemon disconnected', 'Sending waits until it reconnects');
  const s = current(), v = $('input').value.trim();
  if (!s || (!v && !hasAttachments()) || wtOf(s).deleted) return;
  if (!harnOk(s.harness, profOf(s))) return toast(`${hname(s.harness)} is unavailable`, harnTip(s.harness, profOf(s)));
  const own = composerCommand(s, v);
  if (own?.hint || s.stopping) return;
  if (s.draft) s.mode ||= modeOf(s);
  if (locUnsent(s) && locNew(s)) {
    const attachments = S.attachments, paste = S.paste;
    locStart(s, v);
    if (!s.draft && s.setup && s.queue[0]) {
      Object.assign(s.queue[0], { attachments, paste }); S.attachments = []; renderMain();
    }
    return;
  }
  projOf(wtOf(s)).temp = false;
  const um = { user: v }, m = lastMsg(s);
  if (S.attachments.length) um.attachments = S.attachments;
  S.attachments = [];
  if (S.paste) um.paste = S.paste;
  S.paste = null; S.hidx = -1; $('input').value = ''; S.drafts[s.id] = ''; document.body.classList.remove('composing', 'cmdheld');
  if (own?.kind === 'side') { btwAsk(s, v.replace(/^\/(btw|side)\s+/, '')); renderComposer(); return; }
  if (own?.kind === 'goal') {
    if (own.arg === 'clear') s.goal = null;
    else if (['pause', 'resume'].includes(own.arg)) s.goal.paused = own.arg === 'pause';
    else s.goal = { text: own.arg };
    return renderComposer();
  }
  S.detached = S.toNew = false;
  if (own?.kind === 'compact') {
    const before = s.ctx; s.ctx = Math.round(before * .3);
    s.msgs.push({ compact: [before, s.ctx] }); return renderMain();
  }
  if (!inTurn(s) && !um.attachments && !um.paste && (['claude', 'codex'].includes(s.harness) && /^\/(clear|new)$/.test(v) || s.harness === 'claude' && v === '/reset')) {
    s.ctx = 0; s.msgs.push({ note: 'Conversation cleared' }); return renderMain();
  }
  if (s.setup) { // every prompt, the first too, waits in the queue until setup ends
    if (!s.queue.length && s.title === 'New session') s.title = v.slice(0, 60);
    s.queue.push(um);
    return render();
  }
  if (m.ask) return answer(s, v);
  if (m.form) return formOther(s, v);
  skipInline(s);
  if (m.approval) { s.queue.push(um); return renderMain(); } // the request stays open; the message runs after the turn
  if (busy(s)) {
    if (steer) { closeTurn(s); s.msgs.push({ ...um, steer: true, read: false }); s.t0 = s.steerAt = Date.now(); }
    else s.queue.push(um);
    return renderMain();
  }
  if (s.draft) { s.draft = false; s.title = v.slice(0, 60) || um.attachments?.[0]?.name || 'Pasted text'; }
  if (!live(s) || s.off) s.msgs.push(restartNote(s));
  s.msgs.push(um); reply(s, FOLLOW, genericSteps());
  render();
}
// An agent is on screen when its live chat, or its preview, is in a visible pane; that, not being selected, is what
// marks its news as seen. Answering an approval or a question needs the live chat itself in view.
const onScreen = s => !$('recon').classList.contains('on') && (current() === s ? PV.vis.includes('chat') : PV.vis.includes('a:' + s.id));
const chatInView = s => s && current() === s && PV.vis.includes('chat') && !$('recon').classList.contains('on');
function notInView(s) {
  const i = chatWin(winsOf(wtOf(s)), s.id);
  toast('Not on screen', `“${s.title}” is waiting${i >= 0 ? ` in window ${i + 1}` : ''}. Switch to it to answer.`);
}
function decide(allow, s = current()) {
  if (!s || s.state !== 'approval' || !lastMsg(s).approval) return;
  if (!chatInView(s)) return notInView(s);
  if (S.offline) return toast('Daemon disconnected', 'Approving waits until it reconnects');
  const m = s.msgs.pop();
  s.msgs.push({ receipt: allow ? 'allowed' : 'denied', cmd: m.cmd, feedback: !allow && m.feedback?.trim() });
  if (m.nativeId) return nativeDecision(s, m, allow);
  if (!allow && m.feedback?.trim()) { reply(s, "I’ll leave that command out and follow your feedback."); return render(); }
  if (m.plan || m.mcp || m.secret) {
    const result = m.plan ? 'I’ll start with the invoice query.' : m.mcp ? 'There are two open export issues.' : 'The simulated staging check passed.';
    reply(s, allow ? result : 'I’ll stop here.'); return render();
  }
  if (m.then) { allow ? reply(s, m.then.allow, [{ tool: 'Bash', arg: m.cmd, ms: 1200, exit: 0, out: '' }]) : reply(s, m.then.deny); return render(); }
  if (allow) reply(s, "All 15 tests pass, including the new property test.\n\n## Summary\n\n- `allocate` now uses largest-remainder allocation, so shares always sum to the total.\n- The public signature is unchanged.\n- CI on #482 was failing on the old snapshot for the 3-way split; the snapshot is updated in this change.",
    [{ tool: 'Bash', arg: m.cmd, ms: 2600, exit: 0, out: 'running 15 tests\n...............\ntest result: ok. 15 passed; 0 failed; finished in 2.31s', think: 'Running the invoice tests, including the new property test', todo: s.id === '7f3a9c21' ? ROUND_TODO(['done', 'done', 'done', 'done']) : null }]);
  else if (!caps(s).denyMsg) { closeTurn(s); s.state = 'idle'; s.ago = 0; s.work = s.waitT0 = null; s.endAt = Date.now(); }
  else reply(s, "I won't run the tests. The change is in place but unverified; you can run `cargo test -p billing invoice::` yourself.");
  render();
}
// Recall starts on the first row and returns to the saved draft on the last.
function histStep(e) {
  const el = $('input'), up = e.key === 'ArrowUp';
  if (el.selectionStart !== el.selectionEnd || e.shiftKey || hasAttachments()) return;
  if (up ? el.value.slice(0, el.selectionStart).includes('\n') : S.hidx < 0 || el.value.slice(el.selectionEnd).includes('\n')) return;
  if (S.hidx < 0) S.recallDraft = el.value;
  const s = current(), mine = m => m.user && !m.src, own = s ? s.msgs.filter(mine).map(m => m.user).reverse() : [];
  const list = [...new Set([...own, ...profSessions().filter(x => x !== s && wtOf(x)?.project === wtOf(s)?.project).sort(byRecency).flatMap(x => x.msgs.filter(mine).map(m => m.user).reverse())])];
  const j = S.hidx + (up ? 1 : -1);
  if (j >= list.length) return;
  e.preventDefault(); S.hidx = j; el.value = j < 0 ? S.recallDraft : list[j];
  if (up) el.setSelectionRange(0, 0);
  composing(); renderComposer();
}
// Removing a project only stops chasm listing it, with its worktrees and history; nothing on disk changes, and
// opening its directory again brings it back.
// Moving a project changes the accounts its next agents, shells and automations use. Its sessions so far ran under the
// old profile's accounts, and their transcripts are in its directories, so they stay listed there.
function moveProject(p, k) {
  const from = p.profile, ws = WORKTREES.filter(w => w.project === p.id), ss = SESSIONS.filter(s => ws.includes(wtOf(s)) && !s.draft && !s.profile);
  ss.forEach(s => { s.profile = from; });
  p.profile = k;
  if (S.proj[from] === p.id) S.proj[from] = (PROJECTS.find(x => x.profile === from) || {}).id;
  const sel = S.sel[from], sw = sel && (sel.startsWith('wt:') ? wtSel(sel) : wtOf(SESSIONS.find(x => x.id === sel)));
  if (sw && sw.project === p.id) S.sel[from] = null;
  setProfile(k); S.proj[k] = p.id; S.fopen[p.id] = true; render();
  toast(`Moved ${p.name} to ${PROFILES[k].label}`, ss.length ? `Its ${ss.length} earlier session${ss.length === 1 ? '' : 's'} stay in ${PROFILES[from].label}, which they ran under` : `Its next agents and shells use ${PROFILES[k].label}'s accounts`);
}
// Closing a project archives its agents that can be archived and closes its windows and terminals. Agents working or
// waiting on you are kept, with the windows showing them, so nothing that needs you is lost.
function closingOf(p) {
  const ws = WORKTREES.filter(w => w.project === p.id && !w.deleted), ag = SESSIONS.filter(x => live(x) && !x.draft && ws.includes(wtOf(x)));
  const working = ag.filter(x => busy(x) || x.setup), waiting = ag.filter(x => !working.includes(x) && needsYou(x) && x.state !== 'done');
  const kept = [...working, ...waiting], archive = ag.filter(x => !kept.includes(x));
  const wins = ws.flatMap(w => fitChat(w).list.filter(L => !chatLeaves(L.root).some(n => kept.some(x => x.id === n.sid))).map(L => [w, L]));
  const terms = wins.reduce((n, [, L]) => n + leavesOf(L.root).filter(id => TERMS[id]).length, 0);
  return { ws, archive, wins, terms, working: working.length, waiting: waiting.length };
}
function closeSummary(c) {
  const n = (k, one) => k ? `${k} ${one}${k === 1 ? '' : 's'}` : '';
  return [n(c.archive.length, 'agent'), n(c.terms, 'terminal')].filter(Boolean).join(', ');
}
function closeProject(p) {
  const c = closingOf(p);
  c.archive.forEach(x => { x.state = 'closed'; x.done = false; x.snooze = null; x.archived = Date.now(); x.bg = null; });
  for (const [w, L] of c.wins) {
    const W = winsOf(w); leavesOf(L.root).forEach(id => delete TERMS[id]);
    W.list.splice(W.list.indexOf(L), 1); W.cur = Math.min(W.cur, Math.max(0, W.list.length - 1));
  }
  const a = k => k === 1 ? '1 agent' : `${k} agents`;
  if (c.working || c.waiting) toast(`${p.name}: kept ${c.working && c.waiting ? `${a(c.working)} working and ${c.waiting} waiting on you` : c.working ? `${a(c.working)} working` : `${a(c.waiting)} waiting on you`}`, '');
  const cur = current(); if (cur && !live(cur)) S.sel[S.profile] = null;
  pruneTemp(); render();
}
function removeProject(p) {
  const k = p.profile; p.profile = null;
  if (S.proj[k] === p.id) S.proj[k] = (PROJECTS.find(x => x.id === S.prevProj && x.profile === k) || PROJECTS.find(x => x.profile === k)).id;
  const sel = S.sel[k], sw = sel && (sel.startsWith('wt:') ? wtSel(sel) : wtOf(SESSIONS.find(x => x.id === sel)));
  if (sw && sw.project === p.id) S.sel[k] = null;
  offerUndo(`Removed ${p.name} from chasm`, () => { p.profile = k; });
  render();
}
function dropWt(id) {
  const w = WORKTREES.find(x => x.id === id);
  SESSIONS.filter(s => s.wt === id).forEach(s => { s.state = 'closed'; s.pending = ''; s.steps = []; s.bg = null; });
  termsOf(w).forEach(t => delete TERMS[t.id]); delete WINS[id];
  w.deleted = true;
}
function removeWt(id, br) {
  const w = WORKTREES.find(x => x.id === id);
  const kept = keptOf(w); dropWt(id); w.rm = { why: 'manual', at: Date.now(), kept, br };
  toast(`Removed ${w.name}${br ? ' and its branch' : ''}`, 'Its sessions stay in History; Recently removed in the project menu restores it'); render();
  const rr = S.cl && S.cl.run && S.cl.run.rows[id]; if (rr) Object.assign(rr, { st: 'done', msg: 'Removed from its own sheet' });
  if (S.cl && S.cl.on) renderClean();
}
// After a reboot every process has ended. Windows, splits and their directories come back from the daemon's saved
// state: each shell is a closed pane that ↵ reopens in the same directory, and agents are idle and resumable.
function reboot() {
  $('recon').classList.add('on'); $('reconText').textContent = 'Starting the daemon after a reboot…';
  for (const t of Object.values(TERMS)) {
    t.run = null; t.input = ''; t.cur = 0; t.dead = true;
    termPrint(t, tc('y', `— The shell failed: the host restarted ↵ opens a new one in ${t.dir.length ? t.dir[t.dir.length - 1] : projOf(termWt(t)).name} —`)); termInput(t);
  }
  if (POP) popHide();
  STRAY.length = 0;
  for (const x of SESSIONS.filter(x => live(x) && !x.draft)) {
    // an agent already stopped keeps its first reason, and notes the restart
    if (x.off) x.off.reboot = true; else x.off = { why: 'reboot' };
    x.bg = null; x.kids = [];
    const was = x.state; if (!busy(x) && was !== 'approval') continue;
    closeTurn(x); x.pending = ''; x.steps = []; x.stopping = null; x.t0 = null; x.state = 'idle'; x.done = false; x.end = null;
    if (was === 'approval') x.msgs.pop();
    x.msgs.push({ note: 'Run lost when the machine restarted' }); if (x.queue.length) x.qpaused = 'reboot';
  }
  setTimeout(() => { $('recon').classList.remove('on'); render(); const L = curLayout(); if (L) paneFocus(L.focus); toast('Restored after reboot', 'Windows are back; shells reopen with ↵, agents resume when you send'); }, 1400);
}
function restart() {
  $('recon').classList.add('on'); $('reconText').textContent = 'UI restarted. Reconnecting to daemon…';
  setTimeout(() => { $('reconText').textContent = `Replaying buffered events from ${SESSIONS.filter(live).length} live sessions…`; }, 700);
  setTimeout(() => { $('recon').classList.remove('on'); render(); }, 1500);
}
