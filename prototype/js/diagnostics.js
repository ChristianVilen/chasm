// ---------- diagnostics ----------
// In-app Diagnostics page over .pane-col, mutually exclusive with Settings and History.
// Mirrors the real GPUI Diagnostics view: 7 filter chips defaulting to `to review`,
// grouped expandable findings (effect, mono evidence, remedy, contextual actions),
// offline/fallback config banner, live run/cancel simulation, and privacy-safe report modal.

const DIAG = {
  on: false,
  filter: 'review', // 'all' | 'review' | 'fail' | 'warn' | 'ok' | 'info' | 'skip'
  expanded: {},
  fixed: new Set(),
  running: false,
  progress: 0,
  total: 0,
  timer: null,
  checkedAt: Date.now(),
};

const DIAG_SEV_ORDER = { fail: 0, warn: 1, info: 2, skip: 3, ok: 4 };
const DIAG_IC = {
  fail: '<circle cx="8" cy="8" r="6"/><path d="M5.7 5.7l4.6 4.6M10.3 5.7l-4.6 4.6"/>',
  warn: '<path d="M8 2.2 1.6 13.4h12.8z"/><path d="M8 6.4v3.2M8 11.4v.1"/>',
  ok: '<circle cx="8" cy="8" r="6"/><path d="M5.2 8.2 7.1 10.1 10.9 6.1"/>',
  info: '<circle cx="8" cy="8" r="6"/><path d="M8 7.2v3.6M8 5v.1"/>',
  skip: '<circle cx="8" cy="8" r="6"/><path d="M5.2 8h5.6"/>',
};
const diagIcon = sev => `<span class="diag-si ${sev}">${mi(DIAG_IC[sev] || DIAG_IC.info, 14)}</span>`;

