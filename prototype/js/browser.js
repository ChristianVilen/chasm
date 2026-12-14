// The preview draws its own fixture. An address changes the toolbar without
// fetching a page, so the same pixels can be cropped offline and over file://.
function pageButton(s) {
  const title = s.page ? 'Hide the local page' : 'Open a local page beside the chat';
  return `<button class="pane-btn" data-page-toggle aria-pressed="${!!s.page}" title="${title}">${mi('<circle cx="8" cy="8" r="6"/><ellipse cx="8" cy="8" rx="2.7" ry="6"/><path d="M2 8h12"/>')}</button>`;
}
$('mhead').addEventListener('click', e => {
  if (!e.target.closest('[data-page-toggle]')) return;
  const s = current();
  s.page = s.page ? null : makePage(s);
  renderMain(true);
  s.page?.querySelector('input').focus();
});
function syncPage() {
  const page = current()?.page, chat = $('chatPane');
  const old = $('localPage');
  if (old && (old !== page || !PV.vis.includes('chat'))) old.remove();
  if (page && PV.vis.includes('chat') && !page.isConnected) chat.after(page);
}
function annotatePage() { $('localPage')?.querySelector('[data-mark]')?.click(); }

function makePage(s) {
  const el = document.createElement('aside');
  el.id = 'localPage';
  el.innerHTML = `<div class="page-divider"></div><form><button type="button" data-refresh title="Reload">↻</button>
    <input placeholder="localhost:5173" aria-label="Local address" spellcheck="false"><button>Go</button>
    <button type="button" data-mark disabled>Annotate</button><button type="button" data-close title="Close">${mi(MI.x,14)}</button></form>
    <div class="page-start"><h3>Open a local page</h3><p>Prototype preview · local addresses show a sample page.</p>
    <button class="btn">localhost:5173</button></div>
    <div class="page-view" hidden><canvas></canvas><div class="page-mark" hidden></div></div>
    <div class="page-note" hidden><b>Note to ${esc(s.title)}</b><textarea placeholder="What should change here?"></textarea>
    <button data-cancel>Cancel</button><button class="btn pri" data-send>Send <kbd>⌘↵</kbd></button></div><div class="page-status"></div>`;
  const get = selector => el.querySelector(selector);
  const input = get('input'), start = get('.page-start'), view = get('.page-view'), canvas = get('canvas');
  const divider = get('.page-divider'), mark = get('.page-mark'), annotate = get('[data-mark]');
  const note = get('.page-note'), comment = get('textarea'), status = get('.page-status');
  let frozen = false, region, address;
  function paint() {
    if (frozen || view.hidden || !view.clientWidth) return;
    const w = canvas.width = view.clientWidth, h = canvas.height = view.clientHeight;
    const ctx = canvas.getContext('2d');
    ctx.fillStyle = '#f6f7fa'; ctx.fillRect(0,0,w,h);
    ctx.fillStyle = '#1c2840'; ctx.font = 'bold 19px system-ui'; ctx.fillText('Usage overview',24,45);
    ctx.font = '13px system-ui'; ctx.fillText('Requests this week',24,80);
    ctx.fillStyle = '#fff'; ctx.fillRect(20,100,w-40,210);
    ['Mon','Tue','Wed','Thu','Fri','Sat','Sun'].forEach((day,i) => {
      const x = 30 + i*(w-60)/7, height = [70,95,84,144,122,50,45][i];
      ctx.fillStyle = '#516aca'; ctx.fillRect(x,270-height,(w-60)/10,height);
      ctx.fillStyle = '#475573'; ctx.fillText(day,x,291);
    });
  }
  const resize = new ResizeObserver(paint); resize.observe(view);
  function freeze(on) {
    frozen = on;
    mark.hidden = note.hidden = true;
    view.classList.toggle('marking', on);
    input.disabled = get('[data-refresh]').disabled = on;
    annotate.textContent = on ? 'Cancel' : 'Annotate';
    status.textContent = on ? 'Drag to mark an area' : '';
    if (!on) paint();
  }
  function load() {
    const raw = input.value.trim();
    try {
      const url = new URL(raw.includes('://') ? raw : 'http://' + raw);
      if (!['localhost','127.0.0.1','[::1]'].includes(url.hostname) || !/^https?:$/.test(url.protocol)) throw Error();
      address = input.value = url.href;
    } catch { status.textContent = 'Only local web pages can open here.'; return; }
    view.hidden = annotate.disabled = false; start.hidden = true; freeze(false);
  }
  get('form').onsubmit = e => { e.preventDefault(); load(); };
  start.querySelector('button').onclick = () => { input.value = 'localhost:5173'; load(); };
  get('[data-refresh]').onclick = () => { input.value = address || ''; if (address) load(); };
  get('[data-close]').onclick = () => { s.page = null; renderMain(true); };
  annotate.onclick = () => freeze(!frozen);
  get('[data-cancel]').onclick = () => freeze(false);
  divider.onpointerdown = e => {
    e.preventDefault(); divider.setPointerCapture(e.pointerId);
    divider.onpointermove = move => {
      const box = el.parentElement.getBoundingClientRect();
      el.style.flexBasis = Math.max(280, Math.min(box.width - 240, box.right - move.clientX)) / box.width * 100 + '%';
    };
  };
  divider.onlostpointercapture = () => divider.onpointermove = null;
  canvas.onpointerdown = e => {
    if (!frozen) return;
    e.preventDefault(); canvas.setPointerCapture(e.pointerId);
    note.hidden = mark.hidden = true;
    const x = e.offsetX, y = e.offsetY;
    canvas.onpointermove = move => {
      const u = Math.max(0,Math.min(move.offsetX,view.clientWidth)), v = Math.max(0,Math.min(move.offsetY,view.clientHeight));
      region = [Math.min(x,u),Math.min(y,v),Math.abs(u-x),Math.abs(v-y)];
      mark.hidden = false;
      mark.style.cssText = ['left','top','width','height'].map((k,i) => `${k}:${region[i]}px`).join(';');
    };
  };
  canvas.onlostpointercapture = () => {
    canvas.onpointermove = null;
    if (mark.hidden || region[2] < 2 || region[3] < 2) { mark.hidden = true; return; }
    note.hidden = false; comment.focus();
    status.textContent = 'Drag to mark another area';
  };
  function sendNote() {
    if (note.hidden || !comment.value.trim()) return;
    const crop = document.createElement('canvas'), scale = canvas.width / view.clientWidth;
    const rect = region.map(x => Math.round(x*scale));
    crop.width = rect[2]; crop.height = rect[3];
    crop.getContext('2d').drawImage(canvas,...rect,0,0,crop.width,crop.height);
    const msg = { user: comment.value.trim(), layout: `${address} · region ${rect.join(', ')}`,
      attachments: [{ name: 'Page region', type: 'image/png', url: crop.toDataURL() }] };
    skipInline(s);
    if (inTurn(s)) s.queue.push(msg);
    else { s.msgs.push(msg); reply(s, 'I’ll check the marked area against the layout.', genericSteps()); }
    comment.value = ''; freeze(false); render();
  }
  get('[data-send]').onclick = sendNote;
  el.onkeydown = e => {
    if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.code === 'KeyM') return;
    e.stopPropagation();
    if (e.key === 'Escape') freeze(false);
    if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') sendNote();
  };
  return el;
}
