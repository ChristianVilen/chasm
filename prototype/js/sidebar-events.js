// ports and runaway chips act before the line they sit on: a port opens in the browser, a chip opens its process's menu
document.addEventListener('click', e => {
  const c = e.target.closest('[data-port],[data-proc],[data-procmenu],[data-row],[data-res],[data-wtnew],[data-wtmore]'); if (!c) return;
  e.stopPropagation(); e.preventDefault(); hidePeek(); if (S.menu) closeMenu();
  const d = c.dataset, r = c.getBoundingClientRect();
  if (d.res !== undefined) return S.procs ? closeProcs() : openProcs();
  // a worktree header's hover strip: a new shell there, and the menu to open it elsewhere
  if (d.wtnew) return openTerm(WORKTREES.find(x => x.id === d.wtnew));
  if (d.wtmore) return openMenu('wt', d.wtmore, null, r.left, r.bottom + 4);
  if (d.port) return toast(`Opened http://localhost:${d.port}`, 'in the default browser');
  if (d.row) return openMenu('row', d.row, null, r.left, r.bottom + 4);
  openMenu('proc', d.proc || d.procmenu, null, r.left, r.bottom + 4, d.pid ? { pid: +d.pid } : {});
}, true);
$('list').addEventListener('contextmenu', e => {
  const c = e.target.closest('[data-port],[data-proc],[data-procmenu],[data-row]'); if (!c) return;
  e.preventDefault(); e.stopImmediatePropagation(); const d = c.dataset;
  if (d.row) return openMenu('row', d.row, null, e.clientX, e.clientY);
  openMenu('proc', d.proc || d.procmenu, null, e.clientX, e.clientY, d.port ? { port: +d.port } : d.pid ? { pid: +d.pid } : {});
}, true);
// hovering a sidebar row a moment previews its last exchange; hovering a worktree's header shows what runs in it
$('list').addEventListener('mouseover', e => {
  const wh = e.target.closest('.wth[data-wtm]');
  if (wh) { if (peekId === 'w:' + wh.dataset.wtm) return; hidePeek(); peekId = 'w:' + wh.dataset.wtm; peekT = setTimeout(() => showWPeek(wh), 450); return; }
  if (e.target.closest('.ports,.heat')) return;
  const r = e.target.closest('[data-sel]');
  if (!r || e.target.closest('.racts')) { if (!r) hidePeek(); return; }
  if (peekId === r.dataset.sel) return;
  hidePeek(); peekId = r.dataset.sel; peekT = setTimeout(() => showPeek(r), 450);
});
$('list').addEventListener('mouseleave', hidePeek);
$('list').addEventListener('scroll', hidePeek, true);
$('list').addEventListener('mousedown', hidePeek);
$('list').addEventListener('contextmenu', e => {
  const ph = e.target.closest('[data-ftoggle],[data-proj]'); if (ph) { e.preventDefault(); return openMenu('proj', ph.dataset.ftoggle || ph.dataset.proj, null, e.clientX, e.clientY); }
  const wh = e.target.closest('[data-wtm]'); if (wh) { e.preventDefault(); return openMenu('wt', wh.dataset.wtm, null, e.clientX, e.clientY); }
  const r = e.target.closest('[data-sel]'); if (!r) return;
  const s = SESSIONS.find(x => x.id === r.dataset.sel); if (!s || s.draft) return;
  e.preventDefault(); openMenu('row', s.id, null, e.clientX, e.clientY);
});
document.addEventListener('mouseover', e => {
  const u = e.target.closest('[data-use],[data-res]'), tip = $('utip');
  if (!u || (S.procs && u.dataset.res !== undefined)) return tip.classList.remove('on', 'rtip');
  tip.innerHTML = u.dataset.use ? usageTip(USAGE[S.profile][+u.dataset.use]) : resTip(); tip.classList.toggle('rtip', !u.dataset.use); tip.classList.add('on');
  const r = u.getBoundingClientRect(); tip.style.left = Math.max(8, Math.min(r.left, innerWidth - tip.offsetWidth - 8)) + 'px'; tip.style.top = r.top - tip.offsetHeight - 8 + 'px';
});