function diagCollect() {
  const down = !!S.offline;
  const cfgBad = typeof CFG !== 'undefined' && CFG.R && !CFG.R.ok;
  const cfgErr = typeof CFG !== 'undefined' && CFG.R && CFG.R.ok ? CFG.R.diags.find(d => d.sev === 'err') : null;
  const cfgWarn = typeof CFG !== 'undefined' && CFG.R && CFG.R.ok ? CFG.R.diags.find(d => d.sev === 'warn') : null;
  const cfgIssueLine = cfgErr ? cfgErr.line : cfgWarn ? cfgWarn.line : 14;
  const hasCfgIssue = !DIAG.fixed.has('cfg') && (cfgBad || cfgErr || cfgWarn || true);

  const groups = [
    {
      id: 'daemon', title: 'Daemon', items: [
        down
          ? {
              key: 'daemon.process', sev: 'fail', title: 'Local socket refused the connection',
              summary: 'Daemon offline · last exit 12s ago',
              effect: 'Agents cannot start and live sessions stop updating status in the sidebar.',
              evidence: 'socket: ~/.local/state/chasm/chasmd.sock\nerror: ECONNREFUSED (retry 3 of 5)',
              remedy: 'Reconnect or restart chasmd. Running shims reattach automatically.',
              acts: [{ label: 'Retry checks', act: 'retry' }],
              cmd: 'chasm ctl start',
            }
          : {
              key: 'daemon.process', sev: 'ok', title: 'Daemon running',
              summary: 'pid 4127 · up 3h 12m',
              effect: 'All session state, IPC and worktree hooks are active.',
              evidence: 'socket: ~/.local/state/chasm/chasmd.sock (mode 0600)\nprotocol: 112 (matching client)',
            },
        down
          ? {
              key: 'daemon.proto', sev: 'skip', title: 'Protocol check skipped',
              summary: 'Daemon offline',
              effect: 'Cannot compare client and daemon protocol versions while disconnected.',
              evidence: 'skipped: daemon offline',
            }
          : !DIAG.fixed.has('proto')
            ? {
                key: 'daemon.proto', sev: 'warn', title: 'Daemon running an older build',
                summary: 'Protocol 112 · build 0.1.4 (app is 0.1.5)',
                effect: 'Existing sessions keep working, but daemon fixes from the latest update are pending.',
                evidence: 'client: chasm 0.1.5 (protocol 112)\ndaemon: chasmd 0.1.4 (protocol 112)',
                remedy: 'Restart the daemon when convenient. Attached sessions keep running.',
                acts: [{ label: 'Recheck', act: 'fix', id: 'proto' }],
              }
            : {
                key: 'daemon.proto', sev: 'ok', title: 'Protocol compatible',
                summary: '112 on both sides',
                evidence: 'client: 0.1.5 (protocol 112)\ndaemon: 0.1.5 (protocol 112)',
              },
        down
          ? {
              key: 'daemon.shims', sev: 'skip', title: 'Live shims skipped',
              summary: 'Daemon offline',
              evidence: 'skipped: daemon offline',
            }
          : {
              key: 'daemon.shims', sev: 'info', title: '2 live shims from previous build',
              summary: '5 attached · 2 from v0.1.4',
              effect: 'Older shims stay compatible and upgrade the next time their session restarts.',
              evidence: 'shims: 5 connected (3x 0.1.5, 2x 0.1.4)',
            },
      ],
    },
    {
      id: 'config', title: 'Configuration', items: [
        cfgBad
          ? {
              key: 'config.parse', sev: 'fail', title: 'config.yaml failed to parse',
              summary: `YAML syntax error at line ${CFG.R.diags[0]?.line || 1}`,
              effect: 'Chasm keeps the last valid settings snapshot until the file parses cleanly.',
              evidence: `path: ~/.config/chasm/config.yaml\nline ${CFG.R.diags[0]?.line || 1}: ${CFG.R.diags[0]?.msg || 'syntax error'}`,
              remedy: 'Fix the syntax error in config.yaml and save; Chasm reloads automatically.',
              acts: [{ label: `Open config.yaml at line ${CFG.R.diags[0]?.line || 1}`, act: 'openCfg', line: CFG.R.diags[0]?.line || 1 }],
            }
          : hasCfgIssue
            ? {
                key: 'config.validation', sev: 'warn',
                title: cfgErr ? 'Invalid value in config.yaml' : 'Unknown key in config.yaml',
                summary: cfgErr ? `Line ${cfgErr.line} · fallback applied` : cfgWarn ? `Line ${cfgWarn.line} · ignored` : 'Line 14 · typo `notifcations`',
                effect: 'The unrecognized or invalid entry is ignored and its default value stays active.',
                evidence: cfgErr ? `config.yaml:${cfgErr.line}: ${cfgErr.key}: ${cfgErr.msg}` : cfgWarn ? `config.yaml:${cfgWarn.line}: ${cfgWarn.key}: ${cfgWarn.msg}` : 'config.yaml:14: warning: notifcations: unknown key (did you mean notifications?)',
                remedy: 'Edit config.yaml at the flagged line. Saving triggers an immediate reload.',
                acts: [
                  { label: `Open config.yaml at line ${cfgIssueLine}`, act: 'openCfg', line: cfgIssueLine },
                  { label: 'Recheck', act: 'fix', id: 'cfg' },
                ],
              }
            : {
                key: 'config.validation', sev: 'ok', title: 'All config keys valid',
                summary: '~/.config/chasm/config.yaml · parsed',
                evidence: `profiles: ${Object.keys(PROFILES).length}\nchannel: ${typeof CFG !== 'undefined' ? CFG.channel : 'stable'}`,
              },
      ],
    },
    {
      id: 'harnesses', title: 'Harnesses & tools', items: [
        down
          ? {
              key: 'harness.codex', sev: 'skip', title: 'Harness probe skipped',
              summary: 'Daemon offline',
              evidence: 'skipped: daemon reports harness availability',
            }
          : !DIAG.fixed.has('codex')
            ? {
                key: 'harness.codex', sev: 'fail', title: 'Codex unavailable in Work profile',
                summary: 'CODEX_HOME missing or binary not executable',
                effect: 'New Codex sessions in the Work profile cannot launch until resolved.',
                evidence: 'profile: work\nCODEX_HOME: ~/.codex-work\nstatus: exit 127 (command not found)',
                remedy: 'Verify ~/.codex-work and confirm codex is on the daemon PATH, then recheck.',
                acts: [{ label: 'Recheck', act: 'fix', id: 'codex' }],
              }
            : {
                key: 'harness.codex', sev: 'ok', title: 'All configured harnesses available',
                summary: 'Claude Code · Codex · Antigravity · Pi',
                evidence: 'claude: ok · codex: ok · agy: ok · pi: ok',
              },
        !DIAG.fixed.has('gh')
          ? {
              key: 'tools.gh', sev: 'warn', title: 'GitHub CLI signed out',
              summary: 'gh 2.63.0 · auth token missing',
              effect: 'Pull request checks, review status and merge badges will not refresh.',
              evidence: 'gh auth status -> exit 1 (not logged in to github.com)',
              remedy: 'Sign in with `gh auth login`, then recheck.',
              acts: [{ label: 'Recheck', act: 'fix', id: 'gh' }],
              cmd: 'gh auth login',
            }
          : {
              key: 'tools.gh', sev: 'ok', title: 'GitHub CLI signed in',
              summary: 'gh 2.63.0',
              evidence: 'gh auth status -> exit 0',
            },
        {
          key: 'tools.git', sev: 'ok', title: 'git available',
          summary: '2.47.1',
          evidence: '/usr/bin/git (2.47.1)',
        },
        {
          key: 'tools.fzf', sev: 'ok', title: 'fzf available',
          summary: '0.56.3',
          evidence: 'fzf --version -> 0.56.3',
        },
      ],
    },
    {
      id: 'notifications', title: 'Notifications', items: [
        S.banners
          ? {
              key: 'notif.banners', sev: 'ok', title: 'Notification banners enabled',
              summary: 'Kept for this channel',
              evidence: 'notifications.banners = true',
            }
          : {
              key: 'notif.banners', sev: 'info', title: 'Notification banners off',
              summary: 'Kept for this channel',
              effect: 'Approval and finished alerts stay in the sidebar without showing OS banners.',
              evidence: 'notifications.banners = false',
            },
      ],
    },
  ];

  const all = [];
  for (const g of groups) {
    g.counts = { fail: 0, warn: 0, ok: 0, info: 0, skip: 0 };
    for (const item of g.items) {
      item.group = g.title;
      g.counts[item.sev]++;
      all.push(item);
    }
  }
  const counts = all.reduce((acc, x) => { acc[x.sev]++; return acc; }, { fail: 0, warn: 0, ok: 0, info: 0, skip: 0 });
  counts.all = all.length;
  counts.review = counts.fail + counts.warn;
  return { groups, all, counts, down, cfgBad };
}

