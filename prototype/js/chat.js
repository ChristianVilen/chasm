// ---------- main ----------
const stText = { running: 'Working', approval: 'Waiting for approval', idle: 'Idle', closed: 'Archived' };
// 16-unit stroke icons used by the main area and the overlays
const mi = (d, sz = 14, cls = '') => `<svg class="mi ${cls}" viewBox="0 0 16 16" width="${sz}" height="${sz}" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round">${d}</svg>`;
const MI = {
  focus: '<circle cx="8" cy="8" r="5.5"/><circle cx="8" cy="8" r="2" fill="currentColor" stroke="none"/>',
  chev: '<path d="M6 3.5 10.5 8 6 12.5"/>',
  bell: '<path d="M4 11.5V7a4 4 0 0 1 8 0v4.5l1 1H3zM6.5 14h3"/>',
  updown: '<path d="M5 6.5 8 3.5l3 3M5 9.5l3 3 3-3"/>',
  winoff: '<path d="M5 2.5h7.5a2 2 0 0 1 2 2V11M11 13.5H3.5a2 2 0 0 1-2-2V5M8.5 5.5h6M1.5 1.5l13 13"/>',
  term: '<rect x="1.5" y="2.5" width="13" height="11" rx="2"/><path d="M4.5 6.5 6.5 8.5l-2 2M8.5 10.5h3"/>',
  resume: '<path d="M9.5 2.5h4v4M13.5 2.5 8 8M6.5 4h-3a1 1 0 0 0-1 1v7.5a1 1 0 0 0 1 1H11a1 1 0 0 0 1-1v-3"/>',
  branch: '<circle cx="4.5" cy="3.5" r="1.75"/><circle cx="4.5" cy="12.5" r="1.75"/><circle cx="11.5" cy="5.5" r="1.75"/><path d="M4.5 5.25v5.5M11.5 7.25c0 2.5-7 1.5-7 3.5"/>',
  file: '<path d="M3.5 1.5h5.5l3.5 3.5v9.5h-9z"/><path d="M9 1.5V5h3.5"/>',
  folder: '<path d="M1.5 4.5a1 1 0 0 1 1-1h3.1l1.6 1.6h6.3a1 1 0 0 1 1 1v6.4a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1z"/>',
  pr: '<circle cx="4.5" cy="3.5" r="1.75"/><circle cx="4.5" cy="12.5" r="1.75"/><circle cx="11.5" cy="12.5" r="1.75"/><path d="M4.5 5.25v5.5M11.5 10.75V6.5a2 2 0 0 0-2-2H7.5M9 3 7.5 4.5 9 6"/>',
  repo: '<path d="M3 13.5V3.5a1 1 0 0 1 1-1h9v8.5H4.25a1.25 1.25 0 0 0 0 2.5H13V11M6 5.5h4"/>',
  search: '<circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5 14 14"/>',
  check: '<path d="M3 8.5 6.5 12 13 4.5"/>',
  warn: '<path d="M8 2.5 14.5 13.5h-13zM8 6.75v3.25M8 11.9v.1"/>',
  info: '<circle cx="8" cy="8" r="6"/><path d="M8 7.5V11M8 5v.1"/>',
  code: '<path d="M5.5 4.5 2 8l3.5 3.5M10.5 4.5 14 8l-3.5 3.5"/>',
  spark: '<path d="M8 1.5 9.6 6.4 14.5 8 9.6 9.6 8 14.5 6.4 9.6 1.5 8 6.4 6.4z"/>',
  down: '<path d="M3.5 6 8 10.5 12.5 6"/>',
  x: '<path d="M4 4l8 8M12 4l-8 8"/>',
  more: '<circle cx="3.5" cy="8" r="1.1" fill="currentColor" stroke="none"/><circle cx="8" cy="8" r="1.1" fill="currentColor" stroke="none"/><circle cx="12.5" cy="8" r="1.1" fill="currentColor" stroke="none"/>',
  plus: '<path d="M8 3v10M3 8h10"/>',
  shield: '<path d="M8 1.8 13 3.6v4.1c0 3-2.1 5.3-5 6.5-2.9-1.2-5-3.5-5-6.5V3.6z"/><path d="M5.6 8 7.3 9.7 10.5 6.3"/>',
  shieldoff: '<path d="M8 1.8 13 3.6v4.1c0 3-2.1 5.3-5 6.5-2.9-1.2-5-3.5-5-6.5V3.6z"/><path d="M2.5 2.5l11 11"/>',
  shieldx: '<path d="M8 1.8 13 3.6v4.1c0 3-2.1 5.3-5 6.5-2.9-1.2-5-3.5-5-6.5V3.6z"/><path d="M6 6l4 4M10 6l-4 4"/>',
  brain: '<path d="M6 12.5h4M6.5 14.5h3M5.6 10.6A4.5 4.5 0 1 1 10.4 10.6c-.5.4-.9 1-.9 1.4h-3c0-.4-.4-1-.9-1.4z"/>',
  pencil: '<path d="M10.8 2.6 13.4 5.2 6 12.6 3 13l.4-3z"/>',
  paste: '<rect x="3" y="2.8" width="10" height="11.4" rx="1.5"/><path d="M6 2.8V2h4v.8M5.5 7h5M5.5 9.5h5M5.5 12h3"/>',
  dot: '<circle cx="8" cy="8" r="2.2" fill="currentColor" stroke="none"/>',
  circ: '<circle cx="8" cy="8" r="5"/>',
  cdot: '<circle cx="8" cy="8" r="5.5"/><circle cx="8" cy="8" r="1.6" fill="currentColor"/>',
  cdone: '<circle cx="8" cy="8" r="5.5"/><path d="M5.6 8.2 7.3 9.9 10.5 6.4"/>',
  ask: '<circle cx="8" cy="8" r="6"/><path d="M6.3 6.4a1.75 1.75 0 1 1 2.4 1.6c-.45.2-.7.55-.7 1v.3"/><circle cx="8" cy="11.1" r=".55" fill="currentColor" stroke="none"/>',
  gauge: '<path d="M2.5 11.5a5.5 5.5 0 1 1 11 0"/><path d="M8 11.5 10.5 7"/>',
  proc: '<rect x="1.5" y="2.5" width="13" height="11" rx="2" stroke-dasharray="2.2 2"/><path d="M4.5 6.5 6.5 8.5l-2 2"/>',
  mem: '<rect x="2" y="4.5" width="12" height="7" rx="1.2"/><path d="M5 7v2M8 7v2M11 7v2M4.5 11.5v2M8 11.5v2M11.5 11.5v2"/>',
  xcirc: '<circle cx="8" cy="8" r="5.75"/><path d="M6 6l4 4M10 6l-4 4"/>',
  alarm: '<circle cx="8" cy="9" r="4.8"/><path d="M8 6.6V9l1.6 1M2.5 3.6 4.5 2M13.5 3.6 11.5 2"/>',
  quote: '<path d="M3 4.5h10M3 8h10M3 11.5h6"/><path d="M1 3v10" stroke-width="2"/>',
  steer: '<path d="M3 13V8.5A3.5 3.5 0 0 1 6.5 5H13M10 2l3 3-3 3"/>',
  compact: '<path d="M2.5 13.5 6.5 9.5M6.5 13V9.5H3M13.5 2.5l-4 4M9.5 3v3.5H13"/>',
  bookmark: '<path d="M4 2.2h8v11.6L8 11l-4 2.8z"/>',
  copy: '<rect x="5.5" y="5.5" width="8" height="8" rx="1.5"/><path d="M10.5 5.5V3.5a1 1 0 0 0-1-1h-6a1 1 0 0 0-1 1v6a1 1 0 0 0 1 1h2"/>',
  fork: '<circle cx="4.5" cy="3.5" r="1.6"/><circle cx="11.5" cy="3.5" r="1.6"/><circle cx="8" cy="12.5" r="1.6"/><path d="M4.5 5.1v1.4c0 1.4 1 2.2 2.2 2.6L8 9.6M11.5 5.1v1.4c0 1.4-1 2.2-2.2 2.6L8 9.6v1.3"/>',
  agent: '<circle cx="8" cy="5" r="2.4"/><path d="M3.5 13.5a4.5 4.5 0 0 1 9 0"/>',
  undo: '<path d="M5 4.5 2.5 7 5 9.5"/><path d="M2.8 7h6.7a3.5 3.5 0 0 1 0 7H8"/>',
  back: '<path d="M10 3.5 5.5 8 10 12.5"/>',
  splitR: '<rect x="1.5" y="2.5" width="13" height="11" rx="2"/><path d="M8 2.5v11"/>',
  splitD: '<rect x="1.5" y="2.5" width="13" height="11" rx="2"/><path d="M1.5 8h13"/>',
  zoom: '<path d="M9.5 2.5h4v4M13.5 2.5 9 7M6.5 13.5h-4v-4M2.5 13.5 7 9"/>',
  unzoom: '<path d="M13.5 6.5h-4v-4M9.5 6.5 14 2M2.5 9.5h4v4M6.5 9.5 2 14"/>',
  clock: '<circle cx="8" cy="8" r="6"/><path d="M8 4.8V8l2.2 1.4"/>',
  loop: '<path d="M12.7 5.4A5.2 5.2 0 1 0 13.2 8"/><path d="M13.2 2.6v3h-3"/>',
};
// streamed markdown with the cursor placed at the end of the last text block, so it follows the text instead of dropping to a new line
const streaming = html => { const c = '<span class="cursor"></span>', r = /((?:<\/(?:p|li|ul|ol|h2|h3|blockquote)>)+)$/; return r.test(html) ? html.replace(r, c + '$1') : html + c; };
const hbHtml = h => HICON[h];
const CTXMAX = { claude: 200000, codex: 400000, pi: 400000, agy: 1048576 };
const busy = s => s.state === 'running';
// A turn waiting on an approval or an answer is still a turn: the composer queues what you write and offers Stop
const inTurn = s => busy(s) || s.state === 'approval';
const composerPh = s => inTurn(s) && !lastMsg(s).nativeId ? 'Write a follow-up' : nativePlaceholder(s) || `Message ${s.harness === 'claude' ? 'Claude' : hname(s.harness)}`;
const fmtDur = sec => { sec = Math.max(0, Math.round(sec)); return sec < 60 ? sec + 's' : sec < 3600 ? `${Math.floor(sec / 60)}m ${String(sec % 60).padStart(2, '0')}s` : `${Math.floor(sec / 3600)}h ${String(Math.floor(sec / 60) % 60).padStart(2, '0')}m`; };
const fmtMs = ms => ms < 60000 ? (ms / 1000).toFixed(1) + 's' : fmtDur(ms / 1000);
const exitOf = m => m.exit !== undefined ? m.exit : /^exit (\d+)/.test(m.res || '') ? +RegExp.$1 : undefined;
const msOf = m => m.ms || 700 + (m.arg.length * 97) % 4000;
// a call cut short is interrupted, not failed, whatever exit code it ended with
const failed = m => !!m.tool && !m.cancelled && (exitOf(m) || 0) !== 0;
const stopped = m => !!m.tool && !!m.cancelled;
const stopHtml = n => n ? `<span class="stop">· ${n} interrupted</span>` : '';
const kTok = n => Math.round(n / 1000) + 'k';
const cds = (a, d) => `<span class="cds"><span class="a">+${a}</span><span class="d">−${d}</span></span>`;
// A diff as the agent's terminal shows it: one line-number column (the new file's, the old file's for removed lines),
// the sign, then the line highlighted for its file's language. Hunk headers become a gap row between hunks; a diff
// without one is a new file from line 1.
function dlines(out, path) {
  const lang = (path || '').split('.').pop();
  let o = 1, n = 1, rows = '';
  out.split('\n').forEach((l, i) => {
    const h = l.match(/^@@ -(\d+)(?:,\d+)? \+(\d+)/);
    if (h) { o = +h[1]; n = +h[2]; if (i) rows += '<span class="dl gap"><span class="ln">⋯</span></span>'; return; }
    const k = l[0] === '+' ? 'add' : l[0] === '-' ? 'del' : '', no = k === 'del' ? o : n;
    if (k !== 'add') o++; if (k !== 'del') n++;
    rows += `<span class="dl ${k}"><span class="ln">${no}</span><span class="sg">${k === 'add' ? '+' : k === 'del' ? '−' : ''}</span>${hilite(l.slice(1), lang) || ' '}</span>`;
  });
  return rows;
}
const ringSvg = (pct, col) => { const r = 5.5, c = 2 * Math.PI * r; return `<svg viewBox="0 0 14 14" width="14" height="14"><circle cx="7" cy="7" r="${r}" fill="none" stroke="var(--edge)" stroke-width="2"/><circle cx="7" cy="7" r="${r}" fill="none" stroke="${col}" stroke-width="2" stroke-linecap="round" stroke-dasharray="${(c * pct).toFixed(2)} ${c.toFixed(2)}" transform="rotate(-90 7 7)"/></svg>`; };
// verb while running, verb once done, and what is counted
const VERB = { Read: ['Reading', 'read', 'file'], Grep: ['Searching', 'searched', 'time'], Glob: ['Searching', 'searched', 'time'], Edit: ['Editing', 'edited', 'file'], Write: ['Writing', 'edited', 'file'], Bash: ['Running', 'ran', 'command'] };
function runSentence(tools) {
  const gs = [];
  for (const m of tools) {
    const v = VERB[m.tool] || ['Working', 'performed', 'other action'];
    let g = gs.find(x => x.v === v[1]);
    if (!g) gs.push(g = { v: v[1], n: v[2], keys: new Set(), calls: 0 });
    g.calls++; g.keys.add(m.arg);
  }
  const ps = gs.map(g => { const c = g.n === 'file' ? g.keys.size : g.calls; return g.v === 'searched' ? 'searched ' + (c === 1 ? 'once' : c === 2 ? 'twice' : c + ' times') : `${g.v} ${c} ${g.n}${c === 1 ? '' : 's'}`; });
  const t = ps.length < 2 ? ps[0] : ps.slice(0, -1).join(', ') + (ps.length > 2 ? ',' : '') + ' and ' + ps[ps.length - 1];
  return t[0].toUpperCase() + t.slice(1);
}
// A call's status sits in its own slot after the chevron: a spinner while it runs, a red cross once it failed, an
// amber square once interrupted, nothing once done. The text beside it stays gray and in sentence case.
const SQ = '<rect x="4.5" y="4.5" width="7" height="7" rx="1.5" fill="currentColor" stroke="none"/>';
const DOT = ' · ';
const printed = out => (out || '').split('\n').filter(l => l.trim());
// A running call's time reads plain "Running" for its first two seconds, so quick calls don't flash a counter.
const ticking = (t0, pre, bare) => `<span class="el" data-since="${t0}" data-pre="${pre}" data-min="2" data-bare="${bare}">${Date.now() - t0 < 2000 ? bare : pre + fmtDur((Date.now() - t0) / 1000)}</span>`;
function toolHtml(m, key) {
  const diff = m.tool === 'Edit' || m.tool === 'Write', lines = (m.out || '').split('\n'), cut = !diff && lines.length > 14 && !S.open['full:' + key];
  const shown = cut ? lines.slice(-14) : lines, ex = exitOf(m), took = fmtDur(msOf(m) / 1000), n = printed(m.out).length;
  const state = m.live ? 'running' : m.cancelled ? 'interrupted' : failed(m) ? 'failed' : 'done';
  // a finished command that printed nothing has nothing to open
  const empty = state === 'done' && ex !== undefined && !n, open = S.open['tool:' + key] && !empty;
  const body = diff ? dlines(shown.join('\n'), m.arg) : esc(shown.join('\n'));
  const res = m.live ? `<span class="ann">${ticking(m.t0, `Running${DOT}`, 'Running')}</span>`
    : m.cancelled ? `<span class="ann">Interrupted${DOT}${took}</span>`
    : ex !== undefined ? `<span class="ann">${ex ? `Exit ${ex}` : empty ? 'No output' : `${n} line${n === 1 ? '' : 's'}`}${DOT}${took}</span>`
    : `<span class="res">${diff ? esc(m.res || '').replace(/\+\d+/, '<span class="a">$&</span>').replace(/−\d+/, '<span class="d">$&</span>') : esc(m.res || '')}</span>`;
  const slot = `<span class="tslot">${{ running: '<span class="st running"></span>', failed: mi(MI.x, 11, 'tx'), interrupted: mi(SQ, 12, 'tsq'), done: '' }[state]}</span>`;
  // while it runs, the last two lines it printed show under the header, at a fixed height
  const tl = m.live && m.stream ? printed(m.out).slice(-2) : [];
  const tail = tl.length && !open ? `<div class="ttail">${tl.map(l => `<div>${esc(l)}</div>`).join('')}</div>` : '';
  const more = cut ? `<div class="omore">Earlier output not shown · last 14 of ${lines.length} lines<span class="sp"></span><span class="link" data-full="${key}">Show full output</span></div>` : '';
  return `<div class="tool ${open ? 'open' : ''}"><div class="thead ${empty ? 'still' : ''}" ${empty ? '' : `data-tool="${key}"`}>${empty ? '<span class="tgap"></span>' : mi(MI.chev, 12, 'tchev')}${slot}<span class="tn">${m.tool}</span><code>${esc(m.arg)}</code>${res}</div>${tail}${more}${n && (!diff || failed(m)) ? `<button class="media-expand" data-output="${esc(m.out)}" title="Open in a larger view">${mi('<path d="M9 2h5v5M14 2 9 7M7 14H2V9m0 5 5-5"/>',13)}</button>` : ''}<pre class="mono">${body}</pre></div>`;
}
// The step the agent is running now, as a call with the output it has printed so far.
const shownLines = (st, now = Date.now()) => Math.floor(Math.min(1, (now - st.t0) / st.ms) * (st.out || '').split('\n').length);
function liveCall(s) {
  const st = s.steps[0];
  if (!busy(s) || !st || !st.t0) return null;
  // Claude sends a command's output only once it ends; Pi, Codex and agy stream it
  return { tool: st.tool, arg: st.arg, live: true, t0: st.t0, out: (st.out || '').split('\n').slice(0, shownLines(st)).join('\n'), stream: st.tool === 'Bash' && s.harness !== 'claude' };
}
const runHtml = (key, ms, keys) => {
  const open = S.open[key], bad = ms.filter(failed).length, cut = ms.filter(stopped).length, cur = ms.find(m => m.live);
  // while one of its calls runs, the folded run names it, its time, and its last printed line
  if (cur) {
    const done = ms.length - 1 - bad - cut, last = cur.stream ? printed(cur.out).slice(-1) : [];
    return `<div class="run"><div class="rh" data-copen="${key}"><span class="st running"></span><span class="txt">${(VERB[cur.tool] || ['Working'])[0]} <code>${esc(cur.arg)}</code></span><span class="on">${ticking(cur.t0, '', '')}</span>${done ? `<span class="n">· ${done} done</span>` : ''}${bad ? `<span class="bad">· ${bad} failed</span>` : ''}${stopHtml(cut)}</div>${last.length && !open ? `<div class="rtail">${esc(last[0])}</div>` : ''}${open ? `<div class="rb">${ms.map((m, k) => toolHtml(m, keys[k])).join('')}</div>` : ''}</div>`;
  }
  return `<div class="run"><div class="rh" data-copen="${key}">${mi(MI.chev, 11, open ? 'o' : '')}<span class="txt">${runSentence(ms)}</span>${bad ? `<span class="bad">· ${bad} failed</span>` : ''}${stopHtml(cut)}</div>${open ? `<div class="rb">${ms.map((m, k) => toolHtml(m, keys[k])).join('')}</div>` : ''}</div>`;
};
// pending items render as "pend": "todo" is the list container's class
const stc = st => st === 'todo' ? 'pend' : st;
// A step's time runs from when it is first seen running to when it is first seen done. Steps already running
// or done when the prototype starts have no recorded start, so one is made up from the title.
const STEP = {};
const thash = t => { let h = 0; for (const c of t) h = (h * 31 + c.charCodeAt(0)) >>> 0; return h; };
const stepT0 = (s, t, starting) => { const k = s.id + '\n' + t; return (STEP[k] = STEP[k] || {}).t0 ??= Date.now() - (starting ? 0 : (15 + thash(t) % 90) * 1000); };
const stepDur = (s, t) => { const x = STEP[s.id + '\n' + t] = STEP[s.id + '\n' + t] || {}; return x.ms ??= x.t0 ? Date.now() - x.t0 : (20 + thash(t) % 220) * 1000; };
// the task bar above the composer: the latest task list, kept while the turn runs or anything is unfinished.
// Collapsed it shows the current step (the running one, else the next pending); open, every step.
// `live` is the session in view, the only one whose bar opens.
function taskDock(s, live) {
  const agents = nativeDock(s);
  const td = [...s.msgs].reverse().find(x => x.todo);
  if (!td || !(busy(s) || td.todo.some(x => x[1] !== 'done'))) return agents;
  const list = td.todo, n = list.length, d = list.filter(x => x[1] === 'done').length, open = live && S.tasksOpen;
  const cur = list.find(x => x[1] === 'now') || list.find(x => x[1] === 'todo');
  const head = `<div class="th"${live ? ` data-act="tasks" title="${open ? 'Collapse' : 'Expand'} tasks, ${d} of ${n} completed"` : ''}><h3>Tasks</h3><span class="tb"><span class="cnt${d === n ? ' all' : ''}">${d}/${n}</span>${mi(MI.chev, 12, 'cv' + (open ? ' o' : ''))}</span></div>`;
  // a running step's time counts up; a done step keeps the time it took
  const time = ([t, st]) => st === 'done' ? `<span class="d">${fmtDur(stepDur(s, t) / 1000)}</span>` : st === 'now' ? `<span class="d now" data-since="${stepT0(s, t)}">${fmtDur((Date.now() - stepT0(s, t)) / 1000)}</span>` : '';
  const row = x => `<div class="ti ${stc(x[1])}"><span class="g">${mi(x[1] === 'done' ? MI.check : x[1] === 'now' ? MI.cdot : MI.circ, 14)}</span><span class="t">${esc(x[0])}</span>${time(x)}</div>`;
  const rows = open ? list.map(row).join('') : cur ? row(cur) : '<div class="ti none">All done</div>';
  return agents + `<div class="tdock">${head}<div class="tl">${rows}</div></div>`;
}
// a task list update shows only what changed since the previous one; the full list lives in the task bar above the composer
function todoHtml(s, m, i) {
  const prev = s.msgs.slice(0, i).reverse().find(x => x.todo), pm = new Map(prev ? prev.todo : []);
  const n = m.todo.length, done = m.todo.filter(x => x[1] === 'done').length;
  const rows = !prev ? m.todo : m.todo.filter(([t, st]) => !pm.has(t) || (st !== pm.get(t) && st !== 'todo'));
  const line = ([t, st]) => `<div class="tu ${stc(st)}">${mi(st === 'done' ? MI.check : st === 'now' ? MI.dot : MI.circ, 12)}<span>${esc(t)}</span>${prev && !pm.has(t) ? '<span class="tag">new</span>' : ''}</div>`;
  return `<div class="todo"><div class="th"><span>${prev ? 'Tasks' : 'Planned tasks'}</span><span class="cnt${done === n ? ' all' : ''}">${done}/${n}</span></div>${rows.length ? rows.map(line).join('') : '<div class="tu pend"><span>No changes</span></div>'}</div>`;
}
function userHtml(s, m, i, canRewind) {
  if (m.src) return chasmPromptHtml(s, m, i);
  const n = m.user.split('\n').length, long = n > 8 || m.user.length > 600, key = 'u:' + s.id + ':' + i;
  const ut = userText(s, m.user), body = !long ? ut : S.open[key] ? `${ut}<button class="umore" data-copen="${key}">Show less</button>` : `<div class="ufade">${ut}</div><button class="umore" data-copen="${key}">Show more · ${n} lines</button>`;
  const steer = m.steer ? `<span class="ulab steer">${mi(MI.steer, 11)}Steer${m.read ? '' : '<span class="w">· waiting to be read</span>'}</span>` : '';
  return `<div class="uwrap" data-mi="${i}">${steer}${mediaPaste(m.paste)}${mediaChips(m.attachments)}${m.layout ? `<details><summary>Layout data</summary>${esc(m.layout)}</details>` : ''}${body ? `<div class="user">${body}</div>` : ''}${m.held ? '<span class="ulab held">Sends when the worktree is ready</span>' : ''}${canRewind ? `<div class="uacts">${canRewind === 'busy' ? `<button disabled title="Available when the agent is idle">` : `<button data-act="rewind" data-i="${i}" title="Go back to before this prompt and edit it">`}${mi(MI.pencil, 11)}Edit from here</button></div>` : ''}</div>`;
}
// an agy subagent's card: who works, on what model, and for how long; one line of its latest step while it
// works, or of the first finding of what it sent back; its task, steps and full report each open on their own
function agySubHtml(s, m, i) {
  const b = m.sub, key = p => `agy:${s.id}:${i}:${p}`, open = p => S.open[key(p)];
  const working = !!b.since, steps = b.steps || [];
  const status = working ? `<span class="d run">${ticking(b.since, 'working for ', 'working')}</span>` : `<span class="d">done in ${fmtMs(m.ms)}</span>`;
  const step = (st, k) => { const now = working && k === steps.length - 1; return `<div class="ast">${esc(now ? st[2] : st[0])}<span class="mono">${esc(st[1])}</span></div>`; };
  const last = steps[steps.length - 1];
  // the first finding: past headings and the line that introduces a list, without its emphasis
  const lead = b.report && b.report.split('\n').map(l => l.trim()).find(l => l && !/^(#|\||---)/.test(l) && !l.endsWith(':'));
  const line = lead && !working ? `<span class="t">${esc(lead.replace(/^(\d+\.|[-*+])\s+/, '').replace(/\*\*|`/g, ''))}</span>`
    : last ? `<span class="t step">${working ? esc(last[2]) : esc(last[0])}<span class="mono">${esc(last[1])}</span></span>` : '<span class="t f">Waiting for it to start</span>';
  const link = (p, shut, shown) => `<button class="ln" data-copen="${key(p)}">${open(p) ? shown : shut}</button>`;
  return `<div class="agysub"><div class="hd">${mi(MI.agent, 13)}<span class="role">agent</span><span class="who">${esc(b.role)}</span><span class="m">${esc(b.model)}</span>${status}</div>
    <div class="pv">${line}${link('prompt', 'Show prompt', 'Hide prompt')}${steps.length ? link('steps', 'Activity', 'Hide activity') : ''}${b.report ? link('report', 'View report', 'Hide report') : ''}</div>
    ${open('prompt') ? `<div class="sec pr">${esc(b.prompt)}</div>` : ''}${open('steps') ? `<div class="sec">${steps.map(step).join('')}</div>` : ''}${open('report') && b.report ? `<div class="sec">${md(b.report)}</div>` : ''}</div>`;
}
function msgHtml(s, m, i, canRewind) {
  if (m.native) return nativeHandoff(s, m.native);
  if (m.reportId) return nativeReport(s, m.reportId);
  const last = i === s.msgs.length - 1;
  if (m.user !== undefined) return userHtml(s, m, i, canRewind);
  if (m.md !== undefined) {
    const live = last && s.pending && !s.steps.length, body = `<div class="asst" ${live ? 'id="stream"' : ''}>${live ? streaming(md(m.md)) : md(m.md)}</div>`;
    if (live || !m.md || s.sub || wtOf(s).deleted) return body;
    return `<div class="awrap">${body}<div class="macts"><button data-act="copymsg">${mi(MI.copy, 11)}Copy</button><button data-act="fork" data-i="${i}" title="Start a new session with the conversation up to here">${mi(MI.fork, 11)}Fork from here</button></div></div>`;
  }
  if (m.compact) return `<div class="cdiv">${mi(MI.compact, 12)}Context compacted · ${kTok(m.compact[0])} → ${kTok(m.compact[1])} tokens</div>`;
  // agy's subagents work in conversations of their own, which chasm reads from agy's records
  if (m.sub && !caps(s).subItems) return agySubHtml(s, m, i);
  // a subagent's transcript opens under its row, indented, and closes from the row again
  if (m.sub) {
    const key = 'sub:' + s.id + ':' + i, open = !!S.open[key], ps = { ...s, id: s.id + '~' + i, msgs: m.sub.msgs, state: 'idle', pending: '', steps: [], queue: [], newAt: null, sub: true, setup: null };
    if (open && S.open['fold:' + ps.id + ':0'] === undefined) S.open['fold:' + ps.id + ':0'] = true;
    return `<div class="subrow ${open ? 'on' : ''}" data-copen="${key}">${mi(MI.agent, 13)}<span class="role">agent</span><span class="t">${esc(m.sub.title)}</span><span class="d">done in ${fmtMs(m.ms)}</span><span class="open">${open ? 'Close transcript' : `Open transcript${mi(MI.chev, 11)}`}</span></div>`
      + (open ? `<div class="subin">${convHtml(ps)}</div>` : '');
  }
  if (m.think) { const key = 'think:' + s.id + ':' + i; return `<div class="thought"><div class="h" data-copen="${key}">${mi(MI.chev, 11, S.open[key] ? 'o' : '')}<span>Thought</span></div>${S.open[key] ? `<div class="b">${esc(m.think)}</div>` : ''}</div>`; }
  if (m.todo) return todoHtml(s, m, i);
  if (m.wake) return wakeSetHtml(s, m);
  if (m.receipt && m.by === 'chasm') return `<div class="receipt chasm">${mi(MI.shieldx, 13, 'no')}<span class="gby">Chasm</span><span class="w">Denied: ${esc(m.why)}</span><span class="mono">${esc(m.cmd)}</span></div>`;
  if (m.receipt) return `<div class="receipt">${m.receipt === 'allowed' ? mi(MI.shield, 13) : mi(MI.shieldx, 13, 'no')}<span class="w">${m.receipt === 'allowed' ? 'Allowed' : 'Denied'}</span><span class="mono">${esc(m.cmd)}</span>${m.feedback ? `<span>${esc(m.feedback)}</span>` : ''}</div>`;
  if (m.answered) return answerHtml(m);
  if (m.inline) return m.skipped ? '<div class="receipt">Not answered</div>' : questionHtml({ ...m, ask: m.inline }, i);
  if (m.approval || m.form || m.ask) return requestWait(s, m);
  if (m.signin) return `<div class="nbox"><div class="nh">${mi(MI.warn, 13)}agy is signed out</div><div class="nd">The turn didn't start. Run <code>agy</code> in a terminal once to sign in, then try again.</div><div class="btns"><button class="btn" data-act="agyLogin">${mi(MI.term, 13)}Open a terminal running agy</button><button class="btn quiet" data-act="agyRetry">Try again</button></div></div>`;
  // a request chasm doesn't serve is refused on the spot, so the agent never waits on it
  if (m.unsup) return `<div class="unsup">${mi(MI.info, 12)}<span>${esc(m.unsup.what)}</span><code>${esc(m.unsup.method)}</code><span class="sp"></span><span class="w" title="chasm answers requests it doesn't serve with an error, and the agent carries on">Refused automatically</span></div>`;
  if (m.raw) return `<div class="raw"><div class="rh">${mi(MI.code)}Unrecognized event <code>${m.raw}</code><span class="sp"></span><span class="link" data-act="tui">Resume in CLI</span></div><pre class="mono">${esc(m.json)}</pre></div>`;
  if (m.rewound) return `<div class="note rwn">${mi(MI.undo, 12)}<span>${esc(m.note)}</span>${last && !wtOf(s).deleted ? '<button class="link" data-act="undoRewind">Undo</button>' : ''}</div>`;
  // an interruption is told in the waiting colour, an error in the failing one, as the app does
  if (m.note) return `<div class="note ${m.note === 'Interrupted' ? 'w' : /^Error · |^Signed out$/.test(m.note) ? 'f' : ''}" ${m.tip ? `title="${esc(m.tip)}"` : ''}>${esc(m.note)}</div>`;
  return '';
}
// a compaction marker stands between turns, so it gets a group of its own
const turnsOf = s => { const t = []; s.msgs.forEach((m, i) => { if (m.user !== undefined || m.compact || !t.length || s.msgs[i - 1].compact) t.push([]); t[t.length - 1].push(i); }); return t; };
const stepCount = ms => ms.filter(m => m.tool || m.think || m.todo).length;
function foldHtml(s, ti, ms, open) {
  const n = stepCount(ms), bad = ms.filter(failed).length, cut = ms.filter(stopped).length, halted = ms.some(m => m.note === 'Interrupted');
  const u = ms[0].user !== undefined ? ms[0] : null, secs = (u && u.secs) || 14 + n * 11;
  return `<div class="tfold" data-copen="fold:${s.id}:${ti}">${mi(MI.chev, 11, open ? 'o' : '')}<span>${halted ? 'Stopped after' : 'Worked for'} ${fmtDur(secs)}</span><span class="n">· ${n} step${n === 1 ? '' : 's'}</span>${bad ? `<span class="bad">· ${bad} failed</span>` : ''}${stopHtml(cut)}</div>`;
}
// every file a finished turn edited, with its combined diff
function filesHtml(s, ti, ms) {
  const by = new Map();
  for (const m of ms) if ((m.tool === 'Edit' || m.tool === 'Write') && !failed(m) && !stopped(m)) { const f = by.get(m.arg) || { a: 0, d: 0, outs: [] }; f.a += +((m.res || '').match(/\+(\d+)/) || [0, 0])[1]; f.d += +((m.res || '').match(/−(\d+)/) || [0, 0])[1]; f.outs.push(m.out || ''); by.set(m.arg, f); }
  if (!by.size) return '';
  let A = 0, D = 0; by.forEach(f => { A += f.a; D += f.d; });
  return `<div class="cf"><div class="cfh"><span>${by.size} changed file${by.size === 1 ? '' : 's'}</span>${cds(A, D)}<span class="sp"></span><button data-act="copydiff">Copy diff</button></div>${[...by].map(([p, f], k) => { const key = `file:${s.id}:${ti}:${k}`, j = p.lastIndexOf('/'); return `<div class="cfr" data-copen="${key}">${mi(MI.chev, 11, S.open[key] ? 'o' : '')}<span class="b">${esc(p.slice(j + 1))}</span><span class="p">${esc(p.slice(0, j + 1))}</span>${cds(f.a, f.d)}</div>${S.open[key] ? `<pre class="mono">${f.outs.map(o => dlines(o, p)).join('')}</pre>` : ''}`; }).join('')}</div>`;
}
// how long the current turn has been running, ticking with the clock
const turnTime = s => `<span data-since="${s.t0 || Date.now()}" data-fmt="run">${fmtRun((Date.now() - (s.t0 || Date.now())) / 1000)}</span>`;
const since = (t, pre = '') => `<span class="el" data-since="${t}" data-pre="${pre}">${pre}${fmtDur((Date.now() - t) / 1000)}</span>`;
// the bottom of a running turn says what is happening now
function liveHtml(s) {
  if (!busy(s)) return '';
  const st = s.steps[0] && s.steps[0].t0 ? s.steps[0] : null;
  if (s.stopping) return `<div class="live"><span class="st running"></span><span>Stopping…</span>${st ? `<code>${esc(st.arg)}</code>` : '<span class="sp"></span>'}${since(s.stopping)}</div>` + (s.esc ? `<div class="stopline"><span class="w">The agent hasn't responded to Stop.</span><button class="link" data-act="force">Force stop</button><span>kills its processes</span></div>` : '');
  // the running call shows in the timeline above, so this line doesn't repeat it
  const verb = st ? 'Working' : lastMsg(s).md ? 'Writing' : 'Thinking';
  return (st && st.think ? `<div class="thought now"><div class="h">${mi(MI.brain, 12)}<span class="shimmer">${esc(st.think)}</span></div></div>` : '')
    + `<div class="live"><span class="st running"></span><span class="shimmer">${verb}</span><span class="sp"></span>${since(s.t0 || Date.now(), 'Working for ')}</div>`;
}
const NEWDIV = '<div class="newdiv" id="newdiv">New<span>since you last looked</span></div>';
function convHtml(s) {
  const turns = turnsOf(s), active = busy(s) || !!lastMsg(s).approval || !!lastMsg(s).ask || !!lastMsg(s).form, w = wtOf(s);
  // chasmd rewinds between turns: while one runs, Edit from here shows dimmed
  const canRewind = !w.deleted && !s.sub && !s.setup && (busy(s) ? 'busy' : 'idle');
  let nd = s.newAt, h = '';
  // `lv` is the call running now; it joins the run of calls before it
  const rows = (list, lv) => {
    let o = '', run = [];
    const at = i => i === 'L' ? lv : s.msgs[i];
    const flush = () => { if (!run.length) return; o += run.length === 1 ? toolHtml(at(run[0]), s.id + ':' + run[0]) : runHtml('run:' + s.id + ':' + run[0], run.map(at), run.map(i => s.id + ':' + i)); run = []; };
    for (const i of list) {
      if (i === nd) { flush(); o += NEWDIV; nd = null; }
      if (s.msgs[i].tool && !s.msgs[i].sub) { run.push(i); continue; }
      flush(); o += msgHtml(s, s.msgs[i], i, canRewind);
    }
    if (lv) run.push('L');
    flush(); return o;
  };
  turns.forEach((idx, ti) => {
    const ms = idx.map(i => s.msgs[i]), lastTurn = ti === turns.length - 1;
    if (lastTurn && active) { h += rows(idx, liveCall(s)) + liveHtml(s); return; }
    if (!stepCount(ms)) { h += rows(idx); return; }
    // a finished turn keeps the prompt, the final answer and any decisions; the work between folds away
    const lastTool = Math.max(...idx.filter(i => s.msgs[i].tool || s.msgs[i].todo || s.msgs[i].think));
    const fin = [...idx].reverse().find(i => s.msgs[i].md && i > lastTool);
    const keep = i => { const m = s.msgs[i]; return i === fin || m.native || m.reportId || m.user !== undefined || m.wake || m.inline || m.note || m.receipt || m.answered || m.raw || m.unsup || m.compact; };
    const head = idx.filter(i => s.msgs[i].user !== undefined), open = S.open[`fold:${s.id}:${ti}`];
    const rest = idx.filter(i => !head.includes(i)), hidden = rest.filter(i => !keep(i));
    h += rows(head);
    if (!open && hidden.includes(nd)) { h += NEWDIV; nd = null; }
    h += foldHtml(s, ti, ms, open) + rows(open ? rest : rest.filter(keep)) + filesHtml(s, ti, ms);
  });
  return h;
}
// Spinners drawn by a re-render join the shared rotation instead of starting over.
const syncSpin = root => root.querySelectorAll('.st.running').forEach(e => { e.style.animationDelay = `-${performance.now() % 900}ms`; });
function renderMain(keepScroll) {
  const s = current(), c = $('conv');
  syncPanes(); renderBtw();
  renderNativePane(s);
  $('composer').style.display = s ? '' : 'none';
  const ew = !s && wtSel(S.sel[S.profile] || '');
  if (ew && !winsOf(ew).list.length) { $('mhead').innerHTML = ''; $('jumpl').classList.remove('on'); $('mmap').classList.remove('on'); c.innerHTML = `<div class="blank"><div class="bs">${esc(noGit(ew) ? projOf(ew).path : ew.name)} has no windows.</div><div class="bbtns"><button class="btn" data-act="emptyShell" ${S.offline ? "disabled" : ""}>New Shell</button><button class="btn" data-act="emptyAgent" ${S.offline ? "disabled" : ""}>New Agent</button></div></div>`; return; }
  if (!s) { $('mhead').innerHTML = ''; $('jumpl').classList.remove('on'); $('mmap').classList.remove('on'); c.innerHTML = `<div class="blank"><div class="bic">${mi(MI.spark, 18)}</div><div class="bt">No session selected</div><div class="kline"><kbd>⌘K</kbd>to search<span>·</span><kbd>⌘T</kbd>for a new agent<span>·</span><kbd>⌃F</kbd><kbd>c</kbd>for a terminal</div></div>`; return; }
  $('composer').style.display = '';
  const w = wtOf(s), p = projOf(w), keep = S.mainId === s.id && (S.detached || keepScroll) ? c.scrollTop : null, k = waitOf(s);
  const children = nativeAgents(s).filter(nativeLive), waiting = children.find(a => a.state === 'approval');
  const stl = waiting ? esc(waiting.model) + ' needs approval' + (children.length > 1 ? `<span class="dim">${children.length - 1} more working</span>` : '') : children.length && !inTurn(s) ? `${children.length} agent${children.length > 1 ? 's' : ''} working` : s.stopping ? 'Stopping…' : s.starting ? 'Starting the agent…' : s.setup ? (s.setup.stop === 'failed' ? 'Setup failed' : s.setup.stop ? 'Setup interrupted' : 'Setting up the worktree') : k === 'ask' ? 'Waiting for your answer' : k === 'limited' ? `Usage limit · resets at ${s.reset}` : k === 'failed' ? (s.off ? 'Stopped unexpectedly' : lastMsg(s).signin ? 'agy is signed out' : 'Last turn failed') : k === 'off' ? (s.off.why === 'crash' ? 'Exited · ' + (s.off.sig || 'crashed') : 'Not running') : k === 'stopped' ? 'Stopped' : k === 'bg' ? `Idle · ${s.bg.cmd} running` : stText[s.state];
  $('mhead').innerHTML = `<div class="mhead"><div class="hrow"><h1>${esc(s.title)}</h1>${s.closedSide ? '<button data-reopen-side title="Reopen side chat (⇧⌘T)">Reopen side chat</button>' : ''}${pageButton(s)}${chatActs()}</div>
    <div class="crumbs"><span class="stlabel ${s.state} k-${k}" ${!live(s) || s.draft || s.setup ? '' : `title="${esc(s.off ? offText(s) : onText(s))}"`}>${statusIcon(s)}${stl}</span><span class="sep"></span>
    <span class="cr hot" data-act="handoverMenu" title="Continue in another agent">${hbHtml(s.harness)}${hname(s.harness)}<span class="dim">${esc(mname(s.harness, s.model))}</span></span>${hbMark(s)}${HMODES[s.harness]?.length ? `<span class="sep"></span><span class="cr">${esc(MODES[modeOf(s)][0])}</span>` : ''}<span class="sep"></span>
    <span class="cr loc ${w.deleted ? '' : 'hot'}" ${w.deleted ? '' : 'data-act="locMenu"'}>${locHtml(w)}</span>${prBadge(w)}</div></div>
    ${w.deleted ? `<div class="banner warn">${mi(MI.warn)}Worktree removed. This transcript is read-only.</div>` : s.unatt && live(s) ? unattBanner(s) : !harnOk(s.harness, profOf(s)) && !busy(s) ? `<div class="banner warn">${mi(MI.warn)}${harnWhy(s.harness, profOf(s))}, so this session can't continue. ${harnFix(s.harness, profOf(s))}, then send a message.</div>` : profOf(s) !== p.profile ? `<div class="banner">${pdot(profOf(s))}Ran under the ${esc(PROFILES[profOf(s)].label)} profile's accounts in a ${esc(PROFILES[p.profile].label)} project, so it's listed in ${esc(PROFILES[profOf(s)].label)}. Sending a message resumes it with ${esc(PROFILES[profOf(s)].label)}'s accounts.</div>` : s.origin === 'cli' && !live(s) ? `<div class="banner">${mi(MI.info)}Started in the CLI. Sending a message resumes it here.</div>` : ''}`;
  c.innerHTML = s.msgs.length || s.setup ? `<div class="col">${convHtml(s)}${s.setup ? setupHtml(s) : ''}</div>` : `<div class="blank"><div class="bic">${mi(MI.spark, 18)}</div><div class="bt">New session</div>${locBar(s)}</div>`;
  syncSpin(c);
  if (keep !== null) c.scrollTop = keep;
  else if (S.toNew && $('newdiv')) c.scrollTop = Math.max(0, $('newdiv').offsetTop - 24);
  else c.scrollTop = c.scrollHeight;
  S.toNew = false; S.mainId = s.id; s.seen = s.msgs.length;
  S.detached = c.scrollHeight - c.scrollTop - c.clientHeight > 48; updJump();
  const ro = !!w.deleted;
  $('cbox').classList.toggle('dis', ro); $('input').disabled = ro;
  $('input').placeholder = ro ? 'Read-only: the worktree for this session was removed' : s.setup ? (s.queue.length ? 'Add more while you wait' : 'Write the first prompt while the worktree is set up') : lastMsg(s).form ? formPlaceholder(lastMsg(s)) : lastMsg(s).ask ? 'Type your own answer to question 1' : composerPh(s);
  // the model belongs to the session; a change applies from the next turn, so a running one is not interrupted
  // agy runs on its default model, so its model shows without a menu; its approval setting sits beside it
  $('cmeta').innerHTML = ro ? '' : !caps(s).models ? `<span class="mpill ro" title="agy's default model. chasm doesn't choose agy models yet.">${hbHtml(s.harness)}${esc(mname(s.harness, s.model))}</span>${modePill(s)}${effortPill(s)}`
    : `<button class="mpill" data-act="modelMenu" title="Model for this session's next turns">${hbHtml(s.harness)}${esc(mname(s.harness, s.model))}${mi(MI.down, 10)}</button>${s.nextModel ? `<span class="mnext">→ ${esc(mname(s.harness, s.nextModel))} from the next turn</span>` : ''}${modePill(s)}${effortPill(s)}`;
  composing(); renderComposer(); locRender(); applyFind(); renderMap();
}
// queue, task list, attachments, context and the send button: everything around the text box
function renderComposer() {
  const s = current(); if (!s) return;
  const v = !!$('input').value.trim() || hasAttachments(), m = lastMsg(s), run = inTurn(s) && !m.nativeId;
  const own = composerCommand(s, $('input').value.trim());
  let dock = '';
  // work the turn started that outlives it, such as a dev server
  if (s.bg) dock += `<div class="bgdock"><div class="bh">${mi(MI.term, 13)}<span>Running</span><code>${esc(s.bg.cmd)}</code><span class="f">· ${esc(s.bg.url)}</span><span class="sp"></span>${since(s.bg.t0)}<button data-act="bgdetails">${S.bgOpen ? 'Hide output' : 'Details'}</button><button data-act="bgstop">Stop</button></div>${S.bgOpen ? `<pre class="mono">${esc(s.bg.log)}</pre>` : ''}</div>`;
  dock += taskDock(s, true);
  if (s.queue.length) dock += `<div class="qdock"><div class="qh"><span>${s.queue.length} queued${s.setup ? (s.setup.stop ? ` · <span class="${s.setup.stop === 'failed' ? 'bad' : 'held'}">held: setup ${s.setup.stop}</span>` : ' · runs after setup') : s.qpaused ? (s.qpaused === 'reboot' ? ' · paused after a reboot' : ' · paused after Stop') : run ? ' · runs after this turn' : ''}</span><span class="sp"></span>${s.qpaused ? '<button class="link" data-act="qresume">Resume</button>' : ''}</div>${s.queue.map((q, k) => `<div class="qi"><span class="n">${k + 1}</span>${s.setup && k === 0 ? '<span class="first">first prompt</span>' : ''}<span class="t">${esc(q.user)}</span><button data-act="qedit" data-i="${k}">Edit</button>${s.setup ? '' : `<button data-act="qsend" data-i="${k}">Send now</button>`}<button data-act="qrm" data-i="${k}" title="Remove from queue">${mi(MI.x, 11)}</button></div>`).join('')}</div>`;
  if (s.goal) dock += `<div class="bgdock"><div class="bh"><strong>${s.goal.paused ? 'Goal paused' : run ? 'Pursuing goal' : 'Goal set'}</strong><span class="goal-text">${esc(s.goal.text)}</span><button data-act="goalToggle">${s.goal.paused ? 'Resume' : 'Pause'}</button><button data-act="goalClear">Clear</button></div></div>`;
  $('cdock').innerHTML = dock;
  renderRequest(s);
  acScan();
  // drafts set aside with ⌘S; unlike the queue, nothing here is sent on its own
  $('stashw').innerHTML = s.stash.length ? `${S.stashOpen ? `<div class="sdrawer"><div class="mh">Stashed in this session</div>${s.stash.map((x, k) => `<div class="si" data-act="unstash" data-i="${k}" title="Put back in the composer">${mi(MI.bookmark, 12)}<span class="t">${esc(x.t.trim().split('\n')[0] || x.attachments?.[0]?.name || 'Pasted text')}</span><span class="w">${fmtAgo(Math.floor((Date.now() - x.at) / 60000))}</span><button data-act="stashrm" data-i="${k}" title="Delete">${mi(MI.x, 10)}</button></div>`).join('')}</div>` : ''}<button class="stasht ${S.stashOpen ? 'on' : ''}" data-act="stash" title="Stashed drafts. ⌘S stashes what you are typing.">${mi(MI.bookmark, 11)}Stash<span class="c">${s.stash.length}</span></button>` : '';
  $('cattach').innerHTML = (S.paste ? `<span class="pchip">${mi(MI.paste, 12)}Pasted text<span class="s">${S.paste.lines.toLocaleString('en')} lines · ${S.paste.kb} KB</span><button data-act="unpaste" title="Remove">${mi(MI.x, 10)}</button></span>` : '') + mediaChips(S.attachments, true);
  const rows = mcpRows(s), attention = rows.some(r => needsLogin(r) || r.status === 'Failed');
  let mark = $('mcpIndicator');
  if (!mark) {
    mark = document.createElement('button'); mark.id = 'mcpIndicator'; mark.dataset.act = 'mcpMenu';
    mark.textContent = 'MCP'; $('ctxr').before(mark);
  }
  mark.hidden = !rows.length || $('input').disabled;
  mark.classList.toggle('attention', attention);
  const max = CTXMAX[s.harness], pct = Math.min(1, s.ctx / max), col = pct > .9 ? 'var(--fail)' : pct > .7 ? 'var(--wait)' : 'var(--muted)';
  $('ctxr').innerHTML = `${ringSvg(pct, col)}<span>${Math.round(pct * 100)}%</span><div class="cpop"><div class="r"><span>Context</span><b>${kTok(s.ctx)} / ${kTok(max)}</b></div><div class="bar"><i style="width:${pct * 100}%;background:${col}"></i>${caps(s).ctxSplit ? '<u style="left:92%"></u>' : ''}</div>${caps(s).ctxSplit ? `<div class="r"><span>Messages</span><b>${kTok(s.ctx * .82)}</b></div><div class="r"><span>Tools and system</span><b>${kTok(s.ctx * .18)}</b></div><div class="f">Compacts automatically at about ${kTok(max * .92)}</div>` : '<div class="f">agy reports only the total, not what it is made of</div>'}</div>`;
  $('cact').innerHTML = s.setup ? `<span class="kh w">${s.setup.stop ? 'Sends once setup is retried or continued' : 'Sends when the worktree is ready'}</span><button class="sendb ${v ? 'pri' : ''}" data-act="send">Send<kbd>↵</kbd></button>`
    : m.form || m.ask ? `<button class="sendb ${v ? 'pri' : ''}" data-act="send" ${v ? '' : 'disabled'}>Answer<kbd>↵</kbd></button>`
    : own?.hint ? `<span class="kh">${esc(own.hint)}</span><button class="sendb" disabled>${own.label}</button>`
    : own ? `<button class="sendb pri" data-act="send">${own.label}<kbd>↵</kbd></button>`
    : s.stopping ? '<button class="sendb" disabled>Stopping…</button>'
    : run && !v ? `<button class="sendb" data-act="stop" title="${s.harness === 'agy' ? 'Stop the turn. agy cancels the running command.' : 'Stop the agent'}"><span class="sq"></span>Stop<kbd>esc</kbd></button>`
    : run ? '<span class="kh"><kbd>⌘↵</kbd>steer</span><button class="sendb pri" data-act="send">Queue<kbd>↵</kbd></button>'
    : `<button class="sendb ${v ? 'pri' : ''}" data-act="send">Send<kbd>↵</kbd></button>`;
  fitComposer();
}
// while you type next to a pending approval, Enter belongs to the composer and the card says so
function composing() { const s = current(); document.body.classList.toggle('composing', !!s && document.activeElement === $('input') && !!$('input').value.trim() && !!lastMsg(s).approval); }
function updJump() {
  const s = current(), el = $('jumpl');
  if (!s || !S.detached) return el.classList.remove('on');
  const m = lastMsg(s);
  el.innerHTML = `${mi(MI.down, 12)}Jump to latest${m.approval ? '<span class="w">waiting for approval</span>' : m.ask || m.form ? '<span class="k">waiting for your answer</span>' : s.queue.length ? `<span>${s.queue.length} queued</span>` : busy(s) ? '<span class="r">working</span>' : ''}`;
  el.classList.add('on');
}
