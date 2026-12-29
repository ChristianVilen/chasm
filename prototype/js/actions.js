// ---------- actions & toasts ----------
// Toasts match crates/chasm-app/src/toast.rs:
// - 7px rounded card, 30px height (or 2-line wrapped note), 120ms quad ease-out in/out
// - stack-wide hover pause (5s / 8s with action), max 3 visible
let _toastSeq = 0;
let _toastsHeld = false;
const TOAST_FADE_MS = 120;

function _toastDur(opts) {
  if (opts && typeof opts.duration === 'number') return opts.duration;
  return opts && opts.onAction ? 8000 : 5000;
}
function _clearToastTimer(item) {
  if (item.timer) { clearTimeout(item.timer); item.timer = null; }
}
function _startToastTimer(item) {
  _clearToastTimer(item);
  if (_toastsHeld || item.leaving || !item.dur) return;
  item.startedAt = Date.now();
  item.timer = setTimeout(() => dismissToast(item.key), item.remaining);
}
function _holdToasts(held) {
  if (held === _toastsHeld) return;
  _toastsHeld = held;
  const now = Date.now();
  for (const item of S.toasts) {
    if (item.leaving) continue;
    if (held) {
      if (item.startedAt) item.remaining = Math.max(400, item.remaining - (now - item.startedAt));
      _clearToastTimer(item);
    } else {
      _startToastTimer(item);
    }
  }
}
function dismissToast(key) {
  const item = S.toasts.find(t => t.key === key);
  if (!item || item.leaving) return;
  item.leaving = true;
  _clearToastTimer(item);
  const el = $('toasts')?.querySelector(`[data-toast-key="${CSS.escape(key)}"]`);
  if (el) el.classList.add('leaving');
  const finish = () => {
    const i = S.toasts.findIndex(t => t.key === key);
    if (i >= 0) S.toasts.splice(i, 1);
    if (!S.toasts.length) _toastsHeld = false;
    renderToasts();
  };
  if (window.ChasmMotion && window.ChasmMotion.reducedMotion()) finish();
  else setTimeout(finish, TOAST_FADE_MS);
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
    if (!t.leaving && t.undo && typeof t.onAction === 'function') { triggerToastAction(t.key); return true; }
  }
  return false;
}
function renderToasts() {
  const el = $('toasts');
  if (!el) return;
  const closeSvg = '<svg viewBox="0 0 16 16" width="11" height="11" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"><path d="M4 4l8 8M12 4l-8 8"/></svg>';
  el.innerHTML = S.toasts.map(t => {
    let text = String(t.title || '');
    let note = String(t.body || '');
    if (!note && text.includes('\n')) {
      const idx = text.indexOf('\n');
      note = text.slice(idx + 1);
      text = text.slice(0, idx);
    }
    const act = t.actionLabel && t.onAction ? `<button class="tact" data-toast-act="${esc(t.key)}">${esc(t.actionLabel)}</button>` : '';
    return `<div class="toast-item${note ? ' has-note' : ''}${t.entering ? ' entering' : ''}${t.leaving ? ' leaving' : ''}" data-toast-key="${esc(t.key)}" role="status">`
      + `<div class="tcopy"><div class="tt">${esc(text)}</div>${note ? `<div class="tb">${esc(note)}</div>` : ''}</div>`
      + `${act}<button class="tx" data-toast-x="${esc(t.key)}" title="Dismiss" aria-label="Dismiss">${closeSvg}</button></div>`;
  }).join('');
}
function toast(title, body, opts = {}) {
  const o = opts || {};
  const dur = _toastDur(o);
  const actionLabel = o.actionLabel || (o.undo ? 'Undo' : '');
  const existing = o.id ? S.toasts.find(t => t.id === o.id && !t.leaving) : null;
  if (existing) {
    existing.title = title;
    existing.body = body || '';
    existing.actionLabel = actionLabel;
    existing.onAction = o.onAction || null;
    existing.undo = !!o.undo;
    existing.dur = dur;
    existing.remaining = dur;
    if (!_toastsHeld) _startToastTimer(existing);
    renderToasts();
    return existing.key;
  }
  const key = o.id || ('t' + (++_toastSeq));
  const item = { key, id: o.id || null, title, body: body || '', actionLabel, onAction: o.onAction || null, undo: !!o.undo, dur, remaining: dur, entering: true, leaving: false, timer: null, startedAt: 0 };
  const liveToasts = S.toasts.filter(t => !t.leaving);
  if (liveToasts.length >= 3) {
    for (let i = 0; i <= liveToasts.length - 3; i++) dismissToast(liveToasts[i].key);
  }
  S.toasts.push(item);
  _startToastTimer(item);
  renderToasts();
  setTimeout(() => {
    item.entering = false;
    $('toasts')?.querySelector(`[data-toast-key="${CSS.escape(key)}"]`)?.classList.remove('entering');
  }, TOAST_FADE_MS);
  return key;
}
document.addEventListener('click', e => {
  const a = e.target.closest('[data-toast-act]'); if (a) return triggerToastAction(a.dataset.toastAct);
  const x = e.target.closest('[data-toast-x]'); if (x) return dismissToast(x.dataset.toastX);
});
document.addEventListener('DOMContentLoaded', () => {
  const stack = $('toasts');
  if (!stack) return;
  stack.addEventListener('mouseenter', () => _holdToasts(true));
  stack.addEventListener('mouseleave', () => _holdToasts(false));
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
  if (nx && nx !== prev) { nx.newAt = nx.seen !== undefined && nx.seen < nx.msgs.length ? nx.seen : null; S.toNew = nx.newAt !== null; S.rewind = null; S.qpick = null; S.detached = false; S.stashOpen = false; S.bgOpen = false; if (S.find) closeFind(true); }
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
