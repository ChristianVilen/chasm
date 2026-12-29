// ---------- Settings -> Servers & ServerSetupModal (3-step install progress rail) ----------
const SERVERS = [
  { id: 'cachy', name: 'cachy', host: 'raine@cachy.local', status: 'connected', version: '0.18.4', projects: 3, agents: 2 },
  { id: 'build-linux', name: 'build-linux', host: 'ci@build.internal', status: 'update', version: '0.17.9', projects: 1, agents: 0 },
  { id: 'dev-gpu', name: 'dev-gpu', host: 'raine@gpu-01.lan', status: 'disconnected', version: '0.18.4', projects: 2, agents: 0 },
];
const SSH_CONFIG_HOSTS = [
  { host: 'cachy', detail: 'raine@cachy.local' },
  { host: 'build-linux', detail: 'ci@build.internal' },
  { host: 'dev-gpu', detail: 'raine@gpu-01.lan' },
  { host: 'staging-eu', detail: 'deploy@10.24.0.18' },
  { host: 'sandbox-arm', detail: 'ubuntu@sandbox.lan' },
];

const SRV_UI = {
  renaming: null,
  modal: null,
};

function srvStatusMeta(st) {
  if (st === 'connected') return { cls: 'ok', label: 'Connected' };
  if (st === 'update') return { cls: 'warn', label: 'Update available' };
  if (st === 'connecting') return { cls: 'run', label: 'Connecting…' };
  return { cls: 'off', label: 'Disconnected' };
}

function renderServersSection() {
  const rows = SERVERS.map(srv => {
    const st = srvStatusMeta(srv.status);
    const renaming = SRV_UI.renaming === srv.id;
    const nameHtml = renaming
      ? `<input class="sin srv-ren" id="srvRenInp" data-srvren="${esc(srv.id)}" value="${esc(srv.name)}" spellcheck="false" autocomplete="off">`
      : `<span class="srv-name" data-srvrenstart="${esc(srv.id)}" title="Double-click to rename">${esc(srv.name)}</span>`;
    const meta = srv.status === 'connected'
      ? `${srv.projects} ${srv.projects === 1 ? 'project' : 'projects'} · ${srv.agents} ${srv.agents === 1 ? 'agent' : 'agents'} · v${srv.version}`
      : `v${srv.version}`;
    return `<div class="srv-row" data-srvid="${esc(srv.id)}">`
      + `<div class="srv-info">`
      + `<div class="srv-top">${nameHtml}<span class="srv-badge ${st.cls}"><i class="srv-dot"></i>${st.label}</span></div>`
      + `<div class="srv-sub"><span class="mono">${esc(srv.host)}</span><span class="dim">· ${esc(meta)}</span></div>`
      + `</div>`
      + `<div class="srv-acts">`
      + (srv.status === 'connected'
        ? `<button class="btn quiet" data-srvact="disconnect" data-srvid="${esc(srv.id)}">Disconnect</button>`
        : `<button class="btn" data-srvact="connect" data-srvid="${esc(srv.id)}">Connect</button>`)
      + (srv.status === 'update'
        ? `<button class="btn pri" data-srvact="update" data-srvid="${esc(srv.id)}">Update</button>`
        : `<button class="btn quiet" data-srvact="rename" data-srvid="${esc(srv.id)}">Rename</button>`)
      + `<button class="btn quiet" data-srvact="forget" data-srvid="${esc(srv.id)}">Forget</button>`
      + `</div></div>`;
  }).join('');
  return `<div class="srv-card">`
    + `<div class="srv-card-h"><span class="srv-card-t">SSH SERVERS</span><button class="btn" data-srvact="add">Add server…</button></div>`
    + `<div class="srv-list">${rows || '<div class="knone">No servers added yet. Add a Linux host over SSH to run agents remotely.</div>'}</div>`
    + `</div>`;
}

// ----- ServerSetupModal (520px, Top 13%, 3-step install progress rail) -----
const SRV_STAGGER = 180;
const SRV_CHECK = 360;
const SRV_FINALE_AFTER = 200;
const SRV_TINT = 600;
const SRV_SWAP = 140;

const srvEaseOut = t => 1 - (1 - t) * (1 - t);
const srvOvershoot = t => { const b = 1.70158, u = t - 1; return 1 + (b + 1) * u * u * u + b * u * u; };
const srvClamp01 = t => Math.max(0, Math.min(1, t));

