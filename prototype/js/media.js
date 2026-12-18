// Files supplied by the browser stand in for the desktop's local filesystem.
const mediaFiles = new Map();
const videoPath = /\.(mp4|mov|m4v|webm|mkv|avi)$/i;
const imagePath = /\.(png|jpe?g|gif|webp|avif|bmp)$/i;

function mediaChips(files, draft = false) {
  if (!files?.length) return '';
  return '<span class="media-row">' + files.map(({name, url, type, size}, i) => {
    const video = type.startsWith('video/') || videoPath.test(name);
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

// The composer's attachments as tiles of one shape: a picture or a video's frame cropped to fill, or a pasted
// text's first lines, each over a foot that says how large it is. A picture's size in pixels and a video's length
// are filled in once the browser has read them.
function draftTiles(files, paste) {
  const remove = attr => `<button class="mtile-x" ${attr} title="Remove">${mi(MI.x,10)}</button>`;
  const tiles = (files || []).map(({name, url, type, size}, i) => {
    const video = type.startsWith('video/') || videoPath.test(name);
    const src = esc(url || ''), label = esc(name);
    const body = video ? (src ? `<video muted preload="metadata" src="${src}"></video>` : '') + '<b class="mtile-play">▶</b>'
      : `<img src="${src}" alt="${label}">`;
    return `<span class="mtile" data-${video ? 'video' : 'picture'}="${src}" title="${label}">${body}
      <span class="mtile-foot"><span class="mtile-what"></span><span class="s">${size ? mediaBytes(size) : ''}</span></span>${remove(`data-remove-media="${i}"`)}</span>`;
  });
  if (paste) {
    const lines = (paste.text || '').split('\n').slice(0,7).map(l => esc(l.slice(0,80))).join('\n');
    tiles.push(`<span class="mtile mtile-text" data-act="pasteopen" title="View pasted text"><pre>${lines}</pre>
      <span class="mtile-foot">${mi(MI.paste,11)}<span class="mtile-what">${paste.lines.toLocaleString('en')} ${paste.lines === 1 ? 'line' : 'lines'}</span><span class="s">${paste.kb} KB</span></span><button class="mtile-x mtile-edit" data-act="pastetext" title="Insert as text">${mi(MI.pencil,10)}</button>${remove('data-act="unpaste"')}</span>`);
  }
  return tiles.join('');
}

// Puts the pasted text into the message where the caret is, as if it had been typed.
function pasteAsText() {
  const input = $('input'), text = S.paste?.text;
  if (!text) return;
  S.paste = null;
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
  copy.onclick = () => navigator.clipboard.writeText(paste.text).then(() => toast('Copied',''), () => toast('Clipboard unavailable',''));
  pre.focus();
}
document.addEventListener('load', e => {
  const what = e.target.matches?.('.mtile img') && e.target.parentNode.querySelector('.mtile-what');
  if (what) what.textContent = `${e.target.naturalWidth}×${e.target.naturalHeight}`;
}, true);

document.addEventListener('loadedmetadata', e => {
  const what = e.target.matches('.mtile video') && e.target.parentNode.querySelector('.mtile-what');
  if (what && Number.isFinite(e.target.duration)) what.textContent = mediaClock(e.target.duration);
  const v = e.target, label = v.closest('.media-row') && v.parentNode.parentNode.querySelector('.duration');
  if (!label || !Number.isFinite(v.duration)) return;
  const s = v.duration;
  label.textContent = s < 1 ? s.toFixed(2) + 's' : Math.floor(s / 60) + ':' + String(Math.floor(s % 60)).padStart(2, '0');
}, true);

function importMedia(files) {
  const input = $('input'), paths = [];
  for (const f of files) {
    mediaFiles.set(f.name, f);
    if (/^(image|video)\//.test(f.type) || videoPath.test(f.name) || imagePath.test(f.name)) {
      (S.attachments ||= []).push({name: f.name, url: mediaURL(f), type: f.type, size: f.size});
    } else paths.push(f.name.replace(/([^\w./-])/g, '\\$1'));
  }
  input.focus();
  if (paths.length) input.setRangeText(paths.join(' '), input.selectionStart, input.selectionEnd, 'end');
  input.dispatchEvent(new Event('input', {bubbles:true}));
  renderComposer();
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

function viewPicture(target) {
  const gallery = [...(target.closest('.conv, .media-row') || target.parentElement).querySelectorAll('[data-picture]')];
  let at = gallery.indexOf(target), x = 0, y = 0, zoom = 0, drag;
  const pager = gallery.length > 1 ? '<button title="Previous image (←)">‹</button><span></span><button title="Next image (→)">›</button>' : '';
  const d = mediaDialog(`<img draggable="false"><button class="media-close" data-dismiss title="Close (esc)">${mi(MI.x,12)}</button>
    <div class="media-tools"><div>${pager}</div><span class="media-caption"></span><button title="Zoom out (-)">−</button><output></output><button title="Zoom in (+)">+</button><button></button></div>`, 'media-lightbox');
  const img = d.querySelector('img'), bar = d.querySelector('.media-tools');
  const [minus, plus, reset] = bar.querySelectorAll(':scope > button');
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
  async function copyText(value) {
    try { await navigator.clipboard.writeText(value); toast('Copied',''); }
    catch { toast('Clipboard unavailable',''); }
  }
  copy.onclick = () => copyText(text);
  copyCommand.onclick = () => copyText(command);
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
  const [,path,num] = href.replace(/^file:\/\//,'').match(/^(.*?)(?:(?:#L|:)(\d+)(?::\d+|[-]L?\d+)?)?$/);
  if (external) return toast('Open in editor', href);
  const w = chgWt(), file = w && chgAll(w).find(f => path === f.p || path.endsWith('/'+f.p));
  if (file) {
    CH.scope = 'branch'; chgToggle(true);
    const rows = chgRows(file), at = Math.max(0,rows.findIndex(r => r.n === +num));
    if (rows.length) chgGo(file.p,chgAnchor(rows,at,at,null));
    return;
  }
  const f = mediaFiles.get(path.split('/').pop());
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
  chgToggle(true);
  $('chg').innerHTML = `<div class="chh"><span class="ttl">${esc(path)}</span><span class="sp"></span>Read-only<button class="ib" data-chact="close">${mi(MI.x,12)}</button></div><pre class="media-lines">${body}</pre>`;
  $('chg').querySelector('.cited')?.scrollIntoView({block:'center'});
}

document.addEventListener('click', e => {
  const copy = e.target.closest('.media-paste button');
  if (copy) {
    navigator.clipboard.writeText(copy.nextElementSibling.textContent)
      .then(() => toast('Copied',''), () => toast('Clipboard unavailable',''));
    return;
  }
  const el = e.target.closest('[data-output],[data-picture],[data-video],[data-local-file],[data-remove-media]');
  if (!el) return;
  e.preventDefault(); e.stopPropagation();
  const a = el.dataset;
  if ('removeMedia' in a) {
    S.attachments.splice(+a.removeMedia,1);
    renderComposer(); $('input').focus();
  } else if (a.output) viewOutput(el);
  else if (a.picture) viewPicture(el);
  else if (a.localFile) viewLocalFile(a.localFile,e.metaKey || e.ctrlKey);
  else if (a.video) mediaDialog(`<video src="${esc(a.video)}" controls autoplay></video><button class="media-close" data-dismiss>×</button>`,'media-lightbox');
  else toast('Video unavailable',el.title);
}, true);
