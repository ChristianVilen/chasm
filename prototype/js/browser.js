// ---------- browser split pane ----------
// Self-contained local preview pane with address bar, navigation history, start screen of live worktree servers,
// banners under the toolbar, frozen region annotation, numbered pins, and a multi-note tray.
const BROWSER_DEFAULT_RATIO = 0.45;
const BR_ICON = {
  globe: '<circle cx="8" cy="8" r="6"/><ellipse cx="8" cy="8" rx="2.7" ry="6"/><path d="M2 8h12"/>',
  back: '<path d="M10 3.5 5.5 8 10 12.5"/>',
  fwd: '<path d="M6 3.5 10.5 8 6 12.5"/>',
  reload: '<path d="M13 8a5 5 0 1 1-1.5-3.6M13 2.5V5h-2.5"/>',
  region: '<path d="M2.5 5.5v-2a1 1 0 0 1 1-1h2M10.5 2.5h2a1 1 0 0 1 1 1v2M13.5 10.5v2a1 1 0 0 1-1 1h-2M5.5 13.5h-2a1 1 0 0 1-1-1v-2"/><rect x="5" y="5" width="6" height="6" rx="1" stroke-dasharray="1.8 1.5"/>',
  trash: '<path d="M3 4.5h10M6.2 4.5V3h3.6v1.5M4.5 4.5l.6 8.2a1 1 0 0 0 1 .9h3.8a1 1 0 0 0 1-.9l.6-8.2"/>',
};

function pageButton(s) {
  const title = s.page ? 'Hide the local page' : 'Open a local page beside the chat';
  return `<button class="pane-btn" data-page-toggle aria-pressed="${!!s.page}" title="${title}">${mi(BR_ICON.globe)}</button>`;
}

function toggleBrowser(url) {
  const s = current(); if (!s) return;
  if (url) {
    if (!s.page) s.page = makePage(s);
    renderMain(true);
    s.page._br?.load(url);
    return;
  }
  if (s.page) {
    if (s.page._br && s.page._br.requestClose()) return;
    s.page = null;
  } else {
    s.page = makePage(s);
  }
  renderMain(true);
  if (s.page && !url) s.page._br?.focusAddr();
}