function openServerModal(prefill, mode = 'install') {
  if (typeof closeMenu === 'function') closeMenu();
  if (SRV_UI.modal && SRV_UI.modal.raf) cancelAnimationFrame(SRV_UI.modal.raf);
  if (SRV_UI.modal && SRV_UI.modal.timers) SRV_UI.modal.timers.forEach(clearTimeout);
  const m = SRV_UI.modal = {
    phase: prefill ? 'checking' : 'destination',
    mode,
    destination: prefill || '',
    error: null,
    hl: 0,
    detailsOpen: false,
    manualOpen: false,
    copied: false,
    steps: [
      { title: 'Copy binaries', state: 'pending', detail: null, message: null, endAt: null },
      { title: 'Install service', state: 'pending', detail: null, message: null, endAt: null },
      { title: 'Connect & pair', state: 'pending', detail: null, message: null, endAt: null },
    ],
    failed: false,
    doneReady: false,
    timers: [],
    raf: null,
  };
  $('serverdlg').classList.add('on');
  renderServerModal();
  if (prefill) srvStartChecking(m);
  else {
    const inp = $('srvDestInp');
    if (inp) inp.focus();
  }
}

function closeServerModal() {
  if (SRV_UI.modal) {
    if (SRV_UI.modal.raf) cancelAnimationFrame(SRV_UI.modal.raf);
    if (SRV_UI.modal.timers) SRV_UI.modal.timers.forEach(clearTimeout);
    SRV_UI.modal = null;
  }
  $('serverdlg').classList.remove('on');
}

function srvModalHeading(m) {
  const host = (m.destination || '').split('@').pop() || 'server';
  if (m.phase === 'destination') return 'Add server';
  if (m.phase === 'checking') return `Checking ${host}`;
  if (m.phase === 'confirm') return `Install Chasm on ${host}`;
  if (m.phase === 'installing') return m.mode === 'update' ? `Updating ${host}` : `Installing on ${host}`;
  return 'Add server';
}

function srvStartChecking(m) {
  m.phase = 'checking';
  m.error = null;
  renderServerModal();
  const t = setTimeout(() => {
    if (SRV_UI.modal !== m) return;
    if (m.mode === 'update') {
      srvStartInstalling(m);
    } else {
      m.phase = 'confirm';
      renderServerModal();
    }
  }, 550);
  m.timers.push(t);
}

function srvNoteSteps(m, now) {
  let earliest = now;
  for (const s of m.steps) {
    if (s.state === 'pending' || s.state === 'running') {
      s.endAt = null;
    } else {
      if (s.endAt === null) s.endAt = earliest;
      if (m.failed) s.endAt = Math.min(s.endAt, now);
      earliest = Math.max(earliest, s.endAt + SRV_STAGGER);
    }
  }
}

function srvStartInstalling(m) {
  if (m.timers) { m.timers.forEach(clearTimeout); m.timers = []; }
  m.phase = 'installing';
  m.failed = false;
  m.doneReady = false;
  m.steps = [
    { title: m.mode === 'update' ? 'Upload v0.18.4 binary' : 'Copy binaries', state: 'running', detail: null, message: null, endAt: null },
    { title: m.mode === 'update' ? 'Restart background service' : 'Install service', state: 'pending', detail: null, message: null, endAt: null },
    { title: 'Connect & pair', state: 'pending', detail: null, message: null, endAt: null },
  ];
  renderServerModal();
  srvStartRailLoop(m);
  const shouldFail = /fail|err/i.test(m.destination);
  const push = (ms, fn) => m.timers.push(setTimeout(() => { if (SRV_UI.modal === m) fn(); }, ms));
  push(650, () => {
    m.steps[0].state = 'passed';
    m.steps[0].detail = 'x86_64-linux · 14.2 MB';
    m.steps[1].state = 'running';
    srvNoteSteps(m, performance.now());
  });
  push(1350, () => {
    if (shouldFail) {
      m.steps[1].state = 'failed';
      m.steps[1].message = 'systemctl --user enable chasmd exited with status 1';
      m.failed = true;
      srvNoteSteps(m, performance.now());
      renderServerModal();
      return;
    }
    m.steps[1].state = 'passed';
    m.steps[1].detail = 'systemd user unit active';
    m.steps[2].state = 'running';
    srvNoteSteps(m, performance.now());
  });
  if (!shouldFail) {
    push(1950, () => {
      m.steps[2].state = 'passed';
      m.steps[2].detail = 'protocol 19 · paired';
      m.doneReady = true;
      srvNoteSteps(m, performance.now());
      // Update or add server record
      const hostStr = m.destination.trim();
      const shortName = hostStr.split('@').pop().split('.')[0] || hostStr;
      const existing = SERVERS.find(s => s.name === shortName || s.host === hostStr);
      if (existing) {
        existing.status = 'connected';
        existing.version = '0.18.4';
      } else {
        SERVERS.push({ id: shortName + '-' + Date.now(), name: shortName, host: hostStr.includes('@') ? hostStr : `raine@${hostStr}.local`, status: 'connected', version: '0.18.4', projects: 0, agents: 0 });
      }
      if (typeof renderSettings === 'function' && ST.on) renderSettings();
      const doneBtn = $('srvDoneBtn');
      if (doneBtn) { doneBtn.disabled = false; doneBtn.classList.add('pri'); }
    });
  }
}

