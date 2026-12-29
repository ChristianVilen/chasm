document.addEventListener('keydown', e => {
  if ($('launch').classList.contains('on')) {
    const m = e.metaKey || e.ctrlKey, down = e.key === 'ArrowDown' || (e.ctrlKey && e.key === 'n'), up = e.key === 'ArrowUp' || (e.ctrlKey && e.key === 'p');
    if (e.key === 'Escape') return $('launch').classList.remove('on');
    if (L.stage === 1) {
      if (down || up) { e.preventDefault(); L.i += down ? 1 : -1; return renderLauncher(); }
      const mk = (L.items[L.i] || {}).np, makes = mk === 'create' || mk === 'init';
      if (e.key === 'Enter' && e.metaKey && !e.ctrlKey && makes) { e.preventDefault(); return npPick(L.i, false, true); }
      if (e.key === 'Enter' && e.metaKey && !e.ctrlKey && L.harness !== 'term') { e.preventDefault(); L.harness = 'term'; return pickItem(L.i, false); }
      if (e.key === 'Enter') { e.preventDefault(); return pickItem(L.i, m); }
      if (e.key === 'Tab') { e.preventDefault(); const it = L.items[L.i]; if (it && it.dir) { $('lQ').value = it.dir.path + '/'; L.i = 0; renderLauncher(); } return; }
    } else {
      if (e.key === 'Tab') { e.preventDefault(); if (e.shiftKey) cycleHarn(); else if (canNewWt()) L.newWt = !L.newWt; return renderLauncher(); }
      if (e.key === 'Backspace' && !$('lQ').value) { e.preventDefault(); L.stage = 1; L.newWt = false; L.dir = null; return renderLauncher(); }
      if (e.key === 'Enter') { e.preventDefault(); return L.newWt && !$('lQ').value.trim() ? null : launch(m); }
    }
    return;
  }
  const typing = ['INPUT', 'TEXTAREA', 'SELECT'].includes(document.activeElement.tagName), inSearch = document.activeElement === $('q');
  const mod = e.metaKey || e.ctrlKey;
  if (e.key === 'Escape') {
    for (const id of ['themedlg', 'updatedlg', 'rootdlg', 'diagreportdlg']) {
      const el = $(id);
      if (el && el.classList.contains('on')) { e.preventDefault(); el.classList.remove('on'); return; }
    }
    const diag = $('diagPage');
    if (diag && diag.classList.contains('on')) {
      e.preventDefault();
      return typeof closeDiagnostics === 'function' ? closeDiagnostics() : diag.classList.remove('on');
    }
  }
  if (e.ctrlKey && e.metaKey && !e.altKey && !e.shiftKey && e.code === 'KeyS') {
    e.preventDefault();
    return typeof toggleSidebar === 'function' ? toggleSidebar() : (S.sidebarHidden = !S.sidebarHidden, document.body.classList.toggle('sidebar-hidden', S.sidebarHidden));
  }
  if (e.shiftKey && e.metaKey && !e.ctrlKey && !e.altKey && e.code === 'KeyB') {
    e.preventDefault();
    return typeof maximiseChanges === 'function' ? maximiseChanges() : chgMax();
  }
  if (e.shiftKey && e.metaKey && !e.ctrlKey && !e.altKey && e.code === 'KeyM') {
    e.preventDefault();
    return typeof annotatePage === 'function' ? annotatePage() : undefined;
  }
  if (S.rewind && !POP && !S.prefix && !S.menu && !typing && !termHasKeys() && rewindKey(e)) return;
  // a direct key is bound everywhere, a focused terminal and the composer included
  if (!POP && !S.prefix && !$('pal').classList.contains('on') && keysTake(e, 'direct')) return;
  if ((POP || S.prefix || (termHasKeys() && !e.metaKey && (e.ctrlKey || e.altKey))) && paneKey(e)) return;
  if (mod && e.key === 'p') {
    e.preventDefault();
    const ks = Object.keys(PROFILES);
    if (!S.profMenu) { openProfMenu(); S.profI = (ks.indexOf(S.profile) + 1) % ks.length; return renderChrome(); }
    S.profI = (S.profI + 1) % ks.length; return renderChrome();
  }
  if (S.profMenu) {
    const ks = Object.keys(PROFILES);
    const down = e.key === 'ArrowDown' || (e.ctrlKey && e.key === 'n');
    const up = e.key === 'ArrowUp' || (e.ctrlKey && e.key === 'p');
    if (down || up) { e.preventDefault(); S.profI = (S.profI + (down ? 1 : -1) + ks.length) % ks.length; return renderChrome(); }
    if (e.key === 'Enter') { e.preventDefault(); return setProfile(ks[S.profI]); }
    if (e.key === 'Escape') { S.profMenu = false; return renderChrome(); }
    return;
  }
  if (S.menu && e.key === 'Escape') { e.preventDefault(); return closeMenu(); }
  if (S.askProf) { const ks = Object.keys(PROFILES); if (e.key === 'Escape') answerProfile(null); else if (ks[+e.key - 1]) { e.preventDefault(); answerProfile(ks[+e.key - 1]); } return; }
  if (S.rm) {
    const hit = sel => { const b = $('rmdlg').querySelector(sel); if (b && !b.disabled) { e.preventDefault(); b.click(); } };
    if (e.key === 'Escape') { S.rm = null; $('rmdlg').classList.remove('on'); }
    else if (e.key === 'Enter' && e.shiftKey) { e.preventDefault(); S.rm.br = true; hit('[data-act="rmOk"]'); }
    else if (e.key === 'Enter') hit('[data-act="rmOk"]');
    else if (e.key === 't') hit('[data-term]');
    else if (e.key === 's') hit('[data-rmstopall]');
    else if (e.key === 'r') hit('[data-act="rmAgain"]');
    else if ((e.key === 'b' || e.key === 'u') && $('rmBr')) { e.preventDefault(); S.rm.br = !$('rmBr').checked; renderRemove(); }
    return;
  }
  if (S.rr || (S.cl && S.cl.on)) { if (e.key === 'Escape') clEsc(); return; }
  if (S.autoOpen) { if (e.key === 'Escape') { if (S.autoOpen.all) S.autoOpen.all = false; else if (S.autoOpen.sel) S.autoOpen.sel = null; else return closeAutos(); renderAutos(); } return; }
  if (paneKey(e)) return;
  if (mod && e.key === 'f') { e.preventDefault(); return openFind(); }
  if (mod && e.key === 's') { // stash what you are typing; it is not sent
    e.preventDefault(); const s = current();
    if (!s || !stashComposer(s)) return toast('Nothing to stash', 'Stash keeps what you are typing for later');
    composing(); renderComposer(); return toast('Stashed', 'Find it under Stash above the composer');
  }
  if (mod && e.key === 'z' && !typing) {
    if (S.undo && !S.undo.btn) { e.preventDefault(); return undo(); }
    if (typeof undoLatestToast === 'function' && undoLatestToast()) { e.preventDefault(); return; }
  }
  if (mod && e.key === 't') { e.preventDefault(); return newAgent(); } // a blank session in this worktree; new-agent-in asks where
  if (mod && e.key === 'k') { e.preventDefault(); return openSearch(); }
  if (mod && e.key === 'n') { e.preventDefault(); return newWorktreeDraft(); } // flips a blank session's location to a new worktree; no dialog
  if (mod && e.key === 'j') {
    e.preventDefault();
    if ($('pick').classList.contains('on') && multi()) {
      S.pickAllProfiles = !S.pickAllProfiles; S.pickI = 0; return renderPicker();
    }
    return openPicker();
  }
  if ((e.altKey || (e.metaKey && !e.ctrlKey && !e.shiftKey)) && /^Digit[1-9]$/.test(e.code) && S.winIds[e.code[5] - 1]) { e.preventDefault(); return selectRow(S.winIds[e.code[5] - 1]); }
  // ⌥↑ / ⌥↓ step through the current project's sidebar lines and wrap, from anywhere, including the composer
  if (e.altKey && (e.key === 'ArrowDown' || e.key === 'ArrowUp')) { e.preventDefault(); return stepRow(e.key === 'ArrowDown' ? 1 : -1); }
  if ($('pick').classList.contains('on')) {
    if (e.key === 'Escape') return $('pick').classList.remove('on');
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); S.pickI += e.key === 'ArrowDown' ? 1 : -1; return renderPicker(); }
    if (e.key === 'Enter') { e.preventDefault(); const it = S.pickItems[S.pickI]; return it && (it.w ? goWin(it.w, it.i) : it.s ? select(it.s.id) : jump(it.p.id)); }
    return;
  }
  const cs = current(), lm = cs ? lastMsg(cs) : {};
  if (e.key === 'Escape' && (!typing || document.activeElement === $('input')) && rewindEscape(e, cs)) return;
  if ((e.altKey || e.metaKey) && e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); return decide(true); }
  if (cs && chatInView(cs) && !typing && !mod && !e.altKey && !lm.form && !lm.ask && /^[1-9]$/.test(e.key) && sidebarQuestion(cs)) {
    e.preventDefault(); return pickInline(sidebarQuestion(cs), +e.key - 1);
  }
  if (e.key === 'Escape' && (lm.form || lm.ask) && document.activeElement === $('input')) {
    e.preventDefault(); $('input').blur(); return;
  }
  // digits answer a pending question; on a form they answer the open question, and the last digit is "Something else"
  if (lm.form && !typing && !mod && !e.altKey && /^[1-9]$/.test(e.key) && +e.key <= lm.form[lm.fi].opts.length + 1 && chatInView(cs)) {
    e.preventDefault(); e.stopImmediatePropagation();
    if (+e.key > lm.form[lm.fi].opts.length) return $('input').focus();
    return formPick(cs, +e.key - 1);
  }
  if (lm.form && !typing && e.key === 'Enter' && chatInView(cs)) { e.preventDefault(); return formNext(cs); }
  if (lm.ask && !typing && !mod && !e.altKey && /^[1-9]$/.test(e.key) && +e.key <= lm.opts.length && chatInView(cs)) {
    e.preventDefault(); e.stopImmediatePropagation(); S.qpick = +e.key - 1; renderMain(true);
    return setTimeout(() => { if (lastMsg(cs).ask && S.qpick !== null) answer(cs, lm.opts[S.qpick].l); }, 200);
  }
  if (e.key === 'Escape') {
    if (S.profMenu) { S.profMenu = false; return renderChrome(); }
    if (inSearch) { S.q = $('q').value = ''; $('q').blur(); return renderList(); }
    if ($('input').value || hasAttachments()) return;
    if (document.activeElement === $('input') && cs && inTurn(cs)) { e.preventDefault(); return stop(cs); }
    if (!typing) return lm.approval ? decide(false) : cs && busy(cs) ? stop(cs) : undefined;
  }
  if (e.key === 'Enter' && !typing) return decide(true);
  if ((e.key === 'ArrowDown' || e.key === 'ArrowUp') && (!typing || inSearch)) {
    e.preventDefault();
    const ids = [...new Set([...document.querySelectorAll('#list [data-sel]')].map(x => x.dataset.sel))]; if (!ids.length) return;
    const i = ids.indexOf(S.sel[S.profile]), j = Math.max(0, Math.min(ids.length - 1, i + (e.key === 'ArrowDown' ? 1 : -1)));
    select(ids[i < 0 ? 0 : j]);
    document.querySelector('#list .sel')?.scrollIntoView({ block: 'nearest' });
  }
});
