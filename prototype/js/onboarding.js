// ---------- first-run projects ----------
// How a new user finds their projects. project_roots has no default: until a root is added, the picker lists Home,
// says what roots are and offers two actions, Open folder… and Add project root…. The strip above the window steps
// through the states; everything inside the window is the design, and it stays clickable from any state.
const $ = id => document.getElementById(id);
const esc = s => String(s).replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' })[c]);
const svg = (d, n = 14) => `<svg class="mi" viewBox="0 0 16 16" width="${n}" height="${n}" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">${d}</svg>`;
const MI = {
  repo: '<path d="M4 2.5h7.5v11H4a1.5 1.5 0 0 1-1.5-1.5V4A1.5 1.5 0 0 1 4 2.5z"/><path d="M2.5 11.5A1.5 1.5 0 0 1 4 10h7.5"/>',
  folder: '<path d="M2 4.5A1.5 1.5 0 0 1 3.5 3h3l1.5 1.5h4.5A1.5 1.5 0 0 1 14 6v5.5a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 2 11.5z"/>',
  home: '<path d="M2.5 7.5 8 3l5.5 4.5"/><path d="M4 6.5V13h8V6.5"/>',
  open: '<path d="M2 4.5A1.5 1.5 0 0 1 3.5 3h3l1.5 1.5h4.5A1.5 1.5 0 0 1 14 6v5.5a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 2 11.5z"/><path d="M6.5 9.5h4M8.5 7.5l2 2-2 2"/>',
  root: '<path d="M2 4.5A1.5 1.5 0 0 1 3.5 3h3l1.5 1.5h4.5A1.5 1.5 0 0 1 14 6v5.5a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 2 11.5z"/><path d="M8 7v4M6 9h4"/>',
  clock: '<circle cx="8" cy="8" r="5.5"/><path d="M8 5v3l2 1.5"/>',
  term: '<path d="M3 4.5 6 8l-3 3.5M8 11.5h5"/>',
  warn: '<path d="M8 2.5 14 13H2z"/><path d="M8 6.5v3M8 11.2v.1"/>',
};

// ---- the file system the prototype sees: no ~/code, repos in ~/src, and a two-level ~/work ----
const REPOS = {
  '~/src': ['aven', 'chasm-fork', 'ripgrep', 'zed'],
  '~/work/acme': ['billing-api', 'web-console', 'infra', 'data-pipeline', 'design-system', 'mobile'],
  '~/work/personal': ['blog', 'dotfiles', 'notes-app'],
};
const PLAIN = ['~', '~/work', '~/notes', '~/Downloads', '~/shared'];
const UNREADABLE = ['~/shared'];
const isRepo = p => Object.entries(REPOS).some(([d, rs]) => rs.some(r => `${d}/${r}` === p));
const isDir = p => PLAIN.includes(p) || p in REPOS || isRepo(p);
const direct = p => (REPOS[p] || []).map(name => ({ name, path: `${p}/${name}` }));
// the folders one level down that hold repositories, for a root chosen a level too high
const nested = p => Object.keys(REPOS).filter(d => d.startsWith(p + '/') && !d.slice(p.length + 1).includes('/'));
const parent = p => p.slice(0, p.lastIndexOf('/')) || '~';
const base = p => p.slice(p.lastIndexOf('/') + 1);
const norm = p => p.trim().replace(/\/+$/, '') || p.trim();
const repos = n => `${n} ${n === 1 ? 'repository' : 'repositories'}`;
const rootState = r => !isDir(r) ? 'missing' : UNREADABLE.includes(r) ? 'unreadable' : direct(r).length ? 'ok' : 'empty';

// agent sessions the user ran before chasm, by folder
const HISTORY = [
  { path: '~/work/acme/billing-api', h: 'Claude Code', ago: '2 hours ago' },
  { path: '~/work/acme/web-console', h: 'Codex', ago: 'yesterday' },
  { path: '~/work/personal/blog', h: 'Claude Code', ago: '4 days ago' },
];
const COMMON = ['~/code', '~/src', '~/projects', '~/Projects', '~/dev', '~/work', '~/repos'];

const S = {
  scene: 1, roots: [], registered: [], open: null, suggest: true, noPortal: false, refuse: false, profile: false,
  q: '', sel: 0, items: [], note: null, pickOn: false, sheet: null, dlg: null, settings: false, confirm: null, old: false,
};