function openBrowserUrl(url) {
  const s = current(); if (!s) return;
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
  const old = $('localPage');
  if (old && (old !== page || !PV.vis.includes('chat'))) old.remove();
  if (page && PV.vis.includes('chat') && !page.isConnected) {
    chat.after(page);
    page._br?.renderStart();
  }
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
      <div class="page-pins" data-pins></div>
      <div class="page-mark" data-markbox hidden><span class="page-dim" data-dim></span></div>
      <div class="page-note" data-note hidden></div>
    </div>
    <div id="browser-tray" data-tray hidden></div>
  `;

  const q = sel => el.querySelector(sel);
  const bar = q('[data-bar]'), banners = q('[data-banners]'), start = q('[data-start]');
  const view = q('[data-view]'), canvas = q('canvas'), pinsEl = q('[data-pins]');
  const markBox = q('[data-markbox]'), dimEl = q('[data-dim]'), noteCard = q('[data-note]');
  const trayEl = q('#browser-tray'), divider = q('.page-divider');

  const st = {
    history: [],
    hi: -1,
    address: '',
    loading: false,
    addrFocus: false,
    frozen: false,
    epoch: 0,
    region: null, // [x, y, w, h] in CSS px relative to view
    cropUrl: '',
    draftText: '',
    notes: [], // { id, text, rect, dispRect, url, crop, epoch }
    trayOpen: true,
    editId: null,
    editText: '',
    hovId: null,
    error: '',
    notice: '',
    dialog: null, // { host, kind: 'alert'|'confirm'|'prompt', msg, val }
    confirmClose: false,
    noteSeq: 0,
  };

  function paint() {
    if (st.frozen || view.hidden || !view.clientWidth) return;
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const vw = view.clientWidth, vh = view.clientHeight;
    const w = canvas.width = Math.max(1, Math.round(vw * dpr));
    const h = canvas.height = Math.max(1, Math.round(vh * dpr));
    const ctx = canvas.getContext('2d');
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    // Clean sample local web app canvas
    ctx.fillStyle = '#f6f7fa';
    ctx.fillRect(0, 0, vw, vh);
    // Subtle top app strip
    ctx.fillStyle = '#ffffff';
    ctx.fillRect(0, 0, vw, 44);
    ctx.fillStyle = '#e5e8f0';
    ctx.fillRect(0, 44, vw, 1);
    ctx.fillStyle = '#1c2840';
    ctx.font = '600 13px -apple-system, BlinkMacSystemFont, sans-serif';
    const { host, path } = brSplitHostPath(st.address || 'http://localhost:5173/');
    ctx.fillText(host.split(':')[0] === 'localhost' ? 'Usage console' : host, 18, 27);
    ctx.fillStyle = '#64748b';
    ctx.font = '11.5px -apple-system, BlinkMacSystemFont, sans-serif';
    ctx.fillText(path || '/', Math.min(vw - 90, 145), 27);
    // Main heading & chart card
    ctx.fillStyle = '#1c2840';
    ctx.font = '700 18px -apple-system, BlinkMacSystemFont, sans-serif';
    ctx.fillText('Usage overview', 20, 78);
    ctx.fillStyle = '#5c667a';
    ctx.font = '12.5px -apple-system, BlinkMacSystemFont, sans-serif';
    ctx.fillText('Requests this week across all workspaces', 20, 99);
    const cardW = Math.max(120, vw - 40);
    ctx.fillStyle = '#ffffff';
    ctx.strokeStyle = '#e2e6ee';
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
      ctx.fillStyle = i === 3 ? '#4361ee' : '#6c84ee';
      ctx.beginPath();
      ctx.roundRect ? ctx.roundRect(bx, 290 - bh, barW, bh, 4) : ctx.rect(bx, 290 - bh, barW, bh);
      ctx.fill();
      ctx.fillStyle = '#64748b';
      ctx.font = '11px -apple-system, BlinkMacSystemFont, sans-serif';
      ctx.textAlign = 'center';
      ctx.fillText(day, bx + barW / 2, 310);
    });
    ctx.textAlign = 'left';
    // Footer stats row
    const stats = [['Active seats', '128'], ['Error rate', '0.04%'], ['P95 latency', '42 ms']];
    const sw = (cardW - 20) / 3;
    stats.forEach(([lbl, val], i) => {
      const sx = 20 + i * (sw + 10);
      ctx.fillStyle = '#ffffff';
      ctx.strokeStyle = '#e2e6ee';
      ctx.beginPath();
      ctx.roundRect ? ctx.roundRect(sx, 344, sw, 62, 7) : ctx.rect(sx, 344, sw, 62);
      ctx.fill();
      ctx.stroke();
      ctx.fillStyle = '#64748b';
      ctx.font = '11px -apple-system, BlinkMacSystemFont, sans-serif';
      ctx.fillText(lbl, sx + 12, 366);
      ctx.fillStyle = '#1c2840';
      ctx.font = '600 16px -apple-system, BlinkMacSystemFont, sans-serif';
      ctx.fillText(val, sx + 12, 390);
    });
  }
  const resize = new ResizeObserver(paint);
  resize.observe(view);

  function renderBar() {
    bar.classList.toggle('frozen', st.frozen);
    if (st.frozen) {
      const hasNotes = st.notes.length > 0;
      const lbl = hasNotes ? 'Drag to mark another area' : 'Drag to mark an area';
      bar.innerHTML = `
        <span class="page-mark-lbl">${mi(BR_ICON.region, 14)}<span>${lbl}</span></span>
        <button type="button" class="page-pill" data-mark-done>${hasNotes ? 'Done' : 'Cancel'} <kbd>esc</kbd></button>
      `;
      return;
    }
    const canBack = st.hi > 0;
    const canFwd = st.hi < st.history.length - 1;
    const { host, path } = st.address ? brSplitHostPath(st.address) : { host: '', path: '' };
    const lead = st.loading ? '<span class="page-addr-spin"></span>' : mi(BR_ICON.globe, 12);
    bar.innerHTML = `
      <button type="button" class="page-nav" data-back ${canBack ? '' : 'disabled'} title="Back (⌘[)">${mi(BR_ICON.back, 13)}</button>
      <button type="button" class="page-nav" data-fwd ${canFwd ? '' : 'disabled'} title="Forward (⌘])">${mi(BR_ICON.fwd, 13)}</button>
      <button type="button" class="page-nav" data-refresh ${st.address ? '' : 'disabled'} title="Reload (⌘R)">${mi(BR_ICON.reload, 13)}</button>
      <form class="page-addr ${st.addrFocus ? 'focus' : ''}" data-addr-form>
        <span class="page-addr-ic">${lead}</span>
        ${st.addrFocus
          ? `<input type="text" data-addr-inp value="${esc(st.address)}" placeholder="localhost:3000" aria-label="Local address" spellcheck="false" autocomplete="off"><span class="page-enter">↵</span>`
          : `<span class="page-addr-disp" data-addr-disp>${st.address
              ? `<span class="host">${esc(host)}</span><span class="path">${esc(path)}</span>`
              : `<span class="ph">localhost:3000</span>`
            }</span>`
        }
      </form>
      <button type="button" class="page-annotate" data-mark ${st.address ? '' : 'disabled'} title="Annotate region (⇧⌘M)">${mi(BR_ICON.region, 12)}<span>Annotate</span><kbd>⇧⌘M</kbd></button>
      <button type="button" class="page-close" data-close title="Close">${mi(MI.x, 14)}</button>
    `;
  }

  function renderBanners() {
    let h = '';
    if (st.confirmClose) {
      const n = st.notes.length;
      h += `<div class="page-ban warn">
        ${mi(MI.warn, 14)}
        <span class="pb-msg"><b>${n === 1 ? 'Discard 1 note?' : `Discard ${n} notes?`}</b></span>
        <span class="pb-acts">
          <button type="button" class="pb-btn" data-close-keep>Keep</button>
          <button type="button" class="pb-btn danger" data-close-discard>Discard</button>
        </span>
      </div>`;
    }
    if (st.error) {
      h += `<div class="page-ban warn">
        ${mi(MI.warn, 14)}
        <span class="pb-msg">${esc(st.error)}</span>
        <button type="button" class="pb-x" data-err-dismiss title="Dismiss">${mi(MI.x, 12)}</button>
      </div>`;
    }
    if (st.notice) {
      h += `<div class="page-ban">
        ${mi(MI.info, 13)}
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
                <span class="page-srv-info">
                  <span class="page-srv-url">${esc(label)}</span>
                  <span class="page-srv-sub">${esc(srv.wt)} · ${esc(srv.cmd)}${srv.shared ? ' · shared port' : ''}</span>
                </span>
                ${mi(MI.chev, 13)}
              </button>`;
            }).join('')}
          </div>
        </div>`
      : `<div class="page-srv-empty">
          <b>No servers available for preview</b>
          <span>If worktrees share a port, use Open port… for a named URL or choose different ports.</span>
        </div>`;

    start.innerHTML = `
      <div class="page-start-head">
        <span class="page-globe">${mi(BR_ICON.globe, 17)}</span>
        <div>
          <h3>Open a local page</h3>
          <p>Preview a dev server beside this chat and mark regions to send as notes.</p>
        </div>
      </div>
      ${listHtml}
    `;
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

  function renderNoteCard() {
    if (!st.region || !st.frozen) { noteCard.hidden = true; noteCard.innerHTML = ''; return; }
    const n = st.notes.length;
    const total = n + 1;
    noteCard.hidden = false;
    noteCard.innerHTML = `
      <div class="page-note-head">
        ${st.cropUrl ? `<img class="page-note-crop" src="${st.cropUrl}" alt="Region preview">` : ''}
        <div class="page-note-meta">
          <small>${n === 0 ? 'Note to' : `Note ${total} to`}</small>
          <b>${esc(s.title)}</b>
        </div>
      </div>
      <textarea data-note-inp placeholder="What should change here?">${esc(st.draftText)}</textarea>
      <div class="page-note-acts">
        <button type="button" data-note-cancel>Cancel</button>
        <span class="sp"></span>
        <button type="button" data-note-add>Add note <kbd>⌥↵</kbd></button>
        <button type="button" class="pri" data-note-send>${total === 1 ? 'Send' : `Send ${total}`} <kbd>⌘↵</kbd></button>
      </div>
    `;
    const ta = noteCard.querySelector('[data-note-inp]');
    if (ta) { ta.focus(); ta.setSelectionRange(ta.value.length, ta.value.length); }
  }

  function renderTray() {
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
              : `<div class="bt-txt" data-edit-start="${note.id}" title="Click to edit">${esc(note.text)}</div>`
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
    renderPins();
    renderTray();
  }

  function focusAddr() {
    st.addrFocus = true;
    renderBar();
    const inp = bar.querySelector('[data-addr-inp]');
    if (inp) { inp.focus(); inp.select(); }
  }

  function blurAddr(revert = false) {
    if (!st.addrFocus) return;
    st.addrFocus = false;
    if (revert) { /* keep st.address */ }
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

  function freeze(on) {
    if (on && !st.address) return;
    const entering = on && !st.frozen;
    st.frozen = on;
    if (entering) st.epoch++;
    st.region = null;
    st.cropUrl = '';
    st.draftText = '';
    markBox.hidden = true;
    noteCard.hidden = true;
    view.classList.toggle('marking', on);
    if (!on) paint();
    renderBar();
    renderPins();
    renderNoteCard();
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
    setTimeout(() => { st.loading = false; paint(); renderBar(); }, 180);
  }

  function addDraftNote() {
    const ta = noteCard.querySelector('[data-note-inp]');
    const text = (ta ? ta.value : st.draftText).trim();
    if (!st.region || !text) return null;
    const { rect, dataUrl } = makeCrop(st.region);
    const note = {
      id: 'n' + ++st.noteSeq,
      text,
      rect,
      dispRect: st.region.slice(),
      url: st.address,
      crop: dataUrl,
      epoch: st.epoch,
    };
    st.notes.push(note);
    st.region = null;
    st.cropUrl = '';
    st.draftText = '';
    markBox.hidden = true;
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
    const body = notes.length === 1
      ? notes[0].text
      : notes.map((n, i) => `${i + 1}. ${n.text}`).join('\n');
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

  // Event delegation on toolbar
  bar.addEventListener('click', e => {
    if (e.target.closest('[data-back]') && st.hi > 0) { st.hi--; load(st.history[st.hi], false); }
    else if (e.target.closest('[data-fwd]') && st.hi < st.history.length - 1) { st.hi++; load(st.history[st.hi], false); }
    else if (e.target.closest('[data-refresh]') && st.address) { load(st.address, false); }
    else if (e.target.closest('[data-addr-disp]') || e.target.closest('.page-addr')) { if (!st.addrFocus) focusAddr(); }
    else if (e.target.closest('[data-mark]')) freeze(!st.frozen);
    else if (e.target.closest('[data-mark-done]')) freeze(false);
    else if (e.target.closest('[data-close]')) {
      if (requestClose()) return;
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
    if (e.target.matches('[data-addr-inp]')) setTimeout(() => { if (!bar.contains(document.activeElement)) blurAddr(true); }, 0);
  });

  // Banners events
  banners.addEventListener('click', e => {
    if (e.target.closest('[data-err-dismiss]')) { st.error = ''; renderBanners(); }
    else if (e.target.closest('[data-notice-dismiss]')) { st.notice = ''; renderBanners(); }
    else if (e.target.closest('[data-close-keep]')) { st.confirmClose = false; renderBanners(); }
    else if (e.target.closest('[data-close-discard]')) { st.notes = []; st.confirmClose = false; s.page = null; renderMain(true); }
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
  canvas.addEventListener('pointerdown', e => {
    if (!st.frozen) return;
    e.preventDefault();
    canvas.setPointerCapture(e.pointerId);
    noteCard.hidden = true;
    markBox.hidden = true;
    const rect = view.getBoundingClientRect();
    dragStart = [e.clientX - rect.left, e.clientY - rect.top];
    canvas.onpointermove = move => {
      if (!dragStart) return;
      const u = Math.max(0, Math.min(move.clientX - rect.left, view.clientWidth));
      const v = Math.max(0, Math.min(move.clientY - rect.top, view.clientHeight));
      const x = Math.min(dragStart[0], u), y = Math.min(dragStart[1], v);
      const w = Math.abs(u - dragStart[0]), h = Math.abs(v - dragStart[1]);
      st.region = [x, y, w, h];
      markBox.hidden = false;
      markBox.style.cssText = `left:${x}px;top:${y}px;width:${w}px;height:${h}px`;
      dimEl.textContent = `${Math.round(w)} × ${Math.round(h)}`;
    };
  });
  canvas.addEventListener('lostpointercapture', () => {
    canvas.onpointermove = null;
    dragStart = null;
    if (!st.region || st.region[2] < 4 || st.region[3] < 4) {
      st.region = null;
      markBox.hidden = true;
      return;
    }
    st.cropUrl = makeCrop(st.region).dataUrl;
    st.draftText = '';
    renderNoteCard();
  });

  // Note card events
  noteCard.addEventListener('input', e => {
    if (e.target.matches('[data-note-inp]')) st.draftText = e.target.value;
  });
  noteCard.addEventListener('click', e => {
    if (e.target.closest('[data-note-cancel]')) { st.region = null; st.cropUrl = ''; st.draftText = ''; markBox.hidden = true; renderNoteCard(); }
    else if (e.target.closest('[data-note-add]')) addDraftNote();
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
    if (mod && e.shiftKey && e.code === 'KeyM') return; // let global annotate-page toggle handle it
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
      if (st.addrFocus) { blurAddr(true); return; }
      if (st.confirmClose) { st.confirmClose = false; renderBanners(); return; }
      if (st.dialog) { st.dialog = null; renderBanners(); return; }
      if (st.region) { st.region = null; st.cropUrl = ''; st.draftText = ''; markBox.hidden = true; renderNoteCard(); return; }
      if (st.frozen) { freeze(false); return; }
    }
  });

  el._br = {
    load,
    focusAddr,
    toggleFreeze: () => freeze(!st.frozen),
    toggleTray: () => { if (!st.notes.length) return; st.trayOpen = !st.trayOpen; renderTray(); },
    requestClose,
    renderStart,
  };

  renderAll();
  return el;
}