function srvShownState(m, ix, now) {
  const step = m.steps[ix];
  const since = i => m.steps[i].endAt !== null && now >= m.steps[i].endAt ? now - m.steps[i].endAt : null;
  const s = since(ix);
  if (step.state === 'passed' && s !== null) return { kind: 'passed', ago: s };
  if (step.state === 'failed' && s !== null) return { kind: 'failed', ago: s };
  if (step.state === 'pending') return { kind: 'pending', ago: 0 };
  if (ix === 0 || since(ix - 1) !== null) return { kind: 'running', ago: 0 };
  return { kind: 'pending', ago: 0 };
}

function srvStartRailLoop(m) {
  if (m.raf) cancelAnimationFrame(m.raf);
  const frame = now => {
    if (SRV_UI.modal !== m || m.phase !== 'installing') return;
    const card = $('srvRailCard');
    if (card) srvPaintRail(m, card, now);
    const settles = SRV_FINALE_AFTER + SRV_TINT + 100;
    const stillMoving = !m.doneReady && !m.failed || m.steps.some(s => s.endAt !== null && now < s.endAt + settles);
    if (stillMoving) m.raf = requestAnimationFrame(frame);
    else m.raf = null;
  };
  m.raf = requestAnimationFrame(frame);
}

function srvPaintRail(m, card, now) {
  const shown = m.steps.map((_, i) => srvShownState(m, i, now));
  const railFill = i => shown[i].kind === 'passed' ? srvEaseOut(srvClamp01(shown[i].ago / SRV_CHECK)) : 0;
  let glow = 0;
  const allPassed = !m.failed && m.steps.every(s => s.state === 'passed') && m.steps[2].endAt !== null;
  if (allPassed) {
    const finaleStart = m.steps[2].endAt + SRV_FINALE_AFTER;
    if (now >= finaleStart) glow = 1 - srvClamp01((now - finaleStart) / SRV_TINT);
  }
  card.style.borderColor = glow > 0 ? `color-mix(in srgb, var(--run) ${(60 * glow).toFixed(1)}%, var(--border))` : '';
  card.style.background = glow > 0 ? `color-mix(in srgb, var(--run) ${(5 * glow).toFixed(2)}%, var(--panel))` : '';

  m.steps.forEach((step, ix) => {
    const row = card.querySelector(`[data-srvstep="${ix}"]`);
    if (!row) return;
    const sh = shown[ix];
    const above = ix > 0 ? Math.max(0, railFill(ix - 1) * 2 - 1) : 0;
    const below = ix + 1 < m.steps.length ? Math.min(1, railFill(ix) * 2) : 0;
    const rAbove = row.querySelector('.srv-rail-up i');
    const rBelow = row.querySelector('.srv-rail-dn i');
    if (rAbove) rAbove.style.height = (above * 100).toFixed(1) + '%';
    if (rBelow) rBelow.style.height = (below * 100).toFixed(1) + '%';

    row.className = 'srv-step ' + sh.kind;
    const titleEl = row.querySelector('.srv-step-t');
    const detEl = row.querySelector('.srv-step-d');
    const markEl = row.querySelector('.srv-mark');

    if (sh.kind === 'running') {
      titleEl.classList.add('shimmer');
    } else {
      titleEl.classList.remove('shimmer');
    }

    if (sh.kind === 'passed') {
      const t = srvClamp01(sh.ago / SRV_CHECK);
      const ease = srvEaseOut(t);
      const scale = Math.max(0, srvOvershoot(t));
      const drawn = srvEaseOut(srvClamp01((t - 0.2) / 0.55));
      const bloom = 1 - ease;
      if (detEl && step.detail) {
        detEl.textContent = step.detail;
        detEl.style.opacity = ease.toFixed(3);
      }
      const disc = markEl.querySelector('.srv-disc');
      const ring = markEl.querySelector('.srv-ring');
      const chkClip = markEl.querySelector('.srv-chk-clip');
      const chkSvg = markEl.querySelector('.srv-chk-svg');
      const spin = markEl.querySelector('.srv-spin-wrap');
      if (spin) spin.style.opacity = (1 - srvClamp01(sh.ago / SRV_SWAP)).toFixed(3);
      if (disc) {
        disc.style.transform = `scale(${scale.toFixed(3)})`;
        disc.style.opacity = (0.16 + 0.34 * bloom).toFixed(3);
      }
      if (ring) {
        ring.style.transform = `scale(${(1 + 0.7 * ease).toFixed(3)})`;
        ring.style.opacity = (0.22 * bloom).toFixed(3);
      }
      if (chkClip) chkClip.style.width = (drawn * 100).toFixed(1) + '%';
      if (chkSvg) chkSvg.style.transform = `scale(${scale.toFixed(3)})`;
    } else if (sh.kind === 'failed') {
      const t = srvEaseOut(srvClamp01(sh.ago / 180));
      row.style.background = `color-mix(in srgb, var(--fail) ${(6 * t).toFixed(2)}%, var(--panel))`;
      const spin = markEl.querySelector('.srv-spin-wrap');
      if (spin) spin.style.opacity = (1 - srvClamp01(sh.ago / SRV_SWAP)).toFixed(3);
    }
  });
}

