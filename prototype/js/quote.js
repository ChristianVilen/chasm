// Quoting a reply: the selection goes into the draft as a Markdown blockquote, plain text that every harness reads
// and that you can edit, with a blank line and the caret after it. Quotes append to the end of the draft in the
// order taken, so you can quote several points and answer each under its quote. Offered by a button over the
// selection, the > key and the selection's right-click menu.
// The reply the selection starts in, and the selection clipped to it: a triple-click selects a paragraph up to the
// start of whatever follows, and a drag can run past the reply's end.
function quoteRange() {
  const sel = getSelection(); if (!sel.rangeCount || sel.isCollapsed) return null;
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
$('menu').addEventListener('mousedown', e => { if (S.menu && (S.menu.kind === 'selq' || S.menu.kind === 'msglink' || S.menu.kind === 'bquote')) e.preventDefault(); });

function turnNumberForMsg(s, mi) {
  if (!s || mi == null || !Number.isFinite(mi)) return 1;
  const turns = turnsOf(s);
  const ti = turns.findIndex(idx => idx.includes(mi));
  return ti >= 0 ? ti + 1 : 1;
}
function messageLinkOf(s, mi) {
  if (!s) return '';
  return `chasm://session/${s.id}#${turnNumberForMsg(s, mi)}`;
}
function showInlineMenu(kind, x, y, items) {
  hidePeek();
  S.menu = { kind, items, x, y };
  const m = $('menu');
  m.innerHTML = items.map((it, k) => it === 'hr' ? '<hr>' : `<button class="mrow" data-qmenu="${k}"><span class="t">${esc(it.label)}</span>${it.hint ? `<span class="r">${esc(it.hint)}</span>` : ''}</button>`).join('');
  m.classList.add('on');
  m.style.left = Math.max(8, Math.min(x, innerWidth - m.offsetWidth - 8)) + 'px';
  m.style.top = Math.max(8, Math.min(y, innerHeight - m.offsetHeight - 8)) + 'px';
}
$('menu').addEventListener('click', e => {
  const b = e.target.closest('[data-qmenu]');
  if (!b || !S.menu?.items) return;
  const item = S.menu.items[+b.dataset.qmenu];
  closeMenu();
  item?.run?.();
});
function copyTextQuiet(text, label = 'Copied') {
  navigator.clipboard?.writeText(text).catch(() => {});
  toast(label, text.split('\n')[0].slice(0, 60));
}
function blockquoteText(bq) {
  const clone = bq.cloneNode(true);
  clone.querySelectorAll('.cpy, button').forEach(b => b.remove());
  return (clone.innerText || clone.textContent || '').trim();
}
$('conv').addEventListener('contextmenu', e => {
  const a = quoteRoot();
  if (a && a.contains(e.target)) {
    e.preventDefault(); e.stopPropagation();
    return openMenu('selq', null, null, e.clientX, e.clientY);
  }
  const s = current(); if (!s) return;
  const bq = e.target.closest('blockquote');
  const wrap = e.target.closest('[data-mi]');
  const mi = wrap ? +wrap.dataset.mi : -1;
  const link = mi >= 0 ? messageLinkOf(s, mi) : '';
  if (bq) {
    e.preventDefault(); e.stopPropagation();
    const qt = blockquoteText(bq);
    const items = [{ label: 'Copy quote', run: () => copyTextQuiet(qt, 'Copied quote') }];
    if (link) items.push({ label: 'Copy message link', hint: link.replace('chasm://session/', '#').split('#')[1] ? `turn ${turnNumberForMsg(s, mi)}` : '', run: () => copyTextQuiet(link, 'Copied message link') });
    return showInlineMenu('bquote', e.clientX, e.clientY, items);
  }
  if (wrap && (wrap.matches('.uwrap, .awrap, .asst')) && link) {
    e.preventDefault(); e.stopPropagation();
    return showInlineMenu('msglink', e.clientX, e.clientY, [
      { label: 'Copy message link', hint: `turn ${turnNumberForMsg(s, mi)}`, run: () => copyTextQuiet(link, 'Copied message link') },
    ]);
  }
});
document.addEventListener('click', e => {
  const qbtn = e.target.closest('[data-copyquote]');
  if (qbtn) {
    e.preventDefault(); e.stopPropagation();
    const bq = qbtn.closest('blockquote');
    if (bq) {
      navigator.clipboard?.writeText(blockquoteText(bq)).catch(() => {});
      if (typeof flashCopyBtn === 'function') flashCopyBtn(qbtn);
    }
    return;
  }
  const cbtn = e.target.closest('[data-copycode]');
  if (cbtn) {
    e.preventDefault(); e.stopPropagation();
    const code = cbtn.closest('pre')?.querySelector('code');
    if (code) {
      navigator.clipboard?.writeText(code.innerText || code.textContent || '').catch(() => {});
      if (typeof flashCopyBtn === 'function') flashCopyBtn(cbtn);
    }
    return;
  }
  const slink = e.target.closest('[data-session-link]');
  if (slink) {
    e.preventDefault(); e.stopPropagation();
    const id = slink.dataset.sessionLink, turn = +slink.dataset.sessionTurn;
    const target = SESSIONS.find(x => x.id === id);
    if (!target) return toast('Session not found', id);
    select(target.id);
    if (turn > 0) {
      requestAnimationFrame(() => {
        const turns = turnsOf(target), idx = turns[turn - 1];
        const first = idx && idx[0];
        const el = first !== undefined ? $('conv').querySelector(`[data-mi="${first}"]`) : null;
        if (el) { el.scrollIntoView({ block: 'start' }); if (typeof flashLandedHit === 'function') flashLandedHit(el); }
      });
    }
  }
}, true);
$('quotebtn').addEventListener('mousedown', e => e.preventDefault());
