// ---------- tabs, panes and terminals ----------
// Terminals and the pane layout belong to the worktree, not the session: a shell is defined by its directory, agents
// in the same worktree work on the same files, and the shell is still wanted after a session is archived.
// A layout is a binary tree. A leaf is the chat ({ k: 'chat' }) or a terminal ({ k: 'term', id }); a split is
// { k: 'split', dir, ratio, a, b }. dir names the flex axis: 'row' puts a and b side by side, 'col' stacks them.
// ratio is a's share of the split.
// A worktree has windows, as a tmux session does; each window is one split tree, and the agent's chat is a pane in
// one of them. { list: [layout], cur } per worktree id.
const TERMS = {}, WINS = {};
const PMIN = { chat: [420, 320], term: [240, 96] }; // the [width, height] a pane is never squeezed below
const PEL = new WeakMap(); // split node -> the element it is mounted as
let termSeq = 0, chatKeep = null, chatActsWas = '', PV = { vis: ['chat'], sig: null, wt: '' };
const curWt = () => { const s = current(); return s ? wtOf(s) : wtSel(S.sel[S.profile]); };
const chatLeaves = r => r.k === 'chat' ? [r] : r.k === 'split' ? [...chatLeaves(r.a), ...chatLeaves(r.b)] : [];
// the agent a window is shown as: the selected one when it is there, else its first
const chatLeaf = r => { const ns = chatLeaves(r), cur = current(); return ns.find(n => cur && n.sid === cur.id) || ns[0] || null; };
const winsOf = w => WINS[w.id] || (WINS[w.id] = { list: [], cur: 0, prev: 0 });
const winLayout = w => { const W = WINS[w.id]; return W && W.list[W.cur]; };
const chatWin = (W, sid) => W.list.findIndex(L => chatLeaves(L.root).some(n => n.sid === sid));
const setWin = (W, i) => { if (i !== W.cur) { W.prev = W.cur; W.cur = i; } };
const curLayout = () => { const w = curWt(); if (!w) return null; const W = fitChat(w); return W.list[W.cur] || null; };
// The selected agent's chat is the one live chat pane, 'chat'. Another agent split into the same window is 'a:<id>'
// and shows a read-only preview; moving to it selects that agent, and the live chat moves there.
const leafId = n => n.k !== 'chat' ? n.id : !n.sid || n.sid === S.sel[S.profile] ? 'chat' : 'a:' + n.sid;
const leavesOf = n => n.k === 'split' ? [...leavesOf(n.a), ...leavesOf(n.b)] : [leafId(n)];
const leafNode = (r, id) => r.k !== 'split' ? (leafId(r) === id ? r : null) : leafNode(r.a, id) || leafNode(r.b, id);
const parentOf = (r, n) => r.k !== 'split' ? null : r.a === n || r.b === n ? r : parentOf(r.a, n) || parentOf(r.b, n);
const swapNode = (L, old, nu) => { const p = parentOf(L.root, old); if (!p) L.root = nu; else if (p.a === old) p.a = nu; else p.b = nu; };
const termsOf = w => Object.values(TERMS).filter(t => t.wt === w.id && !t.popup);
const paneMin = n => { if (n.k !== 'split') return PMIN[n.k]; const a = paneMin(n.a), b = paneMin(n.b); return n.dir === 'row' ? [a[0] + b[0] + 1, Math.max(a[1], b[1])] : [Math.max(a[0], b[0]), a[1] + b[1] + 1]; };
// the active pane is remembered per worktree; the keyboard is in a terminal only after you go to one, and until
// you click or focus something else
const termHasKeys = () => { const L = curLayout(); return (S.kb && L && L.focus !== 'chat' && !['INPUT', 'TEXTAREA', 'SELECT'].includes(document.activeElement.tagName) && TERMS[L.focus]) || null; };

