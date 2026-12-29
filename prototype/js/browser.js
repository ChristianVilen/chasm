// ---------- browser split pane ----------
// Self-contained local preview pane with address bar, navigation history, start screen of live worktree servers,
// appearance switcher (Auto/Light/Dark), Maximise/Restore, banners under the toolbar, text-selection commenting,
// frozen region annotation with 4-quadrant veil, rect-anchored note card, numbered pins, and overlay-when-frozen tray.
const BROWSER_DEFAULT_RATIO = 0.45;
const BR_ICON = {
  globe: '<circle cx="8" cy="8" r="6"/><ellipse cx="8" cy="8" rx="2.7" ry="6"/><path d="M2 8h12"/>',
  back: '<path d="M10 3.5 5.5 8 10 12.5"/>',
  fwd: '<path d="M6 3.5 10.5 8 6 12.5"/>',
  reload: '<path d="M13 8a5 5 0 1 1-1.5-3.6M13 2.5V5h-2.5"/>',
  region: '<path d="M2.5 5.5v-2a1 1 0 0 1 1-1h2M10.5 2.5h2a1 1 0 0 1 1 1v2M13.5 10.5v2a1 1 0 0 1-1 1h-2M5.5 13.5h-2a1 1 0 0 1-1-1v-2"/><rect x="5" y="5" width="6" height="6" rx="1" stroke-dasharray="1.8 1.5"/>',
  trash: '<path d="M3 4.5h10M6.2 4.5V3h3.6v1.5M4.5 4.5l.6 8.2a1 1 0 0 0 1 .9h3.8a1 1 0 0 0 1-.9l.6-8.2"/>',
  sun: '<circle cx="8" cy="8" r="3"/><path d="M8 1.8v1.5M8 12.7v1.5M1.8 8h1.5M12.7 8h1.5M3.6 3.6l1.1 1.1M11.3 11.3l1.1 1.1M12.4 3.6l-1.1 1.1M4.7 11.3l-1.1 1.1"/>',
  moon: '<path d="M13 9.5A5.5 5.5 0 1 1 6.5 3a4.3 4.3 0 0 0 6.5 6.5z"/>',
  auto: '<circle cx="8" cy="8" r="5.5"/><path d="M8 2.5v11a5.5 5.5 0 0 0 0-11z" fill="currentColor" stroke="none"/>',
  max: '<path d="M10 2h4v4M6 14H2v-4M14 2 9.5 6.5M2 14l4.5-4.5"/>',
  restore: '<path d="M6.5 2v4.5H2M9.5 14V9.5H14M6.5 6.5 2 2M9.5 9.5 14 14"/>',
  comment: '<path d="M2.5 3.5h11a1 1 0 0 1 1 1v6.5a1 1 0 0 1-1 1H6.5L3.5 14v-2h-1a1 1 0 0 1-1-1V4.5a1 1 0 0 1 1-1z"/>',
};

function pageButton(s) {
  const title = s.page ? 'Hide the local page' : 'Open a local page beside the chat';
  return `<button class="pane-btn" data-page-toggle aria-pressed="${!!s.page}" title="${title}">${mi(BR_ICON.globe)}</button>`;
}

function closeOtherBeside(except) {
  const s = current();
  if (except !== 'browser' && s?.page) {
    s.page._br?.setMax(false);
    s.page = null;
  }
  if (except !== 'device' && s?.device) {
    s.device._dev?.setMax(false);
    s.device = null;
  }
  if (except !== 'changes' && typeof CH !== 'undefined' && CH.open) {
    CH.open = false;
    CH.max = false;
    renderChg();
  }
}
window.closeOtherBeside = closeOtherBeside;

function toggleBrowser(url) {
  const s = current(); if (!s) return;
  if (url) {
    closeOtherBeside('browser');
    if (!s.page) s.page = makePage(s);
    renderMain(true);
    s.page._br?.load(url);
    return;
  }
  if (s.page) {
    if (s.page._br && s.page._br.requestClose()) return;
    s.page._br?.setMax(false);
    s.page = null;
  } else {
    closeOtherBeside('browser');
    s.page = makePage(s);
  }
  renderMain(true);
  if (s.page && !url) s.page._br?.focusAddr();
}

function openBrowserUrl(url) {
  const s = current(); if (!s) return;
  closeOtherBeside('browser');
  if (!s.page) s.page = makePage(s);
  renderMain(true);
  if (url) s.page._br?.load(url);
  else s.page._br?.focusAddr();
}

function toggleBrowserNotes() {
  const pg = $('localPage');
  if (!pg || !pg._br) return;
  pg._br.toggleTray();
}

function annotatePage() {
  const pg = $('localPage');
  if (!pg) return;
  const btn = pg.querySelector('[data-mark]:enabled');
  if (btn) btn.click();
  else pg._br?.toggleFreeze();
}

$('mhead').addEventListener('click', e => {
  if (!e.target.closest('[data-page-toggle]')) return;
  toggleBrowser();
});

function syncPage() {
  const page = current()?.page, chat = $('chatPane');
  const paneCol = document.querySelector('.pane-col');
  const old = $('localPage');
  if (old && (old !== page || !PV.vis.includes('chat'))) old.remove();
  if (page && PV.vis.includes('chat') && !page.isConnected) {
    chat.after(page);
    page._br?.renderStart();
  }
  if (paneCol) paneCol.classList.toggle('brmax', !!(page && page._br?.isMax() && PV.vis.includes('chat')));
}

function brIsLocalUrl(raw) {
  try {
    const u = new URL(raw.includes('://') ? raw : 'http://' + raw);
    const h = u.hostname.toLowerCase();
    const local = h === 'localhost' || h === '127.0.0.1' || h === '[::1]' || h.endsWith('.localhost');
    if (!local || !/^https?:$/.test(u.protocol)) return null;
    return u;
  } catch { return null; }
}

