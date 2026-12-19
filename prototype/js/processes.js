// ---------- processes, resources and ports ----------
// chasmd sends one snapshot of jobs, and every view below is a selector over it, so this list is also the wire model.
// A job is what chasm can name and stop as one thing: an agent's runtime (its CLI and the MCP servers it keeps as
// children), a command an agent's tool call or background shell started, a shell's foreground job, the shell
// itself, or a process in a worktree that chasm didn't start, found by its working directory. A job is a process
// group: its numbers are its tree's sum and its ports the union of the tree's listeners.
//   { line, wt, owner: { kind: 'agent'|'shell'|'stray', sid, win }, role: 'runtime'|'command'|'foreground'|'shell'|'stray',
//     pid, start, cmd, name, tree: [{ pid, cmd, mb }], cpu, cpu5, mb, grow, tool,
//     ports: [{ port, http }], runaway: { kind: 'cpu'|'mem', since, lvl, over } | null }
// `line` is the sidebar line the job shows on: an agent's ('s:id'), a shell window's ('w:wt:i') or its own ('x:pid').
// CPU is a share of one core averaged over 10 s (cpu) and 5 minutes (cpu5); memory is physical footprint in MB.
// chasmd samples every 15 s for the flags and totals, and every 2 s for a worktree whose hover card or Processes
// popover is open. Ports are listeners on loopback or wildcard addresses, each probed once for whether it speaks HTTP.
const HOST = { ramGb: 36, cores: 12, usedGb: 29.4 };
const hostUsed = () => S.pressure ? 34.6 : HOST.usedGb;
// A runaway: 5 minutes at a quarter of the Mac's cores (at least 3), or 12% of its memory (at least 4 GB), or above
// 2 GB and still growing for 5 minutes. Builds and tests are meant to be busy, so a command that is the running
// turn's tool call, or a shell job under 15 minutes old, isn't flagged. Once flagged, a job stays flagged until it
// falls below two-thirds of the threshold for a minute, so the chip doesn't flicker. Under host memory pressure the
// memory runaways turn red. chasmd owns the flag.
const HOT = { cpu5: Math.max(300, HOST.cores * 25), mb: Math.max(4096, HOST.ramGb * 1024 * .12), grow: 2048 };
const fmtMem = mb => !mb ? '0 B' : mb < 1000 / 1024 ? Math.ceil(mb * 1024) + ' KB'
  : mb < 9.95 ? mb.toFixed(1) + ' MB' : mb < 1023.5 ? Math.round(mb) + ' MB'
  : mb < 10188.8 ? (mb / 1024).toFixed(1) + ' GB' : Math.round(mb / 1024) + ' GB';