function renderServerModal() {
  const m = SRV_UI.modal;
  if (!m) return;
  const heading = srvModalHeading(m);
  let body = '';
  if (m.phase === 'destination') {
    const q = m.destination.trim().toLowerCase();
    const hosts = SSH_CONFIG_HOSTS.filter(h => !q || h.host.toLowerCase().includes(q) || h.detail.toLowerCase().includes(q));
    if (m.hl >= hosts.length) m.hl = Math.max(0, hosts.length - 1);
    body = `<p class="srv-note">Enter a host from your SSH config, or <code>user@host</code>.</p>`
      + `<div class="srv-inp-wrap${m.error ? ' err' : ''}"><input id="srvDestInp" class="mono" placeholder="build or dev@example.com" value="${esc(m.destination)}" autocomplete="off" spellcheck="false"></div>`
      + (m.error ? `<div class="srv-err">${esc(m.error)}</div>` : '')
      + (hosts.length ? `<div class="srv-hosts"><div class="srv-hosts-h">From ~/.ssh/config</div>${hosts.map((h, i) => `<button class="srv-host${i === m.hl ? ' hl' : ''}" data-srvhost="${esc(h.host)}"><span class="mono">${esc(h.host)}</span><span class="dim mono">${esc(h.detail)}</span></button>`).join('')}</div>` : '')
      + `<div class="mfoot"><button class="btn" data-srvmodal="cancel">Cancel</button><button class="btn pri" data-srvmodal="connect">Connect <kbd>↵</kbd></button></div>`;
  } else if (m.phase === 'checking') {
    body = `<div class="srv-checking"><span class="spv spv-arc"></span><span>Checking ${esc(m.destination)} over SSH…</span></div>`
      + `<div class="mfoot"><button class="btn" data-srvmodal="cancel">Cancel</button></div>`;
  } else if (m.phase === 'confirm') {
    const host = m.destination.trim();
    body = `<p class="srv-note">Chasm runs a background service on the server so agents keep working after you disconnect. Projects, chats and agent sign-ins there are kept on the server.</p>`
      + `<div class="srv-discs">`
      + `<button class="srv-disc-btn" data-srvmodal="toggleDetails">${mi(m.detailsOpen ? MI.down : MI.right, 11)} Installation details</button>`
      + (m.detailsOpen ? `<div class="srv-disc-body mono">Target: ${esc(host)} (linux/x86_64)<br>Binary: ~/.local/bin/chasm<br>Service: systemd user unit (chasmd.service)</div>` : '')
      + `<button class="srv-disc-btn" data-srvmodal="toggleManual">${mi(m.manualOpen ? MI.down : MI.right, 11)} Install manually</button>`
      + (m.manualOpen ? `<div class="srv-cmd-box"><code class="mono">ssh ${esc(host)} 'curl -fsSL https://chasm.sh/install.sh | sh'</code><button class="btn quiet" data-srvmodal="copyCmd">${m.copied ? 'Copied' : 'Copy'}</button></div>` : '')
      + `</div>`
      + `<div class="mfoot"><button class="btn" data-srvmodal="cancel">Cancel</button><button class="btn pri" data-srvmodal="install">Install <kbd>↵</kbd></button></div>`;
  } else if (m.phase === 'installing') {
    const stepsHtml = m.steps.map((s, ix) => `<div class="srv-step ${s.state}" data-srvstep="${ix}">`
      + (ix > 0 ? '<div class="srv-rail srv-rail-up"><i></i></div>' : '')
      + (ix + 1 < m.steps.length ? '<div class="srv-rail srv-rail-dn"><i></i></div>' : '')
      + `<div class="srv-mark">`
      + `<span class="srv-pend-dot"></span>`
      + `<span class="srv-spin-wrap"><span class="spv spv-arc"></span></span>`
      + `<span class="srv-ring"></span>`
      + `<span class="srv-disc"></span>`
      + `<span class="srv-chk-clip"><span class="srv-chk-svg"><svg viewBox="0 0 16 16" width="12" height="12" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 8.3 6.5 11.3 12.5 4.8"/></svg></span></span>`
      + `<span class="srv-fail-x"><svg viewBox="0 0 16 16" width="12" height="12" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M4.5 4.5l7 7M11.5 4.5l-7 7"/></svg></span>`
      + `</div>`
      + `<div class="srv-step-bd"><div class="srv-step-row"><span class="srv-step-t">${esc(s.title)}</span><span class="srv-step-d">${esc(s.detail || '')}</span></div>`
      + (s.message ? `<div class="srv-step-msg">${esc(s.message)}</div>` : '')
      + `</div></div>`).join('');
    const btns = m.failed
      ? `<button class="btn" data-srvmodal="cancel">Close</button><button class="btn pri" data-srvmodal="retry">Retry</button>`
      : `<button class="btn${m.doneReady ? ' pri' : ''}" id="srvDoneBtn" data-srvmodal="done" ${m.doneReady ? '' : 'disabled'}>Done</button>`;
    body = `<div class="srv-rail-card" id="srvRailCard">${stepsHtml}</div>`
      + (m.failed ? `<p class="srv-note">Setup changes were rolled back.</p>` : '')
      + `<div class="mfoot">${btns}</div>`;
  }
  const srvIcon = '<svg class="mi" viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="2.5" y="2.5" width="11" height="4.5" rx="1.2"/><rect x="2.5" y="9" width="11" height="4.5" rx="1.2"/><circle cx="5" cy="4.75" r=".6" fill="currentColor"/><circle cx="5" cy="11.25" r=".6" fill="currentColor"/></svg>';
  $('serverBody').innerHTML = `<div class="srv-mhead">${srvIcon}<h2>${esc(heading)}</h2></div>${body}`;
  if (m.phase === 'destination') {
    const inp = $('srvDestInp');
    if (inp) {
      inp.oninput = () => { m.destination = inp.value; m.error = null; renderServerModal(); const el = $('srvDestInp'); if (el) { el.focus(); el.setSelectionRange(el.value.length, el.value.length); } };
      inp.onkeydown = e => {
        const q = m.destination.trim().toLowerCase();
        const hosts = SSH_CONFIG_HOSTS.filter(h => !q || h.host.toLowerCase().includes(q) || h.detail.toLowerCase().includes(q));
        if (e.key === 'ArrowDown' && hosts.length) { e.preventDefault(); m.hl = (m.hl + 1) % hosts.length; renderServerModal(); $('srvDestInp')?.focus(); }
        else if (e.key === 'ArrowUp' && hosts.length) { e.preventDefault(); m.hl = (m.hl - 1 + hosts.length) % hosts.length; renderServerModal(); $('srvDestInp')?.focus(); }
        else if (e.key === 'Enter') {
          e.preventDefault();
          if (!m.destination.trim() && hosts[m.hl]) m.destination = hosts[m.hl].host;
          if (!m.destination.trim()) { m.error = 'Enter a host name or user@host.'; renderServerModal(); $('srvDestInp')?.focus(); return; }
          srvStartChecking(m);
        }
      };
    }
  }
}