// ---- what the picker lists ----
const listed = () => {
  const out = [...S.registered];
  for (const r of S.roots) if (rootState(r) === 'ok') for (const x of direct(r)) if (!out.some(o => o.path === x.path)) out.push({ ...x, type: 'git' });
  return out;
};
const histRepos = () => HISTORY.filter(x => !listed().some(l => l.path === x.path)).slice(0, 3);
function suggestedRoots() {
  if (S.roots.length || S.profile) return [];
  const out = [], counts = {};
  for (const x of HISTORY) counts[parent(x.path)] = (counts[parent(x.path)] || 0) + 1;
  for (const [d, n] of Object.entries(counts)) if (n >= 2 && direct(d).length) out.push(d);
  for (const d of COMMON) if (!out.includes(d) && direct(d).length) out.push(d);
  return out.slice(0, 2);
}

function explainCopy() {
  const typed = 'You can also type a path above; ⇥ completes it.';
  const what = 'Open a folder, or add a project root: a folder whose Git repositories Chasm lists here.';
  if (S.profile) return ['No projects yet', `The <b>Work</b> profile has no project roots. ${what}`, typed];
  if (!S.roots.length) return ['No projects yet', what, typed];
  if (S.roots.length === 1) {
    const r = `<code>${S.roots[0]}</code>`;
    const say = { missing: `Your project root ${r} doesn't exist.`, unreadable: `Couldn't read your project root ${r}: permission denied.`, empty: `Your project root ${r} has no Git repositories directly inside it.` }[rootState(S.roots[0])];
    return ['No projects found', say, typed];
  }
  const names = S.roots.map(r => `<code>${r}</code>${rootState(r) === 'missing' ? ' (missing)' : rootState(r) === 'unreadable' ? ' (can\'t be read)' : ''}`);
  return ['No projects found', `Your project roots are ${names.slice(0, -1).join(', ')} and ${names[names.length - 1]}. None has any Git repositories yet.`, typed];
}

function buildItems() {
  const q = S.q.trim().toLowerCase(), isPath = /^[~\/]/.test(q), all = listed();
  const items = [];
  if (S.old) { // the picker as it is today
    if (!q || 'home'.includes(q)) items.push({ kind: 'home' });
    return items;
  }
  const empty = !all.length;
  if (!q && empty) {
    items.push({ kind: 'explain' });
    if (S.suggest) {
      const h = histRepos(), r = suggestedRoots();
      if (h.length) { items.push({ kind: 'sec', label: 'From your agent sessions' }); items.push(...h.map(x => ({ kind: 'hist', ...x }))); }
      if (r.length) { items.push({ kind: 'sec', label: 'Suggested project roots' }); items.push(...r.map(path => ({ kind: 'sroot', path }))); }
    }
    items.push({ kind: 'sep' });
  } else {
    const hit = x => !q || (isPath ? x.path.toLowerCase().startsWith(q) : (x.name + ' ' + x.path).toLowerCase().includes(q));
    items.push(...all.filter(hit).map(x => ({ kind: 'proj', ...x })));
  }
  if (!q || 'home'.includes(q) || q === '~') items.push({ kind: 'home' });
  if (isPath && q !== '~' && isDir(norm(S.q)) && !all.some(x => x.path === norm(S.q))) items.push({ kind: 'typed', path: norm(S.q) });
  if (q && !items.some(i => ['proj', 'home', 'typed'].includes(i.kind))) items.push({ kind: 'nomatch' });
  // Open folder… is always offered; Add project root… only while nothing but Home is listed, as Settings has it after
  items.push({ kind: 'open' });
  if (empty) items.push({ kind: 'addroot' });
  if (!(empty && !q)) {
    const bad = S.roots.filter(r => rootState(r) === 'missing' || rootState(r) === 'unreadable');
    if (bad.length) items.push({ kind: 'cap', roots: bad });
  }
  return items;
}
const pickable = it => !['explain', 'sec', 'sep', 'nomatch', 'cap'].includes(it.kind);

