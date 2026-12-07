// ---------- hover peek ----------
let peekT, peekId = null;
function hidePeek() { clearTimeout(peekT); peekId = null; $('peek').classList.remove('on', 'wp'); }
function showPeek(r) {
  const s = SESSIONS.find(x => x.id === r.dataset.sel);
  if (!s || s.draft || S.menu || s.id === S.sel[S.profile] || !document.body.contains(r)) return;
  const u = [...s.msgs].reverse().find(m => m.user !== undefined), a = [...s.msgs].reverse().find(m => m.md && plain(m.md)), lm = lastMsg(s), k = waitOf(s), turns = s.msgs.filter(m => m.user !== undefined).length;
  const call = lm.approval ? `<div class="call cmd">$ ${esc(lm.cmd)}</div>` : lm.form ? `<div class="call ask">${formSummary(lm)}</div>` : lm.ask ? `<div class="call ask">${esc(lm.ask)} · ${lm.opts.length} options</div>`
    : k === 'limited' ? `<div class="call">Usage limit reached · resets at ${esc(s.reset)}</div>` : k === 'bg' ? `<div class="call m">${esc(s.bg.cmd)} is still running · ${esc(s.bg.url)}</div>` : lm.note && k === 'failed' ? `<div class="call m">${esc(lm.note)}</div>` : '';
  const p = $('peek');
  p.innerHTML = (u ? `<div><span class="who">You</span><div class="you">${esc(u.user)}</div></div>` : '') + (a ? `<div><span class="who">${s.harness === 'claude' ? 'Claude' : 'Pi'}</span><div class="re">${esc(plain(a.md))}</div></div>` : '') + call
    + (s.off ? `<div class="call m">${esc(offText(s))}</div>` : '')
    + `<div class="meta"><span class="mono">${esc(wtName(s))}</span><span>${turns} turn${turns === 1 ? '' : 's'}</span><span>${busy(s) ? 'working now' : s.ago < 1 ? 'just now' : fmtAgo(s.ago) + ' ago'}</span><span>${s.off ? 'not running' : s.setup ? '' : 'running · ' + fmtMem(tot(ownJobs(s), 'mb'))}</span></div>`;
  const sr = document.querySelector('.side').getBoundingClientRect(), rr = r.getBoundingClientRect();
  p.classList.add('on'); p.style.left = sr.right + 8 + 'px'; p.style.top = Math.max(8, Math.min(rr.top - 4, innerHeight - p.offsetHeight - 12)) + 'px';
}

