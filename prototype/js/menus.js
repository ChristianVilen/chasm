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
const menuIcon = d => `<span class="mic">${d ? mi(d, 13) : ''}</span>`;
const IC_ARCHIVE = () => (typeof MI !== 'undefined' && MI.archive) || '<rect x="2" y="2.5" width="12" height="3" rx=".8"/><path d="M3 5.5v7a1 1 0 0 0 1 1h8a1 1 0 0 0 1-1v-7M6.5 8.5h3"/>';
const IC_TRASH = () => (typeof MI !== 'undefined' && MI.trash) || '<path d="M3 4.5h10M6 4.5V3h4v1.5M4.5 4.5l.6 8.5a1 1 0 0 0 1 .9h3.8a1 1 0 0 0 1-.9l.6-8.5"/>';
function copyText(txt, label) {
  navigator.clipboard?.writeText(txt).catch(() => {});
  toast('Copied' + (label ? ' ' + label : ''), txt);
}
function portItems(ports) {
  const out = [];
  for (const x of (ports || [])) {
    const host = `localhost:${x.port}`, rawUrl = `http://${host}`;
    if (!x.http) {
      out.push(`<button class="mrow" data-mact="copyAddr" data-v="${x.port}">${menuIcon()}<span class="t">Copy <span class="mono">${host}</span></span><span class="r">not a web page</span></button>`);
      continue;
    }
    const namedUrl = x.namedUrl || null;
    const namedAddr = namedUrl ? namedUrl.replace(/^https?:\/\//, '').replace(/\/$/, '') : null;
    const openUrl = namedUrl || rawUrl;
    const detail = namedAddr ? `:${x.port}` : '';
    out.push(`<button class="mrow" data-mact="openUrl" data-v="${esc(openUrl)}">${menuIcon()}<span class="t">Open <span class="mono">${esc(namedAddr || host)}</span></span></button>`);
    out.push(`<button class="mrow" data-mact="copyUrl" data-v="${esc(openUrl)}">${menuIcon()}<span class="t">Copy URL</span>${detail ? `<span class="r">${detail}</span>` : ''}</button>`);
    if (namedAddr && !x.shared) {
      out.push(`<button class="mrow" data-mact="openUrl" data-v="${esc(rawUrl)}">${menuIcon()}<span class="t">Open <span class="mono">${host}</span></span></button>`);
      out.push(`<button class="mrow" data-mact="copyUrl" data-v="${esc(rawUrl)}">${menuIcon()}<span class="t">Copy localhost URL</span><span class="r">${detail}</span></button>`);
    }
  }
  return out.join('');
}
function menuHtml(m) {
  const s = SESSIONS.find(x => x.id === m.arg);
  const row = (a, t, r = '', ic = null, v = '', cls = '') => `<button class="mrow${cls ? ' ' + cls : ''}" data-mact="${a}"${v !== '' ? ` data-v="${esc(v)}"` : ''}>${menuIcon(ic)}<span class="t">${t}</span>${r ? `<span class="r">${r}</span>` : ''}</button>`;
  const dis = (t, r = '', ic = null) => `<div class="mrow dis">${menuIcon(ic)}<span class="t">${t}</span>${r ? `<span class="r">${r}</span>` : ''}</div>`;
  if (m.kind === 'sort') {
    const act = S.sort === 'activity';
    return '<div class="mh">Sort sidebar</div>'
      + row('sortSet', 'Manual order', !act ? mi(MI.check, 12) : '', null, 'manual')
      + row('sortSet', 'By activity', `latest first${act ? ' ' + mi(MI.check, 12) : ''}`, null, 'activity');
  }
  if (m.kind === 'rows') {
    const ss = S.chosen.map(id => SESSIONS.find(x => x.id === id)).filter(x => x && live(x) && !x.draft);
    const n = ss.length;
    const unread = ss.filter(x => x.done);
    const archivable = ss.filter(x => !busy(x) && !x.setup && (!needsYou(x) || x.state === 'done'));
    const off = S.offline;
    return `<div class="mh">${n} session${n === 1 ? '' : 's'}</div>`
      + (unread.length ? (off ? dis(`Mark ${unread.length} as read`, "chasmd isn't available") : row('rowsRead', `Mark ${unread.length} as read`)) + '<hr>' : '')
      + `<div class="mh">Snooze ${n} until</div>`
      + snoozeOpts().map(o => off ? dis(o[1], o[2]) : row('rowsSnooze', o[1], o[2], null, o[0])).join('')
      + (off ? dis('Until it needs you') : row('rowsSnooze', 'Until it needs you', '', null, 'need'))
      + '<hr>'
      + (off || !archivable.length ? dis(`Archive ${archivable.length || n} session${(archivable.length || n) === 1 ? '' : 's'}`, off ? "chasmd isn't available" : 'none ready', IC_ARCHIVE()) : row('rowsArchive', `Archive ${archivable.length} session${archivable.length === 1 ? '' : 's'}`, '', IC_ARCHIVE()));
  }
  if (m.kind === 'hist') return hiMenu(s);
  if (m.kind === 'hiFilter') return hiFilterMenu(m.arg);
  if (m.kind === 'selq') return row('quoteSel', 'Quote in reply', '&gt;') + row('copySel', 'Copy', '⌘C');
  if (m.kind === 'elsewhere') return waitingElsewhere().map(([p, l]) => `<div class="mh">${esc(projLabel(p))}</div>` + l.map(x => `<button class="mrow tall" data-mact="go" data-v="${x.id}"><span class="tic">${statusIcon(x)}</span><span class="t">${esc(x.title)}<small>${attnText(x)}</small></span><span class="r">${fmtAgo(x.ago)}</span></button>`).join('')).join('<hr>');
  if (m.kind === 'needs') return `<div class="mh">Waiting on you in ${esc(projLabel(PROJECTS.find(p => p.id === m.arg)))}</div>` + waitingIn(m.arg).map(x => `<button class="mrow tall" data-mact="go" data-v="${x.id}"><span class="tic">${statusIcon(x)}</span><span class="t">${esc(x.title)}<small>${attnText(x)}</small></span><span class="r">${fmtAgo(x.ago)}</span></button>`).join('');
  if (m.kind === 'model') {
    const cur = s.nextModel || s.model;
    return `<div class="mh mmh">${hbHtml(s.harness)}${hname(s.harness)}</div>` + MODELS[s.harness].map(([id, n, d]) => `<button class="mrow mm ${id === cur ? 'on' : ''}" data-mact="model" data-v="${id}"><span class="mn">${n}</span><span class="md">${d}</span><span class="r">${id === cur ? mi(MI.check, 12) : ''}</span></button>`).join('');
  }
  if (m.kind === 'mode') return modeMenu(s);
  if (m.kind === 'handover') return handoverMenu(s);
  if (m.kind === 'effort') return effortMenu(s);
  if (m.kind === 'new') {
    return row('new', 'New agent', '⌘T', MI.agent, 'agent')
      + row('new', 'New terminal', '⌥⌘T', MI.term, 'shell');
  }
  if (m.kind === 'pane') {
    const hasSel = m.hasSel ?? !!(getSelection && getSelection().toString());
    let h = '';
    if (m.link) {
      h += row('openUrl', 'Open Link', '', null, m.link) + row('copyUrl', 'Copy Link', '', null, m.link) + '<hr>';
    }
    if (hasSel) h += row('copySel', 'Copy', '⌘C');
    h += row('pane', 'Paste', '⌘V', null, 'paste')
      + row('pane', 'Select All', '⌘A', null, 'selectAll')
      + row('pane', 'Clear', '⌃L', null, 'clear')
      + row('pane', 'Find…', '⌘F', null, 'find')
      + '<hr>'
      + row('pane', 'Split Right', '⌘D', MI.splitR, 'splitR')
      + row('pane', 'Split Down', '⇧⌘D', null, 'splitD')
      + row('pane', 'Close', '⌘W', MI.x, 'close');
    return h;
  }
  if (m.kind === 'natTab') {
    return row('natTab', 'Close tab', '', MI.x, 'close')
      + row('natTab', 'Close other tabs', '', null, 'others')
      + row('natTab', 'Close finished tabs', '', null, 'finished');
  }
  if (m.kind === 'file') {
    const fp = m.path || m.arg || '';
    return `<div class="mh mono">${esc(fp)}</div>`
      + row('file', 'Copy path', '', null, 'copyRel')
      + row('file', 'Copy absolute path', '', null, 'copyAbs')
      + '<hr>'
      + row('file', 'Open in editor', '', null, 'editor')
      + row('file', 'Reveal', '', null, 'reveal')
      + row('file', 'Open in viewer', '', null, 'viewer');
  }
  if (m.kind === 'wtBase') {
    const w = WORKTREES.find(x => x.id === m.arg);
    const curBase = (w && w.base) || 'main';
    const branches = [...new Set(['main', 'develop', ...WORKTREES.filter(x => w && x.project === w.project && !x.deleted && x.name !== w.name).map(x => x.name)])];
    return `<div class="mh">Change base for ${esc(w ? w.name : '')}</div>`
      + branches.map(b => row('wtSetBase', `<span class="mono">${esc(b)}</span>`, b === curBase ? mi(MI.check, 12) : '', null, b)).join('');
  }
  if (m.kind === 'clscope') return clScopeMenu();
  if (m.kind === 'sim') return '<div class="mh">Prototype scenarios</div>'
    + row('simAgents', 'Native agents', 'open the three-agent chat')
    + row('simPlan', 'Plan approval') + row('simMcp', 'MCP tool approval')
    + row('simSecret', 'Secret request', 'mock value only')
    + row('simCommand', 'Failed command popup')
    + '<hr><div class="mh">App states</div>'
    + row('simCheckUpdates', 'Check for updates')
    + row('simSuperseded', 'Daemon superseded (update installed)')
    + row('simCrashLoop', 'Daemon crash loop')
    + row('simSkillWarn', 'No chasm skill warning', S.pluginProblem ? 'on' : 'off')
    + row('simDiagnostics', 'Open Diagnostics')
    + '<hr><div class="mh">Simulate</div>' + (SESSIONS.some(y => y.unatt && !y.unatt.taken && lastMsg(y).until) ? row('simUnatt', 'Run out the unattended wait', 'chasm denies the request') : '') + (SESSIONS.some(y => wakes(y).length) ? row('simWake', 'Bring the next wake-up forward', 'it wakes its agent now') : '') + row('simRestart', 'Restart the UI', 'everything comes back') + row('simGitId', `git identity: ${S.noGitId ? 'missing' : 'set'}`, S.noGitId ? 'set user.name and email' : 'no user.name or email') + row('simOffline', 'Lose the daemon connection', 'read-only for a few seconds') + row('simRecover', 'Daemon recovers after a crash', 'read-only until done') + row('simSetupFail', S.setupFail ? 'The next setup hook fails ✓' : 'Fail the next setup hook', 'a new worktree') + (S.conn === 'failed' ? row('simConnOk', 'Restart the daemon', 'chasm ctl restart') : row('simFailed', 'Daemon fails', 'until it is restarted')) + row('simLocked', 'Another window holds the channel', 'Retry') + row('simUnreach', "Daemon can't be reached", 'Retry') + row('simReboot', 'Reboot the machine', 'processes end, layout stays') + row('simPressure', `Memory pressure: ${S.pressure ? 'on' : 'off'}`, 'turn it ' + (S.pressure ? 'off' : 'on')) + row('simAgyProf', `agy in ${PROFILES[S.profile].label}: ${PROFILES[S.profile].agy ? 'on' : 'off'}`, 'turn it ' + (PROFILES[S.profile].agy ? 'off' : 'on')) + row('simDir', `Pi's directory in ${PROFILES[S.profile].label}: ${PROFILES[S.profile].missing === 'pi' ? 'missing' : 'exists'}`, PROFILES[S.profile].missing === 'pi' ? 'create it' : 'a typo in config.yaml') + row('simAgy', `agy: ${S.agyBin === 'ok' ? 'installed' : S.agyBin === 'old' ? 'too old' : 'not installed'}`, 'switch to ' + (S.agyBin === 'ok' ? 'not installed' : S.agyBin === 'missing' ? 'too old' : 'installed'))
    // the worktree cleanup design's decisions, each switchable to the alternative that was weighed
    + '<hr><div class="mh">Worktree cleanup</div>' + row('clMerge', 'Merge PR #488 (fix/cents-display)', S.rom.billing ? 'remove on merge is on' : 'remove on merge is off')
    + row('clUnseen', `Unread output on merge: ${S.clo.unseen === 'hold' ? 'wait for it' : 'remove anyway'}`, 'decided: wait, then until you leave') + row('clCache', `Project's pre_remove: ${S.clo.hook ? 'mbx clean' : 'none'}`, 'decided: not counted')
    + row('clIdle', `Idle worktrees: ${S.clo.idle ? 'listed after 14 days' : 'not listed'}`, 'decided: listed') + row('clBr', `Merged branches: ${S.clo.brDef ? 'deleted' : 'kept'} by default`, 'decided: on')
    + row('clFail', `Cleanup failures: ${S.clo.fail ? 'on' : 'off'}`, 'a changed row, a failed hook');
  if (m.kind === 'auto') {
    const a = autoNamed(m.arg);
    if (!a) return dis('Automation not found');
    return `<div class="mh">${esc(a.name)}</div>`
      + row('autoSideRun', 'Run now', '', IC_PLAY)
      + (a.cadence ? row('autoSidePause', a.paused ? 'Resume' : 'Pause') : '')
      + '<hr>'
      + row('autoSideOpen', 'Open automation');
  }
  if (m.kind === 'wts') {
    const ws = S.chosenWorktrees.map(id => WORKTREES.find(x => x.id === id)).filter(Boolean);
    const removable = ws.filter(w => !w.main);
    return `<div class="mh">${ws.length} worktree${ws.length === 1 ? '' : 's'}</div>`
      + row('wtsEditor', 'Open in editor')
      + '<hr>'
      + (removable.length ? row('wtsRemove', `Remove ${removable.length} worktree${removable.length === 1 ? '' : 's'}…`, '', IC_TRASH(), '', 'danger') : dis('Remove worktrees…', 'main only', IC_TRASH()));
  }
  if (m.kind === 'proj') {
    const p = PROJECTS.find(x => x.id === m.arg), ws = WORKTREES.filter(w => w.project === p.id), off = S.offline;
    const pProjs = PROJECTS.filter(x => x.profile === p.profile), pi = pProjs.indexOf(p);
    const finished = SESSIONS.filter(x => live(x) && !x.draft && x.state === 'idle' && x.done && !busy(x) && !x.setup && ws.includes(wtOf(x)));
    const nl = SESSIONS.filter(x => live(x) && !x.draft && ws.includes(wtOf(x))).length, nt = ws.reduce((n, w) => n + termsOf(w).length, 0);
    const it = (a, t, r = '', ic = null) => off ? dis(t, "chasmd isn't available", ic) : row(a, t, r, ic), cl = closingOf(p), what = closeSummary(cl);
    return `<div class="mh">${esc(projLabel(p))}</div>`
      + (p.prErr ? `<div class="mrow dis" title="${esc(p.prErr)}">${menuIcon()}<span class="t">No PR status</span><span class="r">gh has no access</span></div><hr>` : '')
      + (!noGitProj(p) ? it('projOpenBranch', 'Open branch or PR…', '', MI.plus) : '')
      + it('projAgent', 'New agent', noGitProj(p) ? p.path : '', MI.agent)
      + it('projShell', 'New shell', noGitProj(p) ? p.path : '', MI.term)
      + '<hr>'
      + row('projRename', 'Rename')
      + row('projChangeIcon', 'Change icon…')
      + row('projMute', p.muted ? 'Unmute notifications' : 'Mute notifications', '', IC_BELL_OFF)
      + row('projCopyLink', 'Copy project link')
      + (finished.length ? it('projArchiveFinished', 'Archive finished sessions', String(finished.length), IC_ARCHIVE()) : dis('Archive finished sessions', 'none', IC_ARCHIVE()))
      + '<hr>'
      + (pi > 0 ? row('projMoveUp', 'Move up') : dis('Move up'))
      + (pi >= 0 && pi < pProjs.length - 1 ? row('projMoveDown', 'Move down') : dis('Move down'))
      + '<hr>'
      + (!noGitProj(p) ? row('projSetupWt', 'Set up worktrees…') + row('projClean', 'Clean up worktrees…') + row('projRemoved', 'Recently removed…') + row('projRom', 'Remove worktrees when their PR merges', S.rom[p.id] ? 'on' : 'off')
        : p.home ? `<div class="mrow dis">${menuIcon()}<span class="t">Folder · no worktrees</span><span class="r">Chasm never sets up git in Home</span></div>` : row('projGit', 'Set up git…', 'git init, an empty first commit'))
      + '<hr>' + (focused() && curProj() === p.id ? row('projUnfocus', 'Show all projects') : row('projFocus', 'Focus on this project'))
      + (multi() && !p.temp && !p.home ? '<hr>' + Object.keys(PROFILES).filter(k => k !== p.profile).map(k => { const t = `Move to ${esc(PROFILES[k].label)}`, nb = SESSIONS.filter(x => live(x) && (busy(x) || x.state === 'approval') && ws.includes(wtOf(x))).length;
        return off ? dis(t, "chasmd isn't available") : nb ? dis(t, `wait for its ${nb} working agent${nb === 1 ? '' : 's'}`) : nt ? dis(t, 'close its terminals first') : row('projMove', t, `its next agents use ${esc(PROFILES[k].label)}'s accounts`, null, k); }).join('') : '')
      + '<hr>' + (off ? dis('Close project', "chasmd isn't available") : what ? row('projClose', 'Close project', what) : dis('Close project', 'nothing to close'))
      + (nl ? dis('Remove project…', `archive its ${nl} agent${nl === 1 ? '' : 's'} first`) : nt ? dis('Remove project…', 'close its terminals first') : row('projRemove', 'Remove project', 'from chasm, not from disk'));
  }
  if (m.kind === 'proc') {
    // one block per job that isn't an agent's runtime or a bare shell: what it is, its ports, and Stop for the whole job
    let js = jobsAt(m.arg).filter(j => j.role !== 'runtime' && j.role !== 'shell');
    if (m.pid) js = js.filter(j => j.pid === m.pid);
    if (m.port) js = js.filter(j => j.ports.some(x => x.port === m.port));
    return js.map(j => {
      const many = j.tree.length > 1, id = j.pid + ':' + j.start;
      return `<div class="mh">${esc(j.name)}</div><div class="mrow dis pinfo">${menuIcon()}<span class="t"><span class="mono">${esc(j.cmd)}</span><small>${many ? esc(j.tree.map(x => x.cmd).join(' → ')) : 'pid ' + j.pid} · ${fmtCpu(j.cpu)} CPU · ${fmtMem(j.mb)}${many ? ' in all' : ''}${j.start ? ' · started ' + ago(j.start) + ' ago' : ''}${j.role === 'stray' ? ' · not started by chasm' : ''}</small></span></div>`
        + portItems(j.ports)
        + (j.runaway ? row('quietProc', "Don't flag this process", 'until it restarts', null, id) : '')
        + row('stopProc', `Stop ${esc(j.name)}${many ? ' and its children' : ''}`, `${many ? 'group' : 'pid'} ${j.pid}`, null, j.pid, 'danger');
    }).join('<hr>') || dis('Nothing running');
  }
  if (m.kind === 'wt') {
    const w = WORKTREES.find(x => x.id === m.arg);
    const base = w.base || 'main';
    const wPorts = jobsIn(w).flatMap(j => j.ports);
    const off = S.offline;
    const behind = w.upstream && w.upstream.behind > 0 ? w.upstream : null;
    return `<div class="mh mono">${esc(pathOf(w))}</div>`
      + (off ? dis('New agent', "chasmd isn't available", MI.agent) + dis('New shell', "chasmd isn't available", MI.term) : row('wtAgent', 'New agent', '', MI.agent) + row('wtShell', 'New shell', '', MI.term))
      + '<hr>'
      + row('wtEditor', 'Open in editor')
      + row('wtFinder', 'Reveal in Finder')
      + row('wtPast', 'Past sessions')
      + row('wtProcs', 'Processes…')
      + '<hr>'
      + row('wtCopyPath', 'Copy path')
      + row('wtCopyLink', 'Copy worktree link')
      + (noGit(w) ? '' : row('wtCopyBranch', 'Copy branch name'))
      + (noGit(w) ? '' : '<hr>'
        + (behind ? row('wtUpdateMain', `Update from ${esc(behind.name)}`, `${behind.behind} behind`) : '')
        + row('wtRebase', `Rebase onto ${esc(base)}`)
        + row('wtMerge', `Merge into ${esc(base)}`)
        + row('wtPr', w.pr ? 'Open pull request' : 'Create pull request…', w.pr ? `#${w.pr.n}` : '', MI.pr)
        + row('wtBaseMenu', 'Change base…', '▸'))
      + (wPorts.length ? '<hr>' + portItems(wPorts) : '')
      + '<hr>'
      + (w.main ? dis(`Merge into ${esc(base)} and remove…`, 'main') : row('wtMergeRemove', `Merge into ${esc(base)} and remove…`))
      + (S.intent[w.id]?.st === 'waiting' ? dis('Merged, waiting', esc(S.intent[w.id].hold || 'checking')) : armed(w) ? dis(`Removed when PR #${w.pr.n} merges`, 'remove on merge') : '')
      + (w.main ? dis('Remove worktree…', 'main', IC_TRASH()) : row('wtRemove', 'Remove worktree…', '', IC_TRASH(), '', 'danger'));
  }
  if (m.kind === 'hbeats') return hbPopHtml(s);
  if (m.kind === 'archived') return '<div class="mh">Restore an archived session</div>' + archivedList().map(x => `<button class="mrow" data-mact="restore" data-v="${x.id}">${menuIcon()}<span class="t">${esc(x.title)}</span><span class="r">${fmtAgo((Date.now() - x.archived) / 60e3)}</span></button>`).join('');
  return sessionMenu(s, row, dis);
}
// An agent's menu: split right, fork, hand over, link, stop turn, read/unread, rename, debug info, snooze, stop process, archive.
// Archiving allows sessions with queued prompts (they move to stash and restore on Undo).
function sessionMenu(s, row, dis) {
  const off = S.offline;
  const it = (a, t, r = '', v = '', ic = null) => off ? dis(t, "chasmd isn't available", ic) : row(a, t, r, ic, v);
  const rt = runtimeJob(s), flagged = rt && rt.runaway, hasProc = !s.off && !s.draft && !!rt;
  const qLen = (s.queue || []).length;
  const archiveWhy = needsYou(s) && s.state !== 'done' ? 'waiting for you' : busy(s) || s.setup ? 'turn running' : null;
  const archiveDetail = qLen ? `stashes its queued prompt${qLen === 1 ? '' : 's'}` : (hasProc ? 'stops it, keeps it' : 'keeps it');
  const stopWhy = busy(s) || s.state === 'approval' ? 'turn running' : qLen ? 'prompt queued' : blocker(s) ? `${esc(blocker(s).cmd)} is running` : null;
  const stopT = `Stop the agent's process${rt ? ' · frees ' + fmtMem(rt.mb) : ''}`;
  return it('splitRight', 'Open in split right', '', '', MI.splitR)
    + it('forkSession', 'Fork', '', '', MI.fork)
    + it('handoverMenu', 'Hand over to…', '▸')
    + it('moveWt', 'Move to worktree…')
    + row('copySessionLink', 'Copy session link')
    + (busy(s) ? it('stopTurn', 'Stop turn', '', '', MI.x) : '')
    + '<hr>'
    + (!s.snooze && s.done ? it('read', 'Mark as read') : !s.snooze && s.state === 'idle' && s.msgs.length ? it('unread', 'Mark as unread') : '')
    + it('rename', 'Rename')
    + row('debugInfo', 'Copy debug info')
    + '<hr>'
    + `<div class="mh">${s.snooze ? 'Snooze again until' : 'Snooze until'}</div>`
    + snoozeOpts().map(o => it('snooze', o[1], o[2], o[0])).join('')
    + it('snooze', 'Another time…', '', 'custom')
    + it('snooze', 'Until it needs you', '', 'need')
    + it('snooze', 'Until woken', '', 'woken')
    + '<hr>'
    + (s.snooze ? it('wake', 'Wake') : '')
    + (!hasProc ? dis('Agent not running', 'starts when you send') : off ? dis(stopT, "chasmd isn't available") : stopWhy ? dis(stopT, stopWhy) : it('stopAgent', stopT))
    + (flagged ? it('quietProc', "Don't flag its process", 'until it restarts', rt.pid + ':' + rt.start) : '')
    + (off ? dis('Archive', "chasmd isn't available", IC_ARCHIVE()) : archiveWhy ? dis('Archive', archiveWhy, IC_ARCHIVE()) : it('archive', 'Archive', archiveDetail, '', IC_ARCHIVE()));
}
// a menu anchored to a button opens under it, right-aligned; one anchored in the composer opens above it,
// left-aligned; a context menu opens at the pointer
function openMenu(kind, arg, el, x, y, extra) {
  hidePeek();
  let right = false, up = false;
  if (el) {
    const r = el.getBoundingClientRect();
    if (el.closest('#composer') || el.closest('.sidefoot')) { up = true; x = r.left; y = r.top - 4; right = false; }
    else { x = r.right; y = r.bottom + 4; right = true; }
  }
  S.menu = { kind, arg, x, y, ...extra };
  const m = $('menu'); m.innerHTML = menuHtml(S.menu); m.classList.add('on');
  m.style.left = Math.max(8, Math.min(right ? x - m.offsetWidth : x, innerWidth - m.offsetWidth - 8)) + 'px';
  m.style.top = Math.max(8, Math.min(up ? y - m.offsetHeight : y, innerHeight - m.offsetHeight - 8)) + 'px';
}
function closeMenu() { S.menu = null; $('menu').classList.remove('on'); }
function menuAct(act, v) {
  const m = S.menu, s = m && SESSIONS.find(x => x.id === m.arg); closeMenu();
  if (act === 'sortSet') { S.sort = v; S.sortHeld = null; renderList(); return; }
  if (act === 'rowsRead') {
    const ss = S.chosen.map(id => SESSIONS.find(x => x.id === id)).filter(x => x && x.done);
    ss.forEach(x => { x.done = false; });
    S.chosen = [];
    renderList();
    return toast(`Marked ${ss.length} session${ss.length === 1 ? '' : 's'} as read`, '');
  }
  if (act === 'rowsSnooze') {
    const ss = S.chosen.map(id => SESSIONS.find(x => x.id === id)).filter(x => x && live(x) && !x.draft);
    return snoozeBatch(ss, v);
  }
  if (act === 'rowsArchive') {
    const ss = S.chosen.map(id => SESSIONS.find(x => x.id === id)).filter(x => x && live(x) && !x.draft && !busy(x) && !x.setup && (!needsYou(x) || x.state === 'done'));
    return archiveBatch(ss);
  }
  if (act === 'openUrl') return toast(`Opened ${v}`, 'in the default browser');
  if (act === 'copyUrl') return copyText(v, 'URL');
  if (act === 'splitRight') { select(s.id); return typeof paneSplit === 'function' ? paneSplit('row', 'chat') : toast('Opened in split right', s.title); }
  if (act === 'forkSession') { const f = fork(s); select(f.id); return toast('Forked session', f.title); }
  if (act === 'handoverMenu') return openMenu('handover', s.id, null, m.x, m.y);
  if (act === 'copySessionLink') return copyText(`chasm://session/${s.id}`, 'session link');
  if (act === 'stopTurn') return typeof stop === 'function' ? stop(s) : toast('Stopped turn', s.title);
  if (act === 'natTab') {
    if (typeof window.natTabAction === 'function') return window.natTabAction(v, m.arg, m);
    const label = { close: 'Closed subagent tab', others: 'Closed other subagent tabs', finished: 'Closed finished subagent tabs' }[v] || 'Updated subagent tabs';
    return toast(label, m.arg || '');
  }
  if (act === 'file') {
    const fp = m.path || m.arg || '';
    if (v === 'copyRel') return copyText(fp, 'path');
    if (v === 'copyAbs') return copyText((m.abs || fp), 'absolute path');
    if (v === 'editor') return toast('Opened in editor', fp);
    if (v === 'reveal') return toast('Revealed in Finder', fp);
    if (v === 'viewer') return typeof window.openFileInViewer === 'function' ? window.openFileInViewer(fp) : toast('Opened in viewer', fp);
    return;
  }
  if (act === 'pane') {
    if (v === 'paste') return toast('Pasted from clipboard', '');
    if (v === 'selectAll') return toast('Selected all output', '');
    if (v === 'find') return typeof openFind === 'function' ? openFind() : toast('Find in terminal', '');
    return paneAct(v, m.arg);
  }
  if (act === 'go') return select(v);
  if (act === 'hist') return hiAct(v, s);
  if (act === 'hiFilter') return hiSetFilter(v);
  if (act === 'hbStop') {
    const h = s.hbeats.find(x => x.name === v);
    if (h && h.once) { wakeCancel(s, v); if (s.hbeats.length) openMenu('hbeats', s.id, document.querySelector('#mhead [data-act=hbMenu]')); return; }
    s.hbeats = s.hbeats.filter(h => h.name !== v); renderMain(true);
    toast(`Cancelled the wake-up`, 'It won\'t wake this agent again');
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
  if (act === 'projRename') return renameProject(m.arg);
  if (act === 'projCopyLink') return copyText(`chasm://project/${m.arg}`, 'project link');
  if (act === 'projArchiveFinished') {
    const ws = WORKTREES.filter(w => w.project === m.arg);
    const finished = SESSIONS.filter(x => live(x) && !x.draft && x.state === 'idle' && x.done && !busy(x) && !x.setup && ws.includes(wtOf(x)));
    return archiveBatch(finished);
  }
  if (act === 'projMoveUp' || act === 'projMoveDown') {
    const p = PROJECTS.find(x => x.id === m.arg); if (!p) return;
    const pProjs = PROJECTS.filter(x => x.profile === p.profile), pi = pProjs.indexOf(p);
    const swapWith = pProjs[act === 'projMoveUp' ? pi - 1 : pi + 1];
    if (!swapWith) return;
    const i1 = PROJECTS.indexOf(p), i2 = PROJECTS.indexOf(swapWith);
    [PROJECTS[i1], PROJECTS[i2]] = [PROJECTS[i2], PROJECTS[i1]];
    return renderList();
  }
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
  if (act === 'simCheckUpdates') return checkForUpdates();
  if (act === 'simSuperseded') return simSuperseded();
  if (act === 'simCrashLoop') return simCrashLoop();
  if (act === 'simSkillWarn') { S.pluginProblem = S.pluginProblem ? null : 'The chasm skill is missing from this profile.'; return renderChrome(); }
  if (act === 'simDiagnostics') return openDiagnostics();
  if (act === 'simReboot') return reboot();
  if (act === 'simAgyProf') { const P = PROFILES[S.profile]; P.agy = !P.agy; return render(); }
  if (act === 'simDir') { const P = PROFILES[S.profile]; P.missing = P.missing === 'pi' ? null : 'pi'; return render(); }
  if (act === 'simAgy') { S.agyBin = S.agyBin === 'ok' ? 'missing' : S.agyBin === 'missing' ? 'old' : 'ok'; return render(); }
  if (act === 'autoSideRun') { const a = autoNamed(m.arg); if (a) { autoRunNow(a); renderList(); } return; }
  if (act === 'autoSidePause') { const a = autoNamed(m.arg); if (a) { a.paused = !a.paused; renderList(); } return; }
  if (act === 'autoSideOpen') { if (typeof window.openAutomationPage === 'function') return window.openAutomationPage(m.arg); S.autoOpen = { sel: m.arg, all: false }; $('autodlg').classList.add('on'); return renderAutos(); }
  if (act === 'wtsEditor') { const n = S.chosenWorktrees.length; S.chosenWorktrees = []; renderList(); return toast(`Opened ${n} worktrees in editor`, ''); }
  if (act === 'wtsRemove') { const n = S.chosenWorktrees.length; S.chosenWorktrees = []; renderList(); return toast(`Removed ${n} worktrees`, ''); }
  if (act === 'projOpenBranch') return typeof openLauncher === 'function' ? openLauncher(m.arg, false, 'wt') : toast('Open branch or PR…', m.arg);
  if (act === 'projChangeIcon') { const p = PROJECTS.find(x => x.id === m.arg); if (p) { p.emoji = p.emoji ? null : '⚡'; renderList(); toast('Updated project icon', projLabel(p)); } return; }
  if (act === 'projMute') { const p = PROJECTS.find(x => x.id === m.arg); if (p) { p.muted = !p.muted; renderList(); toast(p.muted ? 'Notifications muted' : 'Notifications unmuted', projLabel(p)); } return; }
  if (act === 'projSetupWt') return toast('Set up worktrees…', m.arg);
  if (act === 'wtPast') return typeof openHistory === 'function' ? openHistory() : toast('Past sessions', m.arg);
  if (act === 'wtUpdateMain') { const w = WORKTREES.find(x => x.id === m.arg); if (w && w.upstream) { const n = w.upstream.behind; w.upstream.behind = 0; renderList(); toast(`Updated ${w.name}`, `Pulled ${n} commit${n === 1 ? '' : 's'} from ${w.upstream.name}`); } return; }
  if (act === 'moveWt') { return toast('Move to worktree…', s ? s.title : ''); }
  if (act === 'wtProcs') return openProcs(m.arg);
  if (act === 'wtEditor') return toast('Opens in your editor', pathOf(WORKTREES.find(x => x.id === m.arg)));
  if (act === 'wtFinder') return toast('Revealed in Finder', pathOf(WORKTREES.find(x => x.id === m.arg)));
  if (act === 'wtCopyPath') return copyText(pathOf(WORKTREES.find(x => x.id === m.arg)), 'path');
  if (act === 'wtCopyLink') return copyText(`chasm://worktree/${m.arg}`, 'worktree link');
  if (act === 'wtCopyBranch') return copyText(WORKTREES.find(x => x.id === m.arg).name, 'branch name');
  if (act === 'wtRebase') { const w = WORKTREES.find(x => x.id === m.arg); return toast(`Rebased ${w.name}`, `onto ${w.base || 'main'}`); }
  if (act === 'wtMerge') { const w = WORKTREES.find(x => x.id === m.arg); return toast(`Merged ${w.name}`, `into ${w.base || 'main'}`); }
  if (act === 'wtPr') { const w = WORKTREES.find(x => x.id === m.arg); return toast(w.pr ? `Opened PR #${w.pr.n}` : `Create pull request for ${w.name}`, w.pr ? (w.pr.title || w.name) : `base: ${w.base || 'main'}`); }
  if (act === 'wtBaseMenu') return openMenu('wtBase', m.arg, null, m.x, m.y);
  if (act === 'wtSetBase') { const w = WORKTREES.find(x => x.id === m.arg); if (w) { w.base = v; toast(`Changed base to ${v}`, w.name); renderList(); } return; }
  if (act === 'wtMergeRemove') { const w = WORKTREES.find(x => x.id === m.arg); return openRemove(w.id); }
  if (act === 'wtShell' || act === 'wtAgent' || act === 'wtRemove') {
    const w = WORKTREES.find(x => x.id === m.arg);
    if (act === 'wtRemove') return openRemove(w.id);
    if (act === 'wtShell') return openTerm(w);
    select('wt:' + w.id); return newAgent();
  }
}