document.addEventListener('click', e => {
  const srvBtn = e.target.closest('[data-srvact]');
  if (srvBtn && e.target.closest('#setPage')) {
    const act = srvBtn.dataset.srvact, id = srvBtn.dataset.srvid;
    const srv = SERVERS.find(s => s.id === id);
    if (act === 'add') return openServerModal('');
    if (!srv) return;
    if (act === 'connect') {
      srv.status = 'connecting';
      renderSettings();
      setTimeout(() => { srv.status = 'connected'; if (ST.on) renderSettings(); toast(`Connected to ${srv.name}`); }, 450);
    } else if (act === 'disconnect') {
      srv.status = 'disconnected';
      renderSettings();
      toast(`Disconnected from ${srv.name}`);
    } else if (act === 'update') {
      openServerModal(srv.host, 'update');
    } else if (act === 'rename') {
      SRV_UI.renaming = srv.id;
      renderSettings();
      const inp = $('srvRenInp'); if (inp) { inp.focus(); inp.select(); }
    } else if (act === 'forget') {
      const ix = SERVERS.indexOf(srv);
      if (ix >= 0) SERVERS.splice(ix, 1);
      renderSettings();
      toast(`Forgot ${srv.name}`, 'Its projects and agents stay on the server.');
    }
    return;
  }
  const mBtn = e.target.closest('[data-srvmodal],[data-srvhost]');
  if ($('serverdlg').classList.contains('on')) {
    if (e.target === $('serverdlg')) return closeServerModal();
    const m = SRV_UI.modal;
    if (!m || !mBtn) return;
    if (mBtn.dataset.srvhost) {
      m.destination = mBtn.dataset.srvhost;
      srvStartChecking(m);
      return;
    }
    const act = mBtn.dataset.srvmodal;
    if (act === 'cancel' || act === 'done') return closeServerModal();
    if (act === 'connect') {
      if (!m.destination.trim()) { m.error = 'Enter a host name or user@host.'; renderServerModal(); $('srvDestInp')?.focus(); return; }
      srvStartChecking(m);
    } else if (act === 'install' || act === 'retry') {
      srvStartInstalling(m);
    } else if (act === 'toggleDetails') {
      m.detailsOpen = !m.detailsOpen; renderServerModal();
    } else if (act === 'toggleManual') {
      m.manualOpen = !m.manualOpen; renderServerModal();
    } else if (act === 'copyCmd') {
      m.copied = true; renderServerModal(); toast('Copied install command');
    }
  }
});