function diagSumHtml(k) {
  return [
    [k.fail, 'fail', `${k.fail} ${k.fail === 1 ? 'problem' : 'problems'}`],
    [k.warn, 'warn', `${k.warn} ${k.warn === 1 ? 'warning' : 'warnings'}`],
    [k.ok, '', `${k.ok} passed`],
    [k.info, '', `${k.info} ${k.info === 1 ? 'note' : 'notes'}`],
    [k.skip, '', `${k.skip} skipped`],
  ].filter(x => x[0]).map(([_, cls, lbl]) => `<span class="${cls}">${lbl}</span>`).join('<i>·</i>');
}

function diagBuildReport() {
  const { groups, all, counts } = diagCollect();
  const ver = typeof RELEASE_NOTES !== 'undefined' ? RELEASE_NOTES.current : '0.1.5';
  const chan = typeof CFG !== 'undefined' ? CFG.channel : 'stable';
  const lines = [
    'Chasm diagnostics report (redacted)',
    `chasm ${ver} · channel ${chan}`,
    DIAG.running
      ? `Partial · ${DIAG.progress}/${DIAG.total} checks completed · ${new Date().toISOString()}`
      : `Checked ${new Date(DIAG.checkedAt).toISOString()} · ${counts.fail} problems, ${counts.warn} warnings, ${counts.ok} passed`,
  ];
  let idx = 0;
  for (const g of groups) {
    lines.push('', `[${g.title}]`);
    for (const item of g.items) {
      const i = idx++;
      if (DIAG.running && i >= DIAG.progress) {
        lines.push(`${i === DIAG.progress ? 'checking' : 'pending '} ${item.key}`);
        continue;
      }
      const redactedTitle = item.key === 'config.validation' ? 'Unknown key in config.yaml (name withheld)' : item.title;
      lines.push(`${item.sev.padEnd(6)} ${item.key} · ${redactedTitle}`);
    }
  }
  return lines.join('\n');
}

