// ---------- history ----------
// The sidebar's History opens every harness's past sessions over the panes: a search field, filters by agent, project,
// time and worktree, the list grouped by day or by project, and the selected session's conversation beside it, with
// Continue (Show for one chasm has), Fork and Open worktree. A row's right-click menu adds copying its ID or resume
// command, revealing its transcript and moving it to the Trash (⌘⌫), which asks first. esc closes the page.
const HI = { q: '', sel: null, group: 'day', f: { harness: null, place: null, when: 'any', kind: 'any' }, del: null };
const HI_WHEN = { any: 'Any time', today: 'Today', week: 'Last 7 days', month: 'Last 30 days' };
const HI_KIND = { any: 'Any worktree', branch: 'On a branch', pr: 'Has a PR' };
const hiNative = s => s.native || (s.native = [...s.id.padEnd(8, '0')].map(c => c.charCodeAt(0).toString(16).slice(-1)).join('') + '-4c1e-9a3b-' + s.id.slice(0, 4).padEnd(4, '0') + 'e2d07f51');
const hiResume = s => s.harness === 'claude' ? `claude --resume ${hiNative(s)}` : s.harness === 'pi' ? `pi --session ${hiNative(s)}` : `agy resume ${hiNative(s)}`;
const hiPath = s => s.harness === 'claude' ? `~/.claude/projects/${projOf(wtOf(s)).name}/${hiNative(s)}.jsonl` : s.harness === 'pi' ? `~/.pi/agent/sessions/${hiNative(s)}.jsonl` : `~/.gemini/antigravity/conversations/${hiNative(s)}.pb`;
function hiDay(ago) {
  const at = new Date(Date.now() - ago * 60e3), today = new Date(); today.setHours(0, 0, 0, 0);
  const back = Math.floor((today - new Date(at.getFullYear(), at.getMonth(), at.getDate())) / 864e5);
  if (back <= 0) return 'Today'; if (back === 1) return 'Yesterday';
  if (back < 7) return at.toLocaleDateString('en-US', { weekday: 'long' });
  return at.toLocaleDateString('en-US', at.getFullYear() === today.getFullYear() ? { month: 'long', day: 'numeric' } : { month: 'long', day: 'numeric', year: 'numeric' });
}
function hiHits() {
  const q = HI.q.trim().toLowerCase(), f = HI.f, lim = { any: Infinity, today: 1440, week: 7 * 1440, month: 30 * 1440 }[f.when];
  const out = [];
  for (const s of SESSIONS.filter(s => !s.draft && (S.histAllProfiles || profOf(s) === S.profile)).sort((a, b) => a.ago - b.ago)) {
    const w = wtOf(s), p = projOf(w);
    if (f.harness && s.harness !== f.harness) continue;
    if (f.place === 'elsewhere') {
      if (!w.deleted && !p.temp && p.profile === S.profile) continue;
    } else if (f.place && w.project !== f.place) continue;
    if (s.ago >= lim) continue;
    if (f.kind === 'branch' && w.main) continue;
    if (f.kind === 'pr' && !w.pr) continue;
    let snip = null;
    for (const m of q ? s.msgs : []) {
      const t = m.user || m.md || (S.histTools && m.tool ? `${m.tool} ${m.arg || ''} ${m.out || ''}` : '');
      if (!t) continue;
      const i = t.toLowerCase().indexOf(q); if (i < 0) continue;
      const a = Math.max(0, i - 24); snip = { user: m.user !== undefined, text: (a ? '…' : '') + t.slice(a, i + 80).replace(/\s+/g, ' ') }; break;
    }
    if (!q || snip || (s.title + ' ' + p.name + ' ' + w.name).toLowerCase().includes(q)) out.push({ s, snip });
  }
  return out;
}
function hiGroups(hits) {
  const gs = [];
  if (HI.group === 'day') for (const h of hits) { const l = hiDay(h.s.ago); if (gs.length && gs[gs.length - 1][0] === l) gs[gs.length - 1][1].push(h); else gs.push([l, [h]]); }
  else { const at = {}; for (const h of hits) { const p = projOf(wtOf(h.s)); if (!(p.id in at)) { at[p.id] = gs.length; gs.push([p.name, []]); } gs[at[p.id]][1].push(h); } gs.forEach(g => g[0] += ` · ${g[1].length}`); }
  return gs;
}
function openHistory() { if (typeof setHide === 'function') setHide(); S.hist = true; HI.q = ''; HI.sel = null; renderHistory(); $('histPage').classList.add('on'); $('hiq').value = ''; $('hiq').focus(); renderList(); }
function hiHide() { S.hist = false; $('histPage').classList.remove('on'); if (typeof setHide === 'function') setHide(); }
function closeHistory() { S.hist = false; $('histPage').classList.remove('on'); renderList(); $('input').focus(); }
function hiChip(which, label, on) { return `<button class="hichip ${on ? 'on' : ''}" data-hichip="${which}">${esc(label)}${mi(MI.down, 10)}</button>`; }
function renderHistory() {
  if (!S.hist) return;
  const hits = hiHits(), f = HI.f, q = HI.q.trim().toLowerCase(), nf = (f.harness ? 1 : 0) + (f.place ? 1 : 0) + (f.when !== 'any' ? 1 : 0) + (f.kind !== 'any' ? 1 : 0) + (S.histTools ? 1 : 0);
  if (!hits.some(h => h.s.id === HI.sel)) HI.sel = hits[0] ? hits[0].s.id : null;
  const placeLabel = f.place === 'elsewhere' ? 'Elsewhere' : f.place ? projLabel(PROJECTS.find(p => p.id === f.place)) : 'Every project';
  const agentLabel = (f.harness ? hname(f.harness) : 'Every agent') + (S.histTools ? ' + tools' : '');
  const allProfBtn = multi() ? `<button class="hichip ${S.histAllProfiles ? 'on' : ''}" data-hiallprof="1">All profiles</button>` : '';
  $('hiChips').innerHTML = hiChip('harness', agentLabel, !!f.harness || !!S.histTools)
    + hiChip('when', HI_WHEN[f.when], f.when !== 'any')
    + hiChip('place', placeLabel, !!f.place)
    + hiChip('kind', HI_KIND[f.kind], f.kind !== 'any')
    + allProfBtn
    + (nf ? '<button class="hiclear" data-hiclear="1">Clear</button>' : '') + '<span class="sp"></span><span class="higl">Group by</span>'
    + `<div class="seg"><button class="${HI.group === 'day' ? 'on' : ''}" data-higroup="day">Day</button><button class="${HI.group === 'project' ? 'on' : ''}" data-higroup="project">Project</button></div>`;
  $('hiList').innerHTML = !hits.length ? `<div class="hinote">${q || nf ? 'No session matches.' : 'No past sessions found.'}</div>` : hiGroups(hits).map(([l, hs]) => `<div class="hisec">${esc(l)}</div>` + hs.map(({ s, snip }) => {
    const profTag = S.histAllProfiles && profOf(s) !== S.profile ? `<span>·</span><span>${esc(PROFILES[profOf(s)].label)}</span>` : '';
    return `<div class="hirow ${s.id === HI.sel ? 'on' : ''}" data-hi="${s.id}"><span class="ic">${hbHtml(s.harness)}</span><span class="b"><span class="t">${s.title ? ssMark(s.title, q) : '<span class="faint">Untitled session</span>'}</span>`
      + `<span class="m">${sessionPlaceHtml(s)}${live(s) ? `<span>·</span>${liveIndHtml()}` : ''}${profTag}</span>`
      + (snip ? `<span class="sn"><b class="${snip.user ? 'u' : 'a'}">${snip.user ? 'You' : hshort(s.harness)}: </b>${ssMark(snip.text, q)}</span>` : '')
      + `</span>${sessionAgeCol(s)}</div>`;
  }).join('')).join('');
  const on = $('hiList').querySelector('.hirow.on'); if (on) on.scrollIntoView({ block: 'nearest' });
  renderHiPreview();
}
function hiPreviewBlocks(msgs) {
  const blocks = [];
  for (const m of msgs) {
    if (m.tool) {
      const prev = blocks[blocks.length - 1];
      if (prev && prev.kind === 'tools') prev.items.push(m);
      else blocks.push({ kind: 'tools', items: [m] });
    } else if (m.md) {
      blocks.push({ kind: 'md', text: m.md });
    } else if (m.user !== undefined && !m.held) {
      blocks.push({ kind: 'user', text: m.user });
    }
  }
  return blocks;
}
function renderHiPreview() {
  const s = SESSIONS.find(x => x.id === HI.sel), el = $('hiPrev');
  if (!s) { el.innerHTML = '<div class="hinote mid">Select a session to read it</div>'; return; }
  const w = wtOf(s);
  const prompts = s.msgs.filter(m => m.user !== undefined && !m.held).length;
  const replies = s.msgs.filter(m => m.md).length;
  const toolCount = s.msgs.filter(m => m.tool).length;
  const statItem = (n, unit) => `<b>${n}</b> ${unit}`;
  const stats = `${statItem(prompts, prompts === 1 ? 'prompt' : 'prompts')} · ${statItem(replies, replies === 1 ? 'reply' : 'replies')} · ${statItem(toolCount, toolCount === 1 ? 'tool call' : 'tool calls')}`;
  const blocks = hiPreviewBlocks(s.msgs);
  const actions = w.deleted
    ? `<div class="hipmissing"><div>Working directory unavailable. Restore it and press Enter to retry.</div><div class="hipa"><button class="btn" data-hiact="findSnapshots">Find snapshots in…</button>${s.harness === 'codex' ? '<button class="btn pri" data-hiact="continueIn">Continue in…</button>' : ''}</div></div>`
    : `<div class="hipa"><button class="btn pri" data-hiact="go">${live(s) ? 'Show' : 'Continue'}<kbd>↵</kbd></button><button class="btn" data-hiact="fork" ${s.msgs.length ? '' : 'disabled'}>Fork</button><button class="btn" data-hiact="wt">Open worktree</button></div>`;
  const body = !blocks.length ? '<div class="hinote">Nothing indexed in this session.</div>' : '<div class="hinote">Start of the session</div>' + blocks.map((b, i) => {
    if (b.kind === 'md') return `<div class="hima">${md(b.text)}</div>`;
    if (b.kind === 'user') return `<div class="himu">${esc(b.text)}</div>`;
    const key = 'hitools:' + s.id + ':' + i, open = !!S.open[key];
    const rows = b.items.map(t => `<div class="hitools-r"><span class="tn">${esc(t.tool)}</span>${t.arg ? ' ' + esc(t.arg) : ''}${t.res ? ' · ' + esc(t.res) : ''}</div>`).join('');
    return `<div class="hitools ${open ? 'open' : ''}"><button class="hitools-h" data-hitools="${key}"><span class="chev">${mi(MI.chev || '<path d="M6 4l4 4-4 4"/>', 10)}</span><span>${b.items.length} ${b.items.length === 1 ? 'tool call' : 'tool calls'}</span></button><div class="hitools-b">${rows}</div></div>`;
  }).join('');
  const foot = toolCount > 0 ? '<div class="hifoot">Tool output isn\'t shown in the preview.</div>' : '';
  el.innerHTML = `<div class="hiph"><div class="hipt">${s.title ? esc(s.title) : 'Untitled session'}</div>`
    + `<div class="hipm">${hbHtml(s.harness)}<span>${hname(s.harness)}</span><span>·</span>${sessionPlaceHtml(s)}<span>·</span><span>${fmtAgo(s.ago)}</span>${live(s) ? `<span>·</span>${liveIndHtml()}` : ''}</div>`
    + `<div class="hipstats">${stats}</div>`
    + actions + `</div>`
    + `<div class="hipc">${body}</div>` + foot;
}
function hiAct(act, s) {
  if (!s) return;
  if (act === 'go') {
    if (wtOf(s).deleted) return toast('Working directory unavailable', 'Restore it and press Enter to retry.');
    closeHistory(); return goSession(s);
  }
  if (act === 'findSnapshots') { closeHistory(); return typeof openRemoved === 'function' ? openRemoved(wtOf(s).project) : toast('Find snapshots', projLabel(projOf(wtOf(s)))); }
  if (act === 'continueIn') { closeHistory(); return typeof openLauncher === 'function' ? openLauncher(null, false, 'codex') : toast('Continue in…', 'Pick a working directory for this Codex session'); }
  if (act === 'fork') { closeHistory(); const f = fork(s, s.msgs.length - 1); return select(f.id); }
  if (act === 'wt') { closeHistory(); return select('wt:' + s.wt); }
  if (act === 'copyId') return toast('Copied the session ID', hiNative(s));
  if (act === 'copyResume') return toast('Copied the resume command', hiResume(s));
  if (act === 'reveal') return toast('Revealed in Finder', hiPath(s));
  if (act === 'trash') return live(s) ? null : hiDelete(s);
}
function hiMenu(s) {
  const row = (a, t, r = '', off = false) => off ? `<div class="mrow dis"><span class="t">${t}</span>${r ? `<span class="r">${r}</span>` : ''}</div>` : `<button class="mrow" data-mact="hist" data-v="${a}"><span class="t">${t}</span>${r ? `<span class="r">${r}</span>` : ''}</button>`;
  return row('go', live(s) ? 'Show' : 'Continue', '↵') + row('fork', 'Fork', '', !s.msgs.length) + row('wt', 'Open worktree', '', wtOf(s).deleted) + '<hr>'
    + row('copyId', 'Copy session ID') + row('copyResume', 'Copy resume command') + row('reveal', 'Reveal transcript in Finder') + '<hr>'
    + row('trash', 'Move to Trash…', live(s) ? 'open in chasm' : '⌘⌫', live(s));
}
function hiFilterMenu(which) {
  const f = HI.f, opt = (v, t, on) => `<button class="mrow" data-mact="hiFilter" data-v="${which}:${v}"><span class="tic">${on ? mi(MI.check, 12) : ''}</span><span class="t">${esc(t)}</span></button>`;
  if (which === 'harness') return opt('', 'Every agent', !f.harness) + HARN.map(h => opt(h, hname(h), f.harness === h)).join('') + '<hr>' + opt('tools', '+ tools (search tool output)', !!S.histTools);
  if (which === 'place') return opt('', 'Every project', !f.place) + PROJECTS.filter(p => (S.histAllProfiles || p.profile === S.profile) && !p.temp).map(p => opt(p.id, projLabel(p), f.place === p.id)).join('') + '<hr>' + opt('elsewhere', 'Elsewhere', f.place === 'elsewhere');
  if (which === 'when') return Object.entries(HI_WHEN).map(([k, t]) => opt(k, t, f.when === k)).join('');
  return Object.entries(HI_KIND).map(([k, t]) => opt(k, t, f.kind === k)).join('');
}
function hiSetFilter(v) {
  const [which, val] = v.split(':');
  if (which === 'harness' && val === 'tools') { S.histTools = !S.histTools; return renderHistory(); }
  HI.f[which] = which === 'harness' || which === 'place' ? val || null : val; renderHistory();
}
// Move to Trash… lists the session's files; they can be put back from the Trash, where History finds them again
function hiDelete(s) {
  HI.del = s.id;
  $('hdBody').innerHTML = `<h2>Delete this session?</h2><div class="d">${s.title ? esc(s.title) : 'Untitled session'}</div>`
    + `<div class="hdblk"><div class="hdh">${mi(MI.file, 13)}Moves to the Trash</div><div class="mono">${esc(hiPath(s))}</div></div>`
    + '<div class="d faint">You can put the files back from the Trash; History finds them again.</div>'
    + `<div class="mfoot"><button class="btn quiet" data-hdact="no">Cancel<kbd>esc</kbd></button><button class="btn danger" data-hdact="yes">Move to Trash<kbd>↵</kbd></button></div>`;
  $('hddlg').classList.add('on'); $('hddlg').querySelector('[data-hdact=yes]').focus();
}
function hiDeleteDone(yes) {
  const s = SESSIONS.find(x => x.id === HI.del); $('hddlg').classList.remove('on'); HI.del = null;
  if (yes && s) { SESSIONS.splice(SESSIONS.indexOf(s), 1); toast('Moved to the Trash', s.title || 'Untitled session'); renderHistory(); renderList(); }
  $('hiq').focus();
}
$('hiq').addEventListener('input', e => { HI.q = e.target.value; renderHistory(); });
$('histPage').addEventListener('click', e => {
  const r = e.target.closest('[data-hi]'), c = e.target.closest('[data-hichip]'), g = e.target.closest('[data-higroup]'), a = e.target.closest('[data-hiact]'), tc = e.target.closest('[data-hitools]');
  if (tc) { S.open[tc.dataset.hitools] = !S.open[tc.dataset.hitools]; tc.parentElement.classList.toggle('open', S.open[tc.dataset.hitools]); return; }
  if (e.target.closest('[data-hiallprof]')) { S.histAllProfiles = !S.histAllProfiles; return renderHistory(); }
  if (r) { HI.sel = r.dataset.hi; if (e.detail === 2) return hiAct('go', SESSIONS.find(x => x.id === HI.sel)); renderHistory(); }
  if (c) { e.stopPropagation(); openMenu('hiFilter', c.dataset.hichip, null, c.getBoundingClientRect().left, c.getBoundingClientRect().bottom + 4); }
  if (g) { HI.group = g.dataset.higroup; renderHistory(); }
  if (e.target.closest('[data-hiclear]')) { HI.f = { harness: null, place: null, when: 'any', kind: 'any' }; S.histTools = false; renderHistory(); }
  if (a) hiAct(a.dataset.hiact, SESSIONS.find(x => x.id === HI.sel));
  if (e.target.closest('[data-hiclose]')) closeHistory();
});
$('histPage').addEventListener('contextmenu', e => {
  const r = e.target.closest('[data-hi]'); if (!r) return;
  e.preventDefault(); HI.sel = r.dataset.hi; renderHistory(); openMenu('hist', r.dataset.hi, null, e.clientX, e.clientY);
});
$('histPage').addEventListener('keydown', e => {
  if (S.menu || $('hddlg').classList.contains('on')) return;
  const hits = hiHits(), i = hits.findIndex(h => h.s.id === HI.sel), s = SESSIONS.find(x => x.id === HI.sel);
  if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); return closeHistory(); }
  if (e.key === 'Enter') { e.preventDefault(); e.stopPropagation(); return hiAct('go', s); }
  if ((e.key === 'ArrowDown' || e.key === 'ArrowUp') && hits.length) { e.preventDefault(); e.stopPropagation(); HI.sel = hits[Math.max(0, Math.min(hits.length - 1, i + (e.key === 'ArrowDown' ? 1 : -1)))].s.id; return renderHistory(); }
  if (e.key === 'Backspace' && e.metaKey && !HI.q && s) { e.preventDefault(); e.stopPropagation(); return hiAct('trash', s); }
}, true);
$('hddlg').addEventListener('click', e => { const b = e.target.closest('[data-hdact]'); if (b) hiDeleteDone(b.dataset.hdact === 'yes'); else if (e.target === $('hddlg')) hiDeleteDone(false); });
$('hddlg').addEventListener('keydown', e => { if (e.key === 'Escape' || e.key === 'Enter') { e.preventDefault(); e.stopPropagation(); hiDeleteDone(e.key === 'Enter'); } }, true);