document.addEventListener('dblclick', e => {
  const nm = e.target.closest('[data-srvrenstart]');
  if (!nm || !e.target.closest('#setPage')) return;
  SRV_UI.renaming = nm.dataset.srvrenstart;
  renderSettings();
  const inp = $('srvRenInp'); if (inp) { inp.focus(); inp.select(); }
});

document.addEventListener('keydown', e => {
  if ($('serverdlg').classList.contains('on')) {
    if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); closeServerModal(); }
    else if (e.key === 'Enter' && SRV_UI.modal && SRV_UI.modal.phase === 'confirm') { e.preventDefault(); e.stopPropagation(); srvStartInstalling(SRV_UI.modal); }
    else if (e.key === 'Enter' && SRV_UI.modal && SRV_UI.modal.phase === 'installing' && SRV_UI.modal.doneReady) { e.preventDefault(); e.stopPropagation(); closeServerModal(); }
    return;
  }
  const ren = e.target && e.target.id === 'srvRenInp' ? e.target : null;
  if (ren) {
    if (e.key === 'Enter') {
      e.preventDefault(); e.stopPropagation();
      const srv = SERVERS.find(s => s.id === ren.dataset.srvren);
      if (srv && ren.value.trim()) srv.name = ren.value.trim();
      SRV_UI.renaming = null; renderSettings();
    } else if (e.key === 'Escape') {
      e.preventDefault(); e.stopPropagation();
      SRV_UI.renaming = null; renderSettings();
    }
  }
}, true);
