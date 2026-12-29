// ---------- auto-update & what's new ----------
// Matches crates/chasm-app/src/updates/mod.rs & status_bar.rs update_item().

let updTimer = null;

const UPDATE_ICON_SVG = '<svg class="mi" viewBox="0 0 16 16" width="12" height="12" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6.25"/><path d="M8 11V5.2M5.6 7.4 8 5l2.4 2.4"/></svg>';

function updNotes() {
  return typeof RELEASE_NOTES !== 'undefined'
    ? RELEASE_NOTES
    : { current: '0.1.5', previous: '0.1.4', available: '0.1.6', date: '2026-12-19', items: [] };
}

function renderUpdateStatus() {
  const u = S.update;
  if (!u || !u.state) return '';
  const ver = u.version || updNotes().available;
  const spin = window.ChasmMotion ? window.ChasmMotion.workingGlyph('spinner', 'sm upd-spin-svg', '') : '<span class="upd-spin"></span>';
  if (u.state === 'restarting') {
    return `<span class="upd-item t-accent">${spin}<span>Restarting…</span></span>`;
  }
  if (u.state === 'newer_installed') {
    return `<button class="upd-item t-accent opens" data-updact="openReady" title="Chasm ${esc(ver)} is installed. Click to restart into it">${UPDATE_ICON_SVG}<span>New version ready · Restart</span></button>`;
  }
  if (u.state === 'checking') {
    return `<span class="upd-item t-quiet">${spin}<span>Checking for updates…</span></span>`;
  }
  if (u.state === 'downloading') {
    const pct = Math.max(0, Math.min(100, Math.floor(u.progress || 0)));
    return `<button class="upd-item t-quiet opens" data-updact="openReady" title="Downloading Chasm ${esc(ver)} in the background"><span class="upd-prog"><i style="width:${pct}%"></i></span><span>Downloading ${esc(ver)} · ${pct}%</span></button>`;
  }
  if (u.state === 'ready' || u.state === 'available') {
    const tone = u.seen ? 't-seen' : 't-accent';
    const tip = u.state === 'ready'
      ? `Chasm ${ver} is ready. Click for what's new`
      : `Chasm ${ver} is available. Click for what's new`;
    return `<button class="upd-item ${tone} opens" data-updact="openReady" title="${esc(tip)}">${UPDATE_ICON_SVG}<span>Update ${esc(ver)}</span></button>`;
  }
  return '';
}

function syncUpdateStatusBar() {
  if (typeof renderChrome === 'function') { renderChrome(); return; }
  const status = $('status');
  if (!status) return;
  const html = renderUpdateStatus();
  let slot = status.querySelector('#updStatusSlot');
  if (!html) {
    if (slot) slot.remove();
    return;
  }
  if (!slot) {
    slot = document.createElement('span');
    slot.id = 'updStatusSlot';
    const meters = status.querySelector('.meters');
    if (meters) status.insertBefore(slot, meters);
    else status.appendChild(slot);
  }
  slot.innerHTML = html;
}

function closeUpdateSheet() {
  $('updatedlg').classList.remove('on');
}

