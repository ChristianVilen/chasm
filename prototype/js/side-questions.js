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
  if (!s.btw) s.btw = { at: lastDone(s), mid: busy(s), qa: [], draft: '' };
  const x = { q, a: null }; s.btw.qa.push(x); S.btwFocus = true;
  setTimeout(() => { x.a = btwAnswer(q); if (s.btw && current() === s) renderBtw(); }, 1300 + Math.random() * 700);
  renderBtw();
}
function btwClose(s) {
  if (!s.btw) return;
  s.closedSide = s.btw; s.closedSide.closedAt = Date.now(); s.btw = null;
  renderMain(true); $('input').focus();
}
function reopenSide() {
  const s = current()?.closedSide && !current().btw ? current() : profSessions()
    .filter(x => live(x) && !x.btw && x.closedSide && !wtOf(x).deleted)
    .sort((a,b) => b.closedSide.closedAt - a.closedSide.closedAt)[0];
  if (!s) return toast('No closed side chat', 'Ask with /side in a chat');
  if (s !== current()) select(s.id);
  s.btw = s.closedSide; s.closedSide = null; S.btwFocus = true;
  renderMain(true);
}
$('mhead').addEventListener('click', e => { if (e.target.closest('[data-reopen-side]')) reopenSide(); });
function renderBtw() {
  const s = current(), el = $('btw'), b = s && s.btw;
  $('chatPane').classList.toggle('has-side', !!b);
  if (!b) { el.innerHTML = ''; el.dataset.sig = ''; return; }
  // the main chat re-renders as its agent streams; the aside only when it changes, so its scroll and input hold
  const sig = s.id + ':' + b.qa.map(x => x.a ? 1 : 0).join('');
  if (el.dataset.sig === sig && !S.btwFocus) return;
  el.dataset.sig = sig;
  const ae = document.activeElement, had = ae && ae.id === 'btwIn', wait = b.qa.some(x => !x.a);
  el.innerHTML = `<div class="bwh">${mi(MI.ask, 12)}<b title="A separate conversation with this chat’s context">Side chat</b><span class="sp"></span>
    <button data-act="btwClose" title="Close side chat (esc)">${mi(MI.x, 11)}</button></div>
    ${b.mid ? '<div class="bwn">The agent was working when you asked. The side chat gets a summary of that work.</div>' : ''}
    <div class="bwl" id="btwList">${b.qa.map((x, k) => `<div class="bwq">${esc(x.q)}</div>${x.a ? `<div class="bwa asst">${md(x.a)}</div><div class="bwx"><button data-act="btwQuote" data-i="${k}" title="Quote this answer into the composer">${mi(MI.quote, 10)}Quote into chat</button><button data-act="copymsg">${mi(MI.copy, 10)}Copy</button></div>` : '<div class="bwt">Thinking…</div>'}`).join('')}</div>
    <div class="bwi"><input id="btwIn" autocomplete="off" spellcheck="false" placeholder="${wait ? 'Ask a follow-up after this answer' : 'Ask a follow-up'}" value="${esc(b.draft)}"><span class="kh"><kbd>↵</kbd> ask · <kbd>esc</kbd> close</span></div>`;
  const l = $('btwList'); l.scrollTop = l.scrollHeight;
  if (had || S.btwFocus) { S.btwFocus = false; const i = $('btwIn'); i.focus(); i.setSelectionRange(i.value.length, i.value.length); }
}
document.addEventListener('input', e => { if (e.target.id === 'btwIn' && current() && current().btw) current().btw.draft = e.target.value; });
document.addEventListener('keydown', e => {
  if (e.target.id !== 'btwIn' || e.isComposing) return;
  const s = current(); if (!e.metaKey && !e.ctrlKey) e.stopPropagation();
  if (e.key === 'Escape') { e.preventDefault(); btwClose(s); }
  else if (e.key === 'Enter') { e.preventDefault(); const q = e.target.value.trim(); if (!q || s.btw.qa.some(x => !x.a)) return; s.btw.draft = ''; btwAsk(s, q); }
}, true);
