// ---------- side questions (/btw) ----------
// Each parent keeps a side conversation, including its draft, when closed.
const lastDone = s => { if (!busy(s)) return s.msgs.length - 1; let i = s.msgs.length - 1; while (i >= 0 && s.msgs[i].user === undefined) i--; return i - 1; };
const BTW_A = [
  [/test|cover/i, "Partly. The tests this session ran go through the main path of the change, so a regression there would fail them. Nothing exercises the error branch yet."],
  [/why|reason/i, "From the transcript: the agent picked that approach because the first attempt changed behaviour callers rely on. This way the public signature stays the same and only the internals move."],
  [/what (does|is)|explain|how/i, "It takes its input as given, does the one transformation the name says, and returns a new value. It has no side effects, so calling it twice is safe.\n\nThe one caller that matters is in the file this session edited last."],
];
const btwAnswer = q => (BTW_A.find(([r]) => r.test(q)) || [0, "From what this session has already read, yes: the same helper is used there, so the change covers it too. I opened the file to check rather than going by memory; nothing in it was changed."])[1];
function btwAsk(s, q) {
  if (s.nativeOpen) { s.nativeOpen = null; renderNativePane(s); }
  if (!s.btw) s.btw = { id: Math.random().toString(16).slice(2, 8), at: lastDone(s), mid: busy(s), qa: [], draft: '' };
  const x = { q, a: null }; s.btw.qa.push(x); S.btwFocus = true;
  setTimeout(() => { x.a = btwAnswer(q); if (s.btw && current() === s) renderBtw(); }, 1300 + Math.random() * 700);
  renderBtw();
}
function closedSidesOf(s) {
  if (!s) return [];
  if (Array.isArray(s.closedSides)) return s.closedSides;
  return s.closedSide ? [s.closedSide] : [];
}
function sideClosedCount(s) {
  return closedSidesOf(s).length;
}
function btwClose(s) {
  if (!s || !s.btw) return;
  const closed = { ...s.btw, closedAt: Date.now() };
  if (!Array.isArray(s.closedSides)) s.closedSides = s.closedSide ? [s.closedSide] : [];
  s.closedSides.push(closed);
  s.closedSide = closed;
  s.btw = null;
  renderMain(true); $('input').focus();
}
function btwDelete(s) {
  if (!s || !s.btw) return;
  const old = s.btw;
  s.btw = null;
  renderMain(true); $('input').focus();
  if (typeof offerUndo === 'function') {
    offerUndo('Deleted side chat', () => { s.btw = old; renderMain(true); });
  } else {
    toast('Deleted side chat', '');
  }
}
function reopenSide() {
  const cur = current();
  let s = cur && sideClosedCount(cur) && !cur.btw ? cur : profSessions()
    .filter(x => live(x) && !x.btw && sideClosedCount(x) && !wtOf(x).deleted)
    .sort((a, b) => {
      const ca = closedSidesOf(a).at(-1)?.closedAt || 0;
      const cb = closedSidesOf(b).at(-1)?.closedAt || 0;
      return cb - ca;
    })[0];
  if (!s) return toast('No closed side chat', 'Ask with /side in a chat');
  if (s !== cur) select(s.id);
  const list = closedSidesOf(s);
  s.btw = list.pop();
  s.closedSides = list;
  s.closedSide = list.at(-1) || null;
  S.btwFocus = true;
  renderMain(true);
}
function btwSubmitFromInput() {
  const s = current(), inp = $('btwIn');
  if (!s || !s.btw || !inp) return;
  const q = inp.value.trim();
  if (!q || s.btw.qa.some(x => !x.a)) return;
  s.btw.draft = '';
  btwAsk(s, q);
}
$('mhead').addEventListener('click', e => { if (e.target.closest('[data-reopen-side]')) reopenSide(); });
function renderBtw() {
  const s = current(), el = $('btw'), b = s && s.btw;
  $('chatPane').classList.toggle('has-side', !!b);
  if (!b) { el.innerHTML = ''; el.dataset.sig = ''; return; }
  // the main chat re-renders as its agent streams; the aside only when it changes, so its scroll and input hold
  const sig = s.id + ':' + (b.id || '') + ':' + b.qa.map(x => x.a ? 1 : 0).join('');
  if (el.dataset.sig === sig && !S.btwFocus) return;
  el.dataset.sig = sig;
  const ae = document.activeElement, had = ae && ae.id === 'btwIn', wait = b.qa.some(x => !x.a);
  const dotCls = wait ? 'run' : b.qa.length ? 'done' : 'idle';
  el.innerHTML = `<div class="bwh"><span class="bwdot ${dotCls}" title="${wait ? 'Working' : 'Idle'}"></span><b title="A separate conversation with this chat’s context">Side chat</b><span class="sp"></span>
    <button class="bwh-icon" data-btw-del title="Delete side chat">${mi(MI.trash || MI.x, 12)}</button>
    <button class="bwh-icon" data-act="btwClose" title="Close side chat (esc)">${mi(MI.x, 11)}</button></div>
    ${b.mid ? '<div class="bwn">The agent was working when you asked. The side chat gets a summary of that work.</div>' : ''}
    <div class="bwl" id="btwList">${b.qa.map((x, k) => `<div class="bwq">${esc(x.q)}</div>${x.a ? `<div class="bwa asst">${md(x.a)}</div><div class="bwx"><button data-act="btwQuote" data-i="${k}" title="Quote this answer into the composer">${mi(MI.quote, 10)}Quote into chat</button><button data-btw-copy="${k}">${mi(MI.copy, 10)}Copy</button></div>` : '<div class="bwt">Thinking…</div>'}`).join('')}</div>
    <div class="bwi"><input id="btwIn" autocomplete="off" spellcheck="false" placeholder="${wait ? 'Ask a follow-up after this answer' : 'Ask a follow-up'}" value="${esc(b.draft)}"><button class="bwrun" data-btw-run ${wait ? 'disabled' : ''}>Run</button></div>`;
  const l = $('btwList'); l.scrollTop = l.scrollHeight;
  if (had || S.btwFocus) { S.btwFocus = false; const i = $('btwIn'); i.focus(); i.setSelectionRange(i.value.length, i.value.length); }
}
$('btw').addEventListener('click', e => {
  if (e.target.closest('[data-btw-del]')) return btwDelete(current());
  if (e.target.closest('[data-btw-run]')) return btwSubmitFromInput();
  const cp = e.target.closest('[data-btw-copy]');
  if (cp) {
    const s = current(), ans = s?.btw?.qa[+cp.dataset.btwCopy]?.a;
    if (ans) { navigator.clipboard?.writeText(ans).catch(() => {}); if (typeof flashCopyBtn === 'function') flashCopyBtn(cp); }
  }
});
// Allow /side and /btw on agy sessions even if composerCommand still excludes agy
$('input')?.addEventListener('keydown', e => {
  if (e.key !== 'Enter' || e.shiftKey || e.metaKey || e.ctrlKey || e.isComposing) return;
  const s = current();
  if (!s || s.harness !== 'agy' || s.sideChat) return;
  const v = $('input').value.trim();
  if (!/^\/(side|btw)\s+\S/.test(v) || hasAttachments()) return;
  e.preventDefault(); e.stopImmediatePropagation();
  $('input').value = ''; S.drafts[s.id] = '';
  btwAsk(s, v.replace(/^\/(btw|side)\s+/, ''));
  renderComposer();
}, true);
document.addEventListener('input', e => { if (e.target.id === 'btwIn' && current() && current().btw) current().btw.draft = e.target.value; });
document.addEventListener('keydown', e => {
  if (e.target.id !== 'btwIn' || e.isComposing) return;
  const s = current(); if (!e.metaKey && !e.ctrlKey) e.stopPropagation();
  if (e.key === 'Escape') { e.preventDefault(); btwClose(s); }
  else if (e.key === 'Enter') { e.preventDefault(); btwSubmitFromInput(); }
}, true);