function rowHtml(it, i) {
  const sel = i === S.sel ? ' sel' : '';
  const row = (cls, icon, body, tail = '') => `<div class="prow${cls}${sel}" data-pick="${i}"><span class="pic">${svg(icon)}</span><div class="sbody"><div class="stitle">${body}</div></div>${tail}</div>`;
  switch (it.kind) {
    case 'explain': { const [t, d, d2] = explainCopy(); return `<div class="ob-explain"><div class="t">${t}</div><div class="d">${d}</div><div class="d dim">${d2}</div></div>`; }
    case 'sec': return `<div class="sec">${esc(it.label)}</div>`;
    case 'sep': return '<div class="ob-sep"></div>';
    case 'nomatch': return `<div class="ob-nomatch"><b>No project matches.</b>Type a path, or choose Open folder…</div>`;
    case 'cap': return `<div class="ob-cap">${svg(MI.warn, 12)}${it.roots.map(r => `<code>${r}</code> ${rootState(r) === 'missing' ? "doesn't exist" : "couldn't be read"}`).join(' · ')}<button data-ob="settings">Project roots…</button></div>`;
    case 'home': return row('', MI.home, `<b>Home</b><span class="pp">~</span>`, S.old ? '' : '<span class="tag c">folder</span>');
    case 'proj': return row('', it.type === 'folder' ? MI.folder : MI.repo, `<b>${esc(it.name)}</b><span class="pp">${esc(it.path)}</span>`);
    case 'typed': return row('', isRepo(it.path) ? MI.repo : MI.folder, `<span class="mono">${esc(it.path)}</span>`, `<span class="tag c">${isRepo(it.path) ? 'repository' : 'folder'}</span>`);
    case 'hist': return row('', MI.repo, `<b>${esc(base(it.path))}</b><span class="pp">${esc(it.path)}</span>`, `<span class="tag c">${esc(it.h)} · ${esc(it.ago)}</span>`);
    case 'sroot': return row(' ob-sroot', MI.root, `<span class="mono">${esc(it.path)}</span><span class="ob-rpath">${repos(direct(it.path).length)}: ${direct(it.path).slice(0, 3).map(x => x.name).join(', ')}${direct(it.path).length > 3 ? '…' : ''}</span>`, '<span class="ob-go">↵ add as project root</span>');
    case 'open': return row(' ob-act', MI.open, `<span>Open folder…</span><span class="ob-desc">Open a repository or any folder</span>`);
    case 'addroot': return row(' ob-act', MI.root, `<span>Add project root…</span><span class="ob-desc">Find the Git repositories inside a folder</span>`);
  }
  return '';
}

function renderPicker() {
  $('obPick').classList.toggle('on', S.pickOn);
  if (!S.pickOn) return;
  S.items = buildItems();
  if (!pickable(S.items[S.sel] || {})) S.sel = S.items.findIndex(pickable);
  $('obPickIcon').innerHTML = svg(MI.repo, 15);
  $('obQ').placeholder = 'Open project…  name, branch or ~/path';
  $('obList').innerHTML = S.items.map(rowHtml).join('') || '<div class="ob-old">No project matches.</div>';
  const n = $('obNote'); n.className = 'ob-note' + (S.note ? ' on ' + S.note.t : ''); n.innerHTML = S.note ? S.note.html : '';
  const it = S.items[S.sel] || {};
  const enter = { open: 'choose a folder', addroot: 'add a project root', sroot: 'add as project root' }[it.kind];
  $('obFoot').innerHTML = '<span class="kh"><kbd>↑</kbd><kbd>↓</kbd>choose</span>'
    + (enter ? `<span class="kh"><kbd>↵</kbd>${enter}</span>` : '<span class="kh"><kbd>↵</kbd>open shell</span><span class="kh"><kbd>⌘↵</kbd>open agent</span>')
    + '<span class="kh"><kbd>⇥</kbd>complete path</span><span class="kh end"><kbd>esc</kbd>close</span>';
  const s = $('obList').querySelector('.sel'); if (s) s.scrollIntoView({ block: 'nearest' });
}

function openPicker(q = '') {
  S.pickOn = true; S.q = q; S.sel = 0; $('obQ').value = q; render(); $('obQ').focus();
}
function closePicker() { S.pickOn = false; S.note = null; render(); }

function activate(i, agent) {
  const it = S.items[i]; if (!it || !pickable(it)) return;
  if (it.kind === 'open') return openFolder();
  if (it.kind === 'addroot') return openSheet('');
  if (it.kind === 'sroot') return addRoots([it.path], 'picker');
  const path = it.kind === 'home' ? '~' : it.path;
  openProject(path, agent);
}

// Open folder…: the system dialog, or where there is none, the picker's own path field
function openFolder() {
  if (S.noPortal) {
    S.q = '~/'; $('obQ').value = '~/'; S.sel = 0;
    S.note = { t: 'warn', html: "The folder dialog isn't available. Type a path above; ⇥ completes it." };
    render(); $('obQ').focus(); return;
  }
  S.dlg = { purpose: 'open', sel: '~/work/acme/billing-api' }; render();
}

function openProject(path, agent) {
  if (path !== '~' && !S.registered.some(x => x.path === path)) S.registered.push({ name: base(path), path, type: isRepo(path) ? 'git' : 'folder' });
  S.open = { path, agent }; S.pickOn = false; S.sheet = null; S.dlg = null; S.note = null; S.settings = false; render();
}

