// ---------- events ----------
document.addEventListener('click', e => {
  const t = e.target.closest('[data-mact],[data-needs],[data-snz],[data-archive],[data-dclose],[data-wake],[data-sel],[data-layout],[data-profile],[data-filter],[data-open],[data-group],[data-tool],[data-act],[data-term],[data-rm],[data-gone],[data-ans],[data-fopt],[data-fgo],[data-adhoc],[data-harness],[data-jump],[data-lpick],[data-lmode],[data-lharn],[data-ftoggle],[data-elsewhere],[data-copen],[data-full],[data-wclose],[data-win],[data-gowin],[data-open-commit]');
  if (S.profMenu && !e.target.closest('#profArea')) { S.profMenu = false; renderChrome(); }
  if (S.menu && !e.target.closest('#menu')) { const same = t?.dataset.act === S.menu.kind + 'Menu'; closeMenu(); if (same) return; if (t && (t.dataset.needs || t.dataset.snz || t.dataset.act === 'hbMenu' || t.dataset.act === 'modelMenu' || t.dataset.act === 'handoverMenu' || t.dataset.act === 'locMenu' || t.dataset.act === 'modeMenu' || t.dataset.act === 'effortMenu')) return; }
  if (!t) {
    if (['pick', 'launch', 'rmdlg', 'autodlg', 'themedlg', 'updatedlg', 'rootdlg', 'diagreportdlg'].includes(e.target.id)) {
      e.target.classList.remove('on');
      if (e.target.id === 'rmdlg') S.rm = null;
      if (e.target.id === 'autodlg') S.autoOpen = null;
    }
    return;
  }
  const d = t.dataset;
  if (d.mact) return menuAct(d.mact, d.v);
  if (d.needs) return openMenu('needs', d.needs, t);
  if (d.snz) { e.stopPropagation(); return openMenu('row', d.snz, t); }
  if (d.archive) return archive(SESSIONS.find(x => x.id === d.archive));
  if (d.wake) { SESSIONS.find(x => x.id === d.wake).snooze = null; return renderList(); }
  if (d.dclose) return closeDraft(SESSIONS.find(x => x.id === d.dclose));
  if (d.term) { const w = WORKTREES.find(x => x.id === d.term); return toast('Opening terminal', `cd ${pathOf(w)}  # ${S.profile} profile environment`); }
  if (d.rm) return openRemove(d.rm);
  if (d.ftoggle) { S.fopen[d.ftoggle] = !fOpen(d.ftoggle); return renderList(); }
  if (d.elsewhere) return openMenu('elsewhere', null, t);
  if (d.copen) { S.open[d.copen] = !S.open[d.copen]; return renderMain(true); }
  if (d.full) { S.open['full:' + d.full] = true; return renderMain(true); }
  if (d.jump) return jump(d.jump);
  if (d.adhoc) return openLauncher(d.adhoc);
  if (d.lpick) return pickItem(+d.lpick);
  if (d.dprof) return answerProfile(d.dprof);
  if (d.lmode) { L.newWt = d.lmode === 'new'; renderLauncher(); return $('lQ').focus(); }
  if (d.lharn) { L.harness = d.lharn; L.picked = true; renderLauncher(); return $('lQ').focus(); }
  if (d.harness) { if (!harnOk(d.harness)) return toast(`${hname(d.harness)} is unavailable`, harnTip(d.harness)); setDraftHarness(current(), d.harness); return $('input').focus(); }
  if (d.ans) { const s = current(), m = lastMsg(s); return m.ask && answer(s, m.opts[d.ans].l); }
  if (d.fopt) { const s = current(), m = lastMsg(s); return m.form && formPick(s, +d.fopt); }
  if (d.fgo) { const s = current(), m = lastMsg(s); if (m.form) { m.fi = +d.fgo; renderMain(true); } return; }
  if (d.gone) { S.gone = d.gone; return render(); }
  if (d.wclose) { e.stopPropagation(); return dropWin(curWt(), +d.wclose); }
  if (d.win) return winGo(+d.win);
  if (d.gowin) { const [wid, i] = d.gowin.split(':'); return goWin(WORKTREES.find(x => x.id === wid), i === '' ? undefined : +i); }
  if (d.openCommit) { const [wid, sha] = d.openCommit.split(':'); if (typeof openChangesForCommit === 'function') openChangesForCommit(wid, sha); return; }
  if (d.sel) { select(d.sel); if (wtSel(d.sel)) paneFocus(curLayout().focus); return; }
  if (d.layout) { S.layout = d.layout; return render(); }
  if (d.profile) return setProfile(d.profile);
  if (d.filter) { S.filter = d.filter; return renderList(); }
  if (d.open) { S.open[d.open] = !S.open[d.open]; return renderList(); }
  if (d.group) { S.closedGroups[d.group] = !S.closedGroups[d.group]; return renderList(); }
  if ('tool' in d) { S.open['tool:' + d.tool] = t.parentElement.classList.toggle('open'); return; }
  const s = current();
  ({
    hist: () => S.hist ? closeHistory() : openHistory(),
    toggleSidebar: () => typeof toggleSidebar === 'function' ? toggleSidebar() : (S.sidebarHidden = !S.sidebarHidden, document.body.classList.toggle('sidebar-hidden', S.sidebarHidden)),
    openProject: () => typeof openLauncher === 'function' ? openLauncher('project') : openLauncher(),
    sortMenu: () => openMenu('sort', null, t),
    attach: () => typeof openAttachPicker === 'function' ? openAttachPicker() : $('attachFile')?.click(),
    openDiagnostics: () => typeof openDiagnostics === 'function' ? openDiagnostics() : toast('Diagnostics'),
    closeDiagnostics: () => typeof closeDiagnostics === 'function' ? closeDiagnostics() : $('diagPage')?.classList.remove('on'),
    openUpdate: () => typeof openUpdateSheet === 'function' ? openUpdateSheet() : toast('Updates'),
    openRootSheet: () => typeof openRootSheet === 'function' ? openRootSheet() : toast('Add project root…'),
    openThemePicker: () => typeof openThemePicker === 'function' ? openThemePicker() : toast('Theme picker'),
    toggleBrowser: () => typeof toggleBrowser === 'function' ? toggleBrowser() : $('mhead').querySelector('[data-page-toggle]')?.click(),
    pickAllProf: () => { S.pickAllProfiles = !S.pickAllProfiles; S.pickI = 0; renderPicker(); $('pickQ')?.focus(); },
    toNew: () => { const d = $('conv')?.querySelector('.newdiv'); if (d) d.scrollIntoView({ behavior: 'smooth', block: 'center' }); const np = $('newpill'); if (np) np.hidden = true; S.newPill = false; },
    retryFailed: () => {
      if (!s) return;
      const last = [...s.msgs].reverse().find(m => m.user !== undefined);
      if (last && typeof reply === 'function') { s.off = null; reply(s, FOLLOW, genericSteps()); render(); }
      else toast('Retrying last prompt…');
    },
    copyCheckout: () => { if (!s) return; const p = pathOf(wtOf(s)); navigator.clipboard?.writeText(p).catch(() => {}); toast('Copied path', p); },
    recreateCheckout: () => { const w = curWt(); if (w) { w.deleted = false; render(); toast('Recreated worktree', w.name); } },
    restoreCheckout: () => { const w = curWt(); if (typeof openRemoved === 'function' && w) openRemoved(w.project); else toast('Restore checkout'); },
    archiveCheckout: () => { if (s) archive(s); },
    checkoutCancel: () => { S.checkoutConfirm = null; renderComposer(); },
    checkoutConfirm: () => {
      const act = S.checkoutConfirm; S.checkoutConfirm = null;
      if (act === 'archive' && s) archive(s);
      else if (act === 'recreate' && curWt()) { curWt().deleted = false; toast('Recreated worktree', curWt().name); }
      render();
    },
    allProf: () => { S.allProf = !S.allProf; renderList(); },
    autoAllProf: () => { S.autoAllProf = !S.autoAllProf; renderAutos(); },
    focus: () => setFocus(!focused()),
    unfocus: () => setFocus(false),
    profmenu: () => S.profMenu ? (S.profMenu = false, renderChrome()) : openProfMenu(),
    pick: openPicker, adhoc: () => newAgent(), restart, simMenu: () => openMenu('sim', null, $('status').querySelector('[data-act=simMenu]')),
    termhere: () => openTerm(wtOf(s)),
    newwin: () => openMenu('new', null, t), archivedMenu: () => openMenu('archived', null, t), connRetry,
    emptyShell: () => openTerm(curWt()), emptyAgent: () => newAgent(), popup: popShell,
    allow: () => decide(true), deny: () => decide(false),
    allowAlways: () => { s.allow = [...new Set([...(s.allow || []), lastMsg(s).cmd])]; decide(true); },
    agyLogin: () => { openTerm(wtOf(s)); toast('Sign in to agy', 'Run agy in this terminal, then try the turn again'); },
    agyRetry: () => { if (!harnOk('agy', profOf(s))) return toast('agy is unavailable', harnTip('agy', profOf(s))); s.msgs = s.msgs.filter(x => !x.signin); s.end = null; reply(s, "Two buckets in staging have no `owner` tag: `stg-exports-tmp` and `stg-athena-results`.\n\nThe Terraform adds `owner = \"data-platform\"` to both through the shared `tags` local, so the next plan shows two in-place updates."); render(); },
    send: () => send(), steer: () => send(true), fsubmit: () => formSubmit(s), fother: () => $('input').focus(), stop: () => stop(s), force: () => finishStop(s, true),
    speedMenu: () => composerMenu(s, 'speed'), speedPick: () => chooseSpeed(s, d.tier),
    mcpMenu: () => composerMenu(s, 'mcp'),
    mcpRefresh: () => {
      for (const r of mcpRows(s)) if (r.waiting) Object.assign(r, { status: 'Connected', waiting: false });
      renderComposer(); composerMenu(s, 'mcp');
    },
    mcpLogin: () => {
      const row = mcpRows(s)[+d.i];
      if (row.waiting) Object.assign(row, { waiting: false, status: 'Connected' });
      else row.waiting = true;
      renderComposer(); composerMenu(s, 'mcp');
    },
    goalToggle: () => { s.goal.paused = !s.goal.paused; renderComposer(); },
    goalClear: () => { s.goal = null; renderComposer(); },
    latest: () => { $('conv').scrollTop = $('conv').scrollHeight; },
    tasks: () => { S.tasksOpen = !S.tasksOpen; renderComposer(); },
    unpaste: () => { S.paste = null; renderComposer(); $('input').focus(); },
    pasteopen: viewPaste, pastetext: pasteAsText,
    copydiff: () => { typeof flashCopyBtn === 'function' && flashCopyBtn(t); toast('Copied the diff', 'Unified diff for every file this turn changed'); },
    rewind: () => openRewind(s, +d.i), undoRewind: () => undoRewind(s),
    rewindOk: doRewind, rewindFiles: () => doRewind(true), rewindNo: closeRewind,
    qedit: () => { restoreComposer(s, s.queue.splice(+d.i, 1)[0]); },
    qrm: () => { s.queue.splice(+d.i, 1); renderMain(true); },
    qsend: () => { const q = s.queue.splice(+d.i, 1)[0]; if (busy(s)) { closeTurn(s); s.msgs.push({ ...q, steer: true }); s.t0 = Date.now(); } else { s.msgs.push(q); reply(s, FOLLOW, genericSteps()); } render(); },
    qresume: () => { s.qpaused = false; if (!busy(s) && s.queue.length) { s.msgs.push(s.queue.shift()); reply(s, FOLLOW, genericSteps()); } render(); },
    term: () => paneSplit('row', 'chat'),
    undo, apCancel: () => answerProfile(null), rmCancel: () => { S.rm = null; $('rmdlg').classList.remove('on'); },
    rmOk: () => { S.rm.br = $('rmBr').checked; rmRun(S.rm); }, rmAgain: () => openRemove(S.rm.wid),
    hbMenu: () => openMenu('hbeats', s.id, t),
    wakeCancel: () => wakeCancel(s, t.dataset.v),
    takeover: () => { s.unatt.taken = true; render(); toast(`You took over ${s.auto.name}`, `chasm leaves requests to you ${busy(s) || s.state === 'approval' ? 'until this turn ends' : 'through your next turn'}`); },
    autosOpen: openAutos, autoClose: closeAutos,
    autoSel: () => { if (e.target.closest('button')) return; Object.assign(S.autoOpen, { sel: d.v, all: false, prompt: false }); renderAutos(); },
    autoBack: () => { Object.assign(S.autoOpen, { sel: null, all: false }); renderAutos(); },
    autoAll: () => { S.autoOpen.all = !S.autoOpen.all; renderAutos(); },
    autoPrompt: () => { S.autoOpen.prompt = !S.autoOpen.prompt; renderAutos(); },
    autoPause: () => { const a = autoNamed(d.v); a.paused = !a.paused; renderAutos(); renderChrome(); toast(`${a.paused ? 'Paused' : 'Resumed'} ${a.name}`, a.paused ? 'Slots while paused are not recorded or caught up' : `Next run ${whenAt(a.next)}`); },
    autoRun: () => autoRunNow(autoNamed(d.v)),
    autoGo: () => { const x = SESSIONS.find(y => y.id === d.v); closeAutos(); goSession(x); },
    modelMenu: () => openMenu('model', s.id, t), handoverMenu: () => openMenu('handover', s.id, t), locMenu: () => openMenu('wt', wtOf(s).id, t), modeMenu: () => openMenu('mode', s.id, t), effortMenu: () => openMenu('effort', s.id, t),
    findPrev: () => runFind(-1), findNext: () => runFind(1), findClose: () => closeFind(),
    quote: () => quoteSel(),
    copymsg: () => { typeof flashCopyBtn === 'function' && flashCopyBtn(t); toast('Copied the reply', 'As Markdown'); },
    copyquote: () => { typeof flashCopyBtn === 'function' && flashCopyBtn(t); toast('Copied quote'); },
    btwClose: () => btwClose(s),
    btwQuote: () => { const el = $('input'), v = el.value.replace(/\s+$/, ''), q = s.btw.qa[+d.i].a.split('\n').map(l => l ? '> ' + l : '>').join('\n'); el.value = (v ? v + '\n\n' : '') + q + '\n\n'; el.focus(); el.setSelectionRange(el.value.length, el.value.length); el.dispatchEvent(new Event('input')); },
    fork: () => { const f = fork(s, +d.i); select(f.id); toast('Forked into a new session', `Up to this reply · “${s.title}” is unchanged`); $('input').focus(); },
    bgdetails: () => { S.bgOpen = !S.bgOpen; renderComposer(); },
    bgstop: () => { const c = s.bg.cmd; s.bg = null; s.msgs.push({ note: `Stopped ${c}` }); S.bgOpen = false; render(); },
    stash: () => { S.stashOpen = !S.stashOpen; renderComposer(); },
    unstash: () => { restoreComposer(s, s.stash.splice(+d.i, 1)[0]); },
    stashrm: () => { s.stash.splice(+d.i, 1); if (!s.stash.length) S.stashOpen = false; renderComposer(); },
    setupStop: () => setupStop(s), setupRetry: () => setupRetry(s), setupGoOn: () => setupGoOn(s),
    tui: () => toast('Resuming in the CLI', s.harness === 'claude' ? `${envPrefix()}claude --resume ${s.id}` : `PI_CODING_AGENT_DIR=${PROFILES[S.profile].env.PI_CODING_AGENT_DIR} pi --session ${s.id}`),
  })[d.act]?.();
});
$('q').addEventListener('click', e => {
  e.preventDefault();
  $('q').blur();
  if (typeof openSearch === 'function' && !$('ssdlg')?.classList.contains('on')) openSearch();
});
$('q').closest('.search')?.addEventListener('click', e => {
  if (e.target === $('q')) return;
  e.preventDefault();
  $('q').blur();
  if (typeof openSearch === 'function' && !$('ssdlg')?.classList.contains('on')) openSearch();
});
$('q').addEventListener('keydown', e => { if (e.key === 'Enter') { e.preventDefault(); document.querySelector('#list [data-adhoc], #list [data-sel]')?.click(); } });
document.addEventListener('change', e => { if (e.target.id === 'rmBr' && S.rm) { S.rm.br = e.target.checked; return renderRemove(); } if ('draftwt' in e.target.dataset) { current().wt = e.target.value; renderList(); renderMain(); $('input').focus(); } });
$('lQ').addEventListener('input', () => { L.i = 0; NP.err = null; renderLauncher(); });
$('pickQ').addEventListener('input', () => { S.pickI = 0; renderPicker(); });
// the pointer moves the profile menu's highlight, so the keys and the mouse never show two rows lit
$('profArea').addEventListener('mousemove', e => { const r = e.target.closest('[data-pi]'); if (r && +r.dataset.pi !== S.profI) { S.profI = +r.dataset.pi; renderChrome(); } });
