// the turn holding message i: its prompt and everything after it until the next
const turnOfIdx = (s, i) => turnsOf(s).find(t => t.includes(i)) || [];
// ---------- turn minimap ----------
// Orca's rail: a centred stack of ticks at an 11px pitch with no gaps, so the pointer is always on one. One tick per
// prompt up to 20; past that 20 ticks sample the chat and hovering the rail opens a filterable list of every prompt
// instead of a single preview. Re-renders keep the rail, and an open preview or list, unless the prompts changed.
const MAP = { us: [], ids: [], sig: '', hov: null, list: false, q: '', kb: -1, openT: 0, closeT: 0, drag: false };
const MAP_MAX = 20;
function renderMap() {
  const c = $('conv'), mm = $('mmap'), us = MAP.us = [...c.querySelectorAll('.col > .uwrap[data-mi]')], n = us.length;
  if (n < 2) { MAP.sig = ''; mapClose(); return mm.classList.remove('on'); }
  MAP.ids = n <= MAP_MAX ? [...Array(n).keys()] : [...Array(MAP_MAX)].map((_, k) => Math.round(k / (MAP_MAX - 1) * (n - 1)));
  mm.style.top = c.offsetTop + (c.clientHeight - MAP.ids.length * 11) / 2 + 'px';
  const sig = `${current().id}:${n}`;
  if (sig === MAP.sig && mm.classList.contains('on')) { mapVis(); if (MAP.hov !== null) mapPop(MAP.hov); if (MAP.list && !MAP.drag) mapList(); return; }
  MAP.sig = sig; MAP.hov = null; mapClose();
  mm.innerHTML = MAP.ids.map((i, k) => `<div class="tb" data-k="${k}"><i></i></div>`).join('') + '<div class="mpop" id="mpop"></div>';
  mm.classList.add('on'); mapVis();
}
const mapLong = () => MAP.us.length > MAP_MAX;
// a turn is "in view" while any part of it, from its prompt to the next one, is on screen; a sampled tick is lit
// when any prompt it stands for is
function mapInView() {
  const c = $('conv'), top = c.scrollTop, bot = top + c.clientHeight, ys = MAP.us.map(el => el.offsetTop);
  return ys.map((y, k) => y < bot && (k + 1 < ys.length ? ys[k + 1] : c.scrollHeight) > top);
}
function mapVis() {
  const v = mapInView(), ids = MAP.ids;
  $('mmap').querySelectorAll('.tb').forEach((t, k) => t.classList.toggle('vis', v.slice(ids[k], Math.max(ids[k] + 1, k + 1 < ids.length ? ids[k + 1] : v.length)).some(Boolean)));
  if (MAP.list) $('mlist').querySelectorAll('.mi2').forEach(r => r.classList.toggle('cur', v[+r.dataset.i]));
}
const mapGo = i => { const el = MAP.us[i]; if (el) { $('conv').scrollTop = el.offsetTop - 16; if (typeof flashLandedHit === 'function') flashLandedHit(el); } };
const mapPrompt = i => { const u = current().msgs[+MAP.us[i].dataset.mi]; return u ? u.user : ''; };
function mapPop(k, forceIdx) {
  const mm = $('mmap'), p = $('mpop'); MAP.hov = k;
  mm.querySelectorAll('.tb').forEach((t, j) => t.classList.toggle('hov', j === k));
  if (k === null && forceIdx === undefined) return p && p.classList.remove('on');
  const s = current(); if (!s || !MAP.us.length) return;
  const i = Math.max(0, Math.min(MAP.us.length - 1, forceIdx !== undefined ? forceIdx : MAP.ids[k]));
  const mi = +MAP.us[i].dataset.mi, turn = turnOfIdx(s, mi), ans = [...turn].reverse().map(j => s.msgs[j]).find(m => m.md), u = s.msgs[mi];
  if (!u) return;
  p.innerHTML = `<div class="p">${esc(u.user)}</div>${ans ? `<div class="r">${esc(plain(ans.md))}</div>` : ''}<div class="m">Turn ${i + 1} of ${MAP.us.length}${u.secs ? ' · ' + fmtDur(u.secs) : ''}</div>`;
  const tickPos = MAP.ids.length > 1 ? (i / (MAP.us.length - 1)) * (MAP.ids.length - 1) : 0;
  p.classList.add('on'); p.style.top = (forceIdx !== undefined ? tickPos : k) * 11 + 5.5 - 16 + 'px';
}
function mapScrubAt(clientY) {
  const mm = $('mmap'), r = mm.getBoundingClientRect(), n = MAP.us.length;
  if (!n || !r.height) return;
  const h = MAP.ids.length * 11;
  const frac = Math.max(0, Math.min(1, (clientY - r.top) / Math.max(1, h)));
  const idx = Math.max(0, Math.min(n - 1, Math.round(frac * (n - 1))));
  const k = Math.max(0, Math.min(MAP.ids.length - 1, Math.round(frac * (MAP.ids.length - 1))));
  mapGo(idx);
  mapPop(k, idx);
}
// Drag scrubbing through every prompt on the rail (even when >20 turns)
(() => {
  const mm = $('mmap');
  if (!mm) return;
  let dragId = null;
  mm.addEventListener('pointerdown', e => {
    if (e.button !== 0 || !MAP.us.length) return;
    dragId = e.pointerId;
    MAP.drag = true;
    mm.classList.add('dragging');
    mapClose();
    try { mm.setPointerCapture(e.pointerId); } catch {}
    e.preventDefault();
    e.stopPropagation();
    mapScrubAt(e.clientY);
  });
  mm.addEventListener('pointermove', e => {
    if (!MAP.drag || e.pointerId !== dragId) return;
    e.preventDefault();
    mapScrubAt(e.clientY);
  });
  const end = e => {
    if (!MAP.drag || (e && e.pointerId !== dragId)) return;
    MAP.drag = false;
    dragId = null;
    mm.classList.remove('dragging');
    mapPop(null);
  };
  mm.addEventListener('pointerup', end);
  mm.addEventListener('pointercancel', end);
  mm.addEventListener('lostpointercapture', end);
})();
// the long-chat list: every prompt, numbered, with its turn's duration; typing filters, ↑↓ and ↵ pick
function mapList() {
  const mm = $('mmap'), l = $('mlist'), v = mapInView(), q = MAP.q.trim().toLowerCase(), s = current();
  const rows = MAP.us.map((el, i) => ({ i, t: mapPrompt(i), secs: (s.msgs[+el.dataset.mi] || {}).secs })).filter(r => !q || r.t.toLowerCase().includes(q));
  const mark = t => { if (!q) return esc(t); const a = t.toLowerCase().indexOf(q); return esc(t.slice(0, a)) + '<mark>' + esc(t.slice(a, a + q.length)) + '</mark>' + esc(t.slice(a + q.length)); };
  if (!l.classList.contains('on')) {
    l.innerHTML = `<label class="mf">${mi(MI.search, 12)}<input id="mlq" placeholder="Filter your messages" autocomplete="off" spellcheck="false"><span class="mc"></span></label><div class="ms"></div>`;
    l.classList.add('on'); mm.classList.add('open');
  }
  MAP.kb = Math.min(MAP.kb, rows.length - 1);
  l.querySelector('.mc').textContent = q ? `${rows.length} of ${MAP.us.length}` : MAP.us.length;
  const ms = l.querySelector('.ms'), keep = ms.scrollTop;
  ms.innerHTML = rows.length ? rows.map((r, k) => `<div class="mi2 ${v[r.i] ? 'cur' : ''} ${k === MAP.kb ? 'kb' : ''}" data-i="${r.i}"><span class="n">${r.i + 1}</span><span class="t">${mark(r.t)}</span>${r.secs ? `<span class="d">${fmtDur(r.secs)}</span>` : ''}</div>`).join('') : '<div class="mnone">No messages match</div>';
  ms.scrollTop = keep;
  const mr = mm.getBoundingClientRect(), pr = $('paneArea').getBoundingClientRect(), h = l.offsetHeight;
  l.style.top = Math.max(pr.top + 8, Math.min(mr.top + mr.height / 2 - h / 2, pr.bottom - h - 8)) + 'px';
  l.style.left = mr.left - 8 - l.offsetWidth + 'px';
  MAP.list = true;
}
function mapClose() { const l = $('mlist'); if (l) { l.classList.remove('on'); l.innerHTML = ''; } $('mmap').classList.remove('open'); MAP.list = false; MAP.q = ''; MAP.kb = -1; }