// ---- Add project root ----
function openSheet(path, from) { S.sheet = { path, checked: {}, err: null, from: from || (S.settings ? 'settings' : 'picker') }; S.pickOn = false; render(); setTimeout(() => { const f = $('obRootPath'); if (f) { f.focus(); f.setSelectionRange(f.value.length, f.value.length); } }); }
function sheetCase(p) {
  if (!p) return { k: 'idle' };
  if (p === '~') return { k: 'home' };
  if (S.roots.includes(p)) return { k: 'already' };
  if (!isDir(p)) return { k: 'missing' };
  if (UNREADABLE.includes(p)) return { k: 'unreadable' };
  if (isRepo(p)) return { k: 'repo' };
  if (direct(p).length) return { k: 'found', list: direct(p) };
  if (nested(p).length) return { k: 'nested', subs: nested(p) };
  return { k: 'empty' };
}
function sheetHtml() {
  const sh = S.sheet, p = norm(sh.path), c = sheetCase(p);
  let prev, btns;
  const add = (label, paths, pri = true) => `<button class="btn ${pri ? 'pri' : ''}" data-addroots="${esc(JSON.stringify(paths))}">${label}</button>`;
  switch (c.k) {
    case 'idle': prev = '<div class="ob-prev idle">Choose or type a folder to see what chasm would find in it.</div>'; btns = '<button class="btn pri" disabled>Add root</button>'; break;
    case 'found': { const n = c.list.length, names = c.list.slice(0, 3).map(x => x.name).join(', ') + (n > 3 ? ` and ${n - 3} more` : '');
      prev = `<div class="ob-prev"><div class="h"><span class="dot"></span>Found ${repos(n)}</div><div class="names">${esc(names)}</div></div>`; btns = add('Add root', [p]); break; }
    case 'repo': prev = `<div class="ob-prev warn"><div class="h"><span class="dot"></span><code>${esc(p)}</code> is a repository</div><div>Open it, or add <code>${esc(parent(p))}</code> to find the repositories beside it.</div></div>`;
      btns = `<button class="btn" data-openpath="${esc(p)}">Open ${esc(base(p))}</button>` + add(`Use ${esc(parent(p))}`, [parent(p)]); break;
    case 'nested': { if (!Object.keys(sh.checked).length) c.subs.forEach(s => sh.checked[s] = true); const on = c.subs.filter(s => sh.checked[s]);
      prev = `<div class="ob-prev warn"><div class="h"><span class="dot"></span>No repositories directly inside <code>${esc(p)}</code></div><div>They're one level deeper. Add these folders as project roots instead:</div>`
        + c.subs.map(s => `<div class="ob-chk ${sh.checked[s] ? 'on' : ''}" data-chk="${esc(s)}"><i>${sh.checked[s] ? '✓' : ''}</i><code>${esc(s)}</code><span class="n">· ${repos(direct(s).length)}</span></div>`).join('') + '</div>';
      btns = add(`Add ${esc(p)} anyway`, [p], false) + (on.length ? add(on.length === 1 ? 'Add 1 root' : `Add ${on.length} roots`, on) : '<button class="btn pri" disabled>Add roots</button>'); break; }
    case 'empty': prev = `<div class="ob-prev warn"><div class="h"><span class="dot"></span>No repositories in <code>${esc(p)}</code> yet</div><div>Add it to create projects in it later, or open it as a folder.</div></div>`;
      btns = `<button class="btn" data-openpath="${esc(p)}">Open as folder</button>` + add('Add root', [p]); break;
    case 'already': prev = `<div class="ob-prev"><div class="h"><span class="dot"></span><code>${esc(p)}</code> is already a project root</div></div>`; btns = '<button class="btn pri" data-ob="showroot">Show its projects</button>'; break;
    case 'missing': prev = `<div class="ob-prev bad"><div class="h"><span class="dot"></span>Can't read <code>${esc(p)}</code></div><div>There's no folder there.</div></div>`; btns = '<button class="btn pri" disabled>Add root</button>'; break;
    case 'unreadable': prev = `<div class="ob-prev bad"><div class="h"><span class="dot"></span>Can't read <code>${esc(p)}</code></div><div>Permission denied.</div></div>`; btns = '<button class="btn pri" disabled>Add root</button>'; break;
    case 'home': prev = '<div class="ob-prev bad"><div class="h"><span class="dot"></span>Your home folder is too broad to search</div><div>Choose the folder that holds your repositories.</div></div>'; btns = '<button class="btn pri" disabled>Add root</button>'; break;
  }
  const err = sh.err ? `<div class="ob-err"><div>Couldn't add it to your config file: <code>project_roots</code> is set under <code>channels.stable</code>. Add <code>${esc(sh.err)}</code> under <code>project_roots</code> yourself.</div><div class="row"><button class="btn sm">Open config file</button><button class="btn sm quiet">Copy path</button></div></div>` : '';
  const pnote = sh.noPortal ? `<div class="ob-pnote">The folder dialog isn't available. Type the path; ⇥ completes it.</div>` : '';
  return `<h2>Add project root</h2><div class="d">Choose the folder that holds your repositories. Chasm lists the Git repositories directly inside it: <code>~/work</code> finds <code>~/work/api</code>, not <code>~/work/client/api</code>.</div>`
    + `<div class="ob-field"><input id="obRootPath" placeholder="~/path/to/folder" spellcheck="false" autocomplete="off" value="${esc(sh.path)}"><button class="btn" data-ob="browse">Browse…</button></div>${pnote}${prev}${err}`
    + `<div class="mfoot"><button class="btn quiet" data-ob="sheetCancel">Cancel<kbd>esc</kbd></button>${btns}</div>`;
}
function addRoots(paths, from) {
  if (S.refuse) { if (!S.sheet) openSheet(paths[0], from); S.sheet.err = paths.join(', '); return render(); }
  for (const p of paths) if (!S.roots.includes(p)) S.roots.push(p);
  const n = paths.reduce((a, p) => a + direct(p).length, 0);
  const what = paths.length === 1 ? `<code>${esc(paths[0])}</code>` : `${paths.length} project roots`;
  S.note = { t: 'ok', html: `Added ${what} · ${n ? repos(n) : 'no repositories yet'}` };
  const back = (S.sheet && S.sheet.from) || from;
  S.sheet = null;
  if (back === 'settings') { S.settings = true; render(); } else openPicker(S.q);
}
function closeSheet() { const back = S.sheet && S.sheet.from; S.sheet = null; if (back === 'settings') render(); else openPicker(S.q); }

