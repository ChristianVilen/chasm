// Files supplied by the browser stand in for the desktop's local filesystem.
const mediaFiles = new Map();
const videoPath = /\.(mp4|mov|m4v|webm|mkv|avi)$/i;
const imagePath = /\.(png|jpe?g|gif|webp|avif|bmp|tiff?|svg)$/i;

function mediaChips(files, draft = false) {
  if (!files?.length) return '';
  return '<span class="media-row">' + files.map(({name, url, type, size}, i) => {
    const video = (type || '').startsWith('video/') || videoPath.test(name);
    const src = esc(url || ''), label = esc(name);
    const thumb = video ? (src ? `<video muted preload="metadata" src="${src}"></video>` : '▶')
      : `<img src="${src}" alt="${label}">`;
    const action = `data-${video ? 'video' : 'picture'}="${src}" title="${label}"`;
    if (draft) return `<span class="pchip"><button ${action}>${thumb}</button>${label}${video ? '<span class="s duration"></span>' : ''}<button data-remove-media="${i}" title="Remove">${mi(MI.x,10)}</button></span>`;
    if (!video) return `<button class="media-thumb" ${action}>${thumb}</button>`;
    const bytes = size ? ` · ${size >= 1048576 ? (size / 1048576).toFixed(1) + ' MB' : Math.ceil(size / 1024) + ' KB'}` : '';
    return `<button class="media-video" ${action}><span>${thumb}<b>▶</b><small class="duration"></small></span>${label}${bytes}</button>`;
  }).join('') + '</span>';
}

const mediaBytes = n => n >= 1048576 ? (n / 1048576).toFixed(1) + ' MB' : Math.ceil(n / 1024) + ' KB';
const mediaClock = s => s < 1 ? s.toFixed(2) + 's' : Math.floor(s / 60) + ':' + String(Math.floor(s % 60)).padStart(2, '0');
const isMediaFile = f => /^image\//.test(f.type || '') || imagePath.test(f.name || '');
const isVideoFile = f => /^video\//.test(f.type || '') || videoPath.test(f.name || '');

function draftChipOrder(files, paste) {
  const order = [];
  (files || []).forEach((f, i) => order.push({ kind: 'file', i, tile: true }));
  if (paste) order.push({ kind: 'paste', i: 'paste', tile: true });
  return order;
}

// The composer's attachments as 150x100 tiles: images, videos, non-media files (file_tile),
// importing waiting tiles, and pasted text tiles with optional "Goes as a file" / terminal-origin footers.
function draftTiles(files, paste) {
  const remove = attr => `<button class="mtile-x" ${attr} title="Remove">${mi(MI.x, 10)}</button>`;
  const tiles = [];
  const waiting = (S.importing || []);
  (files || []).forEach((f, i) => {
    const { name, url, size, marks, _fresh } = f;
    const video = isVideoFile(f), image = isMediaFile(f);
    const picked = S.pickedAttach === i ? ' picked' : '';
    const freshCls = _fresh ? ' mtile-filled' : '';
    const src = esc(url || ''), label = esc(name);
    if (!video && !image) {
      tiles.push(`<span class="mtile mtile-file${picked}${freshCls}" data-local-file="${esc(f.path || name)}" data-attach-idx="${i}" title="${label}"><span class="mtile-file-ico">${mi(MI.file, 22)}</span><span class="mtile-foot"><span class="mtile-what">${label}</span><span class="s">${size ? mediaBytes(size) : ''}</span></span>${remove(`data-remove-media="${i}"`)}</span>`);
      return;
    }
    const markCount = (marks || []).length;
    const markBtn = image ? `<button class="mtile-x mtile-markup${markCount ? ' marked' : ''}" data-markup-idx="${i}" title="${markCount ? `Marked up · ${markCount} mark${markCount === 1 ? '' : 's'}` : 'Mark up image'}">${mi(MI.pencil, 10)}</button>` : '';
    const body = video
      ? (src ? `<video muted preload="metadata" src="${src}"></video>` : '') + '<b class="mtile-play">▶</b>'
      : `<img src="${src}" alt="${label}">${markCount ? renderMarksSvg(marks, 'mtile-marks') : ''}`;
    const clickAttr = image ? `data-markup-open="${i}"` : `data-video="${src}"`;
    tiles.push(`<span class="mtile${picked}${freshCls}" ${clickAttr} data-attach-idx="${i}" title="${label}">${body}
      <span class="mtile-foot"><span class="mtile-what">${markCount ? `${markCount} mark${markCount === 1 ? '' : 's'}` : ''}</span><span class="s">${size ? mediaBytes(size) : ''}</span></span>${markBtn}${remove(`data-remove-media="${i}"`)}</span>`);
  });
  waiting.forEach((w, k) => {
    tiles.push(`<span class="mtile mtile-waiting" title="Importing ${esc(w.name || 'file')}…"><span class="mtile-wait-spin"><span class="st running"></span></span><button class="mtile-x" data-cancel-import="${k}" title="Remove">${mi(MI.x, 10)}</button></span>`);
  });
  if (paste) {
    const picked = S.pickedAttach === 'paste' ? ' picked' : '';
    const lines = (paste.text || '').split('\n').slice(0, 7).map(l => esc(l.slice(0, 80))).join('\n');
    const extras = [];
    if (paste.asFile) extras.push('<span class="mtile-sub">Goes as a file</span>');
    if (paste.terminal) extras.push(`<span class="mtile-sub">From ${esc(paste.terminal)}</span>`);
    const footCls = extras.length === 2 ? ' mtile-foot-3' : extras.length === 1 ? ' mtile-foot-2' : '';
    tiles.push(`<span class="mtile mtile-text${picked}" data-act="pasteopen" data-attach-idx="paste" title="View pasted text"><pre>${lines}</pre>
      <span class="mtile-foot${footCls}"><span class="mtile-foot-row">${mi(MI.paste, 11)}<span class="mtile-what">${paste.lines.toLocaleString('en')} ${paste.lines === 1 ? 'line' : 'lines'}</span><span class="s">${paste.kb} KB</span></span>${extras.join('')}</span><button class="mtile-x mtile-edit" data-act="pastetext" title="Insert as text">${mi(MI.pencil, 10)}</button>${remove('data-act="unpaste"')}</span>`);
  }
  return tiles.join('');
}