// A worktree's card on hover: every window's jobs with CPU and memory, their ports, what isn't running and why, and
// anything running there that chasm didn't start. The numbers live here so the sidebar can stay quiet. Pinned in the
// Processes popover, the same table has Stop on each job and on each agent that could be stopped.
function wtRows(w) {
  const W = fitChat(w), mine = SESSIONS.filter(s => s.wt === w.id && live(s) && !s.draft), js = jobsIn(w), out = [];
  const agent = s => out.push({ s, js: js.filter(j => j.owner.sid === s.id) });
  W.list.forEach((L, i) => {
    const cs = chatLeaves(L.root);
    cs.forEach(n => { const s = mine.find(x => x.id === n.sid); if (s) agent(s); });
    if (leavesOf(L.root).some(id => TERMS[id])) out.push({ name: cs.length ? 'Shell beside it' : winName(L), js: js.filter(j => j.owner.kind === 'shell' && j.owner.win === i), shell: true });
  });
  for (const s of mine) if (chatWin(W, s.id) < 0) agent(s);
  js.filter(j => j.role === 'stray').forEach(j => out.push({ stray: j, js: [j] }));
  return out;
}
function wtTable(w, pin) {
  const gs = wtRows(w), all = gs.flatMap(g => g.js);
  const cls = (j, k) => j && j.runaway && j.runaway.kind === k ? j.runaway.lvl : '';
  const nums = (j, cpu, mb) => `<span class="c ${cls(j, 'cpu')}">${fmtCpu(cpu)}</span><span class="m ${cls(j, 'mem')}">${fmtMem(mb)}</span>`;
  const ports = j => j.ports.map(x => pin && x.http ? `<button class="pp" data-port="${x.port}" title="Open http://localhost:${x.port}">:${x.port}</button>` : `<span class="pp ${x.http ? '' : 'nh'}" ${x.http ? '' : 'title="Not a web page"'}>:${x.port}</span>`).join('');
  const stop = j => pin ? `<button class="pstop" data-pstop="${j.pid}" title="Stop ${esc(j.name)}${j.tree.length > 1 ? ' and its children' : ' · pid ' + j.pid}">Stop</button>` : '';
  const kid = (j, tg) => `<div class="prc kid"><span class="n"><span class="mono">${esc(j.cmd)}</span>${ports(j)}${tg}</span>${stop(j)}${nums(j, j.cpu, j.mb)}</div>`;
  const rows = gs.map(g => {
    if (g.stray) return `<div class="prc"><span class="ic">${mi(MI.proc, 12)}</span><span class="n"><span class="mono">${esc(g.stray.cmd)}</span>${ports(g.stray)}<span class="tg">Outside Chasm</span></span>${stop(g.stray)}${nums(g.stray, g.stray.cpu, g.stray.mb)}</div>`;
    // a shell window is one row: its name is its foreground command, and the numbers include the shell
    if (g.shell) { const fg = g.js.find(j => j.role === 'foreground'); return `<div class="prc"><span class="ic">${mi(MI.term, 12)}</span><span class="n"><span class="mono">${esc(g.name)}</span>${g.js.map(ports).join('')}</span>${fg ? stop(fg) : ''}${g.js.length ? nums(fg, tot(g.js, 'cpu'), tot(g.js, 'mb')) : '<span class="off">ended</span>'}</div>`; }
    // an agent's row is its CLI. The MCP servers it started are listed under it and stop with it; only a command it
    // started keeps an idle agent running.
    const s = g.s, rt = g.js.find(j => j.role === 'runtime');
    return `<div class="prc"><span class="ic">${statusIcon(s)}</span><span class="n"><span class="tt">${esc(s.title)}</span></span>${rt ? (pin && canStop(s) ? `<button class="pstop" data-pstopag="${s.id}" title="Stop the agent's process · frees ${fmtMem(rt.mb)}">Stop</button>` : '') + nums(rt, rt.cpu, rt.tree[0].mb) : `<span class="off" title="${esc(s.off ? offText(s) : '')}">${s.setup ? 'setting up' : 'not running'}</span>`}</div>`
      + (rt ? rt.tree.slice(1).map(x => `<div class="prc kid"><span class="n"><span class="mono">${esc(x.cmd)}</span><span class="tg">with the agent</span></span><span class="c">${fmtCpu(0)}</span><span class="m">${fmtMem(x.mb)}</span></div>`).join('') : '')
      + g.js.filter(j => j.role === 'command').map(j => kid(j, busy(s) ? '' : '<span class="tg k">keeps the agent running</span>')).join('');
  }).join('');
  const off = gs.filter(g => g.s && g.s.off);
  return `<div class="wph">${pin ? `<span class="wpj">${esc(projOf(w).name)}</span>` : ''}<span class="mono">${esc(noGit(w) ? projOf(w).path : w.name)}</span>${prBadge(w)}${diffStat(w)}</div><div class="wpp mono">${esc(pathOf(w))}</div>`
    + (rows ? `<div class="pt"><div class="prc th"><span class="n">Processes</span><span class="c">CPU</span><span class="m">Memory</span></div>${rows}<div class="prc tf"><span class="n">This worktree</span><span class="c">${fmtCpu(tot(all, 'cpu'))}</span><span class="m">${fmtMem(tot(all, 'mb'))}</span></div></div>` : '<div class="wpe">No windows and nothing running here.</div>')
    + (off.length ? `<div class="wpn">${off.length === 1 ? 'One agent is' : off.length + ' agents are'} not running; ${off.length === 1 ? 'it starts' : 'each starts'} again when you send it a message.</div>` : '');
}
const CPUNOTE = 'CPU is a share of one core, so 400% is four cores. An idle agent is stopped after an hour unless a command it started still runs.';
const wtPeekHtml = w => wtTable(w) + `<div class="wpn">${CPUNOTE}</div><div class="wpn">Right-click a port or a line to stop a process, or choose Processes… in the worktree's menu.</div>`;
function showWPeek(el) {
  const w = WORKTREES.find(x => x.id === el.dataset.wtm);
  if (!w || S.menu || S.procs || !document.body.contains(el)) return;
  const p = $('peek'); p.innerHTML = wtPeekHtml(w); p.classList.add('on', 'wp');
  const sr = document.querySelector('.side').getBoundingClientRect(), rr = el.getBoundingClientRect();
  p.style.left = sr.right + 8 + 'px'; p.style.top = Math.max(8, Math.min(rr.top - 4, innerHeight - p.offsetHeight - 12)) + 'px';
}
// The Processes popover: the hover cards are a glance, this is where you act. Clicking the status bar's memory opens
// it for every worktree, Processes… in a worktree's menu for that one. It stays until esc or a click outside, and
// while it's open chasmd samples what it shows every 2 s. It offers to stop the agents that are idle and wait on
// nothing, the same ones the hourly idle stop would take.
function openProcs(wt) { hidePeek(); $('utip').classList.remove('on', 'rtip'); S.procs = { wt: wt || null }; renderProcs(); }
function closeProcs() { S.procs = null; $('procs').classList.remove('on'); }
function renderProcs() {
  if (!S.procs) return;
  const P = S.procs, el = $('procs'), mb = w => tot(jobsIn(w), 'mb');
  const ws = P.wt ? [WORKTREES.find(w => w.id === P.wt)] : WORKTREES.filter(w => jobsIn(w).length).sort((a, b) => mb(b) - mb(a));
  const idle = idleAgents().filter(s => !P.wt || s.wt === P.wt), free = tot(idle.flatMap(ownJobs), 'mb');
  el.innerHTML = `<div class="pph"><b>Processes</b><span>${P.wt ? 'updated every 2 s while open' : `Chasm uses ${fmtMem(tot(jobs(), 'mb'))} of ${HOST.ramGb} GB · every 2 s while open`}</span><button class="ib" data-pclose title="Close (esc)">${mi(MI.x, 11)}</button></div>`
    + (idle.length ? `<div class="pidle ${S.pressure ? 'bad' : ''}"><span>${S.pressure ? 'Memory is low. ' : ''}${idle.length === 1 ? 'One agent is' : idle.length + ' agents are'} idle and waiting on nothing.</span><button class="btn ${S.pressure ? 'pri' : ''}" data-pidle>Stop ${idle.length === 1 ? 'it' : 'them'} · frees ${fmtMem(free)}</button></div>` : '')
    + ws.map(w => `<div class="ppw">${wtTable(w, true)}</div>`).join('') + `<div class="wpn">${CPUNOTE}</div>`;
  el.classList.add('on');
  const a = P.wt ? document.querySelector(`.wth[data-wtm="${P.wt}"]`) : document.querySelector('[data-res]'), sr = document.querySelector('.side').getBoundingClientRect();
  if (P.wt) { const r = a ? a.getBoundingClientRect() : { top: 60 }; el.style.left = sr.right + 8 + 'px'; el.style.top = Math.max(8, Math.min(r.top - 4, innerHeight - el.offsetHeight - 12)) + 'px'; }
  else { const r = a.getBoundingClientRect(); el.style.left = Math.max(8, Math.min(r.left, innerWidth - el.offsetWidth - 8)) + 'px'; el.style.top = Math.max(8, r.top - el.offsetHeight - 8) + 'px'; }
}
function stopIdle() {
  const idle = idleAgents().filter(s => !S.procs || !S.procs.wt || s.wt === S.procs.wt), mb = tot(idle.flatMap(ownJobs), 'mb');
  for (const s of idle) s.off = { why: 'you', at: hhmm() };
  toast(`Stopped ${idle.length} idle agent${idle.length === 1 ? '' : 's'}`, `freed ${fmtMem(mb)} · each starts again when you send it a message`); render();
}
document.addEventListener('click', e => {
  const el = $('procs');
  if (!S.procs) return;
  if (!el.contains(e.target)) { if (!e.target.closest('[data-res],#menu')) closeProcs(); return; }
  const b = e.target.closest('[data-pclose],[data-pstop],[data-pstopag],[data-pidle]'); if (!b) return;
  const d = b.dataset;
  if (d.pclose !== undefined) return closeProcs();
  if (d.pstop) { stopJob(+d.pstop); return render(); }
  if (d.pstopag) return stopAgent(SESSIONS.find(x => x.id === d.pstopag));
  if (d.pidle !== undefined) return stopIdle();
});
document.addEventListener('keydown', e => { if (e.key === 'Escape' && S.procs) { e.preventDefault(); e.stopImmediatePropagation(); closeProcs(); } }, true);