// ---- the stand-in for the system folder dialog ----
const DLG_DIRS = ['~', '~/Downloads', '~/notes', '~/shared', '~/src', '~/src/ripgrep', '~/work', '~/work/acme', '~/work/acme/billing-api', '~/work/personal'];
function dlgHtml() {
  const d = S.dlg, depth = p => p === '~' ? 0 : p.split('/').length - 1;
  return `<div class="nh">${d.purpose === 'open' ? 'Open folder' : 'Choose a project root'}<span>the system's folder dialog</span></div><div class="nl">`
    + DLG_DIRS.map(p => `<div class="nr ${p === d.sel ? 'sel' : ''}" data-dlg="${esc(p)}" style="padding-left:${8 + depth(p) * 16}px">${svg(isRepo(p) ? MI.repo : MI.folder, 13)}${esc(p === '~' ? 'raine' : base(p))}</div>`).join('')
    + `</div><div class="nf"><button data-ob="dlgCancel">Cancel</button><button class="pri" data-ob="dlgOk">${d.purpose === 'open' ? 'Open' : 'Choose'}</button></div>`;
}
function dlgOk() {
  const d = S.dlg; S.dlg = null;
  if (d.purpose === 'open') return openProject(d.sel);
  S.sheet.path = d.sel; S.sheet.checked = {}; S.sheet.err = null; render();
}

