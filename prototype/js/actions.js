// ---------- actions ----------
let _toastSeq = 0;
function _toastDur(opts) {
  if (opts && typeof opts.duration === 'number') return opts.duration;
  return opts && opts.onAction ? 8000 : 5000;
}
function _clearToastTimer(item) {
  if (item.timer) { clearTimeout(item.timer); item.timer = null; }
}
function _startToastTimer(item) {
  _clearToastTimer(item);
  if (item.paused || !item.dur) return;
  item.startedAt = Date.now();
  item.timer = setTimeout(() => dismissToast(item.key), item.remaining);
}
function _pauseToast(key) {
  const item = S.toasts.find(t => t.key === key); if (!item || item.paused) return;
  item.paused = true;
  if (item.startedAt) item.remaining = Math.max(400, item.remaining - (Date.now() - item.startedAt));
  _clearToastTimer(item);
}
function _resumeToast(key) {
  const item = S.toasts.find(t => t.key === key); if (!item || !item.paused) return;
  item.paused = false;
  _startToastTimer(item);
}
function dismissToast(key) {
  const i = S.toasts.findIndex(t => t.key === key); if (i < 0) return;
  _clearToastTimer(S.toasts[i]);
  S.toasts.splice(i, 1);
  renderToasts();
}
function triggerToastAction(key) {
  const item = S.toasts.find(t => t.key === key); if (!item) return;
  const fn = item.onAction;
  dismissToast(key);
  if (typeof fn === 'function') fn();
}
function undoLatestToast() {
  for (let i = S.toasts.length - 1; i >= 0; i--) {
    const t = S.toasts[i];
    if (t.undo && typeof t.onAction === 'function') { triggerToastAction(t.key); return true; }
  }
  return false;
}
function renderToasts() {
  const el = $('toasts');
  if (!el) return;
  el.innerHTML = S.toasts.map(t => {
    const body = t.body ? `<span class="tb">${esc(t.body)}</span>` : '';
    const act = t.actionLabel && t.onAction ? `<button class="tact" data-toast-act="${esc(t.key)}">${esc(t.actionLabel)}</button>` : '';
    return `<div class="toast-item" data-toast-key="${esc(t.key)}" role="status"><span class="tt">${esc(t.title)}</span>${body}${act}<button class="tx" data-toast-x="${esc(t.key)}" title="Dismiss" aria-label="Dismiss">×</button></div>`;
  }).join('');
}
function toast(title, body, opts = {}) {
  const o = opts || {};
  const dur = _toastDur(o);
  const actionLabel = o.actionLabel || (o.undo ? 'Undo' : '');
  const existing = o.id ? S.toasts.find(t => t.id === o.id) : null;
  if (existing) {
    existing.title = title;
    existing.body = body || '';
    existing.actionLabel = actionLabel;
    existing.onAction = o.onAction || null;
    existing.undo = !!o.undo;
    existing.dur = dur;
    existing.remaining = dur;
    if (!existing.paused) _startToastTimer(existing);
    renderToasts();
    return existing.key;
  }
  const key = o.id || ('t' + (++_toastSeq));
  const item = { key, id: o.id || null, title, body: body || '', actionLabel, onAction: o.onAction || null, undo: !!o.undo, dur, remaining: dur, paused: false, timer: null, startedAt: 0 };
  S.toasts.push(item);
  while (S.toasts.length > 3) {
    const dropped = S.toasts.shift();
    _clearToastTimer(dropped);
  }
  _startToastTimer(item);
  renderToasts();
  return key;
}
document.addEventListener('click', e => {
  const a = e.target.closest('[data-toast-act]'); if (a) return triggerToastAction(a.dataset.toastAct);
  const x = e.target.closest('[data-toast-x]'); if (x) return dismissToast(x.dataset.toastX);
});
document.addEventListener('mouseover', e => {
  const el = e.target.closest('[data-toast-key]'); if (el) _pauseToast(el.dataset.toastKey);
});
document.addEventListener('mouseout', e => {
  const el = e.target.closest('[data-toast-key]');
  if (el && !el.contains(e.relatedTarget)) _resumeToast(el.dataset.toastKey);
});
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
  if (nx && nx !== prev) { nx.newAt = nx.seen !== undefined && nx.seen < nx.msgs.length ? nx.seen : null; S.toNew = nx.newAt !== null; S.rewind = null; S.qpick = null; S.detached = false;  S.stashOpen = false; S.bgOpen = false; if (S.find) closeFind(true); }
  $('pick').classList.remove('on'); S.sel[S.profile] = id;
  if (nx) { const w = wtOf(nx), W = fitChat(w), i = chatWin(W, nx.id); if (i >= 0) setWin(W, i); } const ss = SESSIONS.find(s => s.id === id); if (ss) { ss.done = false; hiHide(); const pid = wtOf(ss).project; if (projOf(wtOf(ss)).profile === S.profile) { S.proj[S.profile] = pid; S.lastSel[pid] = id; S.fopen[pid] = true; } } else if (wtSel(id)) { const pid = wtSel(id).project; hiHide(); S.proj[S.profile] = pid; S.fopen[pid] = true; } loadDraft(); renderChrome(); renderList(); renderMain(); }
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
