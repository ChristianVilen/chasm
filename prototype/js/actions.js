// ---------- actions ----------
let toastT;
function toast(title, body) {
  $('toast').innerHTML = `<div class="tt">${esc(title)}</div><div class="mono tb">${esc(body)}</div>`;
  $('toast').classList.add('on'); clearTimeout(toastT); toastT = setTimeout(() => $('toast').classList.remove('on'), 3600);
}
function envPrefix() { const e = PROFILES[S.profile].env; return `CLAUDE_CONFIG_DIR=${e.CLAUDE_CONFIG_DIR} `; }
function pathOf(w) { const p = projOf(w); return w.main ? p.path : `${p.path}__worktrees/${w.name}`; }
// composer text belongs to its session: it is kept when you switch away and comes back with the session
function saveDraft() { const cur = current(); if (cur) S.drafts[cur.id] = $('input').value; }
function loadDraft() { const cur = current(); $('input').value = cur ? S.drafts[cur.id] || '' : ''; S.hidx = -1; }
// a new session keeps its pane and sidebar line when you leave it, empty or not, until you close it
function select(id) {
  // a session from another profile, found with "All profiles", opens in its own profile
  { const o = SESSIONS.find(s => s.id === id); if (o && profOf(o) !== S.profile) setProfile(profOf(o)); }
  const prev = current(), nx = SESSIONS.find(s => s.id === id);
  const cp = PROJECTS.find(p => p.id === curProj()); if (cp && !cp.temp) S.prevProj = cp.id;
  saveDraft(); hidePeek(); closeMenu();
  if (prev && prev !== nx) { prev.seen = prev.msgs.length; prev.newAt = null; }
  if (nx && nx.hidden) nx.hidden = false;
  if (nx && nx !== prev) { nx.newAt = nx.seen !== undefined && nx.seen < nx.msgs.length ? nx.seen : null; S.toNew = nx.newAt !== null; S.rewind = null; S.qpick = null; S.detached = false; S.sub = null; S.stashOpen = false; S.bgOpen = false; if (S.find) closeFind(true); }
  $('pick').classList.remove('on'); S.sel[S.profile] = id;
  if (nx) { const w = wtOf(nx), W = fitChat(w), i = chatWin(W, nx.id); if (i >= 0) setWin(W, i); } const ss = SESSIONS.find(s => s.id === id); if (ss) { ss.done = false; if (live(ss)) S.hist = false; const pid = wtOf(ss).project; if (projOf(wtOf(ss)).profile === S.profile) { S.proj[S.profile] = pid; S.lastSel[pid] = id; S.fopen[pid] = true; } } else if (wtSel(id)) { const pid = wtSel(id).project; S.hist = false; S.proj[S.profile] = pid; S.fopen[pid] = true; } loadDraft(); renderChrome(); renderList(); renderMain(); }
function newAdhoc(wtId) {
  const cur = current();
  let w = WORKTREES.find(x => x.id === wtId) || (cur && wtOf(cur));
  if (ws() && !wtId && (!w || w.project !== curProj())) w = WORKTREES.find(x => x.project === curProj() && x.main);
  // a session that ran under this profile in another profile's project doesn't take new agents there
  if (w && projOf(w).profile !== S.profile) w = WORKTREES.find(x => x.project === curProj() && x.main);
  if (!w || w.deleted) { const pid = w ? w.project : PROJECTS.find(p => p.profile === S.profile).id; w = WORKTREES.find(x => x.project === pid && x.main); }
  const h = defHarness(w), id = Math.random().toString(16).slice(2, 10);
  projOf(w).temp = false;
  SESSIONS.push(sess({ id, wt: w.id, harness: h, model: DEFMODEL[h], title: 'New session', state: 'idle', ago: 0, msgs: [], draft: true }));
  S.q = $('q').value = ''; select(id); renderChrome(); $('input').focus();
}
