// ---------- hover peek ----------
let peekT, peekId = null, prHideT = null, prCardWid = null;
function hidePeek(keepPr) {
  clearTimeout(peekT); peekId = null;
  const p = $('peek');
  if (keepPr && p.classList.contains('pr-card')) return;
  clearTimeout(prHideT); prCardWid = null;
  p.classList.remove('on', 'wp', 'pr-card');
}
function hidePrCard(delay = 350) {
  clearTimeout(prHideT);
  if (delay <= 0) {
    if ($('peek').classList.contains('pr-card')) hidePeek();
    return;
  }
  prHideT = setTimeout(() => { if ($('peek').classList.contains('pr-card')) hidePeek(); }, delay);
}
function showPrCard(el) {
  const wid = el && el.dataset && el.dataset.pr;
  const w = WORKTREES.find(x => x.id === wid);
  if (!w || !w.pr || S.menu || S.procs || !document.body.contains(el)) return;
  clearTimeout(prHideT);
  prCardWid = wid;
  const pr = w.pr, st = pr.state || 'open';
  const stLabel = { open: 'Open', draft: 'Draft', merged: 'Merged', closed: 'Closed' }[st] || st;
  const base = pr.base || w.base || 'main', head = pr.headBranch || w.name;
  const counts = pr.checkCounts || null;
  const runs = Array.isArray(pr.checkRuns) ? pr.checkRuns : [];
  let body = `<div class="prc-head"><span class="pr-pill ${esc(st)}">${esc(stLabel)}</span><span class="prc-num">#${esc(pr.n)}</span>${pr.updatedAgo ? `<span class="prc-upd">updated ${esc(pr.updatedAgo)} ago</span>` : ''}</div>`;
  if (pr.title) body += `<div class="prc-title">${esc(pr.title)}</div>`;
  body += `<div class="prc-refs"><span>${esc(base)}</span><span>←</span><span>${esc(head)}</span></div>`;
  if (pr.watch && pr.watch.status === 'watching') {
    body += `<div class="prc-watch">${mi(MI.clock, 12)}<span class="wt">Watching CI · ${esc(pr.watch.title || 'active')}</span><button data-pr-stop="${esc(w.id)}">Stop</button></div>`;
  }
  if (st === 'merged') {
    body += `<div class="prc-sec"><div class="prc-row"><span class="lbl">Status</span><span class="val" style="color:var(--merged)">Merged into <span class="mono">${esc(base)}</span></span></div></div>`;
  } else if (st === 'closed') {
    body += `<div class="prc-sec"><div class="prc-row"><span class="lbl">Status</span><span class="val bad">Closed without merging</span></div></div>`;
  } else {
    const ckCls = pr.checks === 'fail' ? 'bad' : pr.checks === 'pass' ? 'ok' : 'pend';
    const ckLbl = pr.checks === 'fail' ? 'Failing' : pr.checks === 'pass' ? 'Passing' : 'Pending';
    const cntParts = counts ? [counts.fail ? `<span class="bad">${counts.fail} failed</span>` : '', counts.running ? `<span class="pend">${counts.running} running</span>` : '', counts.pass ? `<span class="ok">${counts.pass} passed</span>` : ''].filter(Boolean).join(' · ') : '';
    body += `<div class="prc-sec"><div class="prc-row"><span class="lbl">Checks</span><span class="val">${cntParts || `<span class="${ckCls}">${ckLbl}</span>`}</span></div>`;
    if (runs.length) {
      body += `<div class="prc-runs">${runs.map(r => `<button class="prc-run" data-pr-run="${esc(r.url || '')}" data-pr-run-name="${esc(r.name)}"><span class="dot ${esc(r.state || 'pending')}"></span><span class="rn">${esc(r.name)}</span><span class="rc-chev">${mi(MI.chev, 11)}</span></button>`).join('')}</div>`;
    }
    body += `</div>`;
    const revMap = { approved: ['Approved', 'ok'], waiting: ['Review required', 'pend'], changes_requested: ['Changes requested', 'bad'] };
    const rev = pr.review && revMap[pr.review];
    const reviewers = Array.isArray(pr.reviewers) && pr.reviewers.length ? ` (${pr.reviewers.map(esc).join(', ')})` : '';
    const conflict = pr.mergeable === false;
    const commentsRow = pr.reviewComments > 0
      ? `<button class="prc-comments" data-pr-comments="${esc(w.id)}"><span class="lbl">${pr.reviewComments} review comment${pr.reviewComments === 1 ? '' : 's'}</span><span class="rc-chev">${mi(MI.chev, 11)}</span></button>`
      : '';
    body += `<div class="prc-sec">`
      + (rev ? `<div class="prc-row"><span class="lbl">Review</span><span class="val ${rev[1]}">${rev[0]}${reviewers}</span></div>` : '')
      + commentsRow
      + `<div class="prc-row"><span class="lbl">Conflicts</span><span class="val ${conflict ? 'bad' : 'ok'}">${conflict ? `Conflicts with ${esc(base)}` : 'No conflicts'}</span></div></div>`;
  }
  const p = $('peek');
  p.innerHTML = body;
  p.classList.remove('wp');
  p.classList.add('on', 'pr-card');
  const rr = el.getBoundingClientRect();
  // Anchored below PR badge (pr_card.rs / hover_card.rs)
  p.style.left = Math.max(8, Math.min(rr.left, innerWidth - p.offsetWidth - 8)) + 'px';
  const below = rr.bottom + 6;
  p.style.top = (below + p.offsetHeight > innerHeight - 8 ? Math.max(8, rr.top - p.offsetHeight - 6) : below) + 'px';
}
// Landed merges hover card (312px, merge_card.rs)
function showMergesCard(el) {
  const wid = el && el.dataset && el.dataset.landed;
  const w = WORKTREES.find(x => x.id === wid);
  if (!w || !w.landedMerges || !w.landedMerges.merges.length || S.menu || S.procs || !document.body.contains(el)) return;
  clearTimeout(prHideT);
  const lm = w.landedMerges;
  const rows = [...lm.merges].reverse().map(m =>
    `<button class="mc-row" data-mc-open="${esc(w.id)}" data-mc-branch="${esc(m.branch)}" data-mc-title="${esc(m.title || m.branch)}">`
    + `<div class="mc-body"><div class="mc-what">${esc(m.title || m.branch)}</div>`
    + `<div class="mc-meta"><span class="mono">${esc(m.branch)}</span>${m.commits ? `<span>${m.commits} commit${m.commits === 1 ? '' : 's'}</span>` : ''}</div></div>`
    + `<span class="rc-chev">${mi(MI.chev, 11)}</span></button>`
  ).join('');
  const p = $('peek');
  p.innerHTML = `<div class="mc-head">${mi(MI.cdone, 13)}<span>${lm.merges.length} merged into ${esc(lm.into || w.name)}</span></div><div class="mc-list">${rows}</div>`;
  p.classList.remove('wp');
  p.classList.add('on', 'pr-card', 'merges-card');
  const rr = el.getBoundingClientRect();
  p.style.left = Math.max(8, Math.min(rr.left, innerWidth - p.offsetWidth - 8)) + 'px';
  const below = rr.bottom + 6;
  p.style.top = (below + p.offsetHeight > innerHeight - 8 ? Math.max(8, rr.top - p.offsetHeight - 6) : below) + 'px';
}
$('peek').addEventListener('mouseenter', () => { clearTimeout(prHideT); });
$('peek').addEventListener('mouseleave', () => { if ($('peek').classList.contains('pr-card')) hidePrCard(350); });
$('peek').addEventListener('click', e => {
  const stopBtn = e.target.closest('[data-pr-stop]');
  if (stopBtn) {
    const w = WORKTREES.find(x => x.id === stopBtn.dataset.prStop);
    if (w && w.pr) {
      w.pr.watch = null;
      toast(`Stopped watching CI on PR #${w.pr.n}`, w.name);
      const badge = document.querySelector(`.pr[data-pr="${w.id}"]`);
      if (badge) showPrCard(badge); else hidePeek();
    }
    return;
  }
  const cmtBtn = e.target.closest('[data-pr-comments]');
  if (cmtBtn) {
    hidePeek();
    if (typeof chgToggle === 'function') chgToggle(true);
    toast('Opened review comments', 'in Changes');
    return;
  }
  const mcBtn = e.target.closest('[data-mc-open]');
  if (mcBtn) {
    hidePeek();
    if (typeof chgToggle === 'function') chgToggle(true);
    toast(`Opened merged commit`, mcBtn.dataset.mcTitle || mcBtn.dataset.mcBranch);
    return;
  }
  const runBtn = e.target.closest('[data-pr-run]');
  if (runBtn) {
    const url = runBtn.dataset.prRun, nm = runBtn.dataset.prRunName;
    toast(`Opened check “${nm}”`, url || 'in the default browser');
  }
});
function showPeek(r) {
  const s = SESSIONS.find(x => x.id === r.dataset.sel);
  if (!s || s.draft || S.menu || s.id === S.sel[S.profile] || !document.body.contains(r)) return;
  const u = [...s.msgs].reverse().find(m => m.user !== undefined), a = [...s.msgs].reverse().find(m => m.md && plain(m.md)), lm = lastMsg(s), k = waitOf(s), turns = s.msgs.filter(m => m.user !== undefined).length;
  const inline = sidebarQuestion(s), children = sidebarAgents(s);
  const title = r.classList.contains('worker') ? `<strong>${esc(s.title)}</strong>` : '';
  const senderLabel = u && u.src ? (u.src.k === 'from' ? 'FROM' : 'CHASM') : 'YOU';
  const call = lm.approval ? `<div class="call cmd">$ ${esc(lm.cmd)}</div>` : !lm.inline && lm.form ? `<div class="call ask">${formSummary(lm)}</div>` : !lm.inline && lm.ask ? `<div class="call ask">${esc(lm.ask)} · ${lm.opts.length} options</div>`
    : inline ? `<div class="call ask">${esc(inline.ask || inline.inline)}</div>` : children.length ? `<div class="call m">${children.length} subagent${children.length === 1 ? '' : 's'} working</div>`
    : k === 'limited' ? `<div class="call">Usage limit · resets ${esc(s.reset)}</div>` : k === 'bg' ? `<div class="call m">${esc(s.bg.cmd)} is still running · ${esc(s.bg.url)}</div>` : lm.note && k === 'failed' ? `<div class="call m">${esc(lm.note)}</div>` : '';
  const p = $('peek');
  p.classList.remove('merges-card', 'pr-card', 'wp');
  p.innerHTML = title + (u ? `<div><span class="who">${senderLabel}</span><div class="you">${esc(u.user)}</div></div>` : '') + (a ? `<div><span class="who">${hshort(s.harness)}</span><div class="re">${esc(plain(a.md))}</div></div>` : '') + call
    + (s.off ? `<div class="call m">${esc(offText(s))}</div>` : '')
    + `<div class="meta"><span class="mono">${esc(wtName(s))}</span><span>${turns} turn${turns === 1 ? '' : 's'}</span><span>${timeWords(s) || (s.ago < 1 ? 'just now' : fmtAgo(s.ago) + ' ago')}</span><span>${s.off ? 'not running' : s.setup ? '' : 'running · ' + fmtMem(tot(ownJobs(s), 'mb'))}</span></div>`;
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
// Processes groups the sampled jobs by worktree, then by agent or terminal.
function openProcs(wt) {
  hidePeek(); $('utip').classList.remove('on', 'rtip');
  S.procs = { wt, folds: new Set(), parts: false, pending: null };
  renderProcs();
}
function closeProcs() { S.procs = null; $('procs').classList.remove('on'); }
function processTree(groups, idle) {
  const expanded = key => S.procs.folds.has(key) !== key.startsWith('wt:');
  function line(label, js, depth, key, icon, actions = '') {
    const heat = worst(js)?.runaway;
    const tone = kind => heat?.kind === kind ? heat.lvl : '';
    return `<div class="prc process-line ${depth ? '' : 'group'}" style="padding-left:${depth * 15}px" ${key ? `data-fold="${esc(key)}"` : ''}>
      <span class="ic">${key ? chev(expanded(key)) : ''}</span>${icon ? `<span class="ic">${mi(icon, 13)}</span>` : ''}
      <span class="n"><span class="${depth && !icon ? 'mono' : 'tt'}" title="${esc(label)}">${esc(label)}</span></span>${actions}
      <span class="c ${tone('cpu')}">${fmtCpu(tot(js, 'cpu'))}</span><span class="m ${tone('mem')}">${fmtMem(tot(js, 'mb'))}</span></div>`;
  }
  const stop = (attr, text) => S.offline ? '' : `<button class="pstop" ${attr} title="${esc(text)}">Stop</button>`;
  function jobRow(j, depth, label) {
    const key = 'job:' + j.pid + ':' + j.start;
    const ports = j.ports.map(p => p.http ? `<button class="pp" data-port="${p.port}">:${p.port}</button>` : `<span class="pp nh">:${p.port}</span>`).join('');
    const button = ['runtime', 'shell'].includes(j.role) ? '' : stop(`data-pstop="${j.pid}"`, 'Stop ' + j.cmd + ' and its children');
    return line(label, [j], depth, key, null, ports + button) + (!expanded(key) ? '' : j.tree.map(p =>
      `<div class="prc" style="padding-left:${15 * (depth + 1) + 21}px"><span class="n"><span class="mono">${esc(p.cmd)} · ${p.pid}</span></span><span class="c">—</span><span class="m">${fmtMem(p.mb)}</span></div>`).join(''));
  }
  function ownerRow(key, js) {
    const s = SESSIONS.find(s => s.id === js[0].owner.sid);
    const label = s ? (s.title || 'Untitled') + (s.state === 'idle' ? ' · idle' : '') : 'Terminal · ' + (js.find(j => j.role === 'foreground')?.cmd || js[0].cmd);
    const button = idle.includes(s) ? stop(`data-pstopag="${s.id}"`, 'Stop the agent using ' + fmtMem(tot(js, 'mb'))) : '';
    return line(label, js, 1, key, s ? MI.agent : MI.term, button) + (!expanded(key) ? '' : js.map(j =>
      jobRow(j, 2, j.role === 'runtime' ? 'Runtime' : j.role === 'shell' ? 'Shell · ' + j.cmd : j.cmd)).join(''));
  }
  return groups.map(g => {
    const outside = g.key === 'outside', key = outside ? 'outside' : g.key === 'hidden' ? null : 'wt:' + g.key;
    let html = line(g.label, g.js, 0, key, !outside && key && MI.branch);
    if (!key || !expanded(key)) return html;
    if (outside) {
      const hidden = [];
      for (const j of g.js) {
        const w = WORKTREES.find(w => w.id === j.wt);
        if (w && projOf(w).profile !== S.profile) hidden.push(j);
        else html += jobRow(j, 1, j.cmd + ' · ' + (w?.deleted ? 'Removed · ' + pathOf(w) : resourceLabel(w)));
      }
      return html + (hidden.length ? line('Other profiles', hidden, 1, null) : '');
    }
    const owners = new Map();
    for (const j of g.js) {
      const k = j.owner.kind + ':' + (j.owner.sid ?? j.owner.terminal);
      if (!owners.has(k)) owners.set(k, []);
      owners.get(k).push(j);
    }
    for (const [k, js] of owners) html += ownerRow(k, js);
    return html;
  }).join('') || '<div class="wpn">Nothing chasm started is running.</div>';
}
const processIdle = () => idleAgents().filter(s => profOf(s) === S.profile && (!S.procs.wt || s.wt === S.procs.wt));
function renderProcs() {
  const P = S.procs;
  if (!P) return;
  const el = $('procs'), all = jobs(), idle = processIdle(), pending = P.pending;
  const scroll = el.classList.contains('on') ? el.querySelector('.process-list').scrollTop : 0;
  const disabled = S.offline ? 'disabled' : '';
  el.innerHTML = `<div class="pph"><b>Processes</b><span>updated every 2 s while open</span><span title="Memory sums tracked processes. Shared memory can overlap. Detached processes may appear outside Chasm.">${mi(MI.info, 13)}</span><button class="ib" data-pclose title="Close (esc)">${mi(MI.x, 11)}</button></div>`
    + (P.wt ? '' : memorySummary(resourceMemory(all), P.parts))
    + (!P.wt || S.pressure ? `<div class="prc host ${pressureState()}"><span class="n">This Mac · Pressure ${pressureState()}</span>${hostUsed().toFixed(1)} of ${HOST.ramGb} GB</div>` : '')
    + (idle.length ? `<div class="pidle"><span>${idleText(idle)}${multi() && !P.wt ? ' in this profile' : ''}</span><button class="btn" data-pidle ${disabled}>Stop ${idle.length} idle agent${idle.length === 1 ? '' : 's'}</button></div>` : '')
    + `<div class="prc th"><span class="n">Worktree</span><span class="c">CPU</span><span class="m">Memory</span></div>
      <div class="process-list">${processTree(processGroups(all, P.wt), idle)}</div>`
    + (pending ? `<div class="pidle"><span>${esc(pending.label)}</span><button class="btn" data-pcancel>Cancel</button><button class="btn" data-pconfirm ${disabled}>Stop</button></div>` : '')
    + '<div class="wpn">CPU is a share of one core. Expand a row to see what it includes.</div>';
  el.classList.add('on');
  el.querySelector('.process-list').scrollTop = scroll;
  const side = document.querySelector('.side').getBoundingClientRect();
  const top = document.querySelector(`.wth[data-wtm="${P.wt}"]`)?.getBoundingClientRect().top ?? 60;
  const x = P.wt ? side.right + 8 : document.querySelector('[data-res]').getBoundingClientRect().left;
  el.style.left = Math.max(8, Math.min(x, innerWidth - el.offsetWidth - 8)) + 'px';
  el.style.top = Math.max(8, Math.min(P.wt ? top - 4 : innerHeight - el.offsetHeight - 34, innerHeight - el.offsetHeight - 8)) + 'px';
}
document.addEventListener('click', e => {
  const P = S.procs;
  if (!P) return;
  if (!$('procs').contains(e.target)) { if (!e.target.closest('[data-res],#menu')) closeProcs(); return; }
  const b = e.target.closest('button,[data-fold],[data-app-memory]');
  if (!b) return;
  const d = b.dataset;
  if (d.pclose !== undefined) return closeProcs();
  if (d.fold) { if (!P.folds.delete(d.fold)) P.folds.add(d.fold); }
  if (d.appMemory !== undefined) P.parts = !P.parts;
  if (d.pcancel !== undefined) P.pending = null;
  if (d.pstop) {
    const j = jobOf(+d.pstop);
    if (j) P.pending = { j, label: `Stop ${j.cmd} and its children${j.role === 'stray' ? ' outside chasm' : ''}?` };
  }
  if (d.pstopag || d.pidle !== undefined) {
    const agents = processIdle().filter(s => !d.pstopag || s.id === d.pstopag);
    if (agents.length) P.pending = { agents, label: `Stop ${agents.length} idle agent${agents.length === 1 ? '' : 's'}? Resume by sending a message.` };
  }
  if (d.pconfirm !== undefined && P.pending && !S.offline) {
    const { j, agents } = P.pending;
    P.pending = null;
    if (j && jobOf(j.pid)?.start === j.start) stopJob(j.pid);
    if (agents) {
      const idle = processIdle().filter(s => agents.includes(s));
      if (idle.length === 1) return stopAgent(idle[0]);
      for (const s of idle) s.off = { why: 'you', at: hhmm() };
      if (idle.length) toast(`Stopped ${idle.length} idle agents`, 'Each starts again when you send it a message');
    }
    return render();
  }
  renderProcs();
});
document.addEventListener('keydown', e => {
  if (e.key !== 'Escape' || !S.procs) return;
  e.preventDefault(); e.stopImmediatePropagation();
  if (S.procs.pending) { S.procs.pending = null; renderProcs(); }
  else closeProcs();
}, true);