// What is on screen. A split with too little room for both sides' minimums shows only the side holding the active
// pane, so panes are hidden whole instead of being squeezed; the rest of the tree is kept and comes back with room.
function panePlan(n, w, h, L, vis) {
  if (n.k !== 'split') { vis.push(leafId(n)); return { n }; }
  const ax = n.dir === 'row' ? 0 : 1, avail = (ax ? h : w) - 1, ma = paneMin(n.a)[ax], mb = paneMin(n.b)[ax];
  if (avail < ma + mb) return panePlan(leavesOf(n.b).includes(L.focus) ? n.b : n.a, w, h, L, vis);
  const sa = Math.max(ma, Math.min(avail - mb, Math.round(avail * n.ratio)));
  return { n, a: panePlan(n.a, ax ? w : sa, ax ? sa : h, L, vis), b: panePlan(n.b, ax ? w : avail - sa, ax ? avail - sa : h, L, vis) };
}
const planSig = p => p.a ? `(${planSig(p.a)}${p.n.dir}${planSig(p.b)})` : leafId(p.n);
function paneMount(p) {
  const el = document.createElement('div');
  if (!p.a) { const id = leafId(p.n); el.className = 'pane-slot'; el.dataset.leaf = id; el.append(id === 'chat' ? $('chatPane') : p.n.k === 'chat' ? apEl(p.n.sid) : TERMS[p.n.id].el); return el; }
  const a = paneMount(p.a), b = paneMount(p.b), d = document.createElement('div'), ax = p.n.dir === 'row' ? 0 : 1, prop = ax ? 'minHeight' : 'minWidth';
  el.className = 'pane-split pane-' + p.n.dir; PEL.set(p.n, el);
  d.className = 'pane-div'; d.title = 'Drag to resize · double-click to split evenly'; d.node = p.n;
  a.style[prop] = paneMin(p.a.n)[ax] + 'px'; b.style[prop] = paneMin(p.b.n)[ax] + 'px';
  a.style.flexGrow = p.n.ratio; b.style.flexGrow = 1 - p.n.ratio;
  el.append(a, d, b); return el;
}
// Every live agent in a worktree has a place in its windows: a window of its own, its chat the first pane, unless it
// was started in a split. The session in view gets one even if it is a past transcript. A new agent's window goes at the end, so window numbers never shift. An agent
// that is archived loses its chat pane; terminals split beside it stay, as a shell window.
function fitChat(w) {
  const W = winsOf(w), cur = current();
  const want = stable(SESSIONS.filter(x => x.wt === w.id && (live(x) || x === cur) && (!x.hidden || x === cur)));
  for (let i = W.list.length - 1; i >= 0; i--) {
    const L = W.list[i];
    for (const n of chatLeaves(L.root)) {
      if (want.some(x => x.id === n.sid)) continue;
      if (L.root === n) { W.list.splice(i, 1); if (W.cur > i) W.cur--; if (W.prev > i) W.prev--; break; }
      const p = parentOf(L.root, n); swapNode(L, p, p.a === n ? p.b : p.a);
      if (!leavesOf(L.root).includes(L.focus)) L.focus = leavesOf(L.root)[0];
    }
  }
  for (const x of want) if (chatWin(W, x.id) < 0) W.list.push({ root: { k: 'chat', sid: x.id }, focus: 'chat', zoom: false });
  W.cur = Math.max(0, Math.min(W.cur, W.list.length - 1)); W.prev = Math.min(W.prev, W.list.length - 1);
  return W;
}
// Brings the pane area in line with the current worktree's layout. The tree is rebuilt only when its shape changes;
// the chat pane and each terminal are long-lived elements that are moved, never re-created, so they keep their state.
// Moving or hiding an element drops its scroll position, so those are carried across.
function syncPanes() {
  queueMicrotask(rememberVisit);
  const area = $('paneArea'), L = curLayout(), w = curWt(), vis = [], c = $('conv'), chat = $('chatPane'), had = S.kb || document.activeElement === $('input');
  const root = L ? L.root : { k: 'chat' };
  if (L && !leavesOf(root).includes(L.focus)) L.focus = leavesOf(root)[0];
  if (L && root.k !== 'split') L.zoom = false;
  const plan = L && L.zoom ? (vis.push(L.focus), { n: leafNode(root, L.focus) }) : panePlan(root, area.clientWidth, area.clientHeight, L || { focus: 'chat' }, vis);
  const sig = (w ? w.id : '') + planSig(plan), moved = (w ? w.id : '') !== PV.wt;
  if (sig !== PV.sig) {
    const act = document.activeElement;
    const shown = chat.style.display !== 'none';
    if (shown) chatKeep = { top: c.scrollTop, det: S.detached };
    for (const t of Object.values(TERMS)) if (t.el.isConnected) t.top = t.scr.scrollTop;
    area.replaceChildren(paneMount(plan));
    // a chat pane that is not on screen stays in the document, hidden, so the transcript keeps rendering into it
    if (!chat.isConnected) area.append(chat);
    chat.style.display = vis.includes('chat') ? '' : 'none';
    if (vis.includes('chat') && chatKeep) { c.scrollTop = chatKeep.det ? chatKeep.top : c.scrollHeight; S.detached = chatKeep.det; }
    for (const id of vis) { const t = TERMS[id]; if (t) t.scr.scrollTop = t.stick ? t.scr.scrollHeight : t.top; }
    for (const id of vis) if (id.startsWith('a:') && APREV[id.slice(2)]) { const c = APREV[id.slice(2)].querySelector('.conv'); if (c) c.scrollTop = c.scrollHeight; }
    if (act && act !== document.body && act.isConnected) act.focus();
  }
  PV = { vis, sig, wt: w ? w.id : '' };
  if (typeof syncPage === 'function') syncPage();
  if (typeof syncDevice === 'function') syncDevice();
  // Arriving at another worktree with the keyboard in a pane puts it in that worktree's active pane, as switching
  // tmux windows does. Arriving from the sidebar leaves it there.
  if (moved && had && L) { S.kb = L.focus !== 'chat'; if (S.kb) $('input').blur(); else $('input').focus(); }
  panePaint();
}
function panePaint() {
  const L = curLayout(), area = $('paneArea'), kt = termHasKeys();
  paintTabs();
  area.classList.toggle('multi', PV.vis.length > 1);
  area.querySelectorAll('.pane-slot').forEach(el => el.classList.toggle('on', !!L && el.dataset.leaf === L.focus));
  for (const t of PV.vis.map(id => TERMS[id])) if (t) { termHead(t); t.el.classList.toggle('kb', t === kt); }
  for (const id of PV.vis) if (id.startsWith('a:')) apPaint(id.slice(2));
  const h = paneActs('chat'), el = $('chatActs');
  if (el && h !== chatActsWas) { el.innerHTML = h; chatActsWas = h; }
}
const chatActs = () => `<span class="pane-acts" id="chatActs">${chatActsWas = paneActs('chat')}</span>`;
const pbtn = (act, icon, tip) => `<button class="pane-btn" data-pact="${act}" title="${tip}">${mi(icon, 14)}</button>`;
// the buttons at the right of a pane's header; the active pane also says when panes are hidden
function paneActs(id) {
  const L = curLayout(), w = curWt(); if (!L || w.deleted) return '';
  const n = leavesOf(L.root).length, hid = id === L.focus ? n - PV.vis.length : 0;
  const chip = !hid ? '' : L.zoom ? `<button class="pane-chip" data-pact="zoom" title="Show every pane again (⌃⌘Z)">Zoomed<span>${hid} hidden</span></button>`
    : `<span class="pane-chip" title="There is no room to show every pane. ⌃⌘ H J K L still move between them.">${hid} hidden<span>no room</span></span>`;
  return chip + pbtn('splitR', MI.splitR, 'Open a terminal to the right (⌘D)') + pbtn('splitD', MI.splitD, 'Open a terminal below (⇧⌘D)')
    + (n > 1 ? pbtn('zoom', L.zoom ? MI.unzoom : MI.zoom, L.zoom ? 'Show every pane again (⌃⌘Z)' : 'Zoom this pane (⌃⌘Z)') : '')
    // an agent's only pane closes with its window, from the tab
    + (TERMS[id] ? pbtn('close', MI.x, 'Close this terminal (⌘W)') : n > 1 ? pbtn('close', MI.x, 'Close this pane (⌘W)') : '');
}
// another agent's chat preview is repainted when its agent changes, and every second while it works
const APREV = {};
function apEl(sid) { const el = APREV[sid] || (APREV[sid] = Object.assign(document.createElement('div'), { className: 'main apv' })); apPaint(sid); return el; }
// the preview ends in a dimmed copy of the composer, so switching panes changes nothing but which one is lit
function apComposer(s) {
  const dock = taskDock(s, false);
  const max = CTXMAX[s.harness], pct = Math.min(1, s.ctx / max), col = pct > .9 ? 'var(--fail)' : pct > .7 ? 'var(--wait)' : 'var(--muted)', draft = (S.drafts[s.id] || '').trim();
  const act = inTurn(s) ? '<span class="sendb"><span class="sq"></span>Stop<kbd>esc</kbd></span>' : '<span class="sendb">Send<kbd>↵</kbd></span>';
  return `<div class="composer apv-comp" title="Click, or move here with ⌃⌘ H J K L, to talk to this agent"><div class="cdock">${dock}</div><div class="cbox">`
    + `<div class="apv-ph ${draft ? 'has' : ''}">${draft ? esc(draft) : composerPh(s)}</div>`
    + `<div class="cfoot"><span class="cmeta"><span class="mpill">${hbHtml(s.harness)}${esc(mname(s.harness, s.model))}${mi(MI.down, 10)}</span></span><span class="ctxr">${ringSvg(pct, col)}<span>${Math.round(pct * 100)}%</span></span><span class="cact">${act}</span></div></div></div>`;
}
function apPaint(sid) {
  const s = SESSIONS.find(x => x.id === sid), el = APREV[sid]; if (!s || !el) return;
  const key = `${s.msgs.length}|${s.state}|${s.title}|${waitOf(s)}|${s.state === 'running' ? Math.floor(Date.now() / 1000) : ''}|${S.drafts[s.id] || ''}|${paneActs('a:' + sid)}`; if (el.key === key) return; el.key = key;
  el.innerHTML = `<div class="mhead"><div class="hrow"><h1>${esc(s.title)}</h1><span class="sp"></span><span class="pane-acts">${paneActs('a:' + sid)}</span></div><div class="crumbs"><span class="stlabel ${s.state} k-${waitOf(s)}">${statusIcon(s)}${stText[s.state] || ''}</span><span class="sep"></span><span class="cr">${hbHtml(s.harness)}${hname(s.harness)}<span class="dim">${esc(mname(s.harness, s.model))}</span></span><span class="sep"></span><span class="cr loc">${locHtml(wtOf(s))}</span>${prBadge(wtOf(s))}</div></div>`
    + `<div class="conv">${s.msgs.length ? `<div class="col">${convHtml(s)}</div>` : `<div class="blank"><div class="bt">New session</div><div class="bs">Move here to write its first message.</div></div>`}</div>`
    + apComposer(s);
  const c = el.querySelector('.conv'); requestAnimationFrame(() => { c.scrollTop = c.scrollHeight; });
}
function paneFocus(id, kb = true) {
  const L = curLayout(); if (!L) return;
  // moving to another agent's pane selects it; the live chat takes its place
  if (id.startsWith('a:')) { select(id.slice(2)); const L2 = curLayout(); if (L2) L2.focus = 'chat'; S.kb = false; syncPanes(); $('input').focus(); return setTimeout(() => $('input').focus()); }
  L.focus = id;
  if (id === 'chat') { S.kb = false; if (kb) $('input').focus(); }
  else if (kb) { S.kb = true; TERMS[id].stick = true; if (document.activeElement !== document.body) document.activeElement.blur(); }
  syncPanes();
}
// a split halves the target pane and puts a new terminal after it, like tmux; under the chat it starts smaller
function paneSplit(dir, id) {
  const L = curLayout(), w = curWt(); if (!L) return;
  if (w.deleted) return toast('No terminal here', 'This worktree was removed, so there is no directory to open a shell in');
  const n = leafNode(L.root, id || L.focus), t = newTerm(w);
  swapNode(L, n, { k: 'split', dir, ratio: n.k === 'chat' && dir === 'col' ? .62 : .5, a: n, b: { k: 'term', id: t.id } });
  L.zoom = false; paneFocus(t.id); renderList();
}
// closing a terminal gives its space to its sibling; the pane next to it becomes active
function paneClose(id) {
  if (TERMS[id] && TERMS[id].popup) return popKill(TERMS[id]);
  const L = curLayout(), n = L && leafNode(L.root, id); if (!n) return;
  if (n === L.root) { delete TERMS[id]; return dropWin(curWt(), winsOf(curWt()).cur); }
  // an agent's pane closes as its window would: the agent keeps running and keeps its sidebar line; an empty one goes
  if (n.k === 'chat') {
    const s = SESSIONS.find(x => x.id === n.sid);
    if (unsent(s)) { SESSIONS = SESSIONS.filter(x => x !== s); delete S.drafts[s.id]; } else if (s) { s.hidden = true; toast('Pane closed', `“${s.title}” keeps running; select it in the sidebar to open it again`); }
    if (s && S.sel[S.profile] === s.id) S.sel[S.profile] = 'wt:' + curWt().id;
  }
  const p = parentOf(L.root, n), first = p.a === n, sib = first ? p.b : p.a, ls = leavesOf(sib);
  swapNode(L, p, sib); delete TERMS[id];
  paneFocus(L.focus === id ? ls[first ? 0 : ls.length - 1] : L.focus, !!S.kb); renderList();
}
// The worktree's last window closed: the worktree stays in view and offers a new shell or agent. A temporary
// directory with nothing left open stops being listed, and the view goes back to the project's agents.
function closeWt(w) {
  delete WINS[w.id]; S.kb = false;
  pruneTemp();
  if (!WORKTREES.includes(w)) return jump(curProj());
  S.sel[S.profile] = 'wt:' + w.id; render();
}
// Opens a terminal in a new window at the end of a worktree's windows, as tmux's new-window does. With a live agent
// there the agent stays selected; without one the worktree is shown on its own.
function openTerm(w, bg) {
  const cur = current(), agent = cur && cur.wt === w.id && !cur.draft ? cur : stable(SESSIONS.filter(s => s.wt === w.id && live(s) && !s.draft && !s.hidden))[0];
  const t = newTerm(w), W = winsOf(w), nl = { root: { k: 'term', id: t.id }, focus: t.id, zoom: false };
  W.list.push(nl);
  if (bg) { toast('Terminal opened in the background', `${projOf(w).name} › ${w.name}`); return render(); }
  S.q = $('q').value = ''; select(agent ? agent.id : 'wt:' + w.id);
  setWin(W, W.list.indexOf(nl)); paneFocus(t.id); renderList();
}
// steps through the current project's sidebar rows, agents and terminal rows alike, and wraps
// a sidebar line is an agent, or a shell window ('win:<worktree>:<index>')
const rowWt = id => id.startsWith('win:') ? WORKTREES.find(x => x.id === id.split(':')[1]) : wtSel(id) || wtOf(SESSIONS.find(s => s.id === id));
function selectRow(id) {
  if (id.startsWith('win:')) { const [, wid, i] = id.split(':'); return goWin(WORKTREES.find(x => x.id === wid), +i); }
  select(id); if (wtSel(id)) paneFocus(curLayout().focus);
}
function stepRow(step) {
  const ids = S.winIds.filter(id => rowWt(id).project === curProj()); if (!ids.length) return;
  const i = ids.indexOf(S.rowOn || S.sel[S.profile]), id = ids[i < 0 ? 0 : (i + step + ids.length) % ids.length];
  selectRow(id);
}
// Starts a new agent in this worktree, in a window of its own or (dir 'row' / 'col') split beside the active pane. It
// opens as a draft: its agent and first message are chosen in the chat, as with ⌃T.
function newAgent(dir) {
  const w = curWt(); if (!w) return openLauncher();
  if (w.deleted) return toast('No agent here', 'This worktree was removed');
  const L = curLayout(), h = defHarness(w), id = Math.random().toString(16).slice(2, 10);
  SESSIONS.push(sess({ id, wt: w.id, harness: h, model: DEFMODEL[h], title: 'New session', state: 'idle', ago: 0, msgs: [], draft: true }));
  if (dir && L) { const n = leafNode(L.root, L.focus) || L.root; swapNode(L, n, { k: 'split', dir, ratio: .5, a: n, b: { k: 'chat', sid: id } }); L.zoom = false; }
  S.q = $('q').value = ''; select(id); const L2 = curLayout(); if (L2) L2.focus = 'chat'; S.kb = false; syncPanes(); $('input').focus(); renderChrome();
}
function newWindow() {
  // nowhere to be "here": ask where, as newAgent does
  const w = curWt(); if (!w) return openLauncher(null, false, 'term');
  if (w.deleted) return toast('No terminal here', 'This worktree was removed, so there is no directory to open a shell in');
  openTerm(w);
}
// Goes to window i of worktree w (the window you were last on when i is left out). An agent's window selects the
// agent; a shell window keeps the selected agent, or shows the worktree on its own when it has none.
function goWin(w, i) {
  $('pick').classList.remove('on');
  const W = fitChat(w); if (i === undefined) i = W.cur;
  if (!W.list.length) return w.deleted ? undefined : openTerm(w);
  const L = W.list[i]; if (!L) return;
  const n = chatLeaf(L.root), cur = current();
  const agent = n ? SESSIONS.find(s => s.id === n.sid) : cur && cur.wt === w.id ? cur : stable(SESSIONS.filter(s => s.wt === w.id && live(s) && !s.draft && !s.hidden))[0];
  const id = agent ? agent.id : 'wt:' + w.id;
  if (S.sel[S.profile] !== id || n) select(id);
  setWin(W, i); paneFocus(W.list[i].focus); renderList();
}
const winGo = i => { const w = curWt(); if (w) goWin(w, i); };
// Closes window i: its terminals end, and its agents lose their window but keep running.
// a new session nobody has sent anything to can be closed like a shell window; closing one with unsent text can be undone
const unsent = s => s && s.draft && !s.msgs.length;
function closeDraft(s) {
  const w = wtOf(s), W = winsOf(w), i = chatWin(W, s.id), n = W.list.length;
  if (s.id === S.sel[S.profile]) saveDraft();
  const text = (S.drafts[s.id] || '').trim() ? S.drafts[s.id] : '';
  if (text) offerUndo('Closed a new session with unsent text', () => { SESSIONS.push(s); S.drafts[s.id] = text; fitChat(w); select(s.id); });
  delete S.drafts[s.id]; SESSIONS = SESSIONS.filter(x => x !== s);
  if (S.sel[S.profile] === s.id) S.sel[S.profile] = 'wt:' + w.id;
  fitChat(w);
  if (!W.list.length) return closeWt(w);
  goWin(w, W.list.length === n ? Math.max(0, i) : Math.max(0, Math.min(i - 1, W.list.length - 1)));
}
function dropWin(w, i) {
  const W = winsOf(w), L = W.list[i]; if (!L) return;
  const agents = chatLeaves(L.root).map(n => SESSIONS.find(x => x.id === n.sid));
  if (agents.length && agents.every(unsent)) { leavesOf(L.root).forEach(id => delete TERMS[id]); return agents.forEach(closeDraft); }
  // a window is a view: its terminals end, its agents keep running and keep their sidebar line, and opening one of
  // them gives it a window again. Archiving an agent is separate.
  agents.filter(unsent).forEach(x => { SESSIONS = SESSIONS.filter(y => y !== x); delete S.drafts[x.id]; });
  agents.filter(x => !unsent(x)).forEach(x => { x.hidden = true; });
  if (agents.some(x => !unsent(x))) toast('Window closed', `${agents.filter(x => !unsent(x)).map(x => `“${x.title}”`).join(', ')} keeps running; select it in the sidebar to open it again`);
  if (agents.some(x => x.id === S.sel[S.profile])) S.sel[S.profile] = 'wt:' + w.id;
  leavesOf(L.root).forEach(id => delete TERMS[id]);
  W.list.splice(i, 1);
  if (!W.list.length) return closeWt(w);
  if (W.cur > i) W.cur--; W.cur = Math.min(W.cur, W.list.length - 1);
  if (W.prev > i) W.prev--; W.prev = Math.min(W.prev, W.list.length - 1);
  goWin(w, W.cur);
}
// a window is named by you (⌃F ,), else by its first agent, whichever pane is active, else by what its active terminal runs
function winName(L) {
  if (L.name) return L.name;
  const n = chatLeaves(L.root)[0]; if (n) { const s = SESSIONS.find(x => x.id === n.sid); return s ? s.title : 'chat'; }
  const ts = leavesOf(L.root).map(id => TERMS[id]).filter(Boolean), f = TERMS[L.focus] || ts[0], r = f && f.run ? f : ts.find(t => t.run) || f;
  return r && r.run ? r.run.cmd : 'zsh';
}
// The tab strip: the selected worktree's windows, numbered as ⌃F 1–9 picks them, with + for a new one and a chip for
// its popup shell while one exists. Tabs live inside a scrollable .tab-list while +, spacer, and popup stay pinned.
let tabsWas = '';
function syncTabsScroll() {
  const el = $('wtabs')?.querySelector('.tab-list') || $('wtabs'); if (!el) return;
  el.classList.toggle('scroll-l', el.scrollLeft > 2);
  el.classList.toggle('scroll-r', el.scrollLeft + el.clientWidth < el.scrollWidth - 2);
}
function tabUnread(s) {
  return !!(s && s.state === 'idle' && s.seen != null && s.seen < s.msgs.length && !needsYou(s));
}
function paintTabs() {
  const w = curWt(), W = w && fitChat(w), tabsEl = $('wtabs');
  tabsEl.classList.toggle('titlebar', !!S.sidebarHidden);
  let h = '';
  if (S.sidebarHidden) {
    h += `<div class="wlead"><div class="lights"><i></i><i></i><i></i></div><button class="sidetog" data-act="toggleSidebar" title="Show sidebar (⌃⌘S)"><svg class="mi" viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="2.5" width="12" height="11" rx="2"/><path d="M6 2.5v11"/></svg></button></div>`;
  }
  if (W && W.list.length) {
    const items = W.list.map((L, i) => {
      const ags = chatLeaves(L.root).map(n => SESSIONS.find(x => x.id === n.sid)).filter(Boolean), urg = x => x.state === 'approval' ? 0 : x.state === 'running' ? 1 : 2;
      const s = ags.slice().sort((a, b) => urg(a) - urg(b))[0], ts = leavesOf(L.root).filter(id => TERMS[id]);
      // Terminal tabs always keep Icon::Terminal (never swap to spinner).
      const ic = s ? `<span class="wtab-ic">${statusIcon(s)}</span>` : `<span class="wtab-ic">${mi(MI.term, 13)}</span>`;
      const k = leavesOf(L.root).length;
      const isRen = S.renaming && S.renaming.w === w.id && S.renaming.i === i;
      const name = isRen ? `<input id="wrename" value="${esc(winName(L))}" spellcheck="false">` : `<span class="wtn">${esc(winName(L))}</span>`;
      const need = ags.some(needsYou);
      const unread = !need && ags.some(tabUnread);
      const bell = ts.some(id => TERMS[id].bell);
      return `<div class="wtab ${i === W.cur ? 'on' : ''} ${need ? 'need' : ''} ${unread || bell ? 'unread' : ''}" data-win="${i}" ${isRen ? '' : 'draggable="true"'} title="⌃F ${i + 1} · double-click to rename (⌃F ,)"><b>${i + 1}</b>${ic}${name}${s && s.harness !== 'claude' ? `<span class="hbt" title="${hname(s.harness)}">${HICON[s.harness]}</span>` : ''}${termFlag(ts.map(id => TERMS[id]))}${k > 1 ? `<span class="wsplit" title="${k} panes">${k}</span>` : ''}<span class="wx" data-wclose="${i}" title="Close tab">${mi(MI.x, 12)}</span></div>`;
    }).join('');
    h += `<div class="tab-list" id="tabList">${items}</div><div class="wplus" data-act="newwin" title="New tab">${mi(MI.plus, 13)}</div><div class="wtsp"></div>`;
    const pt = POPSH[popupKey(w)];
    if (pt && TERMS[pt.id]) h += `<button class="wpop" data-act="popup" title="Popup shell (⌃F p)"><i class="${pt.run ? 'run' : ''}"></i>popup · ${esc(pt.run ? pt.run.cmd : 'zsh')}</button>`;
  } else if (S.sidebarHidden) {
    h += '<div class="wtsp"></div>';
  }
  const key = (S.sidebarHidden ? '1:' : '0:') + h;
  if (key === tabsWas) { syncTabsScroll(); return; }
  const prevList = $('tabList'), prevScroll = prevList ? prevList.scrollLeft : 0;
  tabsWas = key; tabsEl.innerHTML = h;
  const listEl = $('tabList');
  if (listEl) {
    listEl.scrollLeft = prevScroll;
    listEl.addEventListener('scroll', syncTabsScroll, { passive: true });
    const activeTab = listEl.querySelector('.wtab.on');
    if (activeTab) activeTab.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }
  syncTabsScroll();
  const inp = $('wrename'); if (!inp) return;
  inp.focus(); inp.select();
  inp.addEventListener('keydown', e => { e.stopPropagation(); if (e.key === 'Enter') endRename(true); else if (e.key === 'Escape') endRename(false); });
  inp.addEventListener('blur', () => endRename(true));
}
addEventListener('resize', syncTabsScroll);
// Middle-click closes a tab (unless clicking inside the inline rename input)
$('wtabs').addEventListener('auxclick', e => {
  if (e.button !== 1 || e.target.closest('#wrename')) return;
  const t = e.target.closest('.wtab[data-win]'); if (!t) return;
  e.preventDefault();
  const w = curWt(); if (w) dropWin(w, +t.dataset.win);
});
// Drag-to-reorder tabs with 2px vertical accent indicator + custom DragChip pill
let tabDragFrom = null, tabDropMark = null, tabDragChip = null;
function clearTabDrop() {
  if (tabDropMark) { tabDropMark.remove(); tabDropMark = null; }
  if (tabDragChip) { tabDragChip.remove(); tabDragChip = null; }
  $('wtabs').querySelectorAll('.wtab.dragging').forEach(el => el.classList.remove('dragging'));
}
function showTabDrop(tabEl, side) {
  if (!tabDropMark) { tabDropMark = document.createElement('div'); }
  tabDropMark.className = 'wtab-drop ' + side;
  if (tabDropMark.parentElement !== tabEl) tabEl.appendChild(tabDropMark);
}
$('wtabs').addEventListener('dragstart', e => {
  if (e.target.closest('#wrename,[data-wclose]')) { e.preventDefault(); return; }
  const t = e.target.closest('.wtab[data-win]'); if (!t) return;
  tabDragFrom = +t.dataset.win;
  t.classList.add('dragging');
  e.dataTransfer.effectAllowed = 'move';
  e.dataTransfer.setData('text/plain', String(tabDragFrom));
  const label = t.querySelector('.wtn')?.textContent || 'Tab';
  tabDragChip = document.createElement('div');
  tabDragChip.className = 'wtab-drag-chip';
  tabDragChip.textContent = label;
  document.body.appendChild(tabDragChip);
  try { e.dataTransfer.setDragImage(tabDragChip, 16, 14); } catch {}
});
$('wtabs').addEventListener('dragover', e => {
  if (tabDragFrom === null) return;
  const t = e.target.closest('.wtab[data-win]'); if (!t) return;
  e.preventDefault();
  e.dataTransfer.dropEffect = 'move';
  const r = t.getBoundingClientRect(), side = e.clientX < r.left + r.width / 2 ? 'left' : 'right';
  showTabDrop(t, side);
});
$('wtabs').addEventListener('dragleave', e => {
  if (!$('wtabs').contains(e.relatedTarget) && tabDropMark) { tabDropMark.remove(); tabDropMark = null; }
});
$('wtabs').addEventListener('drop', e => {
  if (tabDragFrom === null) return;
  const t = e.target.closest('.wtab[data-win]');
  const from = tabDragFrom;
  const side = tabDropMark?.classList.contains('right') ? 'right' : 'left';
  tabDragFrom = null; clearTabDrop();
  if (!t) return;
  e.preventDefault();
  const w = curWt(); if (!w) return;
  const W = fitChat(w), target = +t.dataset.win;
  if (from < 0 || from >= W.list.length || target < 0 || target >= W.list.length) return;
  let to = target + (side === 'right' ? 1 : 0);
  if (from < to) to--;
  if (from === to) return;
  const curLayoutObj = W.list[W.cur], prevLayoutObj = W.list[W.prev];
  const [moved] = W.list.splice(from, 1);
  W.list.splice(to, 0, moved);
  W.cur = Math.max(0, W.list.indexOf(curLayoutObj));
  W.prev = Math.max(0, W.list.indexOf(prevLayoutObj));
  paintTabs(); renderList();
});
$('wtabs').addEventListener('dragend', () => { tabDragFrom = null; clearTabDrop(); });
document.addEventListener('dblclick', e => { const t = e.target.closest('.wtab[data-win]'); if (!t || e.target.closest('[data-wclose]')) return; const w = curWt(), L = winsOf(w).list[+t.dataset.win]; if (L) { S.renaming = { w: w.id, i: +t.dataset.win }; paintTabs(); } });
function renameWin() { const w = curWt(); if (!w) return; const W = winsOf(w); if (!W.list[W.cur]) return; S.renaming = { w: w.id, i: W.cur }; paintTabs(); }
function endRename(save) {
  const r = S.renaming, inp = $('wrename'); if (!r) return;
  S.renaming = null;
  if (save && inp) { const L = WINS[r.w] && WINS[r.w].list[r.i]; if (L) L.name = inp.value.trim() || null; }
  paintTabs(); renderList(); const L = curLayout(); if (L) paneFocus(L.focus);
}
function paneCycle(step) { const L = curLayout(), ids = leavesOf(L.root); paneFocus(ids[(ids.indexOf(L.focus) + step + ids.length) % ids.length]); }
// where every pane sits when all of them are shown; focus moves by this geometry even while some are hidden
function paneRects(n, x, y, w, h, out = {}) {
  if (n.k !== 'split') { out[leafId(n)] = [x, y, w, h]; return out; }
  const ax = n.dir === 'row' ? 0 : 1, avail = (ax ? h : w) - 1, sa = avail * n.ratio;
  paneRects(n.a, x, y, ax ? w : sa, ax ? sa : h, out);
  return paneRects(n.b, ax ? x : x + sa + 1, ax ? y + sa + 1 : y, ax ? w : avail - sa, ax ? avail - sa : h, out);
}
// the nearest pane in that direction that shares an edge span with the active one; it does not wrap
function paneNear(dx, dy) {
  const L = curLayout(), a = $('paneArea'), rs = paneRects(L.root, 0, 0, a.clientWidth, a.clientHeight), f = rs[L.focus], ax = dx ? 0 : 1, d = dx || dy;
  let best = null, bs = Infinity;
  for (const [id, r] of Object.entries(rs)) {
    if (id === L.focus) continue;
    const gap = d > 0 ? r[ax] - (f[ax] + f[ax + 2]) : f[ax] - (r[ax] + r[ax + 2]);
    const over = Math.min(f[1 - ax] + f[3 - ax], r[1 - ax] + r[3 - ax]) - Math.max(f[1 - ax], r[1 - ax]);
    if (gap < -1 || over <= 0) continue;
    const score = gap - over / 1e5;
    if (score < bs) { bs = score; best = id; }
  }
  return best;
}
function paneDir(dx, dy) { const to = paneNear(dx, dy); if (to) paneFocus(to); }
// sizes are written straight to the two slots' flex-grow; nothing is rebuilt while a divider moves
function setRatio(n, r) {
  const el = PEL.get(n), on = el && el.isConnected, ax = n.dir === 'row' ? 0 : 1, avail = on ? (ax ? el.clientHeight : el.clientWidth) - 1 : 0;
  const lo = avail ? paneMin(n.a)[ax] / avail : .1, hi = avail ? 1 - paneMin(n.b)[ax] / avail : .9;
  n.ratio = Math.max(lo, Math.min(hi, r));
  if (on) { el.firstChild.style.flexGrow = n.ratio; el.lastChild.style.flexGrow = 1 - n.ratio; }
}
// moves the nearest divider on that axis, as tmux's resize-pane does
function paneGrow(dx, dy) {
  const L = curLayout(), dir = dx ? 'row' : 'col'; let n = leafNode(L.root, L.focus), p;
  while ((p = parentOf(L.root, n)) && p.dir !== dir) n = p;
  if (p) setRatio(p, p.ratio + (dx || dy) * .04);
}
function paneAct(act, id) {
  const L = curLayout(); if (!L) return;
  if (act === 'splitR' || act === 'splitD') return paneSplit(act === 'splitR' ? 'row' : 'col', id);
  if (act === 'close') return paneClose(id);
  if (act === 'zoom') { L.zoom = !L.zoom; return paneFocus(id); }
  if (act === 'clear') { TERMS[id].out.replaceChildren(); return paneFocus(id); }
}
// Unified ToggleZoom (⇧⌘↵ / ⌃⌘Z): covers split panes, Browser, Device, and Changes.
function toggleZoom() {
  const s = current();
  if (typeof CH !== 'undefined' && CH.open && (CH.max || document.activeElement?.closest('#chg'))) {
    chgMax(!CH.max);
    return;
  }
  if (s?.page?._br && (s.page._br.isMax() || document.activeElement?.closest('#localPage'))) {
    s.page._br.toggleMax();
    return;
  }
  if (s?.device?._dev && (s.device._dev.isMax() || document.activeElement?.closest('#devicePane'))) {
    s.device._dev.toggleMax();
    return;
  }
  const L = curLayout();
  if (L && leavesOf(L.root).length > 1) {
    paneAct('zoom', L.focus);
    return;
  }
  if (s?.page?._br) { s.page._br.toggleMax(); return; }
  if (s?.device?._dev) { s.device._dev.toggleMax(); return; }
  if (typeof CH !== 'undefined' && CH.open) { chgMax(!CH.max); }
}
window.toggleZoom = toggleZoom;
// ⌘ chords act on panes. ⌘ never reaches a shell, so nothing is taken from the program running in the terminal.
function paneKey(e) {
  const L = curLayout(); if ($('pick').classList.contains('on')) return false;
  if (POP?.kind === 'failure') { e.preventDefault(); popClose(); return true; }
  if (S.prefix) return prefixKey(e, L);
  if (KEYS.prefixKey && e.ctrlKey && !e.metaKey && !e.altKey && (e.shiftKey ? e.code === 'Space' : e.code === 'KeyF')) { e.preventDefault(); setPrefix(true); return true; }
  if (!L) return false;
  // an open popup takes every key; the app's own shortcuts wait until it closes
  if (POP) { (POP.kind === 'pick' ? pickKey(e) : termKey(e, POP.t)); return true; }
  // with a terminal focused, ⌃ and ⌥ go to it before any app shortcut; only ⌃F and ⌘ reach the app
  const tk = termHasKeys();
  if (tk && !e.metaKey && (e.ctrlKey || e.altKey)) return termKey(e, tk);
  const mod = e.metaKey || e.ctrlKey, ar = { ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[e.key];
  // ⌃⌘ with h j k l or an arrow moves between panes, as in vim; adding ⇧ moves the divider instead
  const vim = { KeyH: [-1, 0], KeyL: [1, 0], KeyK: [0, -1], KeyJ: [0, 1] }[e.code] || ar;
  const hit = fn => { e.preventDefault(); fn(); return true; };
  if (vim && e.metaKey && e.ctrlKey && !e.altKey && !e.shiftKey) return hit(() => paneDir(...vim));
  // ⌃⌘N / ⌃⌘P next and previous window; ⌥⌘J / ⌥⌘K the sidebar's next and previous line
  if (e.metaKey && e.ctrlKey && !e.altKey && !e.shiftKey && (e.code === 'KeyN' || e.code === 'KeyP')) return hit(() => winStep(e.code === 'KeyN' ? 1 : -1));
  if (e.metaKey && e.altKey && !e.ctrlKey && !e.shiftKey && (e.code === 'KeyJ' || e.code === 'KeyK')) return hit(() => stepRow(e.code === 'KeyJ' ? 1 : -1));
  if (ar && mod && e.altKey) return hit(() => paneDir(...ar));
  if (e.metaKey && !e.ctrlKey && !e.altKey && e.code === 'KeyD') return hit(() => paneSplit(e.shiftKey ? 'col' : 'row'));
  if ((mod && e.shiftKey && e.key === 'Enter') || (e.metaKey && e.ctrlKey && !e.shiftKey && !e.altKey && e.code === 'KeyZ')) return hit(() => toggleZoom());
  if (L && e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey && e.key === 'w') return hit(() => paneClose(L.focus));
  const t = termHasKeys();
  return t ? termKey(e, t) : false;
}

// ⌃F arms a tmux-style prefix: the next key acts on panes and is never typed. The keys follow tmux with vim-style
// splits: v puts the new pane beside, s below; a sends ⌃F itself on. Any other key, or a click, disarms it.
function setPrefix(on) { S.prefix = on; S.psub = null; hintShow(on); }
const winStep = d => { const w = curWt(); if (!w) return; const W = winsOf(w); if (W.list.length) winGo((W.cur + d + W.list.length) % W.list.length); };
// After ⌃F: a waits for one more key and makes it an agent's; r and m stay on for h j k l until any other key.
const SUBS = {
  a: () => `<b>${esc(keyShow(KEYS.prefixKey))} a</b><span class="sp"></span><span>${hk('c')}agent window</span><span>${hk('v')}${hk('s')}agent split right / down</span><span>${hk('i')}agent in…</span><span>${hk('n')}in a new worktree</span><span>${hk('esc')}cancel</span>`,
  r: () => `<b>Resize</b><span class="sp"></span><span>${hk('h')}${hk('j')}${hk('k')}${hk('l')}move the divider</span><span>${hk('esc')}done</span>`,
  m: () => `<b>Move pane</b><span class="sp"></span><span>${hk('h')}${hk('j')}${hk('k')}${hk('l')}move</span><span>${hk('n')}${hk('b')}swap with next / previous</span><span>${hk('esc')}done</span>`,
};
function subStart(k) { hintShow(false); S.prefix = true; S.psub = k; const bar = $('prefix'); bar.classList.add('on'); bar.innerHTML = SUBS[k](); }
const HJKL = { h: [-1, 0], l: [1, 0], k: [0, -1], j: [0, 1], ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] };
function subKey(e, L) {
  const k = e.key, sub = S.psub, d = HJKL[k];
  if (sub === 'a') {
    setPrefix(false);
    if (k === 'c' || k === 'a') newAgent();
    else if ((k === 'v' || k === 's') && L) newAgent(k === 'v' ? 'row' : 'col');
    else if (k === 'i') openLauncher();
    else if (k === 'n') newWorktreeDraft();
    return true;
  }
  if (d && L && sub === 'r') { paneGrow(...d); return true; }
  if (d && L && sub === 'm') { runCmd({ h: 'swap-left', j: 'swap-down', k: 'swap-up', l: 'swap-right', ArrowLeft: 'swap-left', ArrowDown: 'swap-down', ArrowUp: 'swap-up', ArrowRight: 'swap-right' }[k]); return true; }
  if (sub === 'm' && (k === 'n' || k === 'b')) { runCmd(k === 'n' ? 'swap-next' : 'swap-prev'); return true; }
  setPrefix(false); return true;
}
function prefixKey(e, L) {
  if (['Shift', 'Control', 'Alt', 'Meta'].includes(e.key)) return true;
  e.preventDefault();
  if (S.psub) return subKey(e, L);
  if (e.key === '?' && !POP && !(e.key in KEYS.prefix)) return hintAll(), true;
  setPrefix(false);
  if (POP) { if (e.key === 'x' || e.key === (POP.kind === 'term' ? 'p' : 'f')) popHide(); else if (e.ctrlKey && e.code === 'KeyF') sendCtrlF(); return true; }
  if (keysTake(e, 'prefix')) return true;
  // c opens a shell window here and i asks where; a makes the next key an agent's; ⌃F again sends ⌃F on
  if (e.key === 'i') return openLauncher(null, false, 'term'), true;
  if (e.ctrlKey && e.code === 'KeyF') return sendCtrlF(), true;
  if (e.key === 'a') return subStart('a'), true;
  if (e.key === 'w') return openPicker(true), true;
  if (e.key === 'd') return chgToggle(), true;
  if (e.key === ' ') return nextAttention(), true;
  if (e.key === '(' || e.key === ')') return stepRow(e.key === ')' ? 1 : -1), true;
  if (e.key === 'c') return newWindow(), true;
  if (!L) return true;
  if (e.key === 'r' || e.key === 'm') return subStart(e.key), true;
  if (e.key === 'n' || e.key === 'b') return winStep(e.key === 'n' ? 1 : -1), true;
  if (/^[1-9]$/.test(e.key)) return winGo(+e.key - 1), true;
  if (e.key === 'Tab') return winGo(winsOf(curWt()).prev), true;
  if (e.key === ',') return renameWin(), true;
  if (e.key === 'q' || e.key === '&') return dropWin(curWt(), winsOf(curWt()).cur), true;
  if (e.key === 'p') return popShell(), true;
  if (e.key === 'f') return popPick(), true;
  const k = e.key, dir = { h: [-1, 0], l: [1, 0], k: [0, -1], j: [0, 1], ArrowLeft: [-1, 0], ArrowRight: [1, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] }[k];
  if (dir) paneDir(...dir);
  else if (k === 'v' || k === '%') paneSplit('row');
  else if (k === 's' || k === '"') paneSplit('col');
  else if (k === 'z') paneAct('zoom', L.focus);
  else if (k === 'x' && L.focus !== 'chat') paneClose(L.focus);
  else if (k === 'x' && unsent(current())) closeDraft(current());
  else if (k === 'o') paneCycle(1);
  return true;
}
// a literal ⌃F is forward-char, in the shell and in the composer alike
function sendCtrlF() {
  const t = POP ? POP.t : termHasKeys(), a = document.activeElement;
  if (POP && !t) return;
  if (t) { t.cur = Math.min(t.input.length, t.cur + 1); termInput(t); }
  else if (a.tagName === 'TEXTAREA' || a.tagName === 'INPUT') { const c = Math.min(a.value.length, a.selectionEnd + 1); a.setSelectionRange(c, c); }
}
document.addEventListener('mousedown', () => { if (S.prefix) setPrefix(false); });
// A right click on a tab opens the menu of its first agent, as its sidebar line would; a tab of terminals has none.
$('wtabs').addEventListener('contextmenu', e => {
  const t = e.target.closest('.wtab'), w = curWt(); if (!t || !w) return;
  e.preventDefault();
  const n = chatLeaves(fitChat(w).list[+t.dataset.win].root).find(x => SESSIONS.some(s => s.id === x.sid));
  if (n) openMenu('row', n.sid, null, e.clientX, e.clientY);
});

// A window switch can select its chat before focusing the destination shell.
// Record the final pane once both steps have finished.
const visits = [];
let visitIndex = -1;
function rememberVisit() {
  const w = curWt(), L = w && winLayout(w);
  if (!L) return;
  const n = leafNode(L.root, L.focus);
  if (!n || visits[visitIndex]?.node === n && visits[visitIndex].profile === S.profile) return;
  visits.splice(++visitIndex, Infinity, { profile: S.profile, w, node: n });
}
function navigate(step) {
  rememberVisit();
  for (let i = visitIndex + step; visits[i]; i += step) {
    const { profile, w, node } = visits[i];
    if (!PROFILES[profile] || w.deleted || !WORKTREES.includes(w)) continue;
    const W = winsOf(w), tab = W.list.findIndex(L => leafNode(L.root, leafId(node)) === node);
    if (tab < 0 || (node.sid && !SESSIONS.some(s => s.id === node.sid && live(s) && !s.hidden))) continue;
    visitIndex = i;
    if (S.profile !== profile) setProfile(profile);
    if (node.sid) select(node.sid);
    else goWin(w, tab);
    paneFocus(leafId(node));
    return;
  }
}