const fmtCpu = c => c < .5 ? '<1%' : Math.round(c) + '%';
const hashN = (s, lo, hi) => { let h = 0; for (const c of s) h = (h * 31 + c.charCodeAt(0)) >>> 0; return lo + h % (hi - lo + 1); };
const tot = (ps, k) => ps.reduce((n, p) => n + (p[k] || 0), 0);
const ago = t => { const m = Math.round((Date.now() - t) / 60e3); return m < 1 ? 'just now' : m < 60 ? m + ' min' : m < 1440 ? Math.round(m / 60) + ' h' : Math.round(m / 1440) + ' days'; };
// the agent's runtime: its CLI, idle or streaming a turn, and the MCP servers it started
const AGMB = { codex: [140, 230], claude: [340, 520], pi: [170, 260], agy: [420, 610] };
const MCP = { codex: [], claude: [['mcp-server-github', 52, 66], ['mcp-filesystem', 28, 36]], pi: [], agy: [['mcp-filesystem', 28, 36]] };
function runtimeOf(s) {
  const pid = hashN(s.id, 40100, 59900), cli = { codex: 'codex', claude: 'claude', pi: 'pi', agy: 'agy' }[s.harness];
  return { pid, cmd: cli, name: hname(s.harness), cpu: busy(s) ? hashN(s.id, 6, 18) : hashN(s.id, 0, 1) * .6, cpu5: busy(s) ? 9 : .3,
    tree: [{ pid, cmd: cli, mb: hashN(s.id, ...AGMB[s.harness]) }, ...MCP[s.harness].map(([c, lo, hi], i) => ({ pid: pid + 2 + i, cmd: c, mb: hashN(s.id + c, lo, hi) }))] };
}
// Processes in a worktree that no chasm window started: found by a slower port scan and attributed by their working
// directory. A removed worktree's leftovers are listed under the project.
const STRAY = [
  { wt: 'b-main', pid: 50312, cmd: 'python3 -m http.server 8000', name: 'Python', cpu: 0, cpu5: 0, mb: 18, ports: [{ port: 8000, http: true, namedUrl: 'billing-api.main.localhost:8000' }], since: Date.now() - 3 * 3600e3 },
  { wt: 'b-round', pid: 49210, cmd: 'target/debug/billing-api', name: 'billing-api', cpu: .4, cpu5: .3, mb: 108, ports: [{ port: 8080, http: true, shared: true, namedUrl: 'billing-api.invoice-rounding.localhost:8080' }], since: Date.now() - 25 * 60e3 },
  { wt: 'b-sqlx', pid: 39877, cmd: 'target/debug/billing-api', name: 'billing-api', cpu: .2, cpu5: .2, mb: 96, ports: [8081], since: Date.now() - 2 * 86400e3 },
];
const held = j => j.tool || (j.role === 'foreground' && Date.now() - j.start < 15 * 60e3);
// flagged jobs, by pid and start time, with when they crossed the threshold
const FLAG = new Map();
function runawayOf(j) {
  const id = j.pid + ':' + j.start, was = FLAG.get(id), k = was ? 2 / 3 : 1;
  const kind = j.role === 'shell' || S.quiet[id] || held(j) ? null : j.mb >= HOT.mb * k || (j.grow && j.mb >= HOT.grow * k) ? 'mem' : j.cpu5 >= HOT.cpu5 * k ? 'cpu' : null;
  if (!kind) { FLAG.delete(id); return null; }
  const since = was || j.hotSince || Date.now(); FLAG.set(id, since);
  return { kind, since, lvl: kind === 'mem' && S.pressure ? 'bad' : 'hot', over: kind === 'mem' ? j.mb / HOT.mb : j.cpu5 / HOT.cpu5 };
}
const portOf = p => {
  if (typeof p === 'number') return { port: p, http: true, namedUrl: null, shared: false };
  return { http: true, namedUrl: null, shared: false, ...p };
};
const portUrl = p => p.namedUrl ? `http://${p.namedUrl}` : `http://localhost:${p.port}`;
const portLabel = p => p.namedUrl || `localhost:${p.port}`;
function job(p, at) {
  const tree = p.tree || [{ pid: p.pid, cmd: p.cmd, mb: p.mb }];
  const j = { ...at, pid: p.pid, start: p.since || 0, cmd: p.cmd, name: p.name || p.cmd.split(' ')[0], tree, cpu: p.cpu ?? 0, cpu5: p.cpu5 ?? 0, mb: tot(tree, 'mb'), grow: !!p.grow, hotSince: p.hotSince,
    ports: (p.ports || []).map(portOf).sort((a, b) => b.http - a.http) };
  j.runaway = runawayOf(j);
  return j;
}
// the snapshot. A session with no process (new, setting up, stopped, exited, or after a reboot) has no jobs.
function jobs() {
  const out = [];
  for (const s of SESSIONS) {
    if (!live(s) || s.draft || s.off || s.setup) continue;
    const at = { line: 's:' + s.id, wt: s.wt, owner: { kind: 'agent', sid: s.id } };
    out.push(job(runtimeOf(s), { ...at, role: 'runtime' }));
    for (const k of s.kids || []) out.push(job(k, { ...at, role: 'command', tool: busy(s) }));
    if (s.bg) out.push(job({ cpu: 3, cpu5: 2, mb: 240, ...s.bg, pid: s.bg.pid || (s.bg.pid = hashN(s.id + s.bg.cmd, 44000, 47000)), ports: s.bg.ports || [+s.bg.url.split(':')[1]], since: s.bg.t0 }, { ...at, role: 'command' }));
  }
  for (const w of WORKTREES) winsOf(w).list.forEach((L, i) => {
    // a shell split beside an agent shows on the window's first agent line
    const cs = chatLeaves(L.root), line = cs.length ? 's:' + cs[0].sid : `w:${w.id}:${i}`;
    for (const id of leavesOf(L.root)) {
      const t = TERMS[id]; if (!t || t.dead) continue;
      const at = { line, wt: w.id, owner: { kind: 'shell', win: i, terminal: id } };
      out.push(job({ pid: t.pid || (t.pid = hashN(t.id + t.wt, 30100, 39900)), cmd: 'zsh', mb: 6 }, { ...at, role: 'shell' }));
      if (t.run) out.push(job({ cpu: 1, cpu5: 1, mb: 60, ...t.run, pid: t.run.pid || (t.run.pid = t.pid + 7), since: t.run.since || t.run.t0 }, { ...at, role: 'foreground' }));
    }
  });
  for (const p of STRAY) out.push(job(p, { line: 'x:' + p.pid, wt: p.wt, owner: { kind: 'stray' }, role: 'stray' }));
  return out;
}
const jobsAt = key => jobs().filter(j => j.line === key);
const jobsIn = w => jobs().filter(j => j.wt === w.id);
// Live HTTP servers listening in a worktree (defaults to the current worktree)
function wtProcs(w = curWt()) {
  if (!w) return [];
  const seen = new Set(), out = [];
  for (const j of jobsIn(w)) {
    for (const p of j.ports) {
      if (!p.http) continue;
      const key = p.namedUrl || String(p.port);
      if (seen.has(key)) continue;
      seen.add(key);
      out.push({ port: p.port, http: true, namedUrl: p.namedUrl, shared: !!p.shared, cmd: j.cmd, name: j.name, pid: j.pid, wt: w.name });
    }
  }
  return out;
}
const jobOf = pid => jobs().find(j => j.pid === pid);
const ownJobs = s => jobs().filter(j => j.owner.sid === s.id);
const runtimeJob = s => ownJobs(s).find(j => j.role === 'runtime');
// the worst runaway among some jobs: the one furthest over its threshold
const worst = js => js.filter(j => j.runaway).sort((a, b) => b.runaway.over - a.runaway.over)[0] || null;
// An idle agent is stopped after an hour, unless a command it started still runs; its MCP servers stop with it.
// The same agents are offered for stopping under memory pressure.
const blocker = s => ownJobs(s).find(j => j.role === 'command');
const canStop = s => live(s) && !s.draft && !s.setup && !s.off && !busy(s) && s.state !== 'approval' && !blocker(s);
const idleAgents = () => SESSIONS.filter(s => canStop(s) && !needsYou(s) && !(s.queue || []).length);
function heatTip(j) {
  const r = j.runaway, d = ago(r.since);
  return `${j.cmd} (${j.tree.length > 1 ? j.tree.length + ' processes' : 'pid ' + j.pid}) · ${r.kind === 'mem' ? fmtMem(j.mb) + (j.grow ? ', still growing' : '') : fmtCpu(j.cpu5) + ' CPU, 5-minute average'}${d === 'just now' ? '' : ' for ' + d}`
    + (r.lvl === 'bad' ? ' · the Mac is short of memory' : '') + (j.role === 'runtime' ? ' · click for the agent\'s menu' : ' · click to stop it');
}
// a runaway shows its number at the end of its line; on a folded project's header it is the icon alone. The agent's
// own runaway opens the agent's menu, which has its Stop.
const heatChip = (j, bare) => {
  if (!j) return '';
  const r = j.runaway, at = j.role === 'runtime' ? `data-row="${j.owner.sid}"` : `data-proc="${j.line}" data-pid="${j.pid}"`;
  return `<button class="heat ${r.lvl} ${bare ? 'bare' : ''}" ${at} title="${esc(heatTip(j))}">${mi(r.kind === 'mem' ? MI.mem : MI.gauge, 11)}${bare ? '' : r.kind === 'mem' ? fmtMem(j.mb) + (j.grow ? '&#8202;↑' : '') : fmtCpu(j.cpu5)}</button>`;
};
// listening ports, web ones first: the first, then +N. A click opens a web port in the browser; any other port, and a
// right-click, opens the menu.
function portChips(js, key) {
  const pp = js.flatMap(j => j.ports.map(x => ({ ...x, j }))).sort((a, b) => b.http - a.http); if (!pp.length) return '';
  const p0 = pp[0], { port, http, j } = p0;
  const tipUrl = portUrl(p0), extraTip = p0.shared && p0.namedUrl ? ` (shared port · ${p0.namedUrl})` : p0.namedUrl ? ` (${p0.namedUrl})` : '';
  return `<span class="ports"><button class="port" ${http ? `data-port="${port}"` : ''} ${p0.namedUrl ? `data-named-url="${esc(p0.namedUrl)}"` : ''} data-proc="${key}" data-pid="${j.pid}" title="${http ? `Open ${tipUrl}${extraTip}` : `localhost:${port} doesn't serve web pages; click to copy its address`} · ${esc(j.cmd)}${pp.length > 1 ? '' : ' · right-click for more'}">:${port}</button>${pp.length > 1 ? `<button class="port more" data-procmenu="${key}" title="${esc(pp.slice(1).map(x => ':' + x.port + (x.namedUrl ? ' (' + x.namedUrl + ')' : '') + ' · ' + x.j.cmd).join('\n'))}">+${pp.length - 1}</button>` : ''}</span>`;
}
// a line's chips: a runaway, or else its ports, so the title keeps its room
const lineChips = (js, key) => { const h = worst(js); return h ? heatChip(h) : portChips(js, key); };
// Stop goes through the job's owner: an agent's command by the harness's own kill, so the agent knows it was
// stopped; a shell's foreground job by SIGINT to the pty's foreground group; anything else by SIGTERM to its process
// group after checking the pid still has the same start time, then SIGKILL after 3 s. Never by name.
function stopJob(pid) {
  const j = jobOf(pid); if (!j) return;
  const s = SESSIONS.find(x => x.id === j.owner.sid), t = Object.values(TERMS).find(x => x.run && x.run.pid === pid);
  if (s && (s.kids || []).some(p => p.pid === pid)) { s.kids = s.kids.filter(p => p.pid !== pid); s.msgs.push({ note: `You stopped ${j.cmd}` }); }
  else if (s && s.bg && s.bg.pid === pid) { s.bg = null; s.msgs.push({ note: `You stopped ${j.cmd}` }); }
  else if (t) { termPrint(t, tc('y', `— chasm stopped ${j.cmd} —`)); termDone(t, 130); }
  else if (j.role === 'stray') STRAY.splice(STRAY.findIndex(p => p.pid === pid), 1);
  toast(`Stopped ${j.cmd}`, `${j.tree.length > 1 ? j.tree.length + ' processes' : 'pid ' + pid} · freed ${fmtMem(j.mb)}${j.ports.length ? ' · :' + j.ports.map(x => x.port).join(', :') + ' closed' : ''}`);
}
// the agent's own process, stopped on request or after an hour idle; the conversation stays and the next message
// starts it again. The first reason stays: a reboot after an idle stop doesn't hide why the agent stopped.
const OFFWHY = {
  idle: o => `chasm stopped the agent after an hour idle (${o.at}) to free its memory.`,
  you: o => `You stopped the agent's process at ${o.at}.`,
  archived: o => `Archiving stopped the agent's process${o.at ? ' at ' + o.at : ''}.`,
  reboot: () => 'The machine restarted, so the agent\'s process ended.',
  exit: o => `The agent's process exited at ${o.at}.`,
  crash: o => `The agent's process exited unexpectedly at ${o.at} (${o.sig}).${o.lost ? '' : ' It was idle, so nothing was lost.'}`,
};
const offText = s => OFFWHY[s.off.why](s.off) + (s.off.reboot ? ' The machine has restarted since.' : '') + ' Sending a message starts it again with the whole conversation and your permissions.';
// A live agent's status says so too, so "Idle" alone never has to mean either
function onText(s) {
  const b = blocker(s), r = runtimeJob(s);
  return `The agent's process is running · ${fmtMem(r.mb)}` + (busy(s) || s.state === 'approval' ? '' : b ? ` · chasm keeps it running while ${b.cmd} runs` : ` · idle for ${fmtAgo(s.ago)} · chasm stops it after an hour idle`);
}
const hhmm = () => new Date().toTimeString().slice(0, 5);
function stopAgent(s) {
  const mb = runtimeJob(s).mb; s.off = { why: 'you', at: hhmm() }; s.kids = [];
  toast(`Stopped ${hname(s.harness)}`, `freed ${fmtMem(mb)} · your next message starts it again`); render();
}
// what chasmd reapplies when it starts an agent again: its always-allow rules, model and permission mode. The note
// names one rule and counts several; its hover lists them.
function restartNote(s) {
  const a = s.allow || [];
  return { note: 'Started the agent again' + (a.length === 1 ? ` · kept your “always allow ${a[0]}” rule` : a.length ? ` · kept your ${a.length} always-allow rules` : ''), tip: a.length > 1 ? a.map(x => 'Always allow ' + x).join('\n') : '' };
}
const plain = t => t.replace(/```[\s\S]*?(```|$)/g, ' ').replace(/[`*#>|]/g, '').replace(/\s+/g, ' ').trim();
const inProj = (all, p) => all.filter(s => wtOf(s).project === p.id);
// the sidebar lists live agents only; past sessions are reached through History and search
const pastOf = () => [];
// a fixed order (worktree, then creation), so rows and their numbers stay put while agents work
const stable = list => [...list].sort((a, b) => WORKTREES.indexOf(wtOf(a)) - WORKTREES.indexOf(wtOf(b)));
const wtName = s => { const w = wtOf(s); return w.name; };