function diagRenderRow(item, showGroup) {
  const hasDetail = !!(item.effect || item.evidence || item.remedy || (item.acts && item.acts.length) || item.cmd);
  const open = DIAG.expanded[item.key] ?? (DIAG.filter === 'review' && item.sev === 'fail');
  const tag = hasDetail ? 'button' : 'div';
  const attr = hasDetail ? `data-diag-tog="${esc(item.key)}" aria-expanded="${open}"` : '';
  const actsHtml = ((item.acts && item.acts.length) || item.cmd)
    ? `<div class="diag-acts">`
      + (item.acts || []).map(a => `<button class="btn" data-diag-act="${a.act}" data-diag-id="${esc(a.id || '')}" data-diag-line="${a.line || ''}">${esc(a.label)}</button>`).join('')
      + (item.cmd ? `<button class="diag-cmd" data-diag-cmd="${esc(item.cmd)}" title="Copy command"><code>${esc(item.cmd)}</code>${mi('<rect x="5" y="5" width="8" height="8" rx="1.5"/><path d="M3 10.5V4a1 1 0 0 1 1-1h6.5"/>', 12)}</button>` : '')
      + `</div>`
    : '';
  return `<div class="diag-row">`
    + `<${tag} class="diag-rhd" ${attr}>`
    + diagIcon(item.sev)
    + `<strong>${esc(item.title)}</strong>`
    + (showGroup ? `<span class="dgrp">${esc(item.group)}</span>` : `<span class="dval">${esc(item.summary || '')}</span>`)
    + (hasDetail ? `<span class="dcv ${open ? 'o' : ''}">${mi(MI.chev || '<path d="m6 4 4 4-4 4"/>', 12)}</span>` : '<span class="dcv"></span>')
    + `</${tag}>`
    + (open && hasDetail
      ? `<div class="diag-det">`
        + (item.effect ? `<div class="diag-field"><span class="diag-fl">Effect</span><span class="diag-fx">${esc(item.effect)}</span></div>` : '')
        + (item.evidence ? `<div class="diag-field"><span class="diag-fl">Evidence</span><pre class="diag-ev">${esc(item.evidence)}</pre></div>` : '')
        + (item.remedy ? `<div class="diag-field"><span class="diag-fl">Remedy</span><span class="diag-fx">${esc(item.remedy)}</span></div>` : '')
        + actsHtml
        + `</div>`
      : '')
    + `</div>`;
}

