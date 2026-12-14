// ---------- menus ----------
// the snoozes, in 24-hour time: in three hours, this evening at 19:00 while that is more than an hour away,
// tomorrow at 9:00 and, unless that is tomorrow, next Monday at 9:00
function snoozeOpts() {
  const now = new Date(), tm = d => `${d.getHours()}:${String(d.getMinutes()).padStart(2, '0')}`, wd = d => d.toLocaleDateString('en-US', { weekday: 'short' });
  const h3 = new Date(+now + 3 * 3600e3), eve = new Date(now), tom = new Date(now), nw = new Date(now);
  eve.setHours(19, 0, 0, 0); tom.setDate(tom.getDate() + 1); tom.setHours(9, 0, 0, 0); nw.setDate(nw.getDate() + ((8 - nw.getDay()) % 7 || 7)); nw.setHours(9, 0, 0, 0);
  return [['3h', 'In 3 hours', tm(h3), +h3], ...(eve - now > 3600e3 ? [['eve', 'This evening', tm(eve), +eve]] : []), ['tom', 'Tomorrow', `${wd(tom)} ${tm(tom)}`, +tom], ...(now.getDay() !== 0 ? [['week', 'Next week', `${wd(nw)} ${tm(nw)}`, +nw]] : [])];
}
// when a snooze ends, briefly: in 5m, in 3h, in 2d; rounded up, so never "now" before it ends
function wakesIn(at) {
  const m = Math.ceil((at - Date.now()) / 60e3);
  return m <= 0 ? 'waking' : m < 60 ? `in ${m}m` : m < 1440 ? `in ${Math.floor(m / 60)}h` : `in ${Math.floor(m / 1440)}d`;
}
const waitingIn = pid => profSessions().filter(s => live(s) && !s.snooze && wtOf(s).project === pid && needsYou(s));
// what an agent needs from you, in a line
function attnText(x) {
  const k = waitOf(x), lm = k === 'ask' && sidebarQuestion(x) || lastMsg(x);
  return k === 'approve' ? `<span class="mono">$ ${esc(lm.cmd)}</span>` : k === 'ask' ? (lm.form ? formSummary(lm) : `${esc(lm.inline || lm.ask)} · ${lm.opts.length} options`) : k === 'failed' ? (lm.signin ? 'agy is signed out' : x.off ? 'The agent stopped unexpectedly' : 'The turn failed') : k === 'limited' ? `Usage limit${x.reset ? ' · resets ' + esc(x.reset) : ''}` : k === 'done' ? 'Finished' : '';
}
function menuHtml(m) {
  const s = SESSIONS.find(x => x.id === m.arg), row = (a, t, r = '') => `<button class="mrow" data-mact="${a}"><span class="t">${t}</span>${r ? `<span class="r">${r}</span>` : ''}</button>`, dis = (t, r) => `<div class="mrow dis"><span class="t">${t}</span><span class="r">${r}</span></div>`;
  if (m.kind === 'hist') return hiMenu(s);
  if (m.kind === 'hiFilter') return hiFilterMenu(m.arg);
  if (m.kind === 'selq') return row('quoteSel', 'Quote in reply', '&gt;') + row('copySel', 'Copy', '⌘C');
  if (m.kind === 'elsewhere') return waitingElsewhere().map(([p, l]) => `<div class="mh">${esc(p.name)}</div>` + l.map(x => `<button class="mrow tall" data-mact="go" data-v="${x.id}"><span class="tic">${statusIcon(x)}</span><span class="t">${esc(x.title)}<small>${attnText(x)}</small></span><span class="r">${fmtAgo(x.ago)}</span></button>`).join('')).join('<hr>');
  if (m.kind === 'needs') return `<div class="mh">Waiting on you in ${esc(PROJECTS.find(p => p.id === m.arg).name)}</div>` + waitingIn(m.arg).map(x => { const lm = lastMsg(x); return `<button class="mrow tall" data-mact="go" data-v="${x.id}"><span class="tic">${statusIcon(x)}</span><span class="t">${esc(x.title)}<small>${attnText(x)}</small></span><span class="r">${fmtAgo(x.ago)}</span></button>`; }).join('');
  if (m.kind === 'model') {
    const cur = s.nextModel || s.model;
    return `<div class="mh mmh">${hbHtml(s.harness)}${hname(s.harness)}</div>` + MODELS[s.harness].map(([id, n, d]) => `<button class="mrow mm ${id === cur ? 'on' : ''}" data-mact="model" data-v="${id}"><span class="mn">${n}</span><span class="md">${d}</span><span class="r">${id === cur ? mi(MI.check, 12) : ''}</span></button>`).join('')
  }
  if (m.kind === 'mode') return modeMenu(s);
  if (m.kind === 'handover') return handoverMenu(s);
  if (m.kind === 'effort') return effortMenu(s);
  if (m.kind === 'new') {
    const r = (v, t, k) => `<button class="mrow" data-mact="new" data-v="${v}"><span class="t">${t}</span><span class="r">${k}</span></button>`;
    return '<div class="mh">New window</div>' + r('shell', 'Shell', '⌃F c') + r('agent', 'Agent', '⌃F a') + r('shellIn', 'Shell in another project…', '⌃F i') + '<hr><div class="mh">Split the active pane</div>' + r('agentR', 'Agent to the right', '⌃F a v') + r('agentD', 'Agent below', '⌃F a s') + r('shellR', 'Shell to the right', '⌃F v') + r('shellD', 'Shell below', '⌃F s');
  }
  if (m.kind === 'pane') {
    const L = curLayout(), prow = (v, t, r) => `<button class="mrow" data-mact="pane" data-v="${v}"><span class="t">${t}</span><span class="r">${r}</span></button>`;
    return '<div class="mh">Terminal</div>' + prow('splitR', 'Split right', '⌘D') + prow('splitD', 'Split down', '⇧⌘D') + `<button class="mrow" data-mact="new" data-v="agentR"><span class="t">Agent to the right</span><span class="r">⌃F a v</span></button><button class="mrow" data-mact="new" data-v="agentD"><span class="t">Agent below</span><span class="r">⌃F a s</span></button>` + (L.root.k === 'split' ? prow('zoom', L.zoom ? 'Show every pane' : 'Zoom pane', '⌃⌘Z') : '')
      + `<div class="mrow dis"><span class="t">Move between panes</span><span class="r">⌃⌘ H J K L</span></div><div class="mrow dis"><span class="t">Resize</span><span class="r">⇧⌃⌘ H J K L</span></div><div class="mrow dis"><span class="t">Pane prefix</span><span class="r">⌃F</span></div><div class="mrow dis"><span class="t">Popup shell</span><span class="r">⌃F p</span></div><div class="mrow dis"><span class="t">Pick files</span><span class="r">⌃F f</span></div><hr>` + prow('clear', 'Clear', '⌃L') + prow('close', 'Close terminal', '⌘W');
  }
  if (m.kind === 'clscope') return clScopeMenu();
  if (m.kind === 'sim') return '<div class="mh">Prototype scenarios</div>'
    + row('simAgents', 'Native agents', 'open the three-agent chat')
    + row('simPlan', 'Plan approval') + row('simMcp', 'MCP tool approval')
    + row('simSecret', 'Secret request', 'mock value only')
    + row('simCommand', 'Failed command popup')
    + '<hr><div class="mh">Simulate</div>' + (SESSIONS.some(y => y.unatt && !y.unatt.taken && lastMsg(y).until) ? row('simUnatt', 'Run out the unattended wait', 'chasm denies the request') : '') + (SESSIONS.some(y => wakes(y).length) ? row('simWake', 'Bring the next wake-up forward', 'it wakes its agent now') : '') + row('simRestart', 'Restart the UI', 'everything comes back') + row('simGitId', `git identity: ${S.noGitId ? 'missing' : 'set'}`, S.noGitId ? 'set user.name and email' : 'no user.name or email') + row('simOffline', 'Lose the daemon connection', 'read-only for a few seconds') + row('simRecover', 'Daemon recovers after a crash', 'read-only until done') + row('simSetupFail', S.setupFail ? 'The next setup hook fails ✓' : 'Fail the next setup hook', 'a new worktree') + (S.conn === 'failed' ? row('simConnOk', 'Restart the daemon', 'chasm ctl restart') : row('simFailed', 'Daemon fails', 'until it is restarted')) + row('simLocked', 'Another window holds the channel', 'Retry') + row('simUnreach', "Daemon can't be reached", 'Retry') + row('simReboot', 'Reboot the machine', 'processes end, layout stays') + row('simPressure', `Memory pressure: ${S.pressure ? 'on' : 'off'}`, 'turn it ' + (S.pressure ? 'off' : 'on')) + row('simAgyProf', `agy in ${PROFILES[S.profile].label}: ${PROFILES[S.profile].agy ? 'on' : 'off'}`, 'turn it ' + (PROFILES[S.profile].agy ? 'off' : 'on')) + row('simDir', `Pi's directory in ${PROFILES[S.profile].label}: ${PROFILES[S.profile].missing === 'pi' ? 'missing' : 'exists'}`, PROFILES[S.profile].missing === 'pi' ? 'create it' : 'a typo in config.yaml') + row('simAgy', `agy: ${S.agyBin === 'ok' ? 'installed' : S.agyBin === 'old' ? 'too old' : 'not installed'}`, 'switch to ' + (S.agyBin === 'ok' ? 'not installed' : S.agyBin === 'missing' ? 'too old' : 'installed'))
    // the worktree cleanup design's decisions, each switchable to the alternative that was weighed
    + '<hr><div class="mh">Worktree cleanup</div>' + row('clMerge', 'Merge PR #488 (fix/cents-display)', S.rom.billing ? 'remove on merge is on' : 'remove on merge is off')
    + row('clUnseen', `Unread output on merge: ${S.clo.unseen === 'hold' ? 'wait for it' : 'remove anyway'}`, 'decided: wait, then until you leave') + row('clCache', `Project's pre_remove: ${S.clo.hook ? 'mbx clean' : 'none'}`, 'decided: not counted')
    + row('clIdle', `Idle worktrees: ${S.clo.idle ? 'listed after 14 days' : 'not listed'}`, 'decided: listed') + row('clBr', `Merged branches: ${S.clo.brDef ? 'deleted' : 'kept'} by default`, 'decided: on')
    + row('clFail', `Cleanup failures: ${S.clo.fail ? 'on' : 'off'}`, 'a changed row, a failed hook');
  if (m.kind === 'proj') {
    const p = PROJECTS.find(x => x.id === m.arg), ws = WORKTREES.filter(w => w.project === p.id), off = S.offline;
    const nl = SESSIONS.filter(x => live(x) && !x.draft && ws.includes(wtOf(x))).length, nt = ws.reduce((n, w) => n + termsOf(w).length, 0);
    const it = (a, t, r = '') => off ? dis(t, "chasmd isn't available") : row(a, t, r), cl = closingOf(p), what = closeSummary(cl);
    return `<div class="mh">${esc(p.name)}</div>` + (p.prErr ? `<div class="mrow dis" title="${esc(p.prErr)}"><span class="t">No PR status</span><span class="r">gh has no access</span></div><hr>` : '') + (noGitProj(p) ? it('projAgent', 'New agent', p.path) + it('projShell', 'New shell', p.path) : it('projAgent', 'New agent') + it('projShell', 'New shell'))
      + (!noGitProj(p) ? row('projClean', 'Clean up worktrees…') + row('projRemoved', 'Recently removed…') + row('projRom', 'Remove worktrees when their PR merges', S.rom[p.id] ? 'on' : 'off')
        : p.home ? '<hr><div class="mrow dis"><span class="t">Folder · no worktrees</span><span class="r">Chasm never sets up git in Home</span></div>' : '<hr>' + row('projGit', 'Set up git…', 'git init, an empty first commit'))
      + '<hr>' + (focused() && curProj() === p.id ? row('projUnfocus', 'Show all projects') : row('projFocus', 'Focus on this project'))
      + (multi() && !p.temp && !p.home ? '<hr>' + Object.keys(PROFILES).filter(k => k !== p.profile).map(k => { const t = `Move to ${esc(PROFILES[k].label)}`, nb = SESSIONS.filter(x => live(x) && (busy(x) || x.state === 'approval') && ws.includes(wtOf(x))).length;
        return off ? dis(t, "chasmd isn't available") : nb ? dis(t, `wait for its ${nb} working agent${nb === 1 ? '' : 's'}`) : nt ? dis(t, 'close its terminals first') : `<button class="mrow" data-mact="projMove" data-v="${k}"><span class="t">${t}</span><span class="r">its next agents use ${esc(PROFILES[k].label)}'s accounts</span></button>`; }).join('') : '')
      + '<hr>' + (off ? dis('Close project', "chasmd isn't available") : what ? row('projClose', 'Close project', what) : dis('Close project', 'nothing to close'))
      // a prototype extra: taking the project out of chasm altogether
      + (nl ? dis('Remove project…', `archive its ${nl} agent${nl === 1 ? '' : 's'} first`) : nt ? dis('Remove project…', 'close its terminals first') : row('projRemove', 'Remove project', 'from chasm, not from disk'));
  }
  if (m.kind === 'proc') {
    // one block per job that isn't an agent's runtime or a bare shell: what it is, its ports, and Stop for the whole job
    let js = jobsAt(m.arg).filter(j => j.role !== 'runtime' && j.role !== 'shell');
    if (m.pid) js = js.filter(j => j.pid === m.pid);
    if (m.port) js = js.filter(j => j.ports.some(x => x.port === m.port));
    return js.map(j => {
      const many = j.tree.length > 1, id = j.pid + ':' + j.start;
      return `<div class="mh">${esc(j.name)}</div><div class="mrow dis pinfo"><span class="t"><span class="mono">${esc(j.cmd)}</span><small>${many ? esc(j.tree.map(x => x.cmd).join(' → ')) : 'pid ' + j.pid} · ${fmtCpu(j.cpu)} CPU · ${fmtMem(j.mb)}${many ? ' in all' : ''}${j.start ? ' · started ' + ago(j.start) + ' ago' : ''}${j.role === 'stray' ? ' · not started by chasm' : ''}</small></span></div>`
        + j.ports.map(x => x.http ? `<button class="mrow" data-mact="openPort" data-v="${x.port}"><span class="t">Open <span class="mono">localhost:${x.port}</span></span><span class="r">click</span></button><button class="mrow" data-mact="copyPort" data-v="${x.port}"><span class="t">Copy URL</span></button>`
          : `<button class="mrow" data-mact="copyAddr" data-v="${x.port}"><span class="t">Copy <span class="mono">localhost:${x.port}</span></span><span class="r">not a web page</span></button>`).join('')
        + (j.runaway ? `<button class="mrow" data-mact="quietProc" data-v="${id}"><span class="t">Don't flag this process</span><span class="r">until it restarts</span></button>` : '')
        + `<button class="mrow danger" data-mact="stopProc" data-v="${j.pid}"><span class="t">Stop ${esc(j.name)}${many ? ' and its children' : ''}</span><span class="r">${many ? 'group' : 'pid'} ${j.pid}</span></button>`;
    }).join('<hr>') || '<div class="mrow dis"><span class="t">Nothing running</span></div>';
  }
  if (m.kind === 'wt') {
    const w = WORKTREES.find(x => x.id === m.arg);
    return `<div class="mh mono">${esc(pathOf(w))}</div>` + row('wtEditor', 'Open in editor') + row('wtFinder', 'Reveal in Finder') + row('wtProcs', 'Processes…', jobsIn(w).length ? fmtMem(tot(jobsIn(w), 'mb')) : '') + '<hr>'
      + (S.intent[w.id]?.st === 'waiting' ? dis('Merged, waiting', esc(S.intent[w.id].hold || 'checking')) : armed(w) ? dis(`Removed when PR #${w.pr.n} merges`, 'remove on merge') : '')
      + (w.main ? dis('Remove worktree…', 'main') : row('wtRemove', 'Remove worktree…'));
  }
  if (m.kind === 'hbeats') return hbPopHtml(s);
  if (m.kind === 'archived') return '<div class="mh">Restore an archived session</div>' + archivedList().map(x => `<button class="mrow" data-mact="restore" data-v="${x.id}"><span class="t">${esc(x.title)}</span><span class="r">${fmtAgo((Date.now() - x.archived) / 60e3)}</span></button>`).join('');
  return sessionMenu(s, row, dis);
}
// An agent's menu: mark its finished turn read or unread, rename, the snoozes, wake while snoozed, stop its
// process, and archive. With the daemon away, every item waits for it.
function sessionMenu(s, row, dis) {
  const off = S.offline, it = (a, t, r = '', v = '') => off ? dis(t, "chasmd isn't available") : `<button class="mrow" data-mact="${a}"${v ? ` data-v="${v}"` : ''}><span class="t">${t}</span>${r ? `<span class="r">${r}</span>` : ''}</button>`;
  const rt = runtimeJob(s), flagged = rt && rt.runaway, hasProc = !s.off && !s.draft && !!rt;
  const archiveWhy = needsYou(s) && s.state !== 'done' ? 'waiting for you' : busy(s) || s.setup ? 'turn running' : (s.queue || []).length ? 'prompt queued' : null;
  const stopWhy = busy(s) || s.state === 'approval' ? 'turn running' : (s.queue || []).length ? 'prompt queued' : blocker(s) ? `${esc(blocker(s).cmd)} is running` : null;
  const stopT = `Stop the agent's process${rt ? ' · frees ' + fmtMem(rt.mb) : ''}`;
  return (!s.snooze && s.done ? it('read', 'Mark as read') + '<hr>' : !s.snooze && s.state === 'idle' && s.msgs.length ? it('unread', 'Mark as unread') + '<hr>' : '')
    + it('rename', 'Rename') + it('debugInfo', 'Copy debug info') + '<hr>'
    + `<div class="mh">${s.snooze ? 'Snooze again until' : 'Snooze until'}</div>` + snoozeOpts().map(o => it('snooze', o[1], o[2], o[0])).join('') + it('snooze', 'Until it needs you', '', 'need') + '<hr>'
    + (s.snooze ? it('wake', 'Wake') : '')
    + (!hasProc ? dis('Agent not running', 'starts when you send') : off ? dis(stopT, "chasmd isn't available") : stopWhy ? dis(stopT, stopWhy) : it('stopAgent', stopT))
    + (flagged ? it('quietProc', "Don't flag its process", 'until it restarts', rt.pid + ':' + rt.start) : '')
    + (off ? dis('Archive', "chasmd isn't available") : archiveWhy ? dis('Archive', archiveWhy) : it('archive', 'Archive', hasProc ? 'stops it, keeps it' : 'keeps it'))
    // a prototype extra: the app keeps removal on the worktree's menu
    + '<hr>' + (wtOf(s).main ? dis('Remove worktree…', 'main') : wtOf(s).deleted ? dis('Remove worktree…', 'already removed') : it('remove', 'Remove worktree…'));
}
// a menu anchored to a button opens under it, right-aligned; one anchored in the composer opens above it,
// left-aligned; a context menu opens at the pointer
function openMenu(kind, arg, el, x, y, extra) {
  hidePeek();
  let right = false, up = false;
  if (el) { const r = el.getBoundingClientRect(); up = !!el.closest('#composer'); x = up ? r.left : r.right; y = up ? r.top - 4 : r.bottom + 4; right = !up; }
  S.menu = { kind, arg, x, y, ...extra };
  const m = $('menu'); m.innerHTML = menuHtml(S.menu); m.classList.add('on');
  m.style.left = Math.max(8, Math.min(right ? x - m.offsetWidth : x, innerWidth - m.offsetWidth - 8)) + 'px';
  m.style.top = Math.max(8, Math.min(up ? y - m.offsetHeight : y, innerHeight - m.offsetHeight - 8)) + 'px';
}
function closeMenu() { S.menu = null; $('menu').classList.remove('on'); }
function menuAct(act, v) {
  const m = S.menu, s = m && SESSIONS.find(x => x.id === m.arg); closeMenu();
  if (act === 'go') return select(v);
  if (act === 'hist') return hiAct(v, s);
  if (act === 'hiFilter') return hiSetFilter(v);
  if (act === 'hbStop') {
    const h = s.hbeats.find(x => x.name === v);
    if (h && h.once) { wakeCancel(s, v); if (s.hbeats.length) openMenu('hbeats', s.id, document.querySelector('#mhead [data-act=hbMenu]')); return; }
    s.hbeats = s.hbeats.filter(h => h.name !== v); renderMain(true);
    toast(`Stopped heartbeat ${v}`, 'It won\'t wake this agent again');
    if (s.hbeats.length) openMenu('hbeats', s.id, document.querySelector('#mhead [data-act=hbMenu]'));
    return;
  }
  if (act === 'simAgents') return select('native01');
  if (act === 'simCommand') return popupFailure();
  if (['simPlan', 'simMcp', 'simSecret'].includes(act)) return simulateRequest(act);
  if (act === 'simWake') { const h = SESSIONS.flatMap(wakes).sort((a, b) => a.next - b.next)[0]; if (h) h.next = Date.now(); return; }
  if (act === 'simUnatt') { const x = SESSIONS.find(y => y.unatt && !y.unatt.taken && lastMsg(y).until); if (x) lastMsg(x).until = Date.now(); return; }
  if (act === 'quoteSel') return quoteSel();
  if (act === 'copySel') { navigator.clipboard?.writeText(getSelection().toString()).catch(() => {}); return toast('Copied', getSelection().toString().slice(0, 60)); }
  if (act === 'pane') return paneAct(v, m.arg);
  if (act === 'new') return { shell: newWindow, shellIn: () => openLauncher(null, false, 'term'), agent: () => newAgent(), agentR: () => newAgent('row'), agentD: () => newAgent('col'), shellR: () => paneSplit('row'), shellD: () => paneSplit('col') }[v]();
  if (act === 'model') return setModel(s, v);
  if (act === 'mode') return setMode(s, v);
  if (act === 'handover') return handOver(s, v);
  if (act === 'effort') return setEffort(s, v);
  if (act === 'modeDef') { S.modeDef[s.harness] = v; cfgFromMode(s.harness, v); return; }
  if (act === 'restore') return restoreArchived(SESSIONS.find(x => x.id === v));
  if (act === 'snooze') return snooze(s, v);
  if (act === 'wake') { s.snooze = null; return renderList(); }
  if (act === 'rename') return renameSession(s);
  if (act === 'debugInfo') return copyDebugInfo(s);
  if (act === 'archive') return archive(s);
  if (act === 'openPort') return toast(`Opened http://localhost:${v}`, 'in the default browser');
  if (act === 'copyPort') { navigator.clipboard?.writeText(`http://localhost:${v}`).catch(() => {}); return toast('Copied', `http://localhost:${v}`); }
  if (act === 'copyAddr') { navigator.clipboard?.writeText(`localhost:${v}`).catch(() => {}); return toast('Copied', `localhost:${v}`); }
  if (act === 'stopProc') { stopJob(+v); return render(); }
  if (act === 'quietProc') { S.quiet[v] = true; return render(); }
  if (act === 'stopAgent') return stopAgent(s);
  // under pressure macOS kills an idle process or two; an agent that lost nothing stays quiet, with the reason on hover
  if (act === 'simPressure') {
    S.pressure = !S.pressure;
    const v = S.pressure && idleAgents().filter(x => x.id !== S.sel[S.profile] && !x.done).sort((a, b) => (projOf(wtOf(b)).profile === S.profile) - (projOf(wtOf(a)).profile === S.profile))[0];
    if (v) v.off = { why: 'crash', at: hhmm(), sig: 'killed by macOS under memory pressure' };
    return render();
  }
  if (act === 'unread' || act === 'read') { s.done = act === 'unread'; return renderList(); }
  if (act === 'remove') return openRemove(s.wt);
  if (act === 'projFocus' || act === 'projUnfocus') { closeMenu(); return setFocus(act === 'projFocus', m.arg); }
  if (act === 'projShell' || act === 'projAgent') { const w = WORKTREES.find(x => x.project === m.arg && x.main); if (act === 'projShell') return openTerm(w); select('wt:' + w.id); return newAgent(); }
  if (act === 'projRemove') return removeProject(PROJECTS.find(x => x.id === m.arg));
  if (act === 'projClose') return closeProject(PROJECTS.find(x => x.id === m.arg));
  if (act === 'projMove') return moveProject(PROJECTS.find(x => x.id === m.arg), v);
  if (act === 'projClean') return openClean(m.arg);
  if (act === 'projGit') return npSetUpGit(PROJECTS.find(x => x.id === m.arg));
  if (act === 'npInit') return npSetUpGit(PROJECTS.find(x => x.id === v));
  if (act === 'simGitId') { S.noGitId = !S.noGitId; return toast(S.noGitId ? 'git has no name or email now' : 'git has a name and email again', S.noGitId ? 'Creating a project fails at its first commit' : ''); }
  if (act === 'projRemoved') return openRemoved(m.arg);
  if (act === 'projRom') return setRom(m.arg, !S.rom[m.arg]);
  if (act === 'clMerge') return simMerge();
  if (act === 'clScope') { S.cl.scope = v; clPreselect(); return renderClean(); }
  if (['clUnseen', 'clCache', 'clIdle', 'clFail', 'clBr'].includes(act)) {
    const o = S.clo; ({ clUnseen: () => o.unseen = o.unseen === 'hold' ? 'remove' : 'hold', clCache: () => o.hook = !o.hook, clIdle: () => o.idle = !o.idle, clFail: () => o.fail = !o.fail,
      clBr: () => { o.brDef = !o.brDef; if (S.cl && !S.cl.run) WORKTREES.forEach(w => { if (groupOf(w) === 'merged') S.cl.br[w.id] = o.brDef; }); } })[act]();
    if (S.cl && S.cl.on) { clPreselect(); renderClean(); } return render();
  }
  if (act === 'simRestart') return restart();
  if (act === 'simOffline') return goOffline();
  if (act === 'simRecover') return simRecover();
  if (act === 'simSetupFail') { S.setupFail = !S.setupFail; return; }
  if (act === 'simFailed') return setConn('failed');
  if (act === 'simConnOk') return connRetry();
  if (act === 'simLocked') return setConn('locked');
  if (act === 'simUnreach') return setConn('unavailable');
  if (act === 'simReboot') return reboot();
  if (act === 'simAgyProf') { const P = PROFILES[S.profile]; P.agy = !P.agy; return render(); }
  if (act === 'simDir') { const P = PROFILES[S.profile]; P.missing = P.missing === 'pi' ? null : 'pi'; return render(); }
  if (act === 'simAgy') { S.agyBin = S.agyBin === 'ok' ? 'missing' : S.agyBin === 'missing' ? 'old' : 'ok'; return render(); }
  if (act === 'wtProcs') return openProcs(m.arg);
  if (act === 'wtEditor') return toast('Opens in your editor', pathOf(WORKTREES.find(x => x.id === m.arg)));
  if (act === 'wtFinder') return toast('Revealed in Finder', pathOf(WORKTREES.find(x => x.id === m.arg)));
  if (act === 'wtShell' || act === 'wtAgent' || act === 'wtRemove') {
    const w = WORKTREES.find(x => x.id === m.arg);
    if (act === 'wtRemove') return openRemove(w.id);
    if (act === 'wtShell') return openTerm(w);
    select('wt:' + w.id); return newAgent();
  }
}
