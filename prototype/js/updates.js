// ---------- auto-update & what's new ----------
// Renders update / release-notes sheets into #updatedlg / #updateBody, drives a
// simulated check -> download -> ready flow in S.update, and exposes
// renderUpdateStatus() for the status bar.

let updTimer = null;

function updNotes() {
  return typeof RELEASE_NOTES !== 'undefined'
    ? RELEASE_NOTES
    : { current: '0.1.5', previous: '0.1.4', available: '0.1.6', date: '2026-12-19', items: [] };
}

function renderUpdateStatus() {
  const u = S.update;
  if (!u || !u.state) return '';
  if (u.state === 'checking') {
    return `<span class="upd-status"><span class="upd-spin"></span><span>Checking…</span></span>`;
  }
  if (u.state === 'downloading') {
    const pct = Math.max(0, Math.min(100, Math.round(u.progress || 0)));
    return `<span class="upd-status" title="Downloading update (${pct}%)"><span class="upd-prog"><i style="width:${pct}%"></i></span><span>${pct}%</span></span>`;
  }
  if (u.state === 'ready') {
    return `<span class="upd-status ready"><button data-updact="openReady" title="Restart to apply update">Update ready</button></span>`;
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
  closeMenu();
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
        S.update = { state: 'ready', version: rn.available };
        syncUpdateStatusBar();
        toast(`Update ready (v${rn.available})`, 'Click "Update ready" in the status bar to restart.');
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
  if (act === 'close' || act === 'later') return closeUpdateSheet();
  if (act === 'whatsNew') return openUpdateSheet('whats-new');
  if (act === 'restart') {
    const rn = updNotes();
    S.update = null;
    syncUpdateStatusBar();
    $('updateBody').innerHTML = `<h2>Restarting to update…</h2>`
      + `<div class="upd-check"><span class="upd-spin"></span><span>Installing v${esc(rn.available)} and reattaching live sessions…</span></div>`;
    setTimeout(() => {
      openUpdateSheet('installed');
      toast(`Updated to v${rn.available}`, 'Live sessions stayed running and reattached.');
    }, 650);
  }
});

document.addEventListener('keydown', e => {
  if (!$('updatedlg').classList.contains('on')) return;
  if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); closeUpdateSheet(); }
}, true);