function renderDiagnostics() {
  if (!DIAG.on) return;
  const page = $('diagPage');
  if (!page) return;
  const { groups, all, counts, down, cfgBad } = diagCollect();
  const chan = typeof CFG !== 'undefined' ? CFG.channel : 'stable';
  const ver = typeof RELEASE_NOTES !== 'undefined' ? RELEASE_NOTES.current : '0.1.5';
  const showFallback = down || cfgBad;
  const statusText = DIAG.running
    ? `Checking ${Math.min(DIAG.progress + 1, DIAG.total)} of ${DIAG.total}…`
    : `Checked ${new Date(DIAG.checkedAt).toLocaleTimeString('en-GB', { hour: '2-digit', minute: '2-digit', second: '2-digit' })}`;
  const verdictTone = counts.fail ? 'var(--fail)' : counts.warn ? 'var(--wait)' : 'var(--run)';
  const verdictIcon = counts.fail ? 'fail' : counts.warn ? 'warn' : 'ok';
  const verdictTitle = down
    ? 'Daemon offline · local checks only'
    : counts.fail
      ? `${counts.fail} ${counts.fail === 1 ? 'problem needs' : 'problems need'} attention`
      : counts.warn
        ? `${counts.warn} ${counts.warn === 1 ? 'warning' : 'warnings'} to review`
        : 'Everything checks out';
  const verdictDesc = down
    ? `${counts.skip} checks skipped while disconnected. Reconnecting will recheck daemon and harnesses.`
    : counts.review
      ? `${counts.fail} ${counts.fail === 1 ? 'problem' : 'problems'} and ${counts.warn} ${counts.warn === 1 ? 'warning' : 'warnings'} across ${counts.all} checks.`
      : `All ${counts.all} checks passed or are informational.`;

  const chips = [
    ['all', 'All checks', counts.all, null],
    ['review', 'to review', counts.review, counts.fail ? 'var(--fail)' : counts.warn ? 'var(--wait)' : 'var(--run)'],
    ['fail', counts.fail === 1 ? 'problem' : 'problems', counts.fail, 'var(--fail)'],
    ['warn', counts.warn === 1 ? 'warning' : 'warnings', counts.warn, 'var(--wait)'],
    ['ok', 'passed', counts.ok, 'var(--run)'],
    ['info', counts.info === 1 ? 'note' : 'notes', counts.info, 'var(--accent)'],
    ['skip', 'skipped', counts.skip, 'var(--faint)'],
  ];

  let bodyHtml = '';
  if (DIAG.filter === 'all') {
    bodyHtml = groups.map(g => {
      const bad = g.counts.fail > 0 || g.counts.warn > 0;
      const sorted = [...g.items].sort((a, b) => DIAG_SEV_ORDER[a.sev] - DIAG_SEV_ORDER[b.sev]);
      return `<section class="diag-group ${bad ? 'bad' : ''}">`
        + `<div class="diag-ghd"><span class="gt">${esc(g.title)}</span><span class="sum">${diagSumHtml(g.counts)}</span></div>`
        + sorted.map(it => diagRenderRow(it, false)).join('')
        + `</section>`;
    }).join('');
  } else {
    const filtered = (DIAG.filter === 'review'
      ? all.filter(it => it.sev === 'fail' || it.sev === 'warn')
      : all.filter(it => it.sev === DIAG.filter)
    ).sort((a, b) => DIAG_SEV_ORDER[a.sev] - DIAG_SEV_ORDER[b.sev]);
    if (!filtered.length) {
      bodyHtml = `<div class="diag-empty"><b>Nothing here</b>No checks match this filter.</div>`;
    } else {
      bodyHtml = `<section class="diag-group ${DIAG.filter === 'fail' || DIAG.filter === 'review' ? 'bad' : ''}">`
        + filtered.map(it => diagRenderRow(it, true)).join('')
        + `</section>`;
    }
  }

  const pct = DIAG.total ? Math.round((DIAG.progress / DIAG.total) * 100) : 0;
  page.innerHTML = `<div class="diaghead">`
    + `<h1>Diagnostics</h1>`
    + `<span class="dchan">channel <b>${esc(chan)} ${esc(ver)}</b></span>`
    + `<span class="dstat">${esc(statusText)}</span>`
    + `<span class="sp"></span>`
    + `<button class="btn" data-diag-act="report">${DIAG.running ? 'Copy partial report' : 'Copy report'}</button>`
    + `<button class="btn pri" data-diag-act="${DIAG.running ? 'cancel' : 'run'}">${DIAG.running ? 'Cancel' : 'Run again'}</button>`
    + `<button class="btn quiet diag-esc" data-diag-act="close" title="Close diagnostics"><kbd>esc</kbd>close</button>`
    + `</div>`
    + (showFallback ? `<div class="diag-offline">${mi(DIAG_IC.warn, 14)}<span>Offline or recovering. Using the last published daemon config.</span></div>` : '')
    + `<div class="diag-scroll"><div class="diag-wrap">`
    + `<div class="diag-verdict"><div class="diag-vic" style="--c:${verdictTone}">${mi(DIAG_IC[verdictIcon], 16)}</div>`
    + `<div class="diag-vtx"><div class="diag-vt">${esc(verdictTitle)}</div><div class="diag-vd">${esc(verdictDesc)}</div></div></div>`
    + `<div class="diag-pbar ${DIAG.running ? 'on' : ''}"><i style="width:${pct}%"></i></div>`
    + `<div class="diag-chips">${chips.map(([id, label, n, color]) => `<button class="diag-chip ${DIAG.filter === id ? 'on' : ''} ${n === 0 ? 'z' : ''}" data-diag-filter="${id}">${color ? `<i class="ddot" style="--c:${color}"></i>` : ''}<b>${n}</b><span>${label}</span></button>`).join('')}</div>`
    + bodyHtml
    + `</div></div>`;
}

function diagRunChecks() {
  clearInterval(DIAG.timer);
  const { all } = diagCollect();
  DIAG.running = true;
  DIAG.progress = 0;
  DIAG.total = all.length;
  renderDiagnostics();
  DIAG.timer = setInterval(() => {
    DIAG.progress++;
    if (DIAG.progress >= DIAG.total) {
      clearInterval(DIAG.timer);
      DIAG.timer = null;
      DIAG.running = false;
      DIAG.checkedAt = Date.now();
    }
    renderDiagnostics();
  }, 190);
}

function diagCancelRun() {
  clearInterval(DIAG.timer);
  DIAG.timer = null;
  DIAG.running = false;
  renderDiagnostics();
}

