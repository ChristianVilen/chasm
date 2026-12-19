// ---------- sidebar events ----------
let dragState = null, dropLineEl = null;
function ensureDropLine() {
  if (!dropLineEl) { dropLineEl = document.createElement('div'); dropLineEl.className = 'drop-line'; dropLineEl.hidden = true; document.body.appendChild(dropLineEl); }
  return dropLineEl;
}
function clearDrag() {
  if (dragState && dragState.el) dragState.el.classList.remove('dragging');
  dragState = null;
  if (dropLineEl) dropLineEl.hidden = true;
}
function showDropLine(rect, before) {
  const el = ensureDropLine();
  el.style.left = rect.left + 'px';
  el.style.width = Math.max(40, rect.width) + 'px';
  el.style.top = (before ? rect.top - 1 : rect.bottom - 1) + 'px';
  el.hidden = false;
}
function visibleSessionIds() {
  return [...new Set([...document.querySelectorAll('#list [data-sel]')].map(el => el.dataset.sel).filter(id => id && !wtSel(id)))];
}
function sameProjectWorktreeIds(pid) {
  return [...document.querySelectorAll(`#list .wtc[data-pid="${pid}"]`)].map(el => el.dataset.wtId);
}
function sameWtTabEls(wid) {
  return [...document.querySelectorAll(`#list [data-drag-tab^="${wid}:"]`)];
}
$('list').addEventListener('click', e => {
  const toggle = e.target.closest('[data-workers]');
  if (toggle) {
    const { workers, target } = toggle.dataset;
    if (foldedWorkers.has(workers)) foldedWorkers.delete(workers);
    else foldedWorkers.set(workers, S.sel[S.profile]);
    hidePeek();
    return target ? select(target) : renderList();
  }
  const stat = e.target.closest('[data-stat]');
  if (stat) {
    CH.scope = stat.dataset.stat;
    if (stat.closest('.worker')) setTimeout(() => chgToggle(true));
  }
});
$('list').addEventListener('dblclick', e => {
  if (e.target.closest('input, button, .fchev, .npill, .pr, .wacts, .racts')) return;
  const ph = e.target.closest('[data-ftoggle-dbl]');
  if (!ph) return;
  const pid = ph.dataset.ftoggleDbl;
  S.fopen[pid] = !fOpen(pid);
  renderList();
});
// Capture-phase actions: sidebar toggle, sort menu, chevron/jump, 3-button wt strip, PR click, mentions, multi-select
document.addEventListener('click', e => {
  const tog = e.target.closest('[data-act="toggleSidebar"]');
  if (tog) { e.stopPropagation(); e.preventDefault(); toggleSidebar(); return; }
  const srt = e.target.closest('[data-act="sortMenu"]');
  if (srt) {
    e.stopPropagation(); e.preventDefault();
    if (S.menu && S.menu.kind === 'sort') return closeMenu();
    const r = srt.getBoundingClientRect();
    return openMenu('sort', null, srt, r.left, r.top - 4);
  }
  if (e.target.closest('#list .prename')) { e.stopPropagation(); return; }
  const chevBtn = e.target.closest('[data-fchev]');
  if (chevBtn) {
    e.stopPropagation(); e.preventDefault();
    const pid = chevBtn.dataset.fchev;
    S.fopen[pid] = !fOpen(pid);
    return renderList();
  }
  const jumpEl = e.target.closest('[data-fjump]');
  if (jumpEl && !e.metaKey && !e.ctrlKey) {
    e.stopPropagation(); e.preventDefault();
    const pid = jumpEl.dataset.fjump;
    S.fopen[pid] = true;
    return jump(pid);
  }
  const prEl = e.target.closest('[data-pr]');
  if (prEl) {
    e.stopPropagation(); e.preventDefault();
    hidePrCard(0);
    const w = WORKTREES.find(x => x.id === prEl.dataset.pr);
    if (w && w.pr) toast(`Opened PR #${w.pr.n}`, w.pr.title || w.name);
    return;
  }
  // Cmd/Ctrl-click mentions on session rows and git worktree headers
  if (e.metaKey || e.ctrlKey) {
    const wh = e.target.closest('#list .wth[data-wtm]');
    if (wh) {
      const w = WORKTREES.find(x => x.id === wh.dataset.wtm);
      if (w && !noGit(w)) {
        e.stopPropagation(); e.preventDefault();
        hidePeek();
        if (typeof window.insertWorktreeMention === 'function') window.insertWorktreeMention(w.id);
        else toast('Inserted worktree mention', w.name);
        return;
      }
    }
    const row = e.target.closest('#list [data-sel]');
    if (row && !wtSel(row.dataset.sel)) {
      e.stopPropagation(); e.preventDefault();
      hidePeek();
      if (typeof window.insertSessionMention === 'function') window.insertSessionMention(row.dataset.sel);
      else toast('Inserted session mention', row.dataset.sel);
      return;
    }
  }
  // Multi-select (Shift-click range, Alt/Option-click toggle) on sidebar sessions
  const selRow = e.target.closest('#list [data-sel]');
  if (selRow && !e.target.closest('.racts, .native-rows, .ports, .heat, .dstat, [data-wake], [data-snz], [data-archive], [data-dclose]')) {
    const sid = selRow.dataset.sel;
    if (!wtSel(sid)) {
      if (e.shiftKey) {
        e.stopPropagation(); e.preventDefault();
        const ids = visibleSessionIds();
        const anchor = S.chosenAnchor || S.sel[S.profile] || sid;
        const a = ids.indexOf(anchor), b = ids.indexOf(sid);
        if (a >= 0 && b >= 0) {
          const [lo, hi] = a <= b ? [a, b] : [b, a];
          S.chosen = ids.slice(lo, hi + 1);
          S.chosenAnchor = anchor;
        } else {
          S.chosen = [sid];
          S.chosenAnchor = sid;
        }
        return renderList();
      }
      if (e.altKey) {
        e.stopPropagation(); e.preventDefault();
        const cur = S.chosen.length ? [...S.chosen] : (S.sel[S.profile] && !wtSel(S.sel[S.profile]) ? [S.sel[S.profile]] : []);
        const idx = cur.indexOf(sid);
        if (idx >= 0) cur.splice(idx, 1); else cur.push(sid);
        S.chosen = cur;
        S.chosenAnchor = sid;
        return renderList();
      }
      if (S.chosen.length) S.chosen = [];
      S.chosenAnchor = sid;
    }
  }
  const c = e.target.closest('[data-port],[data-proc],[data-procmenu],[data-row],[data-res],[data-wtagent],[data-wtterm],[data-wtnew],[data-wtmore]'); if (!c) return;
  e.stopPropagation(); e.preventDefault(); hidePeek(); if (S.menu) closeMenu();
  const d = c.dataset, r = c.getBoundingClientRect();
  if (d.res !== undefined) return S.procs ? closeProcs() : openProcs();
  if (d.wtagent) { select('wt:' + d.wtagent); return typeof newAgent === 'function' ? newAgent() : newAdhoc(d.wtagent); }
  if (d.wtterm || d.wtnew) return openTerm(WORKTREES.find(x => x.id === (d.wtterm || d.wtnew)));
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
// Hover peeks: PR badge (400ms dwell + 350ms grace), worktree header, session row
$('list').addEventListener('mouseenter', () => {
  if (S.sort === 'activity' && !S.sortHeld) captureSortHeld();
});
$('list').addEventListener('mouseover', e => {
  const pr = e.target.closest('.pr[data-pr]');
  if (pr) {
    if (peekId === 'pr:' + pr.dataset.pr) { clearTimeout(prHideT); return; }
    hidePeek();
    peekId = 'pr:' + pr.dataset.pr;
    peekT = setTimeout(() => showPrCard(pr), 400);
    return;
  }
  if (e.target.closest('.native-rows,.wacts,.racts,.ports,.heat,.dstat,.dft,.nwin')) {
    hidePeek(true);
    if ($('peek').classList.contains('pr-card')) hidePrCard(350);
    return;
  }
  const wh = e.target.closest('.wth[data-wtm]');
  if (wh) {
    if (peekId === 'w:' + wh.dataset.wtm) return;
    hidePeek();
    peekId = 'w:' + wh.dataset.wtm;
    peekT = setTimeout(() => showWPeek(wh), 450);
    return;
  }
  const r = e.target.closest('[data-sel]');
  if (!r) { hidePeek(true); if ($('peek').classList.contains('pr-card')) hidePrCard(350); return; }
  if (peekId === r.dataset.sel) return;
  hidePeek();
  peekId = r.dataset.sel;
  peekT = setTimeout(() => showPeek(r), 450);
});
$('list').addEventListener('mouseleave', () => {
  clearTimeout(peekT); peekId = null;
  if ($('peek').classList.contains('pr-card')) hidePrCard(350); else hidePeek();
  if (S.sortHeld) { S.sortHeld = null; if (S.sort === 'activity') renderList(); }
});
$('list').addEventListener('scroll', () => hidePeek(), true);
$('list').addEventListener('mousedown', () => hidePeek());
$('list').addEventListener('contextmenu', e => {
  const ph = e.target.closest('[data-ftoggle-dbl],[data-proj]'); if (ph) { e.preventDefault(); return openMenu('proj', ph.dataset.ftoggleDbl || ph.dataset.proj, null, e.clientX, e.clientY); }
  const wh = e.target.closest('[data-wtm]'); if (wh) { e.preventDefault(); return openMenu('wt', wh.dataset.wtm, null, e.clientX, e.clientY); }
  const r = e.target.closest('[data-sel]'); if (!r) return;
  const sid = r.dataset.sel;
  if (S.chosen.length > 1 && S.chosen.includes(sid)) {
    e.preventDefault();
    return openMenu('rows', null, null, e.clientX, e.clientY);
  }
  const s = SESSIONS.find(x => x.id === sid); if (!s || s.draft) return;
  e.preventDefault(); openMenu('row', s.id, null, e.clientX, e.clientY);
});
// Drag-to-reorder projects, non-main active worktree cards, and tabs within a worktree card (manual sort only)
$('list').addEventListener('dragstart', e => {
  if (S.sort === 'activity') { e.preventDefault(); return; }
  const tab = e.target.closest('[data-drag-tab]');
  if (tab) {
    const [wid, idx] = tab.dataset.dragTab.split(':');
    dragState = { kind: 'tab', wid, idx: +idx, sid: tab.dataset.dragSid || null, el: tab };
    tab.classList.add('dragging');
    e.dataTransfer.effectAllowed = 'move';
    e.dataTransfer.setData('text/plain', tab.dataset.dragTab);
    return;
  }
  const wt = e.target.closest('[data-drag-wt]');
  if (wt && !e.target.closest('[data-sel], .wacts, .pr')) {
    dragState = { kind: 'wt', wid: wt.dataset.dragWt, pid: wt.dataset.dragPid, el: wt };
    wt.classList.add('dragging');
    e.dataTransfer.effectAllowed = 'move';
    e.dataTransfer.setData('text/plain', wt.dataset.dragWt);
    return;
  }
  const proj = e.target.closest('[data-drag-proj]');
  if (proj && !e.target.closest('input, button')) {
    dragState = { kind: 'proj', pid: proj.dataset.dragProj, el: proj };
    proj.classList.add('dragging');
    e.dataTransfer.effectAllowed = 'move';
    e.dataTransfer.setData('text/plain', proj.dataset.dragProj);
    return;
  }
  e.preventDefault();
});
$('list').addEventListener('dragover', e => {
  if (!dragState || S.sort === 'activity') return;
  if (dragState.kind === 'proj') {
    const target = e.target.closest('[data-drag-proj]');
    if (!target) { if (dropLineEl) dropLineEl.hidden = true; return; }
    const els = [...document.querySelectorAll('#list [data-drag-proj]')];
    const from = els.indexOf(dragState.el), to = els.indexOf(target);
    const rect = target.getBoundingClientRect();
    const before = e.clientY < rect.top + rect.height / 2;
    const insertIdx = to + (before ? 0 : 1);
    if (from < 0 || to < 0 || insertIdx === from || insertIdx === from + 1) { if (dropLineEl) dropLineEl.hidden = true; return; }
    e.preventDefault(); e.dataTransfer.dropEffect = 'move';
    dragState.toPid = target.dataset.dragProj; dragState.before = before;
    showDropLine(rect, before);
  } else if (dragState.kind === 'wt') {
    const target = e.target.closest(`.wtc[data-pid="${dragState.pid}"][data-drag-wt]`);
    if (!target) { if (dropLineEl) dropLineEl.hidden = true; return; }
    const els = [...document.querySelectorAll(`#list .wtc[data-pid="${dragState.pid}"][data-drag-wt]`)];
    const from = els.indexOf(dragState.el), to = els.indexOf(target);
    const rect = target.getBoundingClientRect();
    const before = e.clientY < rect.top + rect.height / 2;
    const insertIdx = to + (before ? 0 : 1);
    if (from < 0 || to < 0 || insertIdx === from || insertIdx === from + 1) { if (dropLineEl) dropLineEl.hidden = true; return; }
    e.preventDefault(); e.dataTransfer.dropEffect = 'move';
    dragState.toWid = target.dataset.dragWt; dragState.before = before;
    showDropLine(rect, before);
  } else if (dragState.kind === 'tab') {
    const target = e.target.closest(`[data-drag-tab^="${dragState.wid}:"]`);
    if (!target) { if (dropLineEl) dropLineEl.hidden = true; return; }
    const els = sameWtTabEls(dragState.wid);
    const from = els.indexOf(dragState.el), to = els.indexOf(target);
    const rect = target.getBoundingClientRect();
    const before = e.clientY < rect.top + rect.height / 2;
    const insertIdx = to + (before ? 0 : 1);
    if (from < 0 || to < 0 || insertIdx === from || insertIdx === from + 1) { if (dropLineEl) dropLineEl.hidden = true; return; }
    e.preventDefault(); e.dataTransfer.dropEffect = 'move';
    dragState.toIdx = +target.dataset.dragTab.split(':')[1]; dragState.before = before;
    showDropLine(rect, before);
  }
});
$('list').addEventListener('drop', e => {
  if (!dragState || S.sort === 'activity') return clearDrag();
  e.preventDefault();
  if (dragState.kind === 'proj' && dragState.toPid) {
    const fi = PROJECTS.findIndex(p => p.id === dragState.pid);
    const [moved] = PROJECTS.splice(fi, 1);
    let ti = PROJECTS.findIndex(p => p.id === dragState.toPid);
    if (!dragState.before) ti++;
    PROJECTS.splice(ti, 0, moved);
    clearDrag(); renderList();
    return;
  }
  if (dragState.kind === 'wt' && dragState.toWid) {
    const ids = sameProjectWorktreeIds(dragState.pid);
    const fi = ids.indexOf(dragState.wid);
    if (fi >= 0) {
      ids.splice(fi, 1);
      let ti = ids.indexOf(dragState.toWid);
      if (ti >= 0) {
        if (!dragState.before) ti++;
        ids.splice(ti, 0, dragState.wid);
        S.wtOrder[dragState.pid] = ids;
      }
    }
    clearDrag(); renderList();
    return;
  }
  if (dragState.kind === 'tab' && dragState.toIdx !== undefined) {
    const w = WORKTREES.find(x => x.id === dragState.wid);
    if (w) {
      const W = winsOf(w), from = dragState.idx;
      let to = dragState.toIdx;
      if (from >= 0 && from < W.list.length && to >= 0 && to < W.list.length) {
        const curWin = W.list[W.cur];
        const [moved] = W.list.splice(from, 1);
        if (from < to) to--;
        if (!dragState.before) to++;
        W.list.splice(to, 0, moved);
        const ni = W.list.indexOf(curWin);
        if (ni >= 0) W.cur = ni;
      }
    }
    clearDrag(); renderList();
    if (typeof paintTabs === 'function') paintTabs();
    return;
  }
  clearDrag();
});
$('list').addEventListener('dragend', clearDrag);
document.addEventListener('mouseover', e => {
  const u = e.target.closest('[data-use],[data-res]'), tip = $('utip');
  if (!u || (S.procs && u.dataset.res !== undefined)) return tip.classList.remove('on', 'rtip');
  tip.innerHTML = u.dataset.use ? usageTip(USAGE[S.profile][+u.dataset.use]) : resTip(); tip.classList.toggle('rtip', !u.dataset.use); tip.classList.add('on');
  const r = u.getBoundingClientRect(); tip.style.left = Math.max(8, Math.min(r.left, innerWidth - tip.offsetWidth - 8)) + 'px'; tip.style.top = r.top - tip.offsetHeight - 8 + 'px';
});