function brSplitHostPath(href) {
  try {
    const u = new URL(href);
    const path = (u.pathname === '/' ? '' : u.pathname) + u.search + u.hash;
    return { host: u.host, path };
  } catch { return { host: href, path: '' }; }
}

function makePage(s) {
  const el = document.createElement('aside');
  el.id = 'localPage';
  el.tabIndex = -1;
  el.style.flexBasis = (BROWSER_DEFAULT_RATIO * 100) + '%';

  el.innerHTML = `
    <div class="page-divider" title="Drag to resize · double-click to reset"></div>
    <div class="page-bar" data-bar></div>
    <div class="page-banners" data-banners></div>
    <div class="page-start" data-start></div>
    <div class="page-view" data-view hidden>
      <canvas></canvas>
      <div class="page-live-text" data-live-text></div>
      <button type="button" class="page-sel-btn" data-sel-comment hidden>${mi(BR_ICON.comment, 12)}<span>Comment</span></button>
      <div class="page-veil-full" data-veil-full hidden></div>
      <div class="page-veil-quads" data-veil-quads hidden>
        <div class="pvq" data-q="top"></div>
        <div class="pvq" data-q="bot"></div>
        <div class="pvq" data-q="left"></div>
        <div class="pvq" data-q="right"></div>
      </div>
      <div class="page-pins" data-pins></div>
      <div class="page-mark" data-markbox hidden><span class="page-dim" data-dim></span></div>
      <div class="page-note" data-note hidden></div>
    </div>
    <div id="browser-tray" data-tray hidden></div>
  `;

  const q = sel => el.querySelector(sel);
  const bar = q('[data-bar]'), banners = q('[data-banners]'), start = q('[data-start]');
  const view = q('[data-view]'), canvas = q('canvas'), pinsEl = q('[data-pins]');
  const liveTextEl = q('[data-live-text]'), selBtn = q('[data-sel-comment]');
  const veilFull = q('[data-veil-full]'), veilQuads = q('[data-veil-quads]');
  const qTop = q('[data-q=top]'), qBot = q('[data-q=bot]'), qLeft = q('[data-q=left]'), qRight = q('[data-q=right]');
  const markBox = q('[data-markbox]'), dimEl = q('[data-dim]'), noteCard = q('[data-note]');
  const trayEl = q('#browser-tray'), divider = q('.page-divider');

  const st = {
    history: [],
    hi: -1,
    address: '',
    loading: false,
    addrFocus: false,
    capturing: false,
    frozen: false,
    maximised: false,
    appearance: 'auto', // 'auto' | 'light' | 'dark'
    appMenuOpen: false,
    narrow: false,
    epoch: 0,
    region: null, // [x, y, w, h] in CSS px relative to view
    quoteText: '',
    cropUrl: '',
    draftText: '',
    notes: [], // { id, text, quote, rect, dispRect, url, crop, epoch }
    trayOpen: true,
    editId: null,
    editText: '',
    hovId: null,
    error: '',
    notice: '',
    dialog: null,
    confirmClose: false,
    noteSeq: 0,
    pendingSel: null, // { text, rect }
  };

  function effectiveScheme() {
    if (st.appearance === 'light' || st.appearance === 'dark') return st.appearance;
    return document.documentElement.dataset.themeMode === 'light' || S.theme === 'catppuccin-latte' ? 'light' : 'dark';
  }

  function paint() {
    if (st.frozen || view.hidden || !view.clientWidth) return;
    const dark = effectiveScheme() === 'dark';
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const vw = view.clientWidth, vh = view.clientHeight;
    canvas.width = Math.max(1, Math.round(vw * dpr));
    canvas.height = Math.max(1, Math.round(vh * dpr));
    const ctx = canvas.getContext('2d');
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    const pal = dark ? {
      bg: '#13161f', top: '#191d28', line: '#262c3a', card: '#1a1f2c', cardBorder: '#283040',
      ink: '#e8edf7', muted: '#8e99ad', bar: '#5b7cfa', barHi: '#7c96ff',
    } : {
      bg: '#f6f7fa', top: '#ffffff', line: '#e5e8f0', card: '#ffffff', cardBorder: '#e2e6ee',
      ink: '#1c2840', muted: '#5c667a', bar: '#6c84ee', barHi: '#4361ee',
    };

    ctx.fillStyle = pal.bg;
    ctx.fillRect(0, 0, vw, vh);
    ctx.fillStyle = pal.top;
    ctx.fillRect(0, 0, vw, 44);
    ctx.fillStyle = pal.line;
    ctx.fillRect(0, 44, vw, 1);
    ctx.fillStyle = pal.ink;
    ctx.font = '600 13px -apple-system, BlinkMacSystemFont, sans-serif';
    const { host, path } = brSplitHostPath(st.address || 'http://localhost:5173/');
    ctx.fillText(host.split(':')[0] === 'localhost' ? 'Usage console' : host, 18, 27);
    ctx.fillStyle = pal.muted;
    ctx.font = '11.5px -apple-system, BlinkMacSystemFont, sans-serif';
    ctx.fillText(path || '/', Math.min(vw - 90, 145), 27);

    const cardW = Math.max(120, vw - 40);
    ctx.fillStyle = pal.card;
    ctx.strokeStyle = pal.cardBorder;
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.roundRect ? ctx.roundRect(20, 118, cardW, 210, 8) : ctx.rect(20, 118, cardW, 210);
    ctx.fill();
    ctx.stroke();

    const days = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];
    const vals = [74, 102, 88, 148, 126, 56, 48];
    const barGap = (cardW - 36) / days.length;
    const barW = Math.max(10, Math.min(38, barGap * 0.62));
    days.forEach((day, i) => {
      const bx = 38 + i * barGap + (barGap - barW) / 2;
      const bh = vals[i];
      ctx.fillStyle = i === 3 ? pal.barHi : pal.bar;
      ctx.beginPath();
      ctx.roundRect ? ctx.roundRect(bx, 290 - bh, barW, bh, 4) : ctx.rect(bx, 290 - bh, barW, bh);
      ctx.fill();
      ctx.fillStyle = pal.muted;
      ctx.font = '11px -apple-system, BlinkMacSystemFont, sans-serif';
      ctx.textAlign = 'center';
      ctx.fillText(day, bx + barW / 2, 310);
    });
    ctx.textAlign = 'left';

    const stats = [['Active seats', '128'], ['Error rate', '0.04%'], ['P95 latency', '42 ms']];
    const sw = (cardW - 20) / 3;
    stats.forEach(([lbl, val], i) => {
      const sx = 20 + i * (sw + 10);
      ctx.fillStyle = pal.card;
      ctx.strokeStyle = pal.cardBorder;
      ctx.beginPath();
      ctx.roundRect ? ctx.roundRect(sx, 344, sw, 62, 7) : ctx.rect(sx, 344, sw, 62);
      ctx.fill();
      ctx.stroke();
      ctx.fillStyle = pal.muted;
      ctx.font = '11px -apple-system, BlinkMacSystemFont, sans-serif';
      ctx.fillText(lbl, sx + 12, 366);
      ctx.fillStyle = pal.ink;
      ctx.font = '600 16px -apple-system, BlinkMacSystemFont, sans-serif';
      ctx.fillText(val, sx + 12, 390);
    });

    // Live selectable text overlay matching canvas typography so users can select text and comment
    liveTextEl.className = 'page-live-text ' + (dark ? 'dark' : 'light');
    liveTextEl.hidden = st.frozen || st.capturing;
    if (!liveTextEl.dataset.ready) {
      liveTextEl.dataset.ready = '1';
      liveTextEl.innerHTML = `
        <h2>Usage overview</h2>
        <p>Requests this week across all workspaces</p>
      `;
    }
  }

  function checkNarrow() {
    const was = st.narrow;
    st.narrow = el.clientWidth > 0 && el.clientWidth < 400;
    el.classList.toggle('narrow', st.narrow);
    if (was !== st.narrow) renderBar();
  }
  const resize = new ResizeObserver(() => { checkNarrow(); paint(); });
  resize.observe(el);
  resize.observe(view);

  function endsHtml() {
    const maxIcon = st.maximised ? BR_ICON.restore : BR_ICON.max;
    const maxTip = st.maximised ? 'Back beside the chat (⇧⌘↵)' : 'Maximise over the chat (⇧⌘↵)';
    return `<span class="page-ends">
      <button type="button" class="page-nav" data-max title="${maxTip}">${mi(maxIcon, 13)}</button>
      <button type="button" class="page-close" data-close title="Close">${mi(MI.x, 14)}</button>
    </span>`;
  }

  function renderBar() {
    const marking = st.capturing || st.frozen;
    bar.classList.toggle('frozen', marking);
    if (st.capturing) {
      const hasNotes = st.notes.length > 0;
      bar.innerHTML = `
        <span class="page-addr-spin"></span>
        <span class="page-mark-lbl"><span>Capturing the page…</span></span>
        <button type="button" class="page-pill" data-mark-done>${hasNotes ? 'Done' : 'Cancel'} <kbd>esc</kbd></button>
      `;
      return;
    }
    if (st.frozen) {
      const hasNotes = st.notes.length > 0;
      const lbl = st.region || st.notes.some(n => n.epoch === st.epoch) ? 'Drag to mark another area' : 'Drag to mark an area';
      bar.innerHTML = `
        <span class="page-mark-lbl">${mi(BR_ICON.region, 14)}<span>${lbl}</span></span>
        <button type="button" class="page-pill" data-mark-done>${hasNotes ? 'Done' : 'Cancel'} <kbd>esc</kbd></button>
      `;
      return;
    }
    const { host, path } = st.address ? brSplitHostPath(st.address) : { host: '', path: '' };
    const shownHost = st.narrow && host.startsWith('localhost:') ? host.slice('localhost'.length) : host;
    const hideGlobe = st.narrow && !!st.address && !st.loading;
    const lead = st.loading ? '<span class="page-addr-spin"></span>' : hideGlobe ? '' : mi(BR_ICON.globe, 12);
    const addrForm = `
      <form class="page-addr ${st.addrFocus ? 'focus' : ''}" data-addr-form>
        ${lead ? `<span class="page-addr-ic">${lead}</span>` : ''}
        ${st.addrFocus
          ? `<input type="text" data-addr-inp value="${esc(st.address)}" placeholder="localhost:3000" aria-label="Local address" spellcheck="false" autocomplete="off"><span class="page-enter">↵</span>`
          : `<span class="page-addr-disp" data-addr-disp>${st.address
              ? `<span class="host">${esc(shownHost)}</span><span class="path">${esc(path)}</span>`
              : `<span class="ph">localhost:3000</span>`
            }</span>${!st.address ? '<span class="page-enter">↵</span>' : ''}`
        }
      </form>`;

    // Clean Start Screen (Mode::Address): only [Address field] + [Maximise] [Close]
    if (!st.address) {
      bar.innerHTML = addrForm + endsHtml();
      return;
    }

    const canBack = st.hi > 0;
    const canFwd = st.hi < st.history.length - 1;
    const appIcon = st.appearance === 'light' ? BR_ICON.sun : st.appearance === 'dark' ? BR_ICON.moon : BR_ICON.auto;
    const appMenu = st.appMenuOpen ? `<div class="page-app-menu">
      ${[['auto', 'Auto', BR_ICON.auto], ['light', 'Light', BR_ICON.sun], ['dark', 'Dark', BR_ICON.moon]].map(([k, lbl, ic]) =>
        `<button type="button" class="${st.appearance === k ? 'on' : ''}" data-app-pick="${k}">${mi(ic, 12)}<span>${lbl}</span>${st.appearance === k ? mi(MI.check, 12) : ''}</button>`
      ).join('')}
    </div>` : '';

    bar.innerHTML = `
      <button type="button" class="page-nav" data-back ${canBack ? '' : 'disabled'} title="Back (⌘[)">${mi(BR_ICON.back, 13)}</button>
      <button type="button" class="page-nav" data-fwd ${canFwd ? '' : 'disabled'} title="Forward (⌘])">${mi(BR_ICON.fwd, 13)}</button>
      <button type="button" class="page-nav" data-refresh title="Reload (⌘R)">${mi(BR_ICON.reload, 13)}</button>
      ${addrForm}
      <div class="page-app-wrap">
        <button type="button" class="page-nav ${st.appearance !== 'auto' ? 'active' : ''}" data-app-tog title="Page appearance (${st.appearance})">${mi(appIcon, 13)}</button>
        ${appMenu}
      </div>
      <button type="button" class="page-annotate ${st.narrow ? 'icon-only' : ''}" data-mark title="Annotate region (⇧⌘M)">${mi(BR_ICON.region, 13)}${st.narrow ? '' : '<span>Annotate</span><kbd>⇧⌘M</kbd>'}</button>
      ${endsHtml()}
    `;
  }

  function renderBanners() {
    let h = '';
    if (st.confirmClose) {
      const n = st.notes.length;
      h += `<div class="page-ban">
        ${mi(MI.warn, 12, 'pb-warn')}
        <span class="pb-msg"><b>${n === 1 ? 'Discard 1 note?' : `Discard ${n} notes?`}</b></span>
        <span class="pb-acts">
          <button type="button" class="pb-btn" data-close-keep>Keep</button>
          <button type="button" class="pb-btn danger" data-close-discard>Discard</button>
        </span>
      </div>`;
    }
    if (st.error) {
      h += `<div class="page-ban">
        ${mi(MI.warn, 12, 'pb-warn')}
        <span class="pb-msg">${esc(st.error)}</span>
        <button type="button" class="pb-x" data-err-dismiss title="Dismiss">${mi(MI.x, 12)}</button>
      </div>`;
    }
    if (st.notice) {
      h += `<div class="page-ban">
        ${mi(MI.info, 12, 'pb-info')}
        <span class="pb-msg">${esc(st.notice)}</span>
        <button type="button" class="pb-x" data-notice-dismiss title="Dismiss">${mi(MI.x, 12)}</button>
      </div>`;
    }
    if (st.dialog) {
      const d = st.dialog;
      h += `<div class="page-ban dlg">
        <div class="pb-row"><span class="pb-title">${esc(d.host)} says</span><span class="pb-msg">${esc(d.msg)}</span></div>
        ${d.kind === 'prompt' ? `<input type="text" data-dlg-inp value="${esc(d.val || '')}">` : ''}
        <div class="pb-row"><span class="pb-acts">
          ${d.kind !== 'alert' ? `<button type="button" class="pb-btn" data-dlg-cancel>Cancel</button>` : ''}
          <button type="button" class="pb-btn pri" data-dlg-ok>OK</button>
        </span></div>
      </div>`;
    }
    banners.innerHTML = h;
  }

  function renderStart() {
    if (st.address) return;
    const w = curWt();
    const servers = typeof wtProcs === 'function' ? wtProcs(w) : [];
    const listHtml = servers.length
      ? `<div class="page-srv-sec">
          <div class="page-srv-lbl">Running in this worktree</div>
          <div class="page-srv-list">
            ${servers.map(srv => {
              const label = srv.namedUrl || `localhost:${srv.port}`;
              const href = `http://${label}`;
              return `<button type="button" class="page-srv-row" data-srv-url="${esc(href)}">
                <span class="page-srv-dot"></span>
                <span class="page-srv-url">${esc(label)}</span>
                <span class="page-srv-sub">${esc(srv.wt)} · ${esc(srv.cmd)}${srv.shared ? ' · shared' : ''}</span>
                ${mi(MI.chev, 12)}
              </button>`;
            }).join('')}
          </div>
        </div>`
      : `<div class="page-srv-empty">
          <b>No servers running here</b>
          <span>Start a dev server in a terminal, or type a localhost address above.</span>
        </div>`;

    start.innerHTML = `
      <div class="page-start-head">
        <span class="page-globe">${mi(BR_ICON.globe, 17)}</span>
        <h3>Open a local page</h3>
        <p>Preview your web app beside the chat.</p>
      </div>
      ${listHtml}
    `;
  }

  function renderVeil() {
    if (!st.frozen) {
      veilFull.hidden = true;
      veilQuads.hidden = true;
      return;
    }
    if (!st.region) {
      veilFull.hidden = false;
      veilQuads.hidden = true;
      return;
    }
    veilFull.hidden = true;
    veilQuads.hidden = false;
    const [x, y, w, h] = st.region;
    const vw = view.clientWidth, vh = view.clientHeight;
    qTop.style.cssText = `left:0;top:0;width:${vw}px;height:${Math.max(0, y)}px`;
    qBot.style.cssText = `left:0;top:${y + h}px;width:${vw}px;height:${Math.max(0, vh - (y + h))}px`;
    qLeft.style.cssText = `left:0;top:${y}px;width:${Math.max(0, x)}px;height:${h}px`;
    qRight.style.cssText = `left:${x + w}px;top:${y}px;width:${Math.max(0, vw - (x + w))}px;height:${h}px`;
  }

  function renderPins() {
    if (!st.frozen) { pinsEl.innerHTML = ''; return; }
    const active = st.notes.filter(n => n.epoch === st.epoch);
    pinsEl.innerHTML = active.map(n => {
      const idx = st.notes.indexOf(n) + 1;
      const [x, y, w, h] = n.dispRect;
      return `<div class="page-pin ${st.hovId === n.id ? 'hov' : ''}" data-pin-id="${n.id}" style="left:${x}px;top:${y}px;width:${w}px;height:${h}px" title="Note ${idx}: ${esc(n.text)}">
        <span class="page-pin-num">${idx}</span>
      </div>`;
    }).join('');
  }

  function positionNoteCard() {
    if (!st.region) return;
    const [rx, ry, rw, rh] = st.region;
    const vw = view.clientWidth || 500, vh = view.clientHeight || 500;
    const cardW = Math.min(320, Math.max(220, vw - 16));
    const cardH = st.quoteText ? 210 : 170;
    const gap = 8;
    let left = Math.max(gap, Math.min(rx, vw - cardW - gap));
    let top = ry + rh + gap;
    if (top + cardH > vh - gap) {
      top = ry - cardH - gap;
      if (top < gap) top = Math.max(gap, vh - cardH - gap);
    }
    noteCard.style.width = cardW + 'px';
    noteCard.style.left = Math.round(left) + 'px';
    noteCard.style.top = Math.round(top) + 'px';
    noteCard.style.right = 'auto';
    noteCard.style.bottom = 'auto';
  }

  function renderNoteCard() {
    if (!st.region || !st.frozen) { noteCard.hidden = true; noteCard.innerHTML = ''; return; }
    const n = st.notes.length;
    const total = n + 1;
    noteCard.hidden = false;
    positionNoteCard();
    noteCard.innerHTML = `
      <div class="page-note-head">
        <span class="pn-pre">${n === 0 ? 'Note to' : `Note ${total} to`}</span>
        <b>${esc(s.title)}</b>
      </div>
      ${st.quoteText ? `<blockquote class="page-note-quote">${esc(st.quoteText)}</blockquote>` : ''}
      <textarea data-note-inp placeholder="What should change here?">${esc(st.draftText)}</textarea>
      <div class="page-note-acts">
        ${st.cropUrl ? `<img class="page-note-crop" src="${st.cropUrl}" alt="Region preview">` : ''}
        <span class="sp"></span>
        <button type="button" data-note-add>Add note <kbd>⌥↵</kbd></button>
        <button type="button" class="pri" data-note-send>${total === 1 ? 'Send' : `Send ${total}`} <kbd>⌘↵</kbd></button>
      </div>
    `;
    const ta = noteCard.querySelector('[data-note-inp]');
    if (ta) { ta.focus(); ta.setSelectionRange(ta.value.length, ta.value.length); }
  }

  function renderTray() {
    trayEl.classList.toggle('overlay', st.frozen);
    if (!st.notes.length) { trayEl.hidden = true; trayEl.innerHTML = ''; return; }
    trayEl.hidden = false;
    const n = st.notes.length;
    const newest = st.notes[n - 1];
    trayEl.innerHTML = `
      <div class="bt-head ${st.trayOpen ? '' : 'shut'}">
        <button type="button" class="bt-tog" data-tray-tog>
          <span class="chv ${st.trayOpen ? '' : 'shut'}">${mi('<path d="M4 6l4 4 4-4"/>', 11)}</span>
          <span>Notes</span>
          <span class="bt-cnt">${n}</span>
        </button>
        ${!st.trayOpen && newest ? `<span class="bt-prev">${esc(newest.text)}</span>` : '<span class="bt-sp"></span>'}
        <button type="button" class="bt-btn" data-tray-clear>Clear</button>
        <button type="button" class="bt-btn pri" data-tray-send>Send ${n} <kbd>⌘↵</kbd></button>
      </div>
      ${st.trayOpen ? `<div class="bt-rows">
        ${st.notes.map((note, idx) => {
          const isEd = st.editId === note.id;
          return `<div class="bt-row ${st.hovId === note.id ? 'hov' : ''}" data-note-row="${note.id}">
            <span class="bt-num">${idx + 1}</span>
            ${note.crop ? `<img class="bt-thumb" src="${note.crop}" alt="Note ${idx + 1}">` : ''}
            ${isEd
              ? `<div class="bt-edit">
                  <input type="text" data-edit-inp value="${esc(st.editText)}" autocomplete="off">
                  <div class="bt-edit-acts">
                    <button type="button" class="bt-btn pri" data-edit-save>Save</button>
                    <button type="button" class="bt-btn" data-edit-cancel>Cancel</button>
                  </div>
                </div>`
              : `<div class="bt-txt" data-edit-start="${note.id}" title="Click to edit">${note.quote ? `<span class="bt-q">“${esc(note.quote)}” </span>` : ''}${esc(note.text)}</div>`
            }
            <div class="bt-acts">
              ${isEd ? '' : `<button type="button" class="bt-ic" data-edit-start="${note.id}" title="Edit note">${mi(MI.pencil, 12)}</button>`}
              <button type="button" class="bt-ic" data-note-rm="${note.id}" title="Remove note">${mi(BR_ICON.trash, 12)}</button>
            </div>
          </div>`;
        }).join('')}
      </div>` : ''}
    `;
    const inp = trayEl.querySelector('[data-edit-inp]');
    if (inp) { inp.focus(); inp.setSelectionRange(inp.value.length, inp.value.length); }
  }

  function renderAll() {
    renderBar();
    renderBanners();
    renderStart();
    renderVeil();
    renderPins();
    renderTray();
  }

  function focusAddr() {
    st.addrFocus = true;
    renderBar();
    const inp = bar.querySelector('[data-addr-inp]');
    if (inp) { inp.focus(); inp.select(); }
  }

  function blurAddr() {
    if (!st.addrFocus) return;
    st.addrFocus = false;
    renderBar();
  }

  function makeCrop(reg) {
    const crop = document.createElement('canvas');
    const sx = canvas.width / Math.max(1, view.clientWidth);
    const sy = canvas.height / Math.max(1, view.clientHeight);
    const rect = [Math.round(reg[0] * sx), Math.round(reg[1] * sy), Math.max(1, Math.round(reg[2] * sx)), Math.max(1, Math.round(reg[3] * sy))];
    crop.width = rect[2];
    crop.height = rect[3];
    crop.getContext('2d').drawImage(canvas, rect[0], rect[1], rect[2], rect[3], 0, 0, crop.width, crop.height);
    return { rect, dataUrl: crop.toDataURL('image/png') };
  }

  function enterFrozen(opts = {}) {
    st.capturing = false;
    st.frozen = true;
    st.epoch++;
    st.appMenuOpen = false;
    selBtn.hidden = true;
    liveTextEl.hidden = true;
    st.region = opts.region || null;
    st.quoteText = opts.quote || '';
    st.cropUrl = st.region ? makeCrop(st.region).dataUrl : '';
    st.draftText = '';
    view.classList.add('marking');
    if (st.region) {
      const [x, y, w, h] = st.region;
      markBox.hidden = false;
      markBox.style.cssText = `left:${x}px;top:${y}px;width:${w}px;height:${h}px`;
      dimEl.textContent = `${Math.round(w)} × ${Math.round(h)}`;
    } else {
      markBox.hidden = true;
    }
    renderAll();
    renderNoteCard();
  }

  function freeze(on, opts = {}) {
    if (on && !st.address) return;
    if (!on) {
      st.capturing = false;
      st.frozen = false;
      st.region = null;
      st.quoteText = '';
      st.cropUrl = '';
      st.draftText = '';
      markBox.hidden = true;
      noteCard.hidden = true;
      view.classList.remove('marking');
      paint();
      renderAll();
      return;
    }
    if (opts.instant) return enterFrozen(opts);
    st.capturing = true;
    st.appMenuOpen = false;
    selBtn.hidden = true;
    renderBar();
    setTimeout(() => {
      if (st.capturing) enterFrozen(opts);
    }, 80);
  }

  function load(raw, pushHist = true) {
    const u = brIsLocalUrl(String(raw || '').trim());
    if (!u) {
      st.error = 'Only local web pages can open here.';
      st.addrFocus = false;
      renderBar();
      renderBanners();
      return;
    }
    st.error = '';
    st.notice = '';
    st.dialog = null;
    st.address = u.href;
    st.addrFocus = false;
    if (pushHist) {
      st.history = st.history.slice(0, st.hi + 1);
      if (st.history[st.hi] !== u.href) { st.history.push(u.href); st.hi = st.history.length - 1; }
    }
    start.hidden = true;
    view.hidden = false;
    st.loading = true;
    freeze(false);
    renderAll();
    setTimeout(() => { st.loading = false; paint(); renderBar(); }, 160);
  }

  function addDraftNote() {
    const ta = noteCard.querySelector('[data-note-inp]');
    const text = (ta ? ta.value : st.draftText).trim();
    if (!st.region || !text) return null;
    const { rect, dataUrl } = makeCrop(st.region);
    const note = {
      id: 'n' + ++st.noteSeq,
      text,
      quote: st.quoteText || '',
      rect,
      dispRect: st.region.slice(),
      url: st.address,
      crop: dataUrl,
      epoch: st.epoch,
    };
    st.notes.push(note);
    st.region = null;
    st.quoteText = '';
    st.cropUrl = '';
    st.draftText = '';
    markBox.hidden = true;
    noteCard.hidden = true;
    renderAll();
    return note;
  }

  function sendAllNotes(includeDraft = true) {
    if (includeDraft && st.region) {
      const ta = noteCard.querySelector('[data-note-inp]');
      const draft = (ta ? ta.value : st.draftText).trim();
      if (draft) addDraftNote();
    }
    if (!st.notes.length) return;
    const notes = st.notes.slice();
    const fmt = n => (n.quote ? `> ${n.quote}\n` : '') + n.text;
    const body = notes.length === 1
      ? fmt(notes[0])
      : notes.map((n, i) => `${i + 1}. ${fmt(n)}`).join('\n');
    const layout = notes.length === 1
      ? `${notes[0].url} · region ${notes[0].rect.join(', ')}`
      : `${notes.length} page notes on ${notes[0].url}`;
    const attachments = notes.map((n, i) => ({
      name: notes.length === 1 ? 'Page region' : `Page region ${i + 1}`,
      type: 'image/png',
      url: n.crop,
    }));
    const msg = { user: body, layout, attachments };
    skipInline(s);
    if (inTurn(s)) s.queue.push(msg);
    else { s.msgs.push(msg); reply(s, notes.length === 1 ? 'I’ll check the marked area against the layout.' : `I’ll go through all ${notes.length} page notes in order.`, genericSteps()); }
    st.notes = [];
    st.editId = null;
    st.confirmClose = false;
    freeze(false);
    render();
  }

  function removeNote(id) {
    const idx = st.notes.findIndex(n => n.id === id);
    if (idx < 0) return;
    const [removed] = st.notes.splice(idx, 1);
    if (st.editId === id) st.editId = null;
    renderAll();
    toast('Removed note', removed.text.slice(0, 60), {
      actionLabel: 'Undo',
      onAction: () => {
        st.notes.splice(Math.min(idx, st.notes.length), 0, removed);
        renderAll();
      },
    });
  }

  function requestClose() {
    if (st.notes.length > 0 && !st.confirmClose) {
      st.confirmClose = true;
      renderBanners();
      return true;
    }
    return false;
  }

  function setMax(on) {
    st.maximised = !!on;
    el.classList.toggle('max', st.maximised);
    const paneCol = document.querySelector('.pane-col');
    if (paneCol) paneCol.classList.toggle('brmax', st.maximised && el.isConnected);
    renderBar();
    paint();
  }

  // Text selection on live page floats a 26px Comment button
  function checkLiveSelection() {
    if (st.frozen || st.capturing || view.hidden) { selBtn.hidden = true; return; }
    const sel = getSelection();
    const txt = sel ? sel.toString().trim() : '';
    if (!txt || !liveTextEl.contains(sel.anchorNode)) {
      st.pendingSel = null;
      selBtn.hidden = true;
      return;
    }
    const range = sel.getRangeAt(0);
    const r = range.getBoundingClientRect();
    const vr = view.getBoundingClientRect();
    const rx = Math.max(8, r.left - vr.left - 6);
    const ry = Math.max(8, r.top - vr.top - 4);
    const rw = Math.max(40, r.width + 12);
    const rh = Math.max(24, r.height + 8);
    st.pendingSel = { text: txt, region: [rx, ry, rw, rh] };
    selBtn.hidden = false;
    selBtn.style.left = Math.min(vr.width - 96, Math.max(8, rx + rw - 82)) + 'px';
    selBtn.style.top = Math.max(8, ry - 32) + 'px';
  }
  liveTextEl.addEventListener('mouseup', () => setTimeout(checkLiveSelection, 0));
  selBtn.addEventListener('mousedown', e => e.preventDefault());
  selBtn.addEventListener('click', () => {
    const ps = st.pendingSel;
    if (!ps) return;
    try { getSelection()?.removeAllRanges(); } catch {}
    st.pendingSel = null;
    selBtn.hidden = true;
    freeze(true, { instant: true, region: ps.region, quote: ps.text });
  });

  // Event delegation on toolbar
  bar.addEventListener('click', e => {
    const pick = e.target.closest('[data-app-pick]');
    if (pick) {
      st.appearance = pick.dataset.appPick;
      st.appMenuOpen = false;
      paint();
      renderBar();
      return;
    }
    if (e.target.closest('[data-app-tog]')) { st.appMenuOpen = !st.appMenuOpen; renderBar(); return; }
    if (e.target.closest('[data-back]') && st.hi > 0) { st.hi--; load(st.history[st.hi], false); }
    else if (e.target.closest('[data-fwd]') && st.hi < st.history.length - 1) { st.hi++; load(st.history[st.hi], false); }
    else if (e.target.closest('[data-refresh]') && st.address) { load(st.address, false); }
    else if (e.target.closest('[data-addr-disp]') || e.target.closest('.page-addr')) { if (!st.addrFocus) focusAddr(); }
    else if (e.target.closest('[data-mark]')) freeze(!st.frozen);
    else if (e.target.closest('[data-mark-done]')) freeze(false);
    else if (e.target.closest('[data-max]')) setMax(!st.maximised);
    else if (e.target.closest('[data-close]')) {
      if (requestClose()) return;
      setMax(false);
      s.page = null; renderMain(true);
    }
  });
  bar.addEventListener('submit', e => {
    if (!e.target.closest('[data-addr-form]')) return;
    e.preventDefault();
    const inp = bar.querySelector('[data-addr-inp]');
    if (inp) load(inp.value);
  });
  bar.addEventListener('focusout', e => {
    if (e.target.matches('[data-addr-inp]')) setTimeout(() => { if (!bar.contains(document.activeElement)) blurAddr(); }, 0);
  });

  // Banners events
  banners.addEventListener('click', e => {
    if (e.target.closest('[data-err-dismiss]')) { st.error = ''; renderBanners(); }
    else if (e.target.closest('[data-notice-dismiss]')) { st.notice = ''; renderBanners(); }
    else if (e.target.closest('[data-close-keep]')) { st.confirmClose = false; renderBanners(); }
    else if (e.target.closest('[data-close-discard]')) { st.notes = []; st.confirmClose = false; setMax(false); s.page = null; renderMain(true); }
    else if (e.target.closest('[data-dlg-cancel]')) { st.dialog = null; renderBanners(); }
    else if (e.target.closest('[data-dlg-ok]')) { st.dialog = null; renderBanners(); }
  });

  // Start screen events
  start.addEventListener('click', e => {
    const row = e.target.closest('[data-srv-url]');
    if (row) load(row.dataset.srvUrl);
  });

  // Divider drag & double-click reset to 0.45
  divider.addEventListener('dblclick', () => {
    el.style.flexBasis = (BROWSER_DEFAULT_RATIO * 100) + '%';
    paint();
  });
  divider.addEventListener('pointerdown', e => {
    e.preventDefault();
    divider.classList.add('drag');
    divider.setPointerCapture(e.pointerId);
    divider.onpointermove = move => {
      const box = el.parentElement.getBoundingClientRect();
      const basis = Math.max(280, Math.min(box.width - 240, box.right - move.clientX)) / box.width;
      el.style.flexBasis = (basis * 100) + '%';
    };
  });
  divider.addEventListener('lostpointercapture', () => {
    divider.classList.remove('drag');
    divider.onpointermove = null;
  });

  // Canvas drag region selection
  let dragStart = null;
  function beginDrag(e) {
    if (!st.frozen) return;
    if (e.target.closest('.page-note,.page-pin')) return;
    e.preventDefault();
    view.setPointerCapture(e.pointerId);
    noteCard.hidden = true;
    markBox.hidden = true;
    st.quoteText = '';
    const rect = view.getBoundingClientRect();
    dragStart = [e.clientX - rect.left, e.clientY - rect.top];
    view.onpointermove = move => {
      if (!dragStart) return;
      const u = Math.max(0, Math.min(move.clientX - rect.left, view.clientWidth));
      const v = Math.max(0, Math.min(move.clientY - rect.top, view.clientHeight));
      const x = Math.min(dragStart[0], u), y = Math.min(dragStart[1], v);
      const w = Math.abs(u - dragStart[0]), h = Math.abs(v - dragStart[1]);
      st.region = [x, y, w, h];
      markBox.hidden = false;
      markBox.style.cssText = `left:${x}px;top:${y}px;width:${w}px;height:${h}px`;
      dimEl.textContent = `${Math.round(w)} × ${Math.round(h)}`;
      renderVeil();
    };
  }
  view.addEventListener('pointerdown', beginDrag);
  view.addEventListener('lostpointercapture', () => {
    view.onpointermove = null;
    dragStart = null;
    if (!st.region || st.region[2] < 4 || st.region[3] < 4) {
      st.region = null;
      markBox.hidden = true;
      renderVeil();
      return;
    }
    st.cropUrl = makeCrop(st.region).dataUrl;
    st.draftText = '';
    renderVeil();
    renderNoteCard();
  });

  // Note card events
  noteCard.addEventListener('input', e => {
    if (e.target.matches('[data-note-inp]')) st.draftText = e.target.value;
  });
  noteCard.addEventListener('click', e => {
    if (e.target.closest('[data-note-add]')) addDraftNote();
    else if (e.target.closest('[data-note-send]')) sendAllNotes(true);
  });

  // Pins & Tray hover sync
  function setHover(id) {
    st.hovId = id;
    pinsEl.querySelectorAll('.page-pin').forEach(p => p.classList.toggle('hov', p.dataset.pinId === id));
    trayEl.querySelectorAll('.bt-row').forEach(r => r.classList.toggle('hov', r.dataset.noteRow === id));
  }
  pinsEl.addEventListener('mouseover', e => { const p = e.target.closest('[data-pin-id]'); setHover(p ? p.dataset.pinId : null); });
  pinsEl.addEventListener('mouseout', () => setHover(null));
  pinsEl.addEventListener('click', e => {
    const p = e.target.closest('[data-pin-id]'); if (!p) return;
    st.trayOpen = true;
    st.editId = p.dataset.pinId;
    const note = st.notes.find(n => n.id === st.editId);
    st.editText = note ? note.text : '';
    renderTray();
  });

  trayEl.addEventListener('mouseover', e => { const r = e.target.closest('[data-note-row]'); setHover(r ? r.dataset.noteRow : null); });
  trayEl.addEventListener('mouseout', () => setHover(null));
  trayEl.addEventListener('input', e => { if (e.target.matches('[data-edit-inp]')) st.editText = e.target.value; });
  trayEl.addEventListener('click', e => {
    if (e.target.closest('[data-tray-tog]')) { st.trayOpen = !st.trayOpen; renderTray(); }
    else if (e.target.closest('[data-tray-clear]')) {
      const prev = st.notes.slice();
      st.notes = []; st.editId = null; renderAll();
      toast(`Cleared ${prev.length} note${prev.length === 1 ? '' : 's'}`, '', {
        actionLabel: 'Undo',
        onAction: () => { st.notes = prev; renderAll(); },
      });
    }
    else if (e.target.closest('[data-tray-send]')) sendAllNotes(false);
    else if (e.target.closest('[data-note-rm]')) removeNote(e.target.closest('[data-note-rm]').dataset.noteRm);
    else if (e.target.closest('[data-edit-save]')) {
      const note = st.notes.find(n => n.id === st.editId);
      if (note && st.editText.trim()) note.text = st.editText.trim();
      st.editId = null; renderAll();
    }
    else if (e.target.closest('[data-edit-cancel]')) { st.editId = null; renderTray(); }
    else if (e.target.closest('[data-edit-start]')) {
      const id = e.target.closest('[data-edit-start]').dataset.editStart;
      const note = st.notes.find(n => n.id === id);
      if (note) { st.editId = id; st.editText = note.text; renderTray(); }
    }
  });
  trayEl.addEventListener('keydown', e => {
    if (!e.target.matches('[data-edit-inp]')) return;
    if (e.key === 'Enter') {
      e.preventDefault();
      const note = st.notes.find(n => n.id === st.editId);
      if (note && st.editText.trim()) note.text = st.editText.trim();
      st.editId = null; renderAll();
    } else if (e.key === 'Escape') {
      e.preventDefault(); e.stopPropagation(); st.editId = null; renderTray();
    }
  });

  // Browser-focused keyboard shortcuts
  el.addEventListener('keydown', e => {
    const mod = e.metaKey || e.ctrlKey;
    if (mod && e.shiftKey && e.code === 'KeyM') return;
    if (mod && e.code === 'KeyL') { e.preventDefault(); e.stopPropagation(); focusAddr(); return; }
    if ((mod && e.code === 'KeyR') || e.key === 'F5') { e.preventDefault(); e.stopPropagation(); if (st.address) load(st.address, false); return; }
    if (mod && e.code === 'BracketLeft') { e.preventDefault(); e.stopPropagation(); if (st.hi > 0) { st.hi--; load(st.history[st.hi], false); } return; }
    if (mod && e.code === 'BracketRight') { e.preventDefault(); e.stopPropagation(); if (st.hi < st.history.length - 1) { st.hi++; load(st.history[st.hi], false); } return; }
    if (e.altKey && e.key === 'Enter' && st.region) { e.preventDefault(); e.stopPropagation(); addDraftNote(); return; }
    if (mod && e.key === 'Enter') {
      e.preventDefault(); e.stopPropagation();
      if (st.region || st.notes.length) sendAllNotes(true);
      return;
    }
    if (e.key === 'Escape') {
      e.stopPropagation();
      if (st.appMenuOpen) { st.appMenuOpen = false; renderBar(); return; }
      if (st.addrFocus) { blurAddr(); return; }
      if (st.confirmClose) { st.confirmClose = false; renderBanners(); return; }
      if (st.dialog) { st.dialog = null; renderBanners(); return; }
      if (st.region) { st.region = null; st.quoteText = ''; st.cropUrl = ''; st.draftText = ''; markBox.hidden = true; renderVeil(); renderNoteCard(); return; }
      if (st.frozen || st.capturing) { freeze(false); return; }
    }
  });

  el._br = {
    load,
    focusAddr,
    toggleFreeze: (opts) => freeze(!st.frozen, opts),
    freezeRegion: (region, quote = '') => freeze(true, { instant: true, region, quote }),
    toggleTray: () => { if (!st.notes.length) return; st.trayOpen = !st.trayOpen; renderTray(); },
    requestClose,
    renderStart,
    isMax: () => st.maximised,
    setMax,
    toggleMax: () => setMax(!st.maximised),
    setAppearance: (mode) => { st.appearance = mode; paint(); renderBar(); },
  };

  renderAll();
  return el;
}
