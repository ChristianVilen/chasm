// ---------- resources ----------
// The status bar holds the machine-wide view: what chasm's process trees use in total, quiet until a runaway or the
// Mac's memory pressure (memorystatus_vm_pressure_level) makes it amber or red. The hover lists worktrees by memory.
function resItem() {
  const all = jobs(), mb = tot(all, 'mb'), h = worst(all);
  if (S.pressure) return `<span class="res bad" data-res>${mi(MI.warn, 11)}Memory is low<span class="v">· Chasm uses ${fmtMem(mb)}</span></span>`;
  return `<span class="res ${h ? 'hot' : ''}" data-res>${mi(h ? MI.warn : MI.gauge, 11)}<span class="v">${fmtMem(mb)}</span></span>`;
}
function resTip() {
  const ws = WORKTREES.map(w => [w, jobsIn(w)]).filter(([, js]) => js.length).sort((a, b) => tot(b[1], 'mb') - tot(a[1], 'mb'));
  const all = jobs(), used = hostUsed(), idle = idleAgents();
  const row = ([w, js]) => { const h = worst(js); return `<div class="rr ${h ? h.runaway.lvl + ' ' + h.runaway.kind : ''}"><span class="n">${esc(projOf(w).name)} <span class="mono">${esc(w.main ? '' : w.name)}</span>${w.deleted ? ' <i>removed</i>' : ''}</span><span class="c">${fmtCpu(tot(js, 'cpu'))}</span><span class="m">${fmtMem(tot(js, 'mb'))}</span></div>`; };
  return `<div class="h"><b>Resources</b><span>click for processes</span></div>`
    + `<div class="ur ${S.pressure ? 'over' : ''}"><div class="ul"><span>Memory on this Mac</span><b>${used.toFixed(1)}<small> of ${HOST.ramGb} GB</small></b></div><div class="ub"><i style="width:${used / HOST.ramGb * 100}%"></i></div><div class="uf">${S.pressure ? '<span class="w">macOS reports memory pressure</span>' : 'Pressure normal'} · Chasm uses ${fmtMem(tot(all, 'mb'))}</div></div>`
    + (S.pressure && idle.length ? `<div class="ridle">${idle.length === 1 ? 'One agent is' : idle.length + ' agents are'} idle and waiting on nothing; stopping ${idle.length === 1 ? 'it' : 'them'} frees ${fmtMem(tot(idle.flatMap(ownJobs), 'mb'))}. Click to stop ${idle.length === 1 ? 'it' : 'them'}.</div>` : '')
    + `<div class="rt"><div class="rr th"><span class="n">Worktree</span><span class="c">CPU</span><span class="m">Memory</span></div>${ws.slice(0, 7).map(row).join('')}${ws.length > 7 ? `<div class="rmore">${ws.length - 7} more</div>` : ''}</div>`;
}