function openAttachPicker() {
  const picker = $('attachFile');
  if (picker) { picker.value = ''; picker.click(); }
}
$('attachFile')?.addEventListener('change', e => {
  if (e.target.files?.length) importMedia(e.target.files);
});

function removeAttachmentWithUndo(idx) {
  const s = current(); if (!s) return;
  if (idx === 'paste') {
    const old = S.paste; if (!old) return;
    S.paste = null; S.pickedAttach = null;
    renderComposer();
    if (typeof offerUndo === 'function') offerUndo('Removed pasted text', () => { S.paste = old; renderComposer(); });
    return;
  }
  const files = S.attachments || [];
  if (idx < 0 || idx >= files.length) return;
  const [removed] = files.splice(idx, 1);
  S.pickedAttach = null;
  renderComposer();
  if (typeof offerUndo === 'function') offerUndo(`Removed ${removed.name}`, () => { (S.attachments ||= []).splice(idx, 0, removed); renderComposer(); });
}

// Backspace at caret 0 picks the last attachment chip; second Backspace/Delete removes with undo;
// ←/→ steps between chips; Esc clears; Enter opens markup on an image chip.
function attachChipKey(e) {
  const input = $('input');
  if (!input || document.activeElement !== input || input.disabled || input.readOnly) return false;
  const order = draftChipOrder(S.attachments, S.paste);
  if (!order.length) { S.pickedAttach = null; return false; }
  const atStart = input.selectionStart === 0 && input.selectionEnd === 0;
  if (S.pickedAttach === null || S.pickedAttach === undefined) {
    if (e.key === 'Backspace' && !e.metaKey && !e.ctrlKey && !e.altKey && atStart) {
      e.preventDefault();
      S.pickedAttach = order.at(-1).i;
      renderComposer();
      return true;
    }
    return false;
  }
  const pos = order.findIndex(x => x.i === S.pickedAttach);
  if (pos < 0) { S.pickedAttach = null; renderComposer(); return false; }
  if (e.key === 'Escape') {
    e.preventDefault(); e.stopPropagation();
    S.pickedAttach = null; renderComposer(); return true;
  }
  if (e.key === 'ArrowLeft' || e.key === 'ArrowRight') {
    e.preventDefault();
    const next = pos + (e.key === 'ArrowLeft' ? -1 : 1);
    S.pickedAttach = next >= order.length ? null : order[Math.max(0, next)].i;
    renderComposer(); return true;
  }
  if (e.key === 'Backspace' || e.key === 'Delete') {
    e.preventDefault();
    removeAttachmentWithUndo(S.pickedAttach);
    return true;
  }
  if (e.key === 'Enter' && !e.shiftKey && !e.metaKey && !e.ctrlKey) {
    const picked = order[pos];
    if (picked.kind === 'file' && isMediaFile(S.attachments[picked.i])) {
      e.preventDefault(); e.stopPropagation();
      openMarkup(picked.i);
      return true;
    }
    if (picked.kind === 'paste') {
      e.preventDefault(); e.stopPropagation();
      viewPaste();
      return true;
    }
  }
  // Any other typing clears the selection
  if (e.key.length === 1 && !e.metaKey && !e.ctrlKey && !e.altKey) {
    S.pickedAttach = null; renderComposer();
  }
  return false;
}
$('input')?.addEventListener('keydown', e => {
  if (attachChipKey(e)) e.stopImmediatePropagation();
}, true);
$('input')?.addEventListener('input', () => {
});

// Puts the pasted text into the message where the caret is, as if it had been typed.
function pasteAsText() {
  const input = $('input'), text = S.paste?.text;
  if (!text) return;
  S.paste = null; S.pickedAttach = null;
  input.focus();
  input.setRangeText(text, input.selectionStart, input.selectionEnd, 'end');
  input.dispatchEvent(new Event('input', {bubbles:true}));
  renderComposer();
}

// The whole pasted text in a dialog over the app, to read, copy or put into the message.
function viewPaste() {
  const paste = S.paste;
  if (!paste?.text) return;
  const d = mediaDialog(`<section><header>${mi(MI.paste,12)}<code>Pasted text · ${paste.lines.toLocaleString('en')} lines · ${paste.kb} KB</code>
    <button class="media-word">Insert as text</button>
    <button title="Copy">${mi(MI.copy,12)}</button>
    <button data-dismiss title="Close (esc)">${mi(MI.x,11)}</button></header>
    <pre tabindex="0" class="media-lines"></pre></section>`, 'media-output');
  const pre = d.querySelector('.media-lines'), [insert, copy] = d.querySelectorAll('button');
  pre.innerHTML = paste.text.split('\n').map(l => `<span>${esc(l)}</span>`).join('\n');
  insert.onclick = () => { d.close(); pasteAsText(); };
  copy.onclick = () => navigator.clipboard.writeText(paste.text).then(
    () => { if (typeof flashCopyBtn === 'function') flashCopyBtn(copy); else toast('Copied',''); },
    () => toast('Clipboard unavailable','')
  );
  pre.focus();
}
document.addEventListener('load', e => {
  const what = e.target.matches?.('.mtile img') && e.target.parentNode.querySelector('.mtile-what');
  if (what && !what.textContent) what.textContent = `${e.target.naturalWidth}×${e.target.naturalHeight}`;
}, true);

