// ---------- search sessions (⌘K) ----------
// ⌘K, or the sidebar's search field, opens a palette over every harness's past sessions, searched as you type. A row
// names the session's title, its harness, where it ran, "in chasm" for one chasm has, when it was last active and the
// message that matched. With no query the most recent come grouped by when; ↵ or a click continues the chosen one.
const SS = { on: false, q: '', i: 0, all: false };
const ssPeriod = m => m < 1440 ? 'Today' : m < 7 * 1440 ? 'This week' : m < 30 * 1440 ? 'This month' : 'Older';
function ssMark(t, q) {
  const i = q ? t.toLowerCase().indexOf(q) : -1;
  return i < 0 ? esc(t) : esc(t.slice(0, i)) + '<mark>' + esc(t.slice(i, i + q.length)) + '</mark>' + esc(t.slice(i + q.length));
}
function sessionPromptCount(s) {
  return s.msgs.filter(m => m.user !== undefined && !m.held).length;
}
function sessionAgeCol(s) {
  const n = sessionPromptCount(s);
  const p = n === 0 ? '' : n === 1 ? '<span class="prompts">1 prompt</span>' : `<span class="prompts"><b>${n}</b> prompts</span>`;
  return `<span class="agecol"><span class="ago">${fmtAgo(s.ago)}</span>${p}</span>`;
}
function sessionPlaceHtml(s) {
  const w = wtOf(s);
  if (!w) return '';
  const p = projOf(w), gone = !!(w.deleted || s.cwdGone);
  let inner;
  if (w.main && p && (p.home || (typeof noGit === 'function' && noGit(w)))) {
    const parts = String(p.path || '').split('/').filter(Boolean);
    const leaf = parts.pop() || p.name, parent = parts.pop();
    inner = (parent ? `<span class="parent">${esc(parent)}/</span>` : '') + `<span class="leaf">${esc(leaf)}</span>`;
  } else {
    inner = `${esc(projLabel(p))} › ${esc(w.name)}`;
  }
  return `<span class="mono ${gone ? 'gone' : ''}">${inner}</span>`;
}
const liveIndHtml = () => '<span class="liveind"><i></i>open in Chasm</span>';
function ssHits() {
  const rawQ = SS.q.trim().toLowerCase(), words = rawQ ? rawQ.split(/\s+/).filter(Boolean) : [];
  const pool = SESSIONS.filter(s => !s.draft && (SS.all || profOf(s) === S.profile)).sort((a, b) => a.ago - b.ago);
  const hits = [];
  for (const s of pool) {
    if (!words.length) {
      hits.push({ s, snip: null, missing: [] });
      if (hits.length === 50) break;
      continue;
    }
    const msgTexts = s.msgs.map(m => ({ user: m.user !== undefined, text: m.user || m.md || '' })).filter(x => x.text);
    const fullHay = (s.title + ' ' + msgTexts.map(x => x.text).join(' ')).toLowerCase();
    const matched = words.filter(wd => fullHay.includes(wd));
    if (!matched.length) continue;
    const missing = words.filter(wd => !fullHay.includes(wd));
    let snip = null;
    for (const m of msgTexts) {
      const low = m.text.toLowerCase();
      const wd = matched.find(x => low.includes(x));
      if (!wd) continue;
      const i = low.indexOf(wd), a = Math.max(0, i - 24);
      snip = { user: m.user, text: (a ? '…' : '') + m.text.slice(a, i + 80).replace(/\s+/g, ' ') };
      break;
    }
    hits.push({ s, snip, missing });
    if (hits.length === 50) break;
  }
  return hits;
}
function ssEnterVerb(s) {
  if (!s) return 'open conversation';
  if (live(s)) return 'switch to it';
  if (s.archived) return 'restore';
  if (s.msgs && s.msgs.length) return 'continue';
  return 'open conversation';
}
function openSearch() {
  Object.assign(SS, { on: true, q: '', i: 0, all: false });
  $('ssdlg').classList.add('on'); renderSearch(); $('ssq').value = ''; $('ssq').focus();
}
function closeSearch() { SS.on = false; $('ssdlg').classList.remove('on'); }
function renderSearch() {
  const hits = ssHits(), q = SS.q.trim().toLowerCase(), typed = !!q; SS.i = Math.min(SS.i, Math.max(0, hits.length - 1));
  $('ssq').placeholder = multi() && !SS.all ? `Search ${PROFILES[S.profile].label}'s past sessions` : "Search every agent's past sessions";
  $('ssAll').hidden = !multi(); $('ssAll').classList.toggle('on', SS.all);
  $('ssHead').innerHTML = typed ? '<div class="sssec">Most recently active first</div>' : hits.length ? '' : '<div class="sssec">Recent sessions</div>';
  let last = '';
  $('ssList').innerHTML = !hits.length ? `<div class="ssnone">${typed ? 'No session matches.' : 'No past sessions found.'}</div>` : hits.map(({ s, snip, missing }, k) => {
    const per = ssPeriod(s.ago), head = !typed && per !== last ? `<div class="sssec">${per}</div>` : ''; last = per;
    const place = sessionPlaceHtml(s);
    const prof = SS.all && profOf(s) !== S.profile ? `<span>·</span><span>${esc(PROFILES[profOf(s)].label)}</span>` : '';
    const miss = missing && missing.length ? `<span>·</span><span class="himiss">no ${esc(missing.join(' '))}</span>` : '';
    return head + `<div class="ssrow ${k === SS.i ? 'on' : ''}" data-ss="${k}"><span class="ic">${hbHtml(s.harness)}</span><span class="b">`
      + `<span class="t ${s.title ? '' : 'none'}">${s.title ? ssMark(s.title, q) : 'Untitled session'}</span>`
      + `<span class="m"><span class="h">${hshort(s.harness)}</span>${place ? `<span>·</span>${place}` : ''}${live(s) ? `<span>·</span>${liveIndHtml()}` : ''}${prof}${miss}</span>`
      + (snip ? `<span class="sn"><b class="${snip.user ? 'u' : 'a'}">${snip.user ? 'You' : hshort(s.harness)}: </b>${ssMark(snip.text, q)}</span>` : '')
      + `</span>${sessionAgeCol(s)}</div>`;
  }).join('');
  const foot = $('ssdlg')?.querySelector('.pfoot');
  if (foot) {
    const verb = ssEnterVerb(hits[SS.i]?.s);
    foot.innerHTML = `<span class="kh"><kbd>↑</kbd><kbd>↓</kbd>choose</span><span class="kh"><kbd>↵</kbd>${verb}</span><span class="kh end"><kbd>esc</kbd>close</span>`;
  }
  const on = $('ssList').querySelector('.ssrow.on'); if (on) on.scrollIntoView({ block: 'nearest' });
}
function ssChoose(k) {
  const h = ssHits()[k]; if (!h) return;
  closeSearch(); goSession(h.s); $('input').focus();
}
$('ssq').addEventListener('input', e => { SS.q = e.target.value; SS.i = 0; renderSearch(); });
$('ssAll').addEventListener('click', () => { SS.all = !SS.all; SS.i = 0; renderSearch(); $('ssq').focus(); });
$('ssdlg').addEventListener('mousedown', e => {
  const r = e.target.closest('[data-ss]');
  if (r) { e.preventDefault(); return ssChoose(+r.dataset.ss); }
  if (e.target === $('ssdlg')) closeSearch();
});
$('ssdlg').addEventListener('keydown', e => {
  const n = ssHits().length, down = e.key === 'ArrowDown' || (e.ctrlKey && e.key === 'n'), up = e.key === 'ArrowUp' || (e.ctrlKey && e.key === 'p');
  if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); return closeSearch(); }
  if (e.key === 'Enter') { e.preventDefault(); e.stopPropagation(); return ssChoose(SS.i); }
  if ((down || up) && n) { e.preventDefault(); e.stopPropagation(); SS.i = (SS.i + (down ? 1 : -1) + n) % n; renderSearch(); }
}, true);
// the sidebar's field only looks like one: it opens this search, where the typing goes
$('q').readOnly = true;
$('q').addEventListener('mousedown', e => { e.preventDefault(); openSearch(); });
$('q').addEventListener('focus', () => { $('q').blur(); openSearch(); });
