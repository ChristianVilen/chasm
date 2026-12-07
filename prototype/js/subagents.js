// ---------- subagent transcripts ----------
const turnOfIdx = (s, i) => turnsOf(s).find(t => t.includes(i)) || [];
// a subagent's transcript replaces the main one in the same pane; the main agent is one step back
function renderSub(s, m) {
  const c = $('conv'), w = wtOf(s), p = projOf(w), k = waitOf(s), n = turnOfIdx(s, S.sub.i).filter(i => s.msgs[i].sub).length;
  const ps = { ...s, id: s.id + '~' + S.sub.i, msgs: m.sub.msgs, state: 'idle', pending: '', steps: [], queue: [], newAt: null, sub: true, setup: null };
  if (S.open['fold:' + ps.id + ':0'] === undefined) S.open['fold:' + ps.id + ':0'] = true;
  $('mhead').innerHTML = `<div class="mhead"><div class="hrow subh"><button class="back" data-act="subBack" title="Back to the main agent (esc)">${mi(MI.back, 12)}Main agent</button><span class="ssep">/</span>
    <button class="subsw" data-act="subMenu" title="Subagents in this turn">${mi(MI.cdone, 14, 'sdone')}<h1>${esc(m.sub.title)}</h1>${n > 1 ? mi(MI.down, 12) : ''}</button><span class="role">${esc(m.sub.role)}</span><span class="sp"></span>
    ${needsYou(s) ? `<button class="npill" data-act="subBack">${k === 'ask' ? mi(MI.ask, 11) : mi(MI.shield, 11)}Main agent needs you</button>` : ''}<span class="sdur">Done in ${fmtMs(m.ms)}</span>${chatActs()}</div>
    <div class="crumbs"><span class="cr">${hbHtml(s.harness)}Subagent of<span style="color:var(--soft)">${esc(s.title)}</span></span><span class="sep"></span><span class="cr loc"><span>${esc(p.name)}</span>${mi(MI.chev, 10)}<span class="mono">${esc(w.name)}</span></span></div></div>`;
  const keep = S.subKey === ps.id ? c.scrollTop : 0;
  c.innerHTML = `<div class="col">${convHtml(ps)}</div>`; c.scrollTop = keep; S.subKey = ps.id;
  $('composer').style.display = 'none'; $('jumpl').classList.remove('on'); $('mmap').classList.remove('on');
  applyFind();
}
function closeSub() { S.sub = null; S.subKey = null; renderMain(); }
