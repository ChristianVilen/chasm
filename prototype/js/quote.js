// Quoting a reply: the selection goes into the draft as a Markdown blockquote, plain text that every harness reads
// and that you can edit, with a blank line and the caret after it. Quotes append to the end of the draft in the
// order taken, so you can quote several points and answer each under its quote. Offered by a button over the
// selection, the > key and the selection's right-click menu.
// The reply the selection starts in, and the selection clipped to it: a triple-click selects a paragraph up to the
// start of whatever follows, and a drag can run past the reply's end.
function quoteRange() {
  const sel = getSelection(); if (!sel.rangeCount || sel.isCollapsed || S.sub) return null;
  const r = sel.getRangeAt(0).cloneRange(), n = r.startContainer, a = (n.nodeType === 3 ? n.parentElement : n).closest('#conv .asst');
  if (!a) return null;
  if (!a.contains(r.endContainer)) r.setEnd(a, a.childNodes.length);
  return r.toString().trim() ? { a, r } : null;
}
const quoteRoot = () => (quoteRange() || {}).a || null;
// the selected text as Markdown-ish lines: paragraphs stay apart, list items keep their markers, code keeps its lines
function selMarkdown() {
  const box = document.createElement('div');
  box.appendChild(quoteRange().r.cloneContents());
  box.querySelectorAll('li').forEach(li => { const ol = li.parentElement && li.parentElement.tagName === 'OL'; li.prepend((ol ? [...li.parentElement.children].indexOf(li) + 1 + '. ' : '- ')); });
  box.querySelectorAll('code:not(pre code)').forEach(c => { c.textContent = '`' + c.textContent + '`'; });
  box.querySelectorAll('.cpy, button').forEach(b => b.remove());
  box.style.cssText = 'position:fixed;left:-9999px;top:0;white-space:normal;width:600px'; box.className = 'asst';
  document.body.appendChild(box); const t = box.innerText; box.remove();
  return t.replace(/\r/g, '').replace(/[ \t\u00a0]+$/gm, '').replace(/\n{3,}/g, '\n\n').trim();
}
function quoteSel() {
  if (!quoteRoot()) return false;
  const q = selMarkdown().split('\n').map(l => l ? '> ' + l : '>').join('\n'), el = $('input'), v = el.value.replace(/\s+$/, '');
  el.value = (v ? v + '\n\n' : '') + q + '\n\n';
  $('quotebtn').classList.remove('on'); getSelection().removeAllRanges();
  el.focus(); el.setSelectionRange(el.value.length, el.value.length); el.dispatchEvent(new Event('input')); el.scrollTop = el.scrollHeight;
  return true;
}
function offerQuote() {
  const qb = $('quotebtn');
  if (!quoteRoot()) return qb.classList.remove('on');
  // above the selection's first line, or under its last when the first is at the top edge
  const rg = quoteRange().r, rs = [...rg.getClientRects()].filter(x => x.width), c = $('conv').getBoundingClientRect(), h = qb.offsetHeight || 26;
  const f = rs[0] || rg.getBoundingClientRect(), l = rs[rs.length - 1] || f, above = f.top - h - 6 >= c.top, r = above ? f : l;
  if (l.bottom < c.top || f.top > c.bottom || (!above && l.bottom + h + 6 > c.bottom)) return qb.classList.remove('on');
  qb.classList.add('on'); qb.style.left = Math.max(8, Math.min(r.left, innerWidth - qb.offsetWidth - 8)) + 'px'; qb.style.top = (above ? f.top - h - 6 : l.bottom + 6) + 'px';
}
let quoteT;
document.addEventListener('mouseup', e => {
  if (e.target.closest('#quotebtn')) return;
  // after a double-click the button waits, so a third click lands on the text and not on it
  clearTimeout(quoteT); $('quotebtn').classList.remove('on'); quoteT = setTimeout(offerQuote, e.detail === 2 ? 500 : 0);
});
document.addEventListener('keydown', e => {
  if (e.key !== '>' || e.metaKey || e.ctrlKey || e.altKey || ['INPUT', 'TEXTAREA', 'SELECT'].includes(document.activeElement.tagName)) return;
  if (quoteSel()) { e.preventDefault(); e.stopImmediatePropagation(); }
}, true);
// the button follows its selection while the transcript scrolls, and hides once the selection is out of view
$('conv').addEventListener('scroll', () => { if ($('quotebtn').classList.contains('on')) offerQuote(); });
// picking from the selection's menu must not drop the selection it acts on
$('menu').addEventListener('mousedown', e => { if (S.menu && S.menu.kind === 'selq') e.preventDefault(); });
$('conv').addEventListener('contextmenu', e => {
  const a = quoteRoot(); if (!a || !a.contains(e.target)) return;
  e.preventDefault(); e.stopPropagation(); openMenu('selq', null, null, e.clientX, e.clientY);
});
$('quotebtn').addEventListener('mousedown', e => e.preventDefault());
