// macOS fixture in MB, including memory freed but still counted in the footprint.
const desktopParts = [
  ['Window buffers', 'frames drawn for the screen', 170, 'accent'],
  ['GPU textures', 'glyphs, images, effects', 21, 'deep'],
  ['Terminals', 'screens and fetched scrollback', 17, 'teal'],
  ['Images', 'decoded pictures', 1, 'purple'],
  ['Chats & interface', 'transcripts, layout, caches', 32, 'merged'],
  ['Other', 'code, stacks, system libraries', 2, 'faint'],
];
const desktopFreed = 128;
function resourceMemory(all) {
  const agents = tot(all.filter(j => j.owner.kind === 'agent'), 'mb');
  const terminals = tot(all.filter(j => j.owner.kind === 'shell'), 'mb');
  const app = desktopParts.reduce((n, p) => n + p[2], desktopFreed), service = 26;
  return { agents, terminals, app, service, total: agents + terminals + app + service };
}
const pressureState = () => S.pressure === 'elevated' ? 'elevated' : S.pressure ? 'critical' : 'normal';
const resourceLabel = w => w ? projOf(w).name + ' / ' + w.name : 'No worktree';
function processGroups(all, scope) {
  const groups = new Map();
  for (const j of all) {
    if (scope && j.wt !== scope) continue;
    const w = WORKTREES.find(x => x.id === j.wt);
    const key = j.role === 'stray' ? 'outside' : w && projOf(w).profile !== S.profile ? 'hidden' : j.wt;
    if (!groups.has(key)) {
      const label = key === 'outside' ? 'Outside chasm · excluded' : key === 'hidden' ? 'Other profiles' : resourceLabel(w);
      groups.set(key, { key, label, js: [], mb: 0 });
    }
    const group = groups.get(key);
    group.js.push(j);
    group.mb += j.mb;
  }
  return [...groups.values()].sort((a, b) => (a.key === 'outside') - (b.key === 'outside') || b.mb - a.mb);
}
function resItem() {
  return `<span class="res ${pressureState()}" data-res>${mi(S.pressure ? MI.warn : MI.mem, 13)}${fmtMem(resourceMemory(jobs()).total)}</span>`;
}
const memoryBar = parts => `<div class="memory-bar">${parts.filter(([n]) => n > 0).map(([n, color]) => `<i class="mc-${color}" style="flex-grow:${n}"></i>`).join('')}</div>`;
const memorySwatch = color => `<i class="memory-key mc-${color}"></i>`;
const idleText = idle => `${idle.length} idle agent${idle.length === 1 ? '' : 's'} using ${fmtMem(tot(idle.flatMap(ownJobs), 'mb'))}`;
function resTip() {
  const all = jobs(), m = resourceMemory(all), groups = processGroups(all);
  const parts = [[m.agents, 'accent', 'Agents'], [m.terminals, 'deep', 'Terminals'], [m.app, 'app', 'Desktop app'], [m.service, 'faint', 'Background service']];
  const usage = `<section><div class="rr"><strong class="n">Memory</strong><strong class="mono">${fmtMem(m.total)}</strong></div>
    ${memoryBar(parts)}
    ${parts.map(([n, color, label]) => `<div class="rr">${memorySwatch(color)}<span class="n">${label}</span><span class="mono">${fmtMem(n)}</span></div>`).join('')}
    <div class="wpn">Agents and terminals ${multi() ? 'count every profile and' : 'include'} the commands they run.</div></section>`;
  const outside = groups.at(-1)?.key === 'outside' && groups.pop();
  if (groups.length > 7) groups.push({ label: (groups.length - 7) + ' more', mb: tot(groups.splice(7), 'mb') });
  const max = Math.max(1, ...groups.map(g => g.mb));
  const work = !groups.length && !outside ? '' : `<section>
    ${groups.length ? `<div class="rr sub"><span class="n">Agents and terminals by worktree</span><span class="mono">${fmtMem(m.agents + m.terminals)}</span></div>` : ''}
    ${groups.map(g => `<div class="rr"><span class="n">${esc(g.label)}</span><div class="workbar"><i style="width:${100 * g.mb / max}%"></i></div><span class="mono">${fmtMem(g.mb)}</span></div>`).join('')}
    ${outside ? `<div class="rr sub">Outside chasm <span class="n wpn">not counted</span><span class="mono">${fmtMem(outside.mb)}</span></div>` : ''}</section>`;
  const idle = idleAgents().filter(s => profOf(s) === S.profile);
  const used = hostUsed() * 1024, capacity = HOST.ramGb * 1024, share = m.total * 100 / capacity;
  const host = `<section class="machine ${pressureState()}"><div class="rr"><span class="n">${S.pressure ? mi(MI.warn, 12) + ' Memory pressure ' + pressureState() : 'This Mac'}</span><span class="mono">${hostUsed().toFixed(1)} of ${HOST.ramGb} GB</span></div>
    ${memoryBar([[Math.min(m.total, used), 'strong'], [used - m.total, 'host'], [capacity - used, 'wash']])}
    <div class="rr sub">${memorySwatch('strong')}<span class="n">Chasm uses ${share < 1 ? '&lt;1' : Math.round(share)}%</span>${S.pressure ? idle.length ? idleText(idle) : '' : 'Memory pressure normal'}</div></section>`;
  return (S.pressure ? host + usage + work : usage + work + host)
    + '<footer class="rtip-foot"><span>Click to open Processes</span><span class="rtip-keys"><kbd>⌥</kbd><kbd>⌘</kbd><kbd>P</kbd></span></footer>';
}

function desktopMemory(m) {
  return `<div class="desktop-memory">
    <div class="prc">In use <span class="mono">${fmtMem(m.app - desktopFreed)}</span><span class="n"></span>${memorySwatch('empty')} Freed, still counted <span class="mono">${fmtMem(desktopFreed)}</span></div>
    ${memoryBar([...desktopParts.map(p => p.slice(2)), [desktopFreed, 'empty']])}
    ${desktopParts.map(([label, detail, mb, color]) => `<div class="prc">${memorySwatch(color)}<span class="part">${label}</span><span class="n">${detail}</span><span class="mono">${fmtMem(mb)}</span></div>`).join('')}
    <div class="wpn">macOS takes freed memory back when it runs short. Sizes are approximate.</div></div>`;
}
function memorySummary(m, open) {
  return `<div class="memory-summary">
    <div class="prc"><b class="n">Chasm + agents &amp; terminals</b><b class="mono">${fmtMem(m.total)}</b></div>
    <div class="prc" data-app-memory>App &amp; service ${chev(open)}<span class="n">Desktop ${fmtMem(m.app)} · Service ${fmtMem(m.service)}</span><span class="mono">${fmtMem(m.app + m.service)}</span></div>
    ${open ? desktopMemory(m) : ''}
    <div class="prc">Agents &amp; terminals <span class="n">Agents ${fmtMem(m.agents)} · Terminals ${fmtMem(m.terminals)}</span><span class="mono">${fmtMem(m.agents + m.terminals)}</span></div>
    <div class="wpn">${multi() ? 'All profiles, including helpers and commands.' : 'Includes helpers and commands they run.'}</div></div>`;
}
