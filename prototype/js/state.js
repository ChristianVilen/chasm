// ---------- state ----------
const S = {
  focus: {}, agyBin: 'ok', proj: { work: 'billing', hobby: 'workmux' }, lastSel: {}, winIds: [], pickI: 0,
  profile: 'work', lastProfile: null, layout: 'workspace', fopen: {}, sel: {}, q: '', filter: 'all',
  open: { 'gone-all': true }, closedGroups: {}, gone: 'recent', hidx: -1, paste: null, qpick: null,
  rewind: null, drafts: {}, menu: null, undo: null, find: null, sub: null, rm: null, quiet: {}, procs: null,
  // Sidebar toggle, activity sort, multi-select, drag order, inline project rename
  sidebarHidden: false, sort: 'manual', sortHeld: null, chosen: [], chosenAnchor: null, wtOrder: {},
  chosenWorktrees: [], chosenWorktreeAnchor: null,
  renamingProject: null,
  // Sidebar display settings (aligned with real Chasm app)
  projectIcons: true, hideProjectChevrons: false, compactWorktrees: false,
  automationsFolded: false, githubOpen: null,
  // Working indicator, themes, inactive pane opacity, agents.order
  spinner: 'spinner', spinnerColor: 'green', theme: 'default', lightTheme: 'catppuccin-latte',
  darkTheme: 'default', inactiveOpacity: 0.62, agentsOrder: null,
  // Attachments, checkout card, subagents, attention
  pickedAttach: null, checkoutConfirm: null, closedNativeTabs: {}, seenNeedsCauses: new Set(),
  // Chrome, history, chooser, diagnostics, updates, notifications, toasts
  banners: true, pluginProblem: null, diskFull: false, crashBanner: null, update: null, toasts: [], diag: null,
  pickAllProfiles: false, histAllProfiles: false, histTools: false, newPill: false,
};
PROJECTS.forEach(p => S.open['gone-' + p.id] = true);
const $ = id => document.getElementById(id);
const esc = s => String(s).replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
const oneLine = s => String(s || '').replace(/\s+/g, ' ').trim();
const commandLine = cmd => {
  const lines = String(cmd || '').split(/\r?\n/).map(l => l.trim()).filter(Boolean);
  const first = lines.find(l => !l.startsWith('#')) || lines[0] || '';
  return lines.length > 1 && first ? first + ' …' : first;
};
const wtOf = s => WORKTREES.find(w => w.id === s.wt);
const projOf = w => PROJECTS.find(p => p.id === w.project);
const projLabel = p => p ? (p.displayName || p.name) : '';
// A session belongs to the profile whose harness directory holds it, the account it ran under. chasm starts a session
// in its project's profile, so only a session started outside chasm can differ (`profile`).
const profOf = s => s.profile || projOf(wtOf(s)).profile;
const profSessions = () => SESSIONS.filter(s => profOf(s) === S.profile);
// with one profile, or none configured, nothing names profiles: no switcher, no "All profiles" toggles
const multi = () => Object.keys(PROFILES).length > 1;
const pdot = k => `<span class="pdot" style="background:${PROFILES[k].color}" title="${esc(PROFILES[k].label)} profile"></span>`;
const live = s => s.state !== 'closed';
const order = { approval: 0, running: 1, idle: 2, closed: 3 };
const byRecency = (a, b) => (live(a) ? 0 : 1) - (live(b) ? 0 : 1) || a.ago - b.ago;
const fmtAgo = m => m < 1 ? 'now' : m < 60 ? m + 'm' : m < 1440 ? Math.floor(m / 60) + 'h' : Math.floor(m / 1440) + 'd';
// A turn's clock where room is short (sidebar lines): seconds only in the first minute, then whole minutes, so a
// long turn changes once a minute and the text stays two or three characters until the first hour
const fmtRun = sec => {
  sec = Math.max(0, Math.floor(sec));
  const m = Math.floor(sec / 60), h = Math.floor(m / 60), d = Math.floor(h / 24);
  return sec < 60 ? sec + 's' : m < 60 ? m + 'm' : h < 24 ? h + 'h' + (m % 60 ? ` ${m % 60}m` : '') : d + 'd' + (h % 24 ? ` ${h % 24}h` : '');
};
const lastMsg = s => s.msgs[s.msgs.length - 1] || {};
const ws = () => S.layout === 'workspace';
const curProj = () => S.proj[S.profile];
const initials = n => { const a = n.split('-'); return (a.length > 1 ? a[0][0] + a[1][0] : n.slice(0, 2)).toUpperCase(); };
const projState = (pid, all) => { const ss = all.filter(s => wtOf(s).project === pid); return { needs: ss.filter(s => live(s) && !s.snooze && needsYou(s)).length, running: ss.filter(s => s.state === 'running').length, live: ss.filter(live).length, last: Math.min(9e9, ...ss.map(s => s.ago)) }; };
const current = () => SESSIONS.find(s => s.id === S.sel[S.profile]);
// A worktree with terminals and no live agent is selected on its own, as `wt:<id>`; its view is its terminals.
const wtSel = id => typeof id === 'string' && id.startsWith('wt:') ? WORKTREES.find(w => w.id === id.slice(3)) || null : null;
// Name matching ignores case and separators, and falls back to in-order letters: "billingapi" and "bapi" both find billing-api.
const norm = t => t.toLowerCase().replace(/[^a-z0-9]/g, '');
const subseq = (t, q) => { let i = 0; for (const c of t) if (c === q[i]) i++; return i === q.length; };
const fz = (text, q, loose = true) => q.toLowerCase().split(/\s+/).filter(Boolean).every(t => { const a = norm(text), b = norm(t); return text.toLowerCase().includes(t) || (!!b && (a.includes(b) || (loose && subseq(a, b)))); });