document.addEventListener('loadedmetadata', e => {
  const what = e.target.matches('.mtile video') && e.target.parentNode.querySelector('.mtile-what');
  if (what && Number.isFinite(e.target.duration)) what.textContent = mediaClock(e.target.duration);
  const v = e.target, label = v.closest('.media-row') && v.parentNode.parentNode.querySelector('.duration');
  if (!label || !Number.isFinite(v.duration)) return;
  const s = v.duration;
  label.textContent = s < 1 ? s.toFixed(2) + 's' : Math.floor(s / 60) + ':' + String(Math.floor(s % 60)).padStart(2, '0');
}, true);

function formatAtPath(raw) {
  return /\s/.test(raw) ? `@"${raw}"` : `@${raw}`;
}
function importMedia(files) {
  const input = $('input'), list = [...files];
  if (!list.length) return;
  S.importing ||= [];
  const entries = list.map(f => {
    mediaFiles.set(f.name, f);
    if (f.path) mediaFiles.set(f.path, f);
    const token = { name: f.name, startedAt: Date.now() };
    S.importing.push(token);
    return { f, token };
  });
  input.focus();
  renderComposer();
  setTimeout(() => {
    entries.forEach(({ f, token }) => {
      const idx = (S.importing || []).indexOf(token);
      if (idx < 0) return; // cancelled
      S.importing.splice(idx, 1);
      const isMedia = /^(image|video)\//.test(f.type) || videoPath.test(f.name) || imagePath.test(f.name);
      (S.attachments ||= []).push({
        name: f.name,
        path: f.path || f.name,
        url: isMedia ? mediaURL(f) : '',
        type: f.type || '',
        size: f.size,
        marks: [],
        _fresh: true,
      });
    });
    input.dispatchEvent(new Event('input', { bubbles: true }));
    renderComposer();
  }, 160);
}
const mediaPane = $('chatPane');
for (const kind of ['dragover','dragleave','drop']) mediaPane.addEventListener(kind, e => {
  if (!e.dataTransfer.types.includes('Files')) return;
  e.preventDefault();
  const input = $('input');
  if (input.disabled || input.readOnly || !input.getClientRects().length) return;
  $('cbox').classList.toggle('media-drop', kind === 'dragover');
  if (kind === 'drop') importMedia(e.dataTransfer.files);
});
// Blurring the editor redraws the chips before the click can land.
$('cattach').addEventListener('mousedown', e => e.preventDefault());
$('input').addEventListener('paste', e => {
  if (plainPaste || e.target.disabled || e.target.readOnly) return;
  const files = e.clipboardData.files;
  if (files.length) {
    e.preventDefault(); e.stopImmediatePropagation();
    return importMedia(files);
  }
  const paths = e.clipboardData.getData('text').trim().split(/\r?\n/).map(p => p.replace(/^(['"])(.*)\1$/, '$2').replace(/\\(.)/g, '$1'));
  if (!paths.every(p => /^(~?\/)/.test(p) && videoPath.test(p))) return;
  e.preventDefault(); e.stopImmediatePropagation();
  for (const path of paths) {
    const name = path.split('/').pop(), f = mediaFiles.get(name);
    (S.attachments ||= []).push({name, path, type:'video/', url:f && mediaURL(f), size:f?.size});
  }
  renderComposer();
}, true);

// A modal owns the keyboard even when a session has global shortcuts.
function mediaDialog(content, kind) {
  const d = document.createElement('dialog');
  d.className = 'media-dialog ' + kind;
  d.innerHTML = content;
  document.body.append(d);
  const keys = e => {
    e.stopPropagation();
    if (d.handleKey?.(e)) e.preventDefault();
    else if (e.key === 'Escape') { e.preventDefault(); d.close(); }
  };
  window.addEventListener('keydown', keys, true);
  d.onclick = e => { if (e.target === d || e.target.closest('[data-dismiss]')) d.close(); };
  d.onclose = () => { window.removeEventListener('keydown', keys, true); d.remove(); };
  d.showModal();
  return d;
}

function renderMarksSvg(marks, cls = '', selectedIdx = -1) {
  if (!marks || !marks.length) return '';
  const body = marks.map((mk, idx) => {
    const col = esc(mk.color || '#ef4444');
    const sel = idx === selectedIdx ? ' class="mk-sel"' : '';
    if (mk.type === 'arrow') {
      const dx = mk.x2 - mk.x1, dy = mk.y2 - mk.y1, len = Math.hypot(dx, dy) || 1;
      const ux = dx / len, uy = dy / len, hs = 3.2;
      const lx = mk.x2 - ux * hs - uy * hs * 0.55, ly = mk.y2 - uy * hs + ux * hs * 0.55;
      const rx = mk.x2 - ux * hs + uy * hs * 0.55, ry = mk.y2 - uy * hs - ux * hs * 0.55;
      return `<g data-mk="${idx}"${sel}><line x1="${mk.x1}" y1="${mk.y1}" x2="${mk.x2}" y2="${mk.y2}" stroke="${col}" stroke-width="0.9" stroke-linecap="round"/><polygon points="${mk.x2},${mk.y2} ${lx},${ly} ${rx},${ry}" fill="${col}"/></g>`;
    }
    if (mk.type === 'box') {
      const x = Math.min(mk.x1, mk.x2), y = Math.min(mk.y1, mk.y2), w = Math.abs(mk.x2 - mk.x1), h = Math.abs(mk.y2 - mk.y1);
      return `<rect data-mk="${idx}"${sel} x="${x}" y="${y}" width="${w}" height="${h}" fill="none" stroke="${col}" stroke-width="0.9" rx="0.8"/>`;
    }
    if (mk.type === 'highlight') {
      const x = Math.min(mk.x1, mk.x2), y = Math.min(mk.y1, mk.y2), w = Math.abs(mk.x2 - mk.x1), h = Math.abs(mk.y2 - mk.y1);
      return `<rect data-mk="${idx}"${sel} x="${x}" y="${y}" width="${w}" height="${h}" fill="#f2b155" fill-opacity="0.34" stroke="none" rx="0.8"/>`;
    }
    if (mk.type === 'callout') {
      const label = esc(mk.text || String(idx + 1));
      return `<g data-mk="${idx}"${sel}><circle cx="${mk.x1}" cy="${mk.y1}" r="2.6" fill="${col}"/><text x="${mk.x1}" y="${mk.y1 + 0.9}" text-anchor="middle" font-size="2.8" font-weight="700" fill="#fff">${label.slice(0, 2)}</text>${mk.text && mk.text.length > 2 ? `<rect x="${mk.x1 + 3.2}" y="${mk.y1 - 2.3}" width="${Math.min(40, mk.text.length * 1.55 + 2.4)}" height="4.6" rx="1" fill="#0f1013cc"/><text x="${mk.x1 + 4.4}" y="${mk.y1 + 0.85}" font-size="2.6" fill="#fff">${label}</text>` : ''}</g>`;
    }
    if (mk.type === 'ink' && mk.pts?.length) {
      const d = mk.pts.map((p, k) => `${k ? 'L' : 'M'}${p[0].toFixed(2)},${p[1].toFixed(2)}`).join(' ');
      return `<path data-mk="${idx}"${sel} d="${d}" fill="none" stroke="${col}" stroke-width="0.9" stroke-linecap="round" stroke-linejoin="round"/>`;
    }
    return '';
  }).join('');
  return `<svg class="${cls}" viewBox="0 0 100 100" preserveAspectRatio="none">${body}</svg>`;
}

function openMarkup(idx) {
  const s = current(); if (!s) return;
  const file = (S.attachments || [])[idx];
  if (!file || !isMediaFile(file)) return;
  const COLORS = [['#ef4444', 'Red'], ['#f2b155', 'Amber'], ['#22c55e', 'Green'], ['#3b82f6', 'Blue'], ['#ffffff', 'White']];
  let tool = 'arrow', colorIdx = 0, color = COLORS[0][0];
  let marks = JSON.parse(JSON.stringify(file.marks || []));
  let past = [], future = [], active = null, dragIdx = -1, dragStart = null, selectedIdx = -1;
  const tools = [
    ['move', 'Move', 'V'],
    ['arrow', 'Arrow', 'A'],
    ['box', 'Box', 'R'],
    ['highlight', 'Highlight', 'H'],
    ['callout', 'Callout', 'T'],
  ];
  const d = mediaDialog(`<div class="mk-shell">
    <div class="mk-bar">
      <div class="mk-tools">${tools.map(([id, label, k]) => `<button class="mk-t${id === tool ? ' on' : ''}" data-mktool="${id}" title="${label} (${k})">${label}<kbd>${k}</kbd></button>`).join('')}</div>
      <span class="mk-sep"></span>
      <button class="mk-t" data-mkact="color" title="Cycle ink color (C)"><span class="mk-swatch" style="background:${color}"></span>Color<kbd>C</kbd></button>
      <span class="mk-sep"></span>
      <button class="mk-t" data-mkact="undo" title="Undo (⌘Z)">Undo<kbd>⌘Z</kbd></button>
      <button class="mk-t" data-mkact="redo" title="Redo (⇧⌘Z)">Redo<kbd>⇧⌘Z</kbd></button>
      <span class="sp"></span>
      <button class="btn quiet" data-dismiss>Cancel<kbd>esc</kbd></button>
      <button class="btn pri" data-mkact="done">Done<kbd>⌘↵</kbd></button>
    </div>
    <div class="mk-stage">
      <div class="mk-canvas">
        <img src="${esc(file.url || '')}" alt="${esc(file.name)}" draggable="false">
        <svg class="mk-svg" viewBox="0 0 100 100" preserveAspectRatio="none"></svg>
      </div>
    </div>
  </div>`, 'media-markup');
  const canvas = d.querySelector('.mk-canvas');
  const svg = d.querySelector('.mk-svg');
  const swatch = d.querySelector('.mk-swatch');
  const undoBtn = d.querySelector('[data-mkact="undo"]');
  const redoBtn = d.querySelector('[data-mkact="redo"]');
  const pushUndo = () => { past.push(JSON.parse(JSON.stringify(marks))); future = []; syncHistory(); };
  const syncHistory = () => { undoBtn.disabled = !past.length; redoBtn.disabled = !future.length; };
  const cycleColor = () => {
    colorIdx = (colorIdx + 1) % COLORS.length;
    color = COLORS[colorIdx][0];
    if (swatch) swatch.style.background = color;
    if (selectedIdx >= 0 && marks[selectedIdx]) {
      pushUndo();
      marks[selectedIdx].color = color;
      redraw();
    }
  };
  const setTool = t => {
    tool = t;
    svg.style.cursor = t === 'move' ? 'grab' : 'crosshair';
    d.querySelectorAll('[data-mktool]').forEach(b => b.classList.toggle('on', b.dataset.mktool === t));
  };
  const redraw = () => {
    const all = active ? [...marks, active] : marks;
    const tmp = document.createElement('div');
    tmp.innerHTML = renderMarksSvg(all, 'mk-svg', active ? -1 : selectedIdx);
    svg.innerHTML = tmp.firstElementChild?.innerHTML || '';
  };
  const pt = e => {
    const r = svg.getBoundingClientRect();
    return {
      x: Math.max(0, Math.min(100, ((e.clientX - r.left) / Math.max(1, r.width)) * 100)),
      y: Math.max(0, Math.min(100, ((e.clientY - r.top) / Math.max(1, r.height)) * 100)),
    };
  };
  const hitMark = e => {
    const hit = e.target.closest?.('[data-mk]');
    return hit ? +hit.dataset.mk : -1;
  };
  let calloutEditor = null;
  const closeCalloutEditor = commit => {
    if (!calloutEditor) return;
    const { inp, p } = calloutEditor;
    const val = inp.value.trim();
    calloutEditor = null;
    inp.remove();
    if (commit) {
      pushUndo();
      marks.push({ type: 'callout', x1: p.x, y1: p.y, text: val, color });
      selectedIdx = marks.length - 1;
      redraw();
    }
  };
  svg.onpointerdown = e => {
    if (e.button !== 0) return;
    closeCalloutEditor(true);
    const p = pt(e);
    if (tool === 'move') {
      const hi = hitMark(e);
      selectedIdx = hi;
      redraw();
      if (hi < 0) return;
      pushUndo();
      dragIdx = hi; dragStart = p;
      svg.setPointerCapture(e.pointerId);
      svg.style.cursor = 'grabbing';
      return;
    }
    if (tool === 'callout') {
      const inp = document.createElement('input');
      inp.type = 'text';
      inp.className = 'mk-callout-in';
      inp.placeholder = 'Callout label…';
      inp.style.left = Math.min(82, Math.max(2, p.x)) + '%';
      inp.style.top = Math.min(90, Math.max(2, p.y)) + '%';
      canvas.appendChild(inp);
      calloutEditor = { inp, p };
      inp.focus();
      inp.onkeydown = ev => {
        ev.stopPropagation();
        if (ev.key === 'Enter') { ev.preventDefault(); closeCalloutEditor(true); }
        else if (ev.key === 'Escape') { ev.preventDefault(); closeCalloutEditor(false); }
      };
      return;
    }
    svg.setPointerCapture(e.pointerId);
    active = { type: tool, x1: p.x, y1: p.y, x2: p.x, y2: p.y, color };
    redraw();
  };
  svg.onpointermove = e => {
    const p = pt(e);
    if (dragIdx >= 0 && dragStart) {
      const dx = p.x - dragStart.x, dy = p.y - dragStart.y;
      const mk = marks[dragIdx];
      if (mk.type === 'ink') mk.pts = mk.pts.map(([x, y]) => [x + dx, y + dy]);
      else { mk.x1 += dx; mk.y1 += dy; if (mk.x2 !== undefined) { mk.x2 += dx; mk.y2 += dy; } }
      dragStart = p;
      redraw();
      return;
    }
    if (!active) return;
    active.x2 = p.x; active.y2 = p.y;
    redraw();
  };
  svg.onpointerup = () => {
    if (dragIdx >= 0) { dragIdx = -1; dragStart = null; svg.style.cursor = 'grab'; return; }
    if (!active) return;
    const valid = Math.hypot((active.x2 || 0) - active.x1, (active.y2 || 0) - active.y1) > 1.2;
    if (valid) { pushUndo(); marks.push(active); selectedIdx = marks.length - 1; }
    active = null;
    redraw();
  };
  const doUndo = () => { if (!past.length) return; future.push(JSON.parse(JSON.stringify(marks))); marks = past.pop(); selectedIdx = Math.min(selectedIdx, marks.length - 1); redraw(); syncHistory(); };
  const doRedo = () => { if (!future.length) return; past.push(JSON.parse(JSON.stringify(marks))); marks = future.pop(); selectedIdx = Math.min(selectedIdx, marks.length - 1); redraw(); syncHistory(); };
  const doDone = () => { closeCalloutEditor(true); file.marks = marks; d.close(); renderComposer(); $('input')?.focus(); };
  d.addEventListener('click', e => {
    const tb = e.target.closest('[data-mktool]');
    if (tb) return setTool(tb.dataset.mktool);
    const act = e.target.closest('[data-mkact]')?.dataset.mkact;
    if (act === 'color') cycleColor();
    else if (act === 'undo') doUndo();
    else if (act === 'redo') doRedo();
    else if (act === 'done') doDone();
  });
  d.handleKey = e => {
    if (calloutEditor) return false;
    const k = e.key.toLowerCase();
    if ((e.metaKey || e.ctrlKey) && k === 'enter') { doDone(); return true; }
    if ((e.metaKey || e.ctrlKey) && k === 'z') { e.shiftKey ? doRedo() : doUndo(); return true; }
    if ((e.key === 'Delete' || e.key === 'Backspace') && selectedIdx >= 0 && marks[selectedIdx]) {
      pushUndo();
      marks.splice(selectedIdx, 1);
      selectedIdx = -1;
      redraw();
      return true;
    }
    if (['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight'].includes(e.key) && selectedIdx >= 0 && marks[selectedIdx]) {
      const step = e.shiftKey ? 5 : 1;
      const dx = e.key === 'ArrowLeft' ? -step : e.key === 'ArrowRight' ? step : 0;
      const dy = e.key === 'ArrowUp' ? -step : e.key === 'ArrowDown' ? step : 0;
      const mk = marks[selectedIdx];
      pushUndo();
      if (mk.type === 'ink') mk.pts = mk.pts.map(([x, y]) => [x + dx, y + dy]);
      else { mk.x1 += dx; mk.y1 += dy; if (mk.x2 !== undefined) { mk.x2 += dx; mk.y2 += dy; } }
      redraw();
      return true;
    }
    if (!e.metaKey && !e.ctrlKey && !e.altKey) {
      if (k === 'c') { cycleColor(); return true; }
      const map = { v: 'move', a: 'arrow', r: 'box', h: 'highlight', t: 'callout' };
      if (map[k]) { setTool(map[k]); return true; }
    }
    return false;
  };
  setTool(tool);
  syncHistory();
  redraw();
}

function viewPicture(target) {
  const gallery = [...(target.closest('.conv, .media-row') || target.parentElement).querySelectorAll('[data-picture]')];
  let at = gallery.indexOf(target), x = 0, y = 0, zoom = 0, drag;
  if (at < 0) { gallery.push(target); at = 0; }
  const pager = gallery.length > 1 ? '<button title="Previous image (←)">‹</button><span></span><button title="Next image (→)">›</button>' : '';
  const d = mediaDialog(`<img draggable="false"><button class="media-close" data-dismiss title="Close (esc)">${mi(MI.x,12)}</button>
    <div class="media-tools"><div>${pager}</div><span class="media-caption"></span>
      <button class="media-word" data-lb="copy" title="Copy image (⌘C)">${mi(MI.copy,12)}Copy</button>
      <button class="media-word" data-lb="reveal" title="Reveal in Finder">Reveal</button>
      <button class="media-word" data-lb="markup" title="Mark up a copy in the composer">${mi(MI.pencil,12)}Mark up</button>
      <span class="lb-sep"></span>
      <button data-lb="minus" title="Zoom out (-)">−</button><output></output><button data-lb="plus" title="Zoom in (+)">+</button><button data-lb="reset"></button></div>`, 'media-lightbox');
  const img = d.querySelector('img'), bar = d.querySelector('.media-tools');
  const minus = bar.querySelector('[data-lb="minus"]');
  const plus = bar.querySelector('[data-lb="plus"]');
  const reset = bar.querySelector('[data-lb="reset"]');
  const copyBtn = bar.querySelector('[data-lb="copy"]');
  const revealBtn = bar.querySelector('[data-lb="reveal"]');
  const markupBtn = bar.querySelector('[data-lb="markup"]');
  const steps = [.1,.25,.33,.5,.67,1,1.5,2,3,4,6,8];
  const w = () => img.naturalWidth / devicePixelRatio, h = () => img.naturalHeight / devicePixelRatio;
  const fit = () => Math.min(1, (innerWidth-48)/w(), (innerHeight-112)/h());
  function draw() {
    if (!img.naturalWidth) return;
    if (zoom <= fit()*1.001) zoom = 0;
    const z = zoom || fit(), clamp = (v, reach) => Math.sign(v)*Math.min(Math.abs(v), Math.max(0,reach/2));
    x = clamp(x,w()*z-innerWidth+48); y = clamp(y,h()*z-innerHeight+112);
    img.style.width = w()*z+'px';
    img.style.transform = `translate(${x}px,${y}px)`;
    img.style.cursor = zoom ? 'zoom-out' : 'zoom-in';
    bar.querySelector('output').textContent = Math.round(z*100)+'%';
    reset.textContent = zoom ? 'Fit' : '1:1';
    reset.title = zoom ? 'Fit to window (0)' : 'Actual size (1)';
    minus.disabled = !zoom; plus.disabled = zoom >= 8; reset.disabled = !zoom && z === 1;
  }
  function show(i) {
    if (!gallery[i]) return;
    at = i;
    const item = gallery[i];
    img.src = item.dataset.picture;
    bar.querySelector('.media-caption').textContent = item.title;
    if (pager) {
      const row = bar.firstElementChild;
      row.firstElementChild.disabled = !at;
      row.lastElementChild.disabled = at === gallery.length-1;
      row.querySelector('span').textContent = `${at+1} / ${gallery.length}`;
      row.firstElementChild.onclick = () => show(at-1);
      row.lastElementChild.onclick = () => show(at+1);
    }
  }
  function scale(level, e) {
    const z = Math.min(8, Math.max(level, fit())), factor = z/(zoom || fit());
    x = x*factor + (e ? e.clientX-innerWidth/2 : 0)*(1-factor);
    y = y*factor + (e ? e.clientY-innerHeight/2 : 0)*(1-factor);
    zoom = z; draw();
  }
  function copyImage() {
    navigator.clipboard?.writeText(gallery[at]?.dataset.picture || '').catch(() => {});
    if (typeof flashCopyBtn === 'function') flashCopyBtn(copyBtn);
    else toast('Copied image', gallery[at]?.title || '');
  }
  function markupCopy() {
    const item = gallery[at]; if (!item) return;
    const name = (item.title || 'image.png').split('/').pop();
    const copy = { name, path: item.title || name, url: item.dataset.picture, type: 'image/png', size: 0, marks: [] };
    (S.attachments ||= []).push(copy);
    const idx = S.attachments.length - 1;
    d.close();
    renderComposer();
    openMarkup(idx);
  }
  copyBtn.onclick = copyImage;
  revealBtn.onclick = () => toast('Revealed in Finder', gallery[at]?.title || '');
  markupBtn.onclick = markupCopy;
  img.onload = draw;
  img.onerror = () => { d.close(); toast('Image unavailable', gallery[at].title); };
  window.addEventListener('resize',draw);
  d.addEventListener('close', () => window.removeEventListener('resize', draw));
  minus.onclick = () => scale(steps.findLast(v => v < zoom) || 0);
  plus.onclick = () => scale(steps.find(v => v > (zoom || fit())) || 8);
  reset.onclick = () => scale(zoom ? 0 : 1);
  img.onpointerdown = e => { img.setPointerCapture(e.pointerId); drag = {x,y,a:e.clientX,b:e.clientY}; };
  img.onpointermove = e => {
    if (!drag) return;
    const dx = e.clientX-drag.a, dy = e.clientY-drag.b;
    if (Math.hypot(dx,dy)>3) drag.moved = true;
    if (drag.moved) { x = drag.x+dx; y = drag.y+dy; draw(); }
  };
  img.onpointerup = e => { if (drag && !drag.moved) scale(zoom ? 0 : fit()<1 ? 1 : 2,e); drag = null; };
  img.onpointercancel = () => { drag = null; };
  d.onwheel = e => {
    e.preventDefault();
    if (e.ctrlKey || e.metaKey || e.deltaMode || Math.abs(e.deltaY) === 100)
      scale((zoom || fit())*Math.exp(-e.deltaY*(e.deltaMode ? .2 : .01)),e);
    else { x -= e.deltaX; y -= e.deltaY; draw(); }
  };
  d.handleKey = e => {
    if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'c') { copyImage(); return true; }
    switch (e.key) {
      case '0': case '1': scale(+e.key); break;
      case '+': case '=': plus.click(); break;
      case '-': minus.click(); break;
      case 'ArrowLeft': case 'ArrowRight': {
        const dir = e.key === 'ArrowLeft' ? -1 : 1;
        if (e.shiftKey) { x -= 96*dir; draw(); } else show(at+dir);
        break;
      }
      case 'ArrowUp': case 'ArrowDown': y += e.key === 'ArrowUp' ? 96 : -96; draw(); break;
      default: return false;
    }
    return true;
  };
  show(at);
}

function mediaPaste(paste) {
  if (!paste) return '';
  const label = `${mi(MI.paste,12)}Pasted text<span class="s">${paste.lines.toLocaleString('en')} lines · ${paste.kb} KB</span>`;
  if (!paste.text) return `<span class="pchip">${label}</span>`;
  return `<details class="media-paste"><summary class="pchip">${label}</summary><button title="Copy pasted text">${mi(MI.copy,12)}</button><pre>${esc(paste.text)}</pre></details>`;
}

function mediaURL(f) {
  return f.mediaURL ||= URL.createObjectURL(f);
}

function viewOutput(button) {
  const head = button.closest('.tool').querySelector('.thead');
  const text = button.dataset.output, command = head.querySelector('code').textContent;
  const d = mediaDialog(`<section><header>${head.innerHTML}
    <button title="Copy output">${mi(MI.copy,12)}</button>
    <button title="Find in the output">${mi(MI.search,12)}</button>
    <button data-dismiss title="Close">${mi(MI.x,11)}</button></header>
    <div class="media-command"><pre>${esc(command)}</pre><button title="Copy command">${mi(MI.copy,12)}</button></div>
    <div class="media-find" hidden><input placeholder="Find in output"><output></output><button>↑</button><button>↓</button><button>×</button></div>
    <pre tabindex="0" class="media-lines"></pre></section>`, 'media-output');
  const pre = d.querySelector('.media-lines'), find = d.querySelector('.media-find'), input = find.querySelector('input');
  const [copy, search, , copyCommand, prev, next, hide] = d.querySelectorAll('button');
  async function copyText(value, btn) {
    try { await navigator.clipboard.writeText(value); if (typeof flashCopyBtn === 'function' && btn) flashCopyBtn(btn); else toast('Copied',''); }
    catch { toast('Clipboard unavailable',''); }
  }
  copy.onclick = () => copyText(text, copy);
  copyCommand.onclick = () => copyText(command, copyCommand);
  let hits = [], at = 0;
  function step(dir) {
    if (hits.length) {
      hits[at].classList.remove('current');
      at = (at + dir + hits.length) % hits.length;
      hits[at].classList.add('current');
      hits[at].scrollIntoView({block:'center', inline:'nearest'});
    }
    find.querySelector('output').textContent = input.value ? `${hits.length ? at+1 : 0} / ${hits.length}` : '';
  }
  input.oninput = () => {
    const q = input.value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
    const re = q && new RegExp('('+q+')','ig');
    pre.innerHTML = text.split('\n').map(l => '<span>' + (re ? l.split(re).map((s,i) =>
      i%2 ? `<mark>${esc(s)}</mark>` : esc(s)).join('') : esc(l)) + '</span>').join('\n');
    hits = pre.querySelectorAll('mark'); at = 0; step(0);
  };
  search.onclick = () => { find.hidden = false; input.focus(); input.select(); };
  hide.onclick = () => { find.hidden = true; input.value = ''; input.oninput(); pre.focus(); };
  prev.onclick = () => step(-1); next.onclick = () => step(1);
  d.handleKey = e => {
    if ((e.metaKey || e.ctrlKey) && e.key === 'f') search.click();
    else if (!find.hidden && e.key === 'Escape') hide.click();
    else if (!find.hidden && e.key === 'Enter') step(e.shiftKey ? -1 : 1);
    else if ((e.metaKey || e.ctrlKey) && e.key === 'a' && e.target !== input) getSelection().selectAllChildren(pre);
    else return false;
    return true;
  };
  input.oninput(); pre.focus();
}

async function viewLocalFile(href, external) {
  let clean = String(href || '').replace(/^file:\/\//i, '');
  try { clean = decodeURIComponent(clean); } catch {}
  const [,path,num] = clean.match(/^(.*?)(?:(?:#L|:)(\d+)(?::\d+|[-]L?\d+)?)?$/) || ['', clean, ''];
  if (external) return toast('Open in editor', href);
  const w = chgWt(), file = w && chgAll(w).find(f => path === f.p || path.endsWith('/'+f.p));
  if (file) {
    CH.scope = 'branch'; chgToggle(true);
    const rows = chgRows(file), at = Math.max(0,rows.findIndex(r => r.n === +num));
    if (rows.length) chgGo(file.p,chgAnchor(rows,at,at,null));
    return;
  }
  const f = mediaFiles.get(path) || mediaFiles.get(path.split('/').pop());
  let body = 'File unavailable in this prototype';
  if (f && f.size > 2097152) body = 'File larger than 2 MiB';
  else if (f) {
    try {
      const t = new TextDecoder('utf-8',{fatal:true}).decode(await f.arrayBuffer());
      body = t.includes('\0') ? 'Binary file' : t.split('\n').map((l,i) =>
        `<span${i+1 === +num ? ' class="cited"' : ''}>${esc(l)}</span>`).join('\n');
    } catch { body = 'Unable to display file as UTF-8'; }
  }
  if (!w || w !== chgWt()) return;
  if (!mediaFiles.get(path) && typeof openFileInViewer === 'function') {
    return openFileInViewer(path, num ? +num : null);
  }
  chgToggle(true);
  $('chg').innerHTML = `<div class="chh"><span class="ttl">${esc(path)}</span><span class="sp"></span>Read-only<button class="ib" data-chact="close">${mi(MI.x,12)}</button></div><pre class="media-lines">${body}</pre>`;
  $('chg').querySelector('.cited')?.scrollIntoView({block:'center'});
}

// Right-click context menu on [data-local-file]
document.addEventListener('contextmenu', e => {
  const el = e.target.closest('[data-local-file]');
  if (!el) return;
  e.preventDefault(); e.stopPropagation();
  const path = el.dataset.localFile;
  if (typeof showInlineMenu === 'function') {
    showInlineMenu('file', e.clientX, e.clientY, [
      { label: 'Open in File Viewer', run: () => openFileInViewer(path) },
      { label: 'Open in editor', run: () => toast('Open in editor', path) },
      'hr',
      { label: 'Copy path', run: () => { navigator.clipboard?.writeText(path).catch(() => {}); toast('Copied path', path); } },
      { label: 'Reveal in Finder', run: () => toast('Revealed in Finder', path) },
    ]);
  } else {
    openMenu('file', path, el, e.clientX, e.clientY);
  }
});

document.addEventListener('click', e => {
  const copy = e.target.closest('.media-paste button');
  if (copy) {
    navigator.clipboard.writeText(copy.nextElementSibling.textContent)
      .then(() => { if (typeof flashCopyBtn === 'function') flashCopyBtn(copy); else toast('Copied',''); }, () => toast('Clipboard unavailable',''));
    return;
  }
  const markupBtn = e.target.closest('[data-markup-idx]');
  if (markupBtn) {
    e.preventDefault(); e.stopPropagation();
    return openMarkup(+markupBtn.dataset.markupIdx);
  }
  const markupTile = e.target.closest('[data-markup-open]');
  if (markupTile && !e.target.closest('[data-remove-media]')) {
    e.preventDefault(); e.stopPropagation();
    return openMarkup(+markupTile.dataset.markupOpen);
  }
  const cancelImp = e.target.closest('[data-cancel-import]');
  if (cancelImp) {
    e.preventDefault(); e.stopPropagation();
    (S.importing || []).splice(+cancelImp.dataset.cancelImport, 1);
    renderComposer();
    return;
  }
  const el = e.target.closest('[data-output],[data-picture],[data-video],[data-local-file],[data-remove-media]');
  if (!el) return;
  e.preventDefault(); e.stopPropagation();
  const a = el.dataset;
  if ('removeMedia' in a) {
    S.attachments.splice(+a.removeMedia,1);
    S.pickedAttach = null;
    renderComposer(); $('input').focus();
  } else if (a.output) viewOutput(el);
  else if (a.picture) viewPicture(el);
  else if (a.localFile) viewLocalFile(a.localFile,e.metaKey || e.ctrlKey);
  else if (a.video) mediaDialog(`<video src="${esc(a.video)}" controls autoplay></video><button class="media-close" data-dismiss>×</button>`,'media-lightbox');
  else toast('Video unavailable',el.title);
}, true);
