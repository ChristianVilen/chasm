// ---------- snooze, archive, undo ----------
function snooze(s, key) {
  const o = key === 'need' ? null : snoozeOpts().find(x => x[0] === key);
  const was = s.snooze;
  s.snooze = { label: o ? o[2] : 'it needs you', at: o ? o[3] : null, n: s.msgs.length };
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
// window of its own, where it keeps running and can be watched or stopped.
function archive(s) {
  if (!s || busy(s) || s.setup) return;
  const prev = { state: s.state, done: s.done, bg: s.bg }, w = wtOf(s);
  s.state = 'closed'; s.done = false; s.snooze = null; s.archived = Date.now();
  let t = null;
  if (s.bg) {
    t = newTerm(w); s.bg.log.split('\n').forEach(l => termPrint(t, esc(l)));
    t.run = { cmd: s.bg.cmd, q: [], at: Date.now(), exit: 0, hold: true }; termInput(t); termHead(t);
    winsOf(w).list.push({ root: { k: 'term', id: t.id }, focus: t.id, zoom: false }); s.bg = null;
  }
  offerUndo(t ? `Archived “${s.title}”; ${prev.bg.cmd} moved to a shell window` : `Archived “${s.title}”`, () => {
    s.state = prev.state; s.done = prev.done; s.archived = null;
    if (t) { s.bg = prev.bg; const W = winsOf(w); W.list = W.list.filter(L => !leavesOf(L.root).includes(t.id)); W.cur = Math.min(W.cur, Math.max(0, W.list.length - 1)); delete TERMS[t.id]; }
  });
  render();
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