// ---- sidebar, main area and settings ----
function renderSide() {
  $('obProf').textContent = S.profile ? 'Work' : '';
  const o = S.open, key = '<kbd>⇧⌘I</kbd>';
  $('obLive').textContent = o ? '1 live' : '0 live';
  if (o) {
    const name = o.path === '~' ? 'Home' : base(o.path);
    $('obSide').innerHTML = `<div class="ob-proj">${svg(o.path === '~' ? MI.home : MI.repo)}${esc(name)}<span class="path">${esc(o.path)}</span></div><div class="ob-row sel">${svg(o.agent ? MI.clock : MI.term, 12)}${o.agent ? 'New session' : 'zsh'}</div>`
      + `<div class="ob-sempty" style="padding-top:18px"><button class="ob-obtn" data-ob="pick">${svg(MI.repo, 13)}Open project…${key}</button></div>`;
    return;
  }
  $('obSide').innerHTML = S.old
    ? `<div class="ob-sempty"><div class="t">Nothing open</div><div class="d">Projects show here while they have agents or terminals.</div><button class="ob-obtn" data-ob="pick">${svg(MI.repo, 13)}Open project…${key}</button></div>`
    : `<div class="ob-sempty"><div class="d">Projects you're working in appear here.</div><button class="ob-obtn" data-ob="pick">${svg(MI.repo, 13)}Open project…${key}</button></div>`;
}
function renderMain() {
  const o = S.open;
  if (o) {
    $('obMain').innerHTML = `<div class="ob-tabs"><span class="tab">${svg(MI.term, 12)}${o.agent ? 'Claude Code' : 'zsh'}</span></div><div class="ob-term"><span class="p">${esc(o.path)}</span> ${o.agent ? '' : '$ '}<span style="opacity:.5">▍</span></div>`;
    return;
  }
  $('obMain').innerHTML = S.old
    ? `<div class="ob-mempty"><div class="old">Nothing open</div><div class="bbtns"><button class="btn" data-ob="pick">Open project… <kbd>⇧⌘I</kbd></button><button class="btn" data-ob="home">Open shell in Home</button></div></div>`
    : `<div class="ob-mempty"><div class="bic">${svg(MI.repo, 18)}</div><div class="bt">Open a project</div><div class="bs">Open a Git repository or any folder to run agents and terminals in it.</div><div class="bbtns"><button class="btn pri" data-ob="pick">Open project… <kbd>⇧⌘I</kbd></button><button class="btn" data-ob="home">Open shell in Home</button></div></div>`;
}
function renderSettings() {
  $('obSet').classList.toggle('on', S.settings);
  if (!S.settings) return;
  const status = r => ({ ok: [repos(direct(r).length), ''], empty: ['no repositories yet', ''], missing: ['not found', 'warn'], unreadable: ["can't be read", 'warn'] })[rootState(r)];
  const prof = S.profile ? [['~/work/acme', 'Work profile']] : [];
  const rows = prof.map(([r, t]) => `<div class="ob-root"><span class="p">${r}</span><span class="tag">${t}</span><span class="s">${repos(direct(r).length)}</span></div>`)
    .concat(S.roots.map(r => { const [s, c] = status(r); return `<div class="ob-root"><span class="p">${esc(r)}</span><span class="s ${c}">${s}</span><button class="btn" data-remove="${esc(r)}">Remove</button></div>`; }));
  const note = S.note && S.settings ? `<div class="ob-note on ok" style="border:0;padding:0 0 8px">${S.note.html}</div>` : '';
  $('obSet').innerHTML = `<div class="ob-seth"><h1>Settings</h1><span class="p">~/.config/chasm/config.yaml</span><span class="ob-sp"></span><button class="btn quiet" data-ob="closeSettings">Close<kbd>esc</kbd></button></div>`
    + `<div class="ob-setb"><div class="ob-setnav">${['Agents', 'Notifications', 'Appearance', 'Terminal', 'Profiles', 'Keys', 'Commands', 'Projects and worktrees', 'All settings'].map(x => `<div class="${x.startsWith('Projects') ? 'on' : ''}">${x}</div>`).join('')}</div>`
    + `<div class="ob-setc"><h2>Projects and worktrees</h2><div class="lead">Where projects are found, what opens them and how worktrees are kept.</div>${note}`
    + `<h3>Project roots</h3><div class="sd">Chasm lists the Git repositories directly inside these folders. Projects you open from elsewhere stay listed too.</div>`
    + `<div class="ob-roots">${rows.join('') || '<div class="ob-rempty">No project roots. Projects you open still stay listed.</div>'}</div>`
    + `<div class="ob-setrow"><button class="btn" data-ob="addrootSettings">${svg(MI.root, 13)}Add project root…</button>${S.profile ? '<span class="lnk">Profile roots are edited in the config file</span>' : ''}</div>`
    + `<div class="ob-other">editor · worktree.* · history.* · agents.direnv · retention.prune_every: as on the settings page today</div></div></div>`;
}
function renderOverlays() {
  $('obSheet').classList.toggle('on', !!S.sheet);
  if (S.sheet) {
    const f = document.activeElement && document.activeElement.id === 'obRootPath', pos = f ? document.activeElement.selectionStart : null;
    $('obSheetBody').innerHTML = sheetHtml();
    if (f) { const n = $('obRootPath'); n.focus(); n.setSelectionRange(pos, pos); }
  }
  $('obDlg').classList.toggle('on', !!S.dlg);
  if (S.dlg) $('obDlgBody').innerHTML = dlgHtml();
  $('obConfirm').classList.toggle('on', !!S.confirm);
  if (S.confirm) $('obConfirmBody').innerHTML = `<h2>Stop listing repositories in <span class="mono">${esc(S.confirm)}</span>?</h2><div class="d" style="color:var(--muted)">Projects you've opened from it stay, and no files are touched.</div><div class="mfoot"><button class="btn quiet" data-ob="confirmNo">Cancel<kbd>esc</kbd></button><button class="btn danger" data-ob="confirmYes">Remove</button></div>`;
}

