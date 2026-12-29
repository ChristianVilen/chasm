// ---------- device / iOS simulator split pane ----------
// Self-contained iOS Simulator pane beside the chat: 34px toolbar, framed iPhone bezel with Dynamic Island,
// 2px live control ring (User green / Agent blue / Nobody edge), interactive mock mobile UI, live agent
// tap/swipe visual marks, crosshair Inspector annotation mode, Look-back scrub band, and 34px control strip.
const DEVICE_DEFAULT_RATIO = 0.36;
const DEV_ICON = {
  device: '<rect x="4" y="1.5" width="8" height="13" rx="2"/><path d="M6.5 3.5h3M7.2 12.2h1.6"/>',
  inspect: '<circle cx="8" cy="8" r="5"/><path d="M8 1.5v2M8 12.5v2M1.5 8h2M12.5 8h2"/><circle cx="8" cy="8" r="1.2" fill="currentColor" stroke="none"/>',
  camera: '<path d="M2 5.5a1.5 1.5 0 0 1 1.5-1.5h2l1-1.5h3l1 1.5h2A1.5 1.5 0 0 1 14 5.5v6a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 2 11.5z"/><circle cx="8" cy="8.5" r="2.2"/>',
  history: '<path d="M2.5 8a5.5 5.5 0 1 0 1.4-3.7M2.5 2.5v2.8h2.8M8 5.2V8l2 1.2"/>',
  home: '<path d="M2.5 7.5 8 2.8l5.5 4.7M4 6.8v6.2h8V6.8"/>',
  power: '<path d="M8 2v5M4.5 4.2a5.5 5.5 0 1 0 7 0"/>',
};

function deviceButton(s) {
  const title = s.device ? 'Hide iOS Simulator' : 'Open iOS Simulator beside the chat';
  return `<button class="pane-btn" data-device-toggle aria-pressed="${!!s.device}" title="${title}">${mi(DEV_ICON.device, 14)}</button>`;
}

function toggleDevice(opts) {
  const s = current(); if (!s) return;
  if (s.device && !opts?.forceOpen) {
    s.device._dev?.setMax(false);
    s.device = null;
  } else {
    if (typeof closeOtherBeside === 'function') closeOtherBeside('device');
    if (!s.device) s.device = makeDevice(s);
    if (opts?.control) s.device._dev?.setControl(opts.control);
    if (opts?.inspect) s.device._dev?.setInspecting(true);
    if (opts?.lookBack) s.device._dev?.setLookBack(true);
  }
  renderMain(true);
}
window.toggleDevice = toggleDevice;

$('mhead').addEventListener('click', e => {
  if (!e.target.closest('[data-device-toggle]')) return;
  toggleDevice();
});

function syncDevice() {
  const dev = current()?.device, chat = $('chatPane');
  const paneCol = document.querySelector('.pane-col');
  const old = $('devicePane');
  if (old && (old !== dev || !PV.vis.includes('chat'))) old.remove();
  if (dev && PV.vis.includes('chat') && !dev.isConnected) {
    chat.after(dev);
  }
  if (paneCol) paneCol.classList.toggle('devmax', !!(dev && dev._dev?.isMax() && PV.vis.includes('chat')));
}