function openUpdateSheet(mode = 'available') {
  if (typeof closeMenu === 'function') closeMenu();
  const rn = updNotes();
  const body = $('updateBody');
  if (!body) return;

  if (mode === 'checking') {
    body.innerHTML = `<h2>Checking for updates</h2>`
      + `<div class="upd-check"><span class="upd-spin"></span><span>Checking release feed for chasm v${esc(rn.current)}…</span></div>`
      + `<div class="mfoot"><button class="btn" data-updmodal="close">Close</button></div>`;
  } else if (mode === 'available') {
    body.innerHTML = `<h2>Update ready</h2>`
      + `<div class="upd-head"><span class="upd-ver">v${esc(rn.available)}</span><span class="upd-badge">Ready to install</span><span class="upd-date">${esc(rn.date)}</span></div>`
      + `<ul class="upd-list">${rn.items.map(it => `<li>${esc(it)}</li>`).join('')}</ul>`
      + `<div class="mfoot"><button class="btn" data-updmodal="later">Later</button><button class="btn pri" data-updmodal="restart">Restart to update</button></div>`;
  } else if (mode === 'installed') {
    body.innerHTML = `<h2>Chasm updated</h2>`
      + `<div class="upd-head"><span class="upd-ver">v${esc(rn.current)}</span><span class="upd-badge">Updated from v${esc(rn.previous)}</span><span class="upd-date">${esc(rn.date)}</span></div>`
      + `<ul class="upd-list">${rn.items.map(it => `<li>${esc(it)}</li>`).join('')}</ul>`
      + `<div class="mfoot"><button class="btn" data-updmodal="close">Close</button><button class="btn pri" data-updmodal="whatsNew">What's new</button></div>`;
  } else {
    body.innerHTML = `<h2>What's new in Chasm</h2>`
      + `<div class="upd-head"><span class="upd-ver">v${esc(rn.current)}</span><span class="upd-badge">Updated from v${esc(rn.previous)}</span><span class="upd-date">${esc(rn.date)}</span></div>`
      + `<ul class="upd-list">${rn.items.map(it => `<li>${esc(it)}</li>`).join('')}</ul>`
      + `<div class="mfoot"><button class="btn pri" data-updmodal="close">Close</button></div>`;
  }
  $('updatedlg').classList.add('on');
}

function checkForUpdates() {
  clearInterval(updTimer);
  clearTimeout(updTimer);
  const rn = updNotes();
  S.update = { state: 'checking', progress: 0, version: rn.available };
  syncUpdateStatusBar();
  updTimer = setTimeout(() => {
    S.update = { state: 'downloading', progress: 18, version: rn.available };
    syncUpdateStatusBar();
    updTimer = setInterval(() => {
      if (!S.update || S.update.state !== 'downloading') {
        clearInterval(updTimer);
        updTimer = null;
        return;
      }
      S.update.progress = Math.min(100, (S.update.progress || 0) + 22);
      if (S.update.progress >= 100) {
        clearInterval(updTimer);
        updTimer = null;
        S.update = { state: 'ready', version: rn.available, seen: false };
        syncUpdateStatusBar();
        toast(`Update ${rn.available} is ready`, 'Click the status bar item for what\'s new');
      } else {
        syncUpdateStatusBar();
      }
    }, 260);
  }, 650);
}

document.addEventListener('click', e => {
  const readyBtn = e.target.closest('[data-updact="openReady"]');
  if (readyBtn) return openUpdateSheet('available');

  if (!$('updatedlg').classList.contains('on')) return;
  if (e.target === $('updatedlg')) return closeUpdateSheet();
  const b = e.target.closest('[data-updmodal]');
  if (!b) return;
  const act = b.dataset.updmodal;
  if (act === 'later') {
    if (S.update) { S.update.seen = true; syncUpdateStatusBar(); }
    return closeUpdateSheet();
  }
  if (act === 'close') return closeUpdateSheet();
  if (act === 'whatsNew') return openUpdateSheet('whats-new');
  if (act === 'restart') {
    const rn = updNotes();
    S.update = { state: 'restarting', version: rn.available };
    syncUpdateStatusBar();
    $('updateBody').innerHTML = `<h2>Restarting to update…</h2>`
      + `<div class="upd-check"><span class="upd-spin"></span><span>Installing v${esc(rn.available)} and reattaching live sessions…</span></div>`;
    setTimeout(() => {
      S.update = null;
      syncUpdateStatusBar();
      openUpdateSheet('installed');
      toast(`Updated to ${rn.available}`, 'Live sessions stayed running and reattached.');
    }, 650);
  }
});

document.addEventListener('keydown', e => {
  if (!$('updatedlg').classList.contains('on')) return;
  if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); closeUpdateSheet(); }
}, true);