// ---- prototype strip ----
const SCENES = [
  ['Today', () => { S.old = true; }],
  ['First run', () => {}],
  ['Picker: no roots', () => { S.suggest = false; S.pickOn = true; }],
  ['Picker: suggestions', () => { S.pickOn = true; }],
  ['Picker: roots find nothing', () => { S.roots = ['~/notes']; S.pickOn = true; }],
  ['Picker: projects listed', () => { S.roots = ['~/src', '~/old']; S.registered = [{ name: 'billing-api', path: '~/work/acme/billing-api', type: 'git' }]; S.pickOn = true; }],
  ['Picker: no match', () => { S.roots = ['~/src']; S.pickOn = true; S.q = 'invoice'; }],
  ['Add project root', () => { S.sheet = { path: '~/work', checked: {}, err: null, from: 'picker' }; }],
  ['Linux, no folder dialog', () => { S.noPortal = true; S.pickOn = true; S.suggest = false; }],
  ['Settings', () => { S.roots = ['~/src', '~/work/personal', '~/old']; S.settings = true; }],
];
const EMPTY_VARIANTS = [['one empty', ['~/notes']], ['missing', ['~/old']], ['unreadable', ['~/shared']], ['several', ['~/notes', '~/old']], ['Work profile', null]];
const SHEET_PATHS = ['~/src', '~/work', '~/work/acme/billing-api', '~/notes', '~', '~/old'];
function scene(n) {
  Object.assign(S, { scene: n, roots: [], registered: [], open: null, suggest: true, noPortal: false, refuse: false, profile: false, q: '', sel: 0, note: null, pickOn: false, sheet: null, dlg: null, settings: false, confirm: null, old: false });
  SCENES[n - 1][1]();
  $('obQ').value = S.q; render();
  if (S.pickOn) $('obQ').focus();
}
function renderProto() {
  let extra = '';
  if (S.scene === 5) extra = `<span class="grp">roots<span class="seg">${EMPTY_VARIANTS.map(([t, r], i) => `<button class="${(r ? JSON.stringify(r) === JSON.stringify(S.roots) && !S.profile : S.profile) ? 'on' : ''}" data-var="${i}">${t}</button>`).join('')}</span></span>`;
  if (S.scene === 8) extra = `<span class="grp">folder<span class="seg">${SHEET_PATHS.map(p => `<button class="${S.sheet && S.sheet.path === p ? 'on' : ''}" data-spath="${esc(p)}">${esc(p)}</button>`).join('')}</span></span><span class="grp"><label><input type="checkbox" data-tog="refuse" ${S.refuse ? 'checked' : ''}> config can't be written</label></span>`;
  extra += `<span class="grp"><label><input type="checkbox" data-tog="noPortal" ${S.noPortal ? 'checked' : ''}> no folder dialog</label></span>`;
  $('obProto').innerHTML = `<b>First-run projects</b><span class="seg">${SCENES.map(([t], i) => `<button class="${S.scene === i + 1 ? 'on' : ''}" data-scene="${i + 1}">${i + 1} ${t}</button>`).join('')}</span>${extra}<span class="hint">⇧⌘I opens the picker · everything is clickable</span>`;
}

function render() { renderProto(); renderSide(); renderMain(); renderSettings(); renderPicker(); renderOverlays(); }