function makeDevice(s) {
  const el = document.createElement('aside');
  el.id = 'devicePane';
  el.tabIndex = -1;
  el.style.flexBasis = (DEVICE_DEFAULT_RATIO * 100) + '%';

  el.innerHTML = `
    <div class="dev-divider" title="Drag to resize · double-click to reset"></div>
    <div class="dev-bar" data-bar></div>
    <div class="dev-stage" data-stage>
      <div class="dev-frame-wrap" data-frame-wrap>
        <div class="dev-bezel" data-bezel>
          <div class="dev-island"></div>
          <div class="dev-screen" data-screen></div>
          <div class="dev-marks" data-marks></div>
          <div class="dev-inspect-veil" data-inspect-veil hidden></div>
          <div class="dev-inspect-box" data-inspect-box hidden></div>
        </div>
        <div class="dev-note" data-note hidden></div>
      </div>
    </div>
    <div class="dev-lookback" data-lookback hidden></div>
    <div class="dev-strip" data-strip></div>
  `;

  const q = sel => el.querySelector(sel);
  const bar = q('[data-bar]'), stage = q('[data-stage]'), bezel = q('[data-bezel]');
  const screen = q('[data-screen]'), marksEl = q('[data-marks]');
  const inspectVeil = q('[data-inspect-veil]'), inspectBox = q('[data-inspect-box]');
  const noteEl = q('[data-note]'), lookbackEl = q('[data-lookback]'), stripEl = q('[data-strip]');
  const divider = q('.dev-divider');

  const LOOKBACK_STEPS = [
    { t: '0:02', label: 'Launched Billing iOS', screen: 'home', tap: null },
    { t: '0:06', label: 'Tapped Invoices tab', screen: 'invoices', tap: [185, 420] },
    { t: '0:11', label: 'Opened #INV-1042', screen: 'detail', tap: [130, 210] },
    { t: '0:15', label: 'Verified 3-way split total $100.00', screen: 'detail', tap: [195, 305] },
  ];

  const st = {
    model: 'iPhone 16 Pro',
    os: 'iOS 18.4',
    control: 'agent', // 'user' | 'agent' | 'ask' | 'nobody'
    agentName: s.title.length > 22 ? s.title.slice(0, 21) + '…' : s.title,
    orientation: 'portrait', // 'portrait' | 'landscape-left' | 'landscape-right' | 'upside-down'
    maximised: false,
    powered: true,
    moreOpen: false,
    inspecting: false,
    inspectRect: null, // [x, y, w, h] relative to screen
    inspectDraft: '',
    lookBack: false,
    lookIdx: LOOKBACK_STEPS.length - 1,
    activeScreen: 'detail', // 'home' | 'invoices' | 'detail'
    activeTab: 'invoices',
    paidFilter: false,
  };

  function captureScreenPng() {
    const c = document.createElement('canvas');
    c.width = 240; c.height = 480;
    const ctx = c.getContext('2d');
    ctx.fillStyle = '#0f131b';
    ctx.fillRect(0, 0, 240, 480);
    ctx.fillStyle = '#ffffff';
    ctx.font = '600 14px -apple-system, sans-serif';
    ctx.fillText('Invoice #INV-1042', 18, 56);
    ctx.fillStyle = '#94a3b8';
    ctx.font = '12px -apple-system, sans-serif';
    ctx.fillText('3-way split · $100.00 total', 18, 78);
    ctx.fillStyle = '#1b2232';
    ctx.fillRect(16, 100, 208, 120);
    ctx.fillStyle = '#4ade80';
    ctx.fillText('33.34 + 33.33 + 33.33 = 100.00', 26, 140);
    return c.toDataURL('image/png');
  }

  function sendScreenshot(noteText) {
    const url = captureScreenPng();
    const text = noteText || 'Screenshot from iPhone 16 Pro (iOS 18.4)';
    const msg = {
      user: text,
      layout: `${st.model} · ${st.os}`,
      attachments: [{ name: `${st.model} screenshot.png`, type: 'image/png', url }],
    };
    if (typeof skipInline === 'function') skipInline(s);
    if (inTurn(s)) s.queue.push(msg);
    else { s.msgs.push(msg); if (typeof reply === 'function') reply(s, "I see the simulator screen — the 3-way split lines add up to $100.00 cleanly.", genericSteps()); }
    render();
    toast('Added screenshot to chat', st.model);
  }

  function renderBar() {
    const maxIcon = st.maximised ? BR_ICON.restore : BR_ICON.max;
    const moreMenu = st.moreOpen ? `<div class="dev-menu">
      <button type="button" data-dm="inspect">${mi(DEV_ICON.inspect, 12)}<span>${st.inspecting ? 'Stop inspecting' : 'Inspect'}</span></button>
      <button type="button" data-dm="lookback">${mi(DEV_ICON.history, 12)}<span>Look back</span></button>
      <hr>
      <button type="button" data-dm="shot">${mi(DEV_ICON.camera, 12)}<span>Add screenshot to chat</span></button>
      <button type="button" data-dm="copyshot">${mi(MI.copy, 12)}<span>Copy screenshot</span></button>
      <hr>
      <div class="dm-hd">Press</div>
      <button type="button" data-dm="home"><span>Home</span></button>
      <button type="button" data-dm="lock"><span>Side button</span></button>
      <button type="button" data-dm="volup"><span>Volume up</span></button>
      <button type="button" data-dm="voldown"><span>Volume down</span></button>
      <hr>
      <div class="dm-hd">Rotate</div>
      ${[['portrait', 'Portrait'], ['landscape-left', 'Landscape left'], ['landscape-right', 'Landscape right'], ['upside-down', 'Upside down']].map(([k, lbl]) =>
        `<button type="button" class="${st.orientation === k ? 'on' : ''}" data-dm-rot="${k}"><span>${lbl}</span>${st.orientation === k ? mi(MI.check, 11) : ''}</button>`
      ).join('')}
    </div>` : '';

    bar.innerHTML = `
      <span class="dev-ic">${mi(DEV_ICON.device, 14)}</span>
      <div class="dev-title">
        <span class="dev-model">${esc(st.model)}</span>
        <span class="dev-os">${esc(st.os)}</span>
      </div>
      <div class="dev-quick">
        <button type="button" class="pane-btn ${st.inspecting ? 'on' : ''}" data-dact="inspect" ${st.powered ? '' : 'disabled'} title="Inspect & annotate screen">${mi(DEV_ICON.inspect, 13)}</button>
        <button type="button" class="pane-btn" data-dact="shot" ${st.powered ? '' : 'disabled'} title="Add a screenshot to the chat">${mi(DEV_ICON.camera, 13)}</button>
        <button type="button" class="pane-btn ${st.lookBack ? 'on' : ''}" data-dact="lookback" title="Look back at recent actions">${mi(DEV_ICON.history, 13)}</button>
        <button type="button" class="pane-btn" data-dact="home" ${st.powered ? '' : 'disabled'} title="Go to the home screen">${mi(DEV_ICON.home, 13)}</button>
      </div>
      <div class="dev-ends">
        <div class="dev-more-wrap">
          <button type="button" class="pane-btn" data-dact="more" ${st.powered ? '' : 'disabled'} title="More">${mi(MI.more, 14)}</button>
          ${moreMenu}
        </div>
        <button type="button" class="pane-btn ${st.powered ? '' : 'off'}" data-dact="power" title="${st.powered ? 'Shut down simulator' : 'Boot simulator'}">${mi(DEV_ICON.power, 13)}</button>
        <button type="button" class="pane-btn" data-dact="max" title="${st.maximised ? 'Back beside the chat (⇧⌘↵)' : 'Maximise over the chat (⇧⌘↵)'}">${mi(maxIcon, 13)}</button>
        <button type="button" class="pane-btn" data-dact="hide" title="Hide simulator">${mi(MI.x, 14)}</button>
      </div>
    `;
  }

  function renderScreen() {
    const ringCls = !st.powered ? 'ring-off'
      : st.control === 'user' ? 'ring-user'
      : st.control === 'agent' || st.control === 'ask' ? 'ring-agent'
      : 'ring-none';
    const land = st.orientation === 'landscape-left' || st.orientation === 'landscape-right';
    bezel.className = `dev-bezel ${ringCls} ${land ? 'landscape' : ''} ${st.inspecting ? 'inspecting' : ''}`;

    if (!st.powered) {
      screen.innerHTML = `<div class="dev-off"><span>Simulator shut down</span><button type="button" class="dev-boot-btn" data-dact="power">Boot ${esc(st.model)}</button></div>`;
      marksEl.innerHTML = '';
      return;
    }

    const shownScreen = st.lookBack ? LOOKBACK_STEPS[st.lookIdx].screen : st.activeScreen;
    const statusBar = `<div class="ios-status"><span>9:41</span><span class="ios-sp"></span><span class="ios-sig">5G</span><span class="ios-bat"><i></i></span></div>`;
    let body = '';
    if (shownScreen === 'home') {
      body = `<div class="ios-home">
        <div class="ios-grid">
          <button type="button" class="ios-app" data-ios-app="billing"><span class="ios-ic bl">B</span><b>Billing</b></button>
          <button type="button" class="ios-app" data-ios-app="billing"><span class="ios-ic cl">C</span><b>Console</b></button>
          <button type="button" class="ios-app" data-ios-app="billing"><span class="ios-ic st">S</span><b>Settings</b></button>
          <button type="button" class="ios-app" data-ios-app="billing"><span class="ios-ic sf">W</span><b>Safari</b></button>
        </div>
        <div class="ios-dock">
          <span class="ios-ic bl">B</span><span class="ios-ic cl">C</span><span class="ios-ic sf">W</span>
        </div>
      </div>`;
    } else if (shownScreen === 'invoices') {
      body = `<div class="ios-app-view">
        <div class="ios-nav"><b>Invoices</b><button type="button" class="ios-chip ${st.paidFilter ? 'on' : ''}" data-ios-filter>Unpaid</button></div>
        <div class="ios-list">
          <button type="button" class="ios-row" data-ios-open="detail"><div><b>#INV-1042</b><small>3-way split · Acme Corp</small></div><span class="ios-amt">$100.00</span></button>
          <button type="button" class="ios-row" data-ios-open="detail"><div><b>#INV-1041</b><small>Seat overage · Northstar</small></div><span class="ios-amt">$248.50</span></button>
          <button type="button" class="ios-row" data-ios-open="detail"><div><b>#INV-1040</b><small>Annual renewal · Kestrel</small></div><span class="ios-amt">$1,200.00</span></button>
        </div>
        <div class="ios-tabs"><span class="on">Invoices</span><span>Usage</span><span>Account</span></div>
      </div>`;
    } else {
      body = `<div class="ios-app-view">
        <div class="ios-nav"><button type="button" class="ios-back" data-ios-open="invoices">‹ Back</button><b>#INV-1042</b><span class="ios-badge">Verified</span></div>
        <div class="ios-card">
          <div class="ios-card-lbl">ALLOCATED SHARES</div>
          <div class="ios-line"><span>Line 1 (Seat A)</span><b>$33.34</b></div>
          <div class="ios-line"><span>Line 2 (Seat B)</span><b>$33.33</b></div>
          <div class="ios-line"><span>Line 3 (Seat C)</span><b>$33.33</b></div>
          <div class="ios-total"><span>Total</span><b>$100.00</b></div>
        </div>
        <div class="ios-cta-row">
          <button type="button" class="ios-btn pri" data-ios-action="approve">Send invoice</button>
          <button type="button" class="ios-btn" data-ios-open="invoices">All invoices</button>
        </div>
        <div class="ios-tabs"><span class="on">Invoices</span><span>Usage</span><span>Account</span></div>
      </div>`;
    }
    screen.innerHTML = statusBar + body + '<div class="ios-home-ind"></div>';

    // Agent tap / swipe visual marks
    if (st.lookBack && LOOKBACK_STEPS[st.lookIdx].tap) {
      const [tx, ty] = LOOKBACK_STEPS[st.lookIdx].tap;
      marksEl.innerHTML = `<span class="dev-tap-mark" style="left:${Math.min(82, tx / 2.6)}%;top:${Math.min(84, ty / 5.2)}%"></span>`;
    } else if (st.control === 'agent' && !st.inspecting) {
      marksEl.innerHTML = `<span class="dev-tap-mark live" style="left:68%;top:54%" title="Agent tapped $100.00 total"></span><svg class="dev-swipe-mark" viewBox="0 0 100 100" preserveAspectRatio="none"><path d="M 52 72 Q 54 58 66 54" /></svg>`;
    } else {
      marksEl.innerHTML = '';
    }
  }

  function renderInspect() {
    inspectVeil.hidden = !st.inspecting;
    if (!st.inspecting || !st.inspectRect) {
      inspectBox.hidden = true;
      noteEl.hidden = true;
      return;
    }
    const [x, y, w, h] = st.inspectRect;
    inspectBox.hidden = false;
    inspectBox.style.cssText = `left:${x}px;top:${y}px;width:${w}px;height:${h}px`;
    noteEl.hidden = false;
    noteEl.innerHTML = `
      <div class="dev-note-hd"><span>Inspect note to</span><b>${esc(s.title)}</b></div>
      <textarea data-dev-note-inp placeholder="What should change on this screen?">${esc(st.inspectDraft)}</textarea>
      <div class="dev-note-ft">
        <button type="button" data-dev-note-cancel>Cancel</button>
        <span class="sp"></span>
        <button type="button" class="pri" data-dev-note-send>Send to chat</button>
      </div>
    `;
    const ta = noteEl.querySelector('[data-dev-note-inp]');
    if (ta) ta.focus();
  }

  function renderLookback() {
    lookbackEl.hidden = !st.lookBack;
    if (!st.lookBack) { lookbackEl.innerHTML = ''; return; }
    const cur = LOOKBACK_STEPS[st.lookIdx];
    lookbackEl.innerHTML = `
      <div class="dlb-top">
        <span class="dlb-lbl">Look back · ${esc(cur.t)}</span>
        <span class="dlb-msg">${esc(cur.label)}</span>
        <button type="button" class="dlb-x" data-dact="lookback" title="Exit Look back">${mi(MI.x, 11)}</button>
      </div>
      <div class="dlb-track">
        ${LOOKBACK_STEPS.map((step, i) => `<button type="button" class="dlb-dot ${i === st.lookIdx ? 'on' : ''}" data-lb-idx="${i}" title="${esc(step.t + ' · ' + step.label)}"><span>${esc(step.t)}</span></button>`).join('')}
      </div>
    `;
  }

  function renderStrip() {
    if (!st.powered) {
      stripEl.className = 'dev-strip off';
      stripEl.innerHTML = '<span class="ds-muted">Simulator is off</span>';
      return;
    }
    if (st.inspecting) {
      stripEl.className = 'dev-strip agent';
      stripEl.innerHTML = `<span class="ds-dot agent"></span><span class="ds-txt"><b>Inspecting</b> · Drag on the screen to annotate</span><button type="button" class="ds-btn" data-dact="inspect">Done</button>`;
      return;
    }
    if (st.control === 'user') {
      stripEl.className = 'dev-strip user';
      stripEl.innerHTML = `<span class="ds-dot user"></span><span class="ds-txt"><b>You have control</b> <span class="ds-aside">Agents wait</span></span><button type="button" class="ds-btn" data-dev-ctrl="agent">Hand back</button>`;
    } else if (st.control === 'ask') {
      stripEl.className = 'dev-strip ask';
      stripEl.innerHTML = `<span class="ds-dot agent"></span><span class="ds-txt"><b>${esc(st.agentName)}</b> asks for control</span><button type="button" class="ds-btn" data-dev-ctrl="user">Not now</button><button type="button" class="ds-btn pri" data-dev-ctrl="agent">Hand over</button>`;
    } else if (st.control === 'agent') {
      stripEl.className = 'dev-strip agent';
      stripEl.innerHTML = `<span class="ds-dot agent"></span><span class="ds-txt"><b>${esc(st.agentName)}</b> has control <span class="ds-aside">Click to take over</span></span><button type="button" class="ds-btn" data-dev-ctrl="ask" title="Simulate agent asking for control">Ask</button>`;
    } else {
      stripEl.className = 'dev-strip nobody';
      stripEl.innerHTML = `<span class="ds-txt ds-muted">Click the screen to use it</span>`;
    }
  }

  function renderAll() {
    renderBar();
    renderScreen();
    renderInspect();
    renderLookback();
    renderStrip();
  }

  function setMax(on) {
    st.maximised = !!on;
    el.classList.toggle('max', st.maximised);
    const paneCol = document.querySelector('.pane-col');
    if (paneCol) paneCol.classList.toggle('devmax', st.maximised && el.isConnected);
    renderBar();
  }

  // Toolbar clicks
  bar.addEventListener('click', e => {
    const rot = e.target.closest('[data-dm-rot]');
    if (rot) { st.orientation = rot.dataset.dmRot; st.moreOpen = false; renderAll(); return; }
    const dm = e.target.closest('[data-dm]');
    if (dm) {
      const k = dm.dataset.dm;
      st.moreOpen = false;
      if (k === 'inspect') { st.inspecting = !st.inspecting; st.inspectRect = null; }
      else if (k === 'lookback') st.lookBack = !st.lookBack;
      else if (k === 'shot') sendScreenshot();
      else if (k === 'copyshot') toast('Copied screenshot', st.model);
      else if (k === 'home') { st.activeScreen = 'home'; st.lookBack = false; }
      else toast('Pressed ' + k, st.model);
      renderAll();
      return;
    }
    const btn = e.target.closest('[data-dact]');
    if (!btn) return;
    const a = btn.dataset.dact;
    if (a === 'inspect') { st.inspecting = !st.inspecting; st.inspectRect = null; renderAll(); }
    else if (a === 'shot') sendScreenshot();
    else if (a === 'lookback') { st.lookBack = !st.lookBack; renderAll(); }
    else if (a === 'home') { st.activeScreen = 'home'; st.lookBack = false; renderAll(); }
    else if (a === 'more') { st.moreOpen = !st.moreOpen; renderBar(); }
    else if (a === 'power') { st.powered = !st.powered; st.inspecting = false; st.moreOpen = false; renderAll(); }
    else if (a === 'max') setMax(!st.maximised);
    else if (a === 'hide') { setMax(false); s.device = null; renderMain(true); }
  });

  // Screen interaction (taking over control or interacting with mock iOS app)
  screen.addEventListener('click', e => {
    if (st.inspecting) return;
    if (e.target.closest('[data-dact="power"]')) { st.powered = true; renderAll(); return; }
    if (st.control !== 'user') {
      st.control = 'user';
      renderAll();
    }
    const app = e.target.closest('[data-ios-app]');
    if (app) { st.activeScreen = 'invoices'; st.lookBack = false; renderAll(); return; }
    const open = e.target.closest('[data-ios-open]');
    if (open) { st.activeScreen = open.dataset.iosOpen; st.lookBack = false; renderAll(); return; }
    if (e.target.closest('[data-ios-filter]')) { st.paidFilter = !st.paidFilter; renderScreen(); return; }
    if (e.target.closest('[data-ios-action="approve"]')) { toast('Invoice #INV-1042 sent', 'Simulated iOS app action'); }
  });

  // Crosshair Inspector drag on bezel
  let drag0 = null;
  inspectVeil.addEventListener('pointerdown', e => {
    if (!st.inspecting) return;
    e.preventDefault();
    inspectVeil.setPointerCapture(e.pointerId);
    const r = bezel.getBoundingClientRect();
    drag0 = [e.clientX - r.left, e.clientY - r.top];
    inspectVeil.onpointermove = mv => {
      if (!drag0) return;
      const u = Math.max(8, Math.min(mv.clientX - r.left, r.width - 8));
      const v = Math.max(8, Math.min(mv.clientY - r.top, r.height - 8));
      st.inspectRect = [Math.min(drag0[0], u), Math.min(drag0[1], v), Math.abs(u - drag0[0]), Math.abs(v - drag0[1])];
      inspectBox.hidden = false;
      inspectBox.style.cssText = `left:${st.inspectRect[0]}px;top:${st.inspectRect[1]}px;width:${st.inspectRect[2]}px;height:${st.inspectRect[3]}px`;
    };
  });
  inspectVeil.addEventListener('lostpointercapture', () => {
    inspectVeil.onpointermove = null;
    drag0 = null;
    if (!st.inspectRect || st.inspectRect[2] < 8 || st.inspectRect[3] < 8) { st.inspectRect = null; renderInspect(); return; }
    st.inspectDraft = '';
    renderInspect();
  });

  noteEl.addEventListener('input', e => { if (e.target.matches('[data-dev-note-inp]')) st.inspectDraft = e.target.value; });
  noteEl.addEventListener('click', e => {
    if (e.target.closest('[data-dev-note-cancel]')) { st.inspectRect = null; st.inspectDraft = ''; renderInspect(); }
    else if (e.target.closest('[data-dev-note-send]')) {
      const txt = st.inspectDraft.trim() || 'Check this highlighted area on iPhone 16 Pro';
      st.inspecting = false; st.inspectRect = null; st.inspectDraft = '';
      renderAll();
      sendScreenshot(txt);
    }
  });

  // Look-back & Strip clicks
  lookbackEl.addEventListener('click', e => {
    if (e.target.closest('[data-dact="lookback"]')) { st.lookBack = false; renderAll(); return; }
    const dot = e.target.closest('[data-lb-idx]');
    if (dot) { st.lookIdx = +dot.dataset.lbIdx; renderAll(); }
  });
  stripEl.addEventListener('click', e => {
    const c = e.target.closest('[data-dev-ctrl]');
    if (c) { st.control = c.dataset.devCtrl; renderAll(); return; }
    if (e.target.closest('[data-dact="inspect"]')) { st.inspecting = false; st.inspectRect = null; renderAll(); }
  });

  // Divider drag & double-click reset to 36%
  divider.addEventListener('dblclick', () => { el.style.flexBasis = (DEVICE_DEFAULT_RATIO * 100) + '%'; });
  divider.addEventListener('pointerdown', e => {
    e.preventDefault();
    divider.classList.add('drag');
    divider.setPointerCapture(e.pointerId);
    divider.onpointermove = mv => {
      const box = el.parentElement.getBoundingClientRect();
      const basis = Math.max(252, Math.min(box.width - 240, box.right - mv.clientX)) / box.width;
      el.style.flexBasis = (basis * 100) + '%';
    };
  });
  divider.addEventListener('lostpointercapture', () => { divider.classList.remove('drag'); divider.onpointermove = null; });

  el._dev = {
    isMax: () => st.maximised,
    setMax,
    toggleMax: () => setMax(!st.maximised),
    setControl: (c) => { st.control = c; renderAll(); },
    setInspecting: (on) => { st.inspecting = !!on; st.inspectRect = on ? [28, 120, 175, 110] : null; renderAll(); },
    setLookBack: (on) => { st.lookBack = !!on; renderAll(); },
  };

  renderAll();
  return el;
}
