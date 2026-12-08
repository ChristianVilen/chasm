// ---------- snooze, settle, undo ----------
function snooze(s, key) {
  const o = key === 'need' ? null : snoozeOpts().find(x => x[0] === key);
  s.snooze = { label: o ? o[2] : 'it needs you', short: o ? o[3] : '', n: s.msgs.length };
  offerUndo(`Snoozed “${s.title}” until ${s.snooze.label}`, () => { s.snooze = null; });
  renderList();
}
// agy's approval setting is a flag on its process, so a change waits for the turn to end
function setAsk(s, v) {
  if (busy(s)) { s.nextAsk = v === !!s.askAppr ? null : v; return renderMain(true); }
  if (v === !!s.askAppr) return;
  s.askAppr = v; if (s.msgs.length) s.msgs.push({ note: v ? 'Asks for approvals from here' : 'Skips approvals from here' }); renderMain();
}
// settling closes the agent; the transcript stays in History
function setModel(s, v) {
  if (busy(s)) { s.nextModel = v === s.model ? null : v; return renderMain(true); }
  if (v === s.model) return;
  s.model = v; if (s.msgs.length) s.msgs.push({ note: `Model changed to ${mname(s.harness, v)}` });
  renderList(); renderMain();
}
// A process an agent left running belongs to the worktree, not the agent: settling the agent hands it to a shell
// window of its own, where it keeps running and can be watched or stopped.
function settle(s) {
  if (!s || busy(s) || s.setup) return;
  const prev = { state: s.state, done: s.done, bg: s.bg }, w = wtOf(s);
  s.state = 'closed'; s.done = false; s.snooze = null;
  let t = null;
  if (s.bg) {
    t = newTerm(w); s.bg.log.split('\n').forEach(l => termPrint(t, esc(l)));
    t.run = { cmd: s.bg.cmd, q: [], at: Date.now(), exit: 0, hold: true }; termInput(t); termHead(t);
    winsOf(w).list.push({ root: { k: 'term', id: t.id }, focus: t.id, zoom: false }); s.bg = null;
  }
  offerUndo(t ? `Settled “${s.title}”; ${prev.bg.cmd} moved to a shell window` : `Settled “${s.title}”`, () => {
    s.state = prev.state; s.done = prev.done;
    if (t) { s.bg = prev.bg; const W = winsOf(w); W.list = W.list.filter(L => !leavesOf(L.root).includes(t.id)); W.cur = Math.min(W.cur, Math.max(0, W.list.length - 1)); delete TERMS[t.id]; }
  });
  render();
}
let undoT;
function offerUndo(text, fn, btn) { S.undo = { text, fn, btn }; clearTimeout(undoT); undoT = setTimeout(() => { S.undo = null; renderUndo(); }, 8000); renderUndo(); }
function renderUndo() { $('undo').classList.toggle('nt', !!(S.undo && S.undo.btn)); $('undo').innerHTML = S.undo ? `<span class="t" title="${esc(S.undo.text)}">${esc(S.undo.text)}</span><button data-act="undo">${S.undo.btn ? esc(S.undo.btn) : `${mi(MI.undo, 12)}Undo<kbd>⌘Z</kbd>`}</button>` : ''; }
function undo() { if (!S.undo) return; const u = S.undo; S.undo = null; clearTimeout(undoT); u.fn(); renderUndo(); render(); }