function diagOpenReport() {
  const title = DIAG.running ? 'Copy partial report' : 'Copy diagnostics report';
  const text = diagBuildReport();
  $('diagReportBody').innerHTML = `<h2>${esc(title)}</h2>`
    + `<div class="diag-rn">${mi(DIAG_IC.ok, 14)}<span>Privacy-safe preview: tokens, env values, and unknown config key names are withheld before copying.</span></div>`
    + `<pre class="diag-rpre">${esc(text)}</pre>`
    + `<div class="mfoot"><button class="btn" data-drep="close">Cancel</button><button class="btn pri" data-drep="copy">Copy report</button></div>`;
  $('diagreportdlg').classList.add('on');
}

function diagCloseReport() {
  $('diagreportdlg').classList.remove('on');
}

function diagHide() {
  if (!DIAG.on) return;
  DIAG.on = false;
  clearInterval(DIAG.timer);
  DIAG.timer = null;
  DIAG.running = false;
  diagCloseReport();
  const page = $('diagPage');
  if (page) page.classList.remove('on');
}

function openDiagnostics() {
  if (typeof hiHide === 'function') hiHide();
  if (typeof setHide === 'function') setHide();
  if (typeof closeMenu === 'function') closeMenu();
  DIAG.on = true;
  DIAG.filter = 'review';
  $('diagPage').classList.add('on');
  renderDiagnostics();
}

function closeDiagnostics() {
  diagHide();
  if ($('input')) $('input').focus();
}

// Keep Diagnostics mutually exclusive if Settings or History open directly
['setPage', 'histPage'].forEach(id => {
  const el = $(id);
  if (!el || typeof MutationObserver === 'undefined') return;
  new MutationObserver(() => {
    if (DIAG.on && el.classList.contains('on')) diagHide();
  }).observe(el, { attributes: true, attributeFilter: ['class'] });
});

document.addEventListener('click', e => {
  if ($('diagreportdlg').classList.contains('on')) {
    if (e.target === $('diagreportdlg')) return diagCloseReport();
    const b = e.target.closest('[data-drep]');
    if (!b) return;
    if (b.dataset.drep === 'close') return diagCloseReport();
    if (b.dataset.drep === 'copy') {
      const text = diagBuildReport();
      if (navigator.clipboard && navigator.clipboard.writeText) navigator.clipboard.writeText(text).catch(() => {});
      diagCloseReport();
      toast('Report copied', DIAG.running ? 'Partial redacted report on clipboard' : 'Redacted diagnostics report on clipboard');
    }
    return;
  }

  if (!DIAG.on || !e.target.closest('#diagPage')) return;
  const filt = e.target.closest('[data-diag-filter]');
  if (filt) { DIAG.filter = filt.dataset.diagFilter; return renderDiagnostics(); }
  const tog = e.target.closest('[data-diag-tog]');
  if (tog) { const k = tog.dataset.diagTog; DIAG.expanded[k] = !(DIAG.expanded[k] ?? (DIAG.filter === 'review' && tog.querySelector('.diag-si.fail'))); return renderDiagnostics(); }
  const cmd = e.target.closest('[data-diag-cmd]');
  if (cmd) {
    const c = cmd.dataset.diagCmd;
    if (navigator.clipboard && navigator.clipboard.writeText) navigator.clipboard.writeText(c).catch(() => {});
    return toast('Copied command', c);
  }
  const act = e.target.closest('[data-diag-act]');
  if (!act) return;
  const a = act.dataset.diagAct;
  if (a === 'close') return closeDiagnostics();
  if (a === 'run') return diagRunChecks();
  if (a === 'cancel') return diagCancelRun();
  if (a === 'report') return diagOpenReport();
  if (a === 'retry') {
    if (typeof setConn === 'function') setConn('connected');
    return diagRunChecks();
  }
  if (a === 'openCfg') {
    const line = +act.dataset.diagLine || 1;
    diagHide();
    if (typeof openSettings === 'function') openSettings('notifications');
    if (typeof stReveal === 'function') stReveal(line);
    return toast('Opened config.yaml', `Line ${line}`);
  }
  if (a === 'fix') {
    const id = act.dataset.diagId;
    if (id) DIAG.fixed.add(id);
    DIAG.checkedAt = Date.now();
    renderDiagnostics();
    toast('Rechecked', 'Simulated issue resolved');
  }
});

document.addEventListener('keydown', e => {
  if ($('diagreportdlg').classList.contains('on')) {
    if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); diagCloseReport(); }
    return;
  }
  if (!DIAG.on || $('pal').classList.contains('on') || $('themedlg').classList.contains('on') || S.menu) return;
  if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); closeDiagnostics(); }
}, true);
