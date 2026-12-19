// ---------- find in session ----------
const findText = m => {
  if (m.user !== undefined) return m.user || '';
  if (m.md) return m.md;
  if (m.reportId) {
    const s = current(), a = s && nativeAgents(s).find(x => x.id === m.reportId);
    return a && a.report ? a.report : '';
  }
  return '';
};
function openFind() {
  if (!current()) return;
  S.find = S.find || { q: '', i: 0 };
  $('findbar').style.top = $('conv').offsetTop + 10 + 'px'; $('findbar').classList.add('on');
  if (typeof updNewPill === 'function') updNewPill();
  $('findQ').value = S.find.q; $('findQ').focus(); $('findQ').select();
}
function closeFind(quiet) { S.find = null; $('findbar').classList.remove('on'); if (typeof updNewPill === 'function') updNewPill(); if (!quiet) { renderMain(true); $('input').focus(); } }
// folded turns and folded long agent reports that hold a match open, so every hit can be reached
function runFind(step) {
  const s = current(); if (!s || !S.find) return;
  const q = S.find.q.toLowerCase();
  if (q && !step) {
    turnsOf(s).forEach((idx, ti) => {
      if (idx.some(i => findText(s.msgs[i]).toLowerCase().includes(q))) S.open[`fold:${s.id}:${ti}`] = true;
    });
    s.msgs.forEach((m, i) => {
      if (m.user !== undefined && typeof parseAgentReport === 'function') {
        const rep = parseAgentReport(m);
        if (rep && rep.body.toLowerCase().includes(q)) S.open[`arep:${s.id}:${i}`] = true;
      }
      if (m.reportId) {
        const a = nativeAgents(s).find(x => x.id === m.reportId);
        if (a && a.report && a.report.toLowerCase().includes(q)) S.open[`report:${s.id}:${m.reportId}`] = true;
      }
    });
  }
  S.find.i = step ? S.find.i + step : 0; S.find.go = true; renderMain(true);
}
function applyFind() {
  const c = $('conv'), col = c.querySelector('.col'), q = S.find && S.find.q;
  if (!S.find) return;
  if (!q || !col) { $('fcount').textContent = ''; return; }
  const ql = q.toLowerCase(), nodes = [];
  const tw = document.createTreeWalker(col, NodeFilter.SHOW_TEXT, { acceptNode: n => n.parentElement.closest('.tool:not(.open) pre, .tool:not(.open) .omore, .uacts, .macts, .rwd, .subrow .open, .cpy, .arep-foot') ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT });
  while (tw.nextNode()) nodes.push(tw.currentNode);
  for (const n of nodes) {
    const t = n.nodeValue, tl = t.toLowerCase(); let i = tl.indexOf(ql); if (i < 0) continue;
    const f = document.createDocumentFragment(); let last = 0;
    while (i >= 0) { f.append(t.slice(last, i)); const mk = document.createElement('mark'); mk.className = 'fm'; mk.textContent = t.slice(i, i + q.length); f.append(mk); last = i + q.length; i = tl.indexOf(ql, last); }
    f.append(t.slice(last)); n.replaceWith(f);
  }
  const ms = col.querySelectorAll('mark.fm'), n = ms.length;
  if (n) {
    S.find.i = (S.find.i % n + n) % n; ms[S.find.i].classList.add('cur');
    if (S.find.go) { const r = ms[S.find.i].getBoundingClientRect(), cr = c.getBoundingClientRect(); c.scrollTop += r.top - cr.top - c.clientHeight / 2; }
  }
  S.find.go = false;
  $('fcount').textContent = n ? `${S.find.i + 1}/${n}` : 'No matches'; $('fcount').classList.toggle('none', !n);
}
// ⌘G and ⇧⌘G step to the next and previous match while the focus is in the bar
document.addEventListener('keydown', e => {
  if (!S.find || !e.metaKey || e.ctrlKey || e.altKey || e.code !== 'KeyG' || !$('findbar').contains(document.activeElement)) return;
  e.preventDefault(); e.stopImmediatePropagation(); runFind(e.shiftKey ? -1 : 1);
}, true);
