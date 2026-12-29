// ---------- snooze, archive, undo ----------
function snooze(s, key) {
  const was = s.snooze;
  if (key === 'woken') {
    s.snooze = { label: 'you wake it', at: null, untilWoken: true, n: s.msgs.length };
  } else if (key === 'custom') {
    const d = new Date(Date.now() + 2 * 3600e3);
    const label = `${d.getHours()}:${String(d.getMinutes()).padStart(2, '0')}`;
    s.snooze = { label, at: +d, n: s.msgs.length };
  } else {
    const o = key === 'need' ? null : snoozeOpts().find(x => x[0] === key);
    s.snooze = { label: o ? o[2] : 'it needs you', at: o ? o[3] : null, n: s.msgs.length };
  }
  offerUndo(`Snoozed “${s.title}” until ${s.snooze.label}`, () => { s.snooze = was; });
  renderList();
}
// archiving closes the agent; the transcript stays in History
function setModel(s, v) {
  if (busy(s)) { s.nextModel = v === s.model ? null : v; return renderMain(true); }
  if (v === s.model) return;
  s.model = v; if (s.msgs.length) s.msgs.push({ note: `Model changed to ${mname(s.harness, v)}` });
  renderList(); renderMain();
}
// A process an agent left running belongs to the worktree, not the agent: archiving the agent hands it to a shell
// window of its own, where it keeps running and can be watched or stopped. Queued prompts move to the session's stash
// and come back on Undo.
function archiveOne(s) {
  if (!s || busy(s) || s.setup) return null;
  const prev = {
    state: s.state,
    done: s.done,
    snooze: s.snooze,
    bg: s.bg,
    queue: Array.isArray(s.queue) ? [...s.queue] : [],
    stash: Array.isArray(s.stash) ? [...s.stash] : [],
  };
  const w = wtOf(s), stashedCount = prev.queue.length;
  s.state = 'closed'; s.done = false; s.snooze = null; s.archived = Date.now();
  if (stashedCount) {
    s.stash = [...prev.queue, ...(s.stash || [])];
    s.queue = [];
  }
  let t = null;
  if (s.bg) {
    t = newTerm(w); s.bg.log.split('\n').forEach(l => termPrint(t, esc(l)));
    t.run = { cmd: s.bg.cmd, q: [], at: Date.now(), exit: 0, hold: true }; termInput(t); termHead(t);
    winsOf(w).list.push({ root: { k: 'term', id: t.id }, focus: t.id, zoom: false }); s.bg = null;
  }
  return {
    s, prev, t, stashedCount,
    undo() {
      s.state = prev.state; s.done = prev.done; s.snooze = prev.snooze; s.archived = null;
      s.queue = prev.queue; s.stash = prev.stash;
      if (t) { s.bg = prev.bg; const W = winsOf(w); W.list = W.list.filter(L => !leavesOf(L.root).includes(t.id)); W.cur = Math.min(W.cur, Math.max(0, W.list.length - 1)); delete TERMS[t.id]; }
    },
  };
}
function archive(s) {
  const res = archiveOne(s);
  if (!res) return;
  const parts = [`Archived “${isUntitled(s) ? 'New session' : s.title}”`];
  if (res.t) parts.push(`${res.prev.bg.cmd} moved to a shell window`);
  if (res.stashedCount) parts.push(`${res.stashedCount} queued prompt${res.stashedCount === 1 ? '' : 's'} stashed`);
  offerUndo(parts.join(' · '), res.undo);
  render();
}
function archiveBatch(sessions, label) {
  const results = sessions.map(archiveOne).filter(Boolean);
  if (!results.length) return 0;
  const stashed = results.reduce((n, r) => n + r.stashedCount, 0);
  const msg = label || `Archived ${results.length} session${results.length === 1 ? '' : 's'}${stashed ? ` · ${stashed} queued prompt${stashed === 1 ? '' : 's'} stashed` : ''}`;
  S.chosen = [];
  offerUndo(msg, () => results.forEach(r => r.undo()));
  render();
  return results.length;
}
function snoozeBatch(sessions, key) {
  const isWoken = key === 'woken';
  const o = (key === 'need' || isWoken) ? null : snoozeOpts().find(x => x[0] === key);
  const label = isWoken ? 'you wake it' : o ? o[2] : 'it needs you', at = o ? o[3] : null;
  const saved = sessions.map(s => [s, s.snooze]);
  sessions.forEach(s => { s.snooze = { label, at, untilWoken: isWoken, n: s.msgs.length }; });
  S.chosen = [];
  offerUndo(`Snoozed ${saved.length} session${saved.length === 1 ? '' : 's'} until ${label}`, () => saved.forEach(([s, was]) => { s.snooze = was; }));
  renderList();
}
// Archived agents wait in the footer's Archived menu, the latest first, to be restored; restoring brings one back
// idle, and its process starts again with the next prompt.
const archivedList = () => profSessions().filter(s => s.archived && !live(s)).sort((a, b) => b.archived - a.archived);
function restoreArchived(s) {
  if (!s) return;
  s.state = 'idle'; s.archived = null; s.off = { why: 'archived' };
  select(s.id);
}
let undoT;
function offerUndo(text, fn, btn) { S.undo = { text, fn, btn }; clearTimeout(undoT); undoT = setTimeout(() => { S.undo = null; renderUndo(); }, 8000); renderUndo(); }
function renderUndo() { $('undo').classList.toggle('nt', !!(S.undo && S.undo.btn)); $('undo').innerHTML = S.undo ? `<span class="t" title="${esc(S.undo.text)}">${esc(S.undo.text)}</span><button data-act="undo">${S.undo.btn ? esc(S.undo.btn) : `${mi(MI.undo, 12)}Undo<kbd>⌘Z</kbd>`}</button>` : ''; }
function undo() { if (!S.undo) return; const u = S.undo; S.undo = null; clearTimeout(undoT); u.fn(); renderUndo(); render(); }
