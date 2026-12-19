// ---------- new projects and folder projects, from the launcher ----------
// Typing a name no project has offers to create it in each of the shown profile's roots; a typed path
// that doesn't exist offers to create it there. Creating runs git init and makes an empty first commit, so the
// project's worktrees branch from a commit. An existing directory outside every repository opens as a folder
// project: agents and terminals, no worktrees. Its row is followed by one that sets git up in it, except in Home, a
// directory holding repositories, or one you can't write to. Home, the home directory as a folder project, is always
// listed, in whichever profile is shown. A name or path that can't be a project says why on its row.
const NP = { busy: null, err: null };
// the file system the launcher sees beside DIRS: directories holding others, files, and a place you can't write to
const FS_DIRS = ['~', '~/work', '~/code', '~/tmp', '/opt', '/opt/tools'];
const FS_FILES = ['~/code/notes.md', '~/work/README.md'];
const READONLY = ['/opt', '/'];
// a repository outside every root, and a plain folder in one
DIRS.push({ path: '~/src/acme-tools', git: true }, { path: '~/code/sketches', git: false });
const npNorm = p => p.replace(/\/+$/, '') || '/';
const npParent = p => p.lastIndexOf('/') > 0 ? p.slice(0, p.lastIndexOf('/')) : p.startsWith('/') ? '/' : null;
const npBase = p => p.slice(p.lastIndexOf('/') + 1);
const npDir = p => FS_DIRS.includes(p) || DIRS.some(d => d.path === p) || PROJECTS.some(x => x.path === p);
const noGitProj = p => WORKTREES.some(w => w.project === p.id && noGit(w));
const npGit = p => (DIRS.find(d => d.path === p) || {}).git || PROJECTS.some(x => x.path === p && !noGitProj(x));
// the repository holding p, p included
const npRepo = p => { for (let d = p; d; d = npParent(d)) { if (npGit(d)) return d; if (d === '/') break; } return null; };
const npHolds = p => DIRS.some(d => d.git && npParent(d.path) === p) || PROJECTS.some(x => !noGitProj(x) && npParent(x.path) === p);
const npWritable = p => !READONLY.some(r => p === r || p.startsWith(r + '/'));
// why a name can't be a new project's directory; '' when it can
function npNameWhy(n) {
  if (n === '.' || n === '..') return "isn't a folder name";
  if (n.startsWith('.')) return "starts with '.': hidden folders aren't listed as projects";
  if (n.startsWith('-')) return "can't start with '-'";
  if (n.endsWith('__worktrees')) return 'names ending in __worktrees hold a project\'s worktrees';
  const bad = [...n].find(c => !/[\p{L}\p{N}._-]/u.test(c));
  return bad ? `${bad === ' ' ? 'a space' : `'${bad}'`} isn't allowed: use letters, digits, '.', '_' and '-'` : '';
}
const npBad = (what, why) => [{ np: 'bad', what, why }];
// a new directory at p, in profile k when it is under one's root
function npNew(p, k) {
  const why = npNameWhy(npBase(p)), par = npParent(p), repo = npRepo(par);
  if (FS_FILES.includes(p)) return npBad(p, 'a file is there');
  if (why) return npBad(p, why);
  if (repo) return npBad(p, `it would be inside the repository ${repo}`);
  if (!npWritable(par)) return npBad(p, `you can't create folders in ${par}`);
  return [{ np: 'create', path: p, prof: k, dir: { path: p, git: true } }];
}
// an existing directory: set git up in it, when that's safe; the folder itself is the launcher's directory row
function npHere(p, k) {
  const repo = npRepo(p);
  if (repo && repo !== p) return npBad(p, `it's inside the repository ${repo}`);
  if (repo || p === '~' || npHolds(p) || !npWritable(p)) return [];
  return [{ np: 'init', path: p, prof: k, dir: { path: p, git: true } }];
}
function npOffers(raw) {
  const q = raw.trim();
  if (!q) return [];
  // ~name is another user's home in a shell, not a path here: a search, like any other word
  if (/^~[^\/]/.test(q)) return [];
  if (/^(~|\/)/.test(q)) {
    const p = npNorm(q);
    if (p === '~') return [];
    if (p === '/') return npBad('/', "/ can't be a project");
    if (npDir(p)) return npHere(p, null);
    if (FS_FILES.includes(p)) return npBad(p, 'a file is there');
    const par = npParent(p);
    return npDir(par) ? npNew(p, null) : npBad(p, `${par} doesn't exist`);
  }
  // several words are a search; a project's own name opens it
  if (/\s/.test(q) || q.includes('/') || PROJECTS.some(x => x.profile === S.profile && x.name.toLowerCase() === q.toLowerCase())) return [];
  const why = npNameWhy(q);
  if (why) return npBad(q, why);
  // only the shown profile's roots: another profile's are reached by switching to it, or by a typed path
  const roots = PROFILES[S.profile].roots.map(r => [r + '/' + q, S.profile]);
  // setting git up in a folder that is there comes before creating one elsewhere
  return [...roots.flatMap(([p, k]) => npDir(p) && !npGit(p) ? npHere(p, k) : []), ...roots.flatMap(([p, k]) => npDir(p) ? [] : npNew(p, k))];
}
// Home matches its name and ~; with nothing typed it ends the list
const npHomeShown = q => !PROJECTS.some(p => p.home && p.profile === S.profile) && (!q || q === '~' || q === '~/' || fz('home', q));
function npRow(it, i) {
  const sel = i === L.i ? 'sel' : '', other = it.prof && multi() && it.prof !== S.profile ? ` · ${PROFILES[it.prof].label}` : '';
  if (it.np === 'home') return `<div class="prow ${sel}" data-lpick="${i}"><span class="pic">${mi(MI.folder)}</span><div class="sbody"><div class="stitle"><b>Home</b><span class="pp">~</span></div></div><span class="tag c">folder · no worktrees</span></div>`;
  if (it.np === 'bad') return `<div class="prow npbad ${sel}" data-lpick="${i}"><span class="pic">${mi(MI.warn)}</span><div class="sbody"><div class="stitle"><span>Can't create <span class="mono">${esc(it.what)}</span></span><span class="npwhy">${esc(it.why)}</span></div></div></div>`;
  const busy = NP.busy === it.path, name = esc(npBase(it.path));
  const title = it.np === 'create' ? `Create <b>${name}</b>` : `Set up git in <b>${name}</b>`;
  const tag = busy ? `<span class="tag c"><span class="st running"></span>${it.np === 'create' ? 'creating' : 'setting up'}…</span>`
    : `<span class="tag c">${it.np === 'create' ? 'new git repository' : 'git init · its files stay untracked'}${other}</span>`;
  return `<div class="prow npnew ${sel}" data-lpick="${i}"><span class="pic">${mi(MI.plus)}</span><div class="sbody"><div class="stitle"><span>${title}</span><span class="pp">${esc(it.path)}</span></div></div>${tag}</div>`;
}
const npErrHtml = () => NP.err ? `<div class="nperr">${mi(MI.warn, 13)}<span>${esc(NP.err)}</span></div>` : '';
// Home in the shown profile: listed in each, and its agents run in the profile shown when they start
function npHome() {
  const id = 'home-' + S.profile;
  if (!PROJECTS.some(p => p.id === id)) { PROJECTS.push({ id, profile: S.profile, name: 'Home', path: '~', home: true, temp: true }); WORKTREES.push({ id: id + '-main', project: id, name: 'no git', main: true }); }
  return PROJECTS.find(p => p.id === id);
}
// chasmd registers the directory as a git project, its profile the root's or the one you chose
function npRegister(path, k) {
  let p = PROJECTS.find(x => x.path === path && x.profile);
  if (p) { const w = WORKTREES.find(x => x.project === p.id && x.main); if (noGit(w)) w.name = 'main'; p.temp = false; }
  else { p = { id: 'p' + Date.now(), profile: k, name: npBase(path), path }; PROJECTS.push(p); WORKTREES.push({ id: p.id + '-main', project: p.id, name: 'main', main: true }); }
  const d = DIRS.find(x => x.path === path); if (d) d.git = true; else DIRS.push({ path, git: true });
  return p;
}
const npIdentity = () => 'git has no name and email to commit with. Run git config --global user.name "…" and git config --global user.email "…", then try again. Nothing was created.';
// The launcher's next step, as for any project: the agent's form, or a terminal straight away
function npOpen(p, bg) {
  L.wt = WORKTREES.find(w => w.project === p.id && w.main).id; L.dir = null; L.newWt = false;
  if (L.mode === 'project' && L.harness !== 'term') return openProjectWt(WORKTREES.find(w => w.id === L.wt));
  if (L.harness === 'term') { $('lQ').value = ''; return launch(bg); }
  L.stage = 2; $('lQ').value = ''; renderLauncher(); $('lQ').focus();
}
// ↵ makes the project and opens a terminal in it; ⌘↵ opens a blank agent session in it instead
function npPick(i, bg, agent) {
  const it = L.items[i];
  if (it.np === 'bad' || NP.busy) return;
  if (it.np === 'home') return npOpen(npHome(), bg);
  const k = it.prof || dirProfile(it.path);
  if (!it.prof && multi() && !rootProfile(it.path) && !DIRPROF[it.path]) return askProfile(i, bg);
  NP.busy = it.path; NP.err = null; renderLauncher();
  setTimeout(() => {
    NP.busy = null;
    if (S.noGitId) { NP.err = npIdentity(); return renderLauncher(); }
    const p = npRegister(it.path, k);
    toast(it.np === 'create' ? `Created ${it.path}` : `Set up git in ${it.path}`, it.np === 'create' ? 'git init and an empty first commit' : 'git init and an empty first commit · its files stay untracked');
    if (p.profile !== S.profile) setProfile(p.profile);
    // ⌘↵: a blank session in the new project, its first message typed in the composer
    if (agent) { $('launch').classList.remove('on'); return newAdhoc(WORKTREES.find(w => w.project === p.id && w.main).id); }
    L.harness = 'term'; npOpen(p, bg);
  }, 700);
}
// Set up git… from a folder project's menu or its Changes panel: the same as the launcher's row, in place
function npSetUpGit(p) {
  if (p.home) return;
  if (S.noGitId) return toast(`Couldn't set up git in ${p.name}`, 'git has no name and email to commit with: run git config --global user.name and user.email');
  const w = WORKTREES.find(x => x.project === p.id && x.main); w.name = 'main'; p.temp = false;
  const d = DIRS.find(x => x.path === p.path); if (d) d.git = true; else DIRS.push({ path: p.path, git: true });
  toast(`Set up git in ${p.name}`, 'git init and an empty first commit · its files stay untracked'); render();
}
// where a session runs, as its header says it: a folder project by its path, as it has no branch
const locHtml = w => noGit(w) ? `${mi(MI.folder, 11)}<span>${esc(projOf(w).name)}</span><span class="mono dim">${esc(projOf(w).path)}</span>` : `<span>${esc(projOf(w).name)}</span>${mi(MI.chev, 10)}<span class="mono">${esc(w.name)}</span>`;
const locText = w => noGit(w) ? `${projOf(w).name} · ${projOf(w).path}` : `${projOf(w).name} › ${w.name}`;
// what a folder project says where a worktree feature would be
const npNoWt = w => `${projOf(w).name} is a folder, not a git repository: worktrees need git`;
function npChgEmpty(w) {
  const p = projOf(w);
  return `<div class="chdiff"><div class="npchg">${mi(MI.folder, 22)}<div class="t">No changes to show</div><div class="d"><span class="mono">${esc(p.path)}</span> isn't a git repository, so there is no branch or uncommitted work to compare. Turns' file changes, worktrees and pull requests need git too.</div>${p.home ? '<div class="d">Home stays a plain folder: Chasm never sets up git there.</div>' : `<button class="btn" data-mact="npInit" data-v="${p.id}">${mi(MI.plus, 12)}Set up git in ${esc(p.name)}</button><div class="d dim">Runs git init and makes an empty first commit. Its files stay untracked.</div>`}</div></div>`;
}