// ---- events ----
document.addEventListener('click', e => {
  const t = e.target.closest('[data-scene],[data-var],[data-spath],[data-ob],[data-pick],[data-addroots],[data-openpath],[data-chk],[data-dlg],[data-remove]');
  if (!t) { if (e.target.classList.contains('scrim')) escape(); return; }
  const d = t.dataset;
  if (d.scene) { history.replaceState(null, '', '#' + d.scene); return scene(+d.scene); }
  if (d.var) { const [, r] = EMPTY_VARIANTS[+d.var]; S.roots = r || []; S.profile = !r; return render(); }
  if (d.spath) { S.sheet = { ...S.sheet, path: d.spath, checked: {}, err: null }; return render(); }
  if (d.pick) return activate(+d.pick, e.metaKey || e.ctrlKey);
  if (d.addroots) return addRoots(JSON.parse(d.addroots));
  if (d.openpath) return openProject(d.openpath);
  if (d.chk) { S.sheet.checked[d.chk] = !S.sheet.checked[d.chk]; return render(); }
  if (d.dlg) { S.dlg.sel = d.dlg; return render(); }
  if (d.remove) { S.confirm = d.remove; return render(); }
  switch (d.ob) {
    case 'pick': return openPicker();
    case 'home': return openProject('~');
    case 'settings': S.pickOn = false; S.settings = true; S.note = null; return render();
    case 'closeSettings': S.settings = false; S.note = null; return render();
    case 'addrootSettings': return openSheet('', 'settings');
    case 'browse':
      if (S.noPortal) { S.sheet.noPortal = true; render(); return $('obRootPath').focus(); }
      S.dlg = { purpose: 'root', sel: '~/work' }; return render();
    case 'sheetCancel': return closeSheet();
    case 'showroot': { const p = norm(S.sheet.path); S.sheet = null; return openPicker(p + '/'); }
    case 'dlgCancel': S.dlg = null; return render();
    case 'dlgOk': return dlgOk();
    case 'confirmNo': S.confirm = null; return render();
    case 'confirmYes': S.roots = S.roots.filter(r => r !== S.confirm); S.confirm = null; S.note = null; return render();
  }
});
document.addEventListener('change', e => { const k = e.target.dataset.tog; if (k) { S[k] = e.target.checked; render(); } });
document.addEventListener('dblclick', e => { const t = e.target.closest('[data-dlg]'); if (t) { S.dlg.sel = t.dataset.dlg; dlgOk(); } });
$('obQ').addEventListener('input', e => { S.q = e.target.value; S.sel = 0; if (S.note && S.note.t === 'warn' && !S.q.startsWith('~')) S.note = null; renderPicker(); });
document.addEventListener('input', e => { if (e.target.id === 'obRootPath') { S.sheet.path = e.target.value; S.sheet.checked = {}; S.sheet.err = null; renderOverlays(); renderProto(); } });

const ALL_DIRS = () => [...new Set([...PLAIN, ...Object.keys(REPOS), ...Object.entries(REPOS).flatMap(([d, rs]) => rs.map(r => `${d}/${r}`))])];
// ⇥ completes a path to the longest prefix the matching folders share
function complete(v) {
  const m = ALL_DIRS().filter(p => p.startsWith(v) && p !== v);
  if (!m.length) return v;
  let c = m[0]; for (const p of m) while (!p.startsWith(c)) c = c.slice(0, -1);
  return m.length === 1 ? c + '/' : c;
}
function escape() {
  if (S.dlg) S.dlg = null; else if (S.confirm) S.confirm = null; else if (S.sheet) return closeSheet(); else if (S.pickOn) return closePicker(); else if (S.settings) S.settings = false;
  render();
}
document.addEventListener('keydown', e => {
  if (e.key === 'Escape') { e.preventDefault(); return escape(); }
  if ((e.metaKey || e.ctrlKey) && e.shiftKey && e.key.toLowerCase() === 'i') { e.preventDefault(); return openPicker(); }
  if (S.dlg) { if (e.key === 'Enter') dlgOk(); return; }
  if (S.sheet && e.target.id === 'obRootPath') {
    if (e.key === 'Tab') { e.preventDefault(); S.sheet.path = complete(e.target.value); S.sheet.checked = {}; render(); }
    if (e.key === 'Enter') { const b = $('obSheetBody').querySelector('.mfoot .btn.pri:not([disabled])'); if (b) b.click(); }
    return;
  }
  if (!S.pickOn) return;
  const step = dir => { let i = S.sel; do { i += dir; } while (S.items[i] && !pickable(S.items[i])); if (S.items[i]) S.sel = i; renderPicker(); };
  if (e.key === 'ArrowDown' || (e.ctrlKey && e.key === 'n')) { e.preventDefault(); step(1); }
  else if (e.key === 'ArrowUp' || (e.ctrlKey && e.key === 'p')) { e.preventDefault(); step(-1); }
  else if (e.key === 'Enter') { e.preventDefault(); activate(S.sel, e.metaKey || e.ctrlKey); }
  else if (e.key === 'Tab' && /^[~\/]/.test(S.q)) { e.preventDefault(); S.q = $('obQ').value = complete(S.q); S.sel = 0; renderPicker(); }
});

// #N opens scene N, so a state can be linked to
const fromHash = () => { const n = +location.hash.slice(1); return n >= 1 && n <= SCENES.length ? n : 2; };
window.addEventListener('hashchange', () => scene(fromHash()));
scene(fromHash());
