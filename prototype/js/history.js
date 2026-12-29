// ---------- history ----------
// The sidebar's History opens every harness's past sessions over the panes: a unified search + filter toolbar,
// the 400px list grouped by Best match (when searching), Day or Project, and the centered 752px conversation preview.
const HI = { q: '', sel: null, group: 'day', f: { harness: null, place: null, when: 'any', kind: 'any', status: 'any' }, del: null, find: null };
const HI_WHEN = { any: 'Any time', today: 'Today', week: 'Last 7 days', month: 'Last 30 days' };
const HI_KIND = { any: 'Any worktree', branch: 'On a branch', pr: 'Has a PR' };
const HI_STATUS = { any: 'Any status', archived: 'Archived' };
const HI_HARNS = ['claude', 'codex', 'opencode', 'agy', 'pi'];
const hiHname = h => h === 'opencode' ? 'OpenCode' : typeof hname === 'function' ? hname(h) : h;
const hiNative = s => s.native || (s.native = [...s.id.padEnd(8, '0')].map(c => c.charCodeAt(0).toString(16).slice(-1)).join('') + '-4c1e-9a3b-' + s.id.slice(0, 4).padEnd(4, '0') + 'e2d07f51');
const hiResume = s => s.harness === 'claude' ? `claude --resume ${hiNative(s)}` : s.harness === 'pi' ? `pi --session ${hiNative(s)}` : s.harness === 'opencode' ? `opencode --session ${hiNative(s)}` : `agy resume ${hiNative(s)}`;
const hiPath = s => s.harness === 'claude' ? `~/.claude/projects/${projOf(wtOf(s)).name}/${hiNative(s)}.jsonl` : s.harness === 'pi' ? `~/.pi/agent/sessions/${hiNative(s)}.jsonl` : `~/.gemini/antigravity/conversations/${hiNative(s)}.pb`;

function hiDay(ago) {
  const at = new Date(Date.now() - ago * 60e3), today = new Date(); today.setHours(0, 0, 0, 0);
  const back = Math.floor((today - new Date(at.getFullYear(), at.getMonth(), at.getDate())) / 864e5);
  if (back <= 0) return 'Today'; if (back === 1) return 'Yesterday';
  if (back < 7) return at.toLocaleDateString('en-US', { weekday: 'long' });
  return at.toLocaleDateString('en-US', at.getFullYear() === today.getFullYear() ? { month: 'long', day: 'numeric' } : { month: 'long', day: 'numeric', year: 'numeric' });
}

function hiHits() {
  const rawQ = HI.q.trim().toLowerCase(), words = rawQ ? rawQ.split(/\s+/).filter(Boolean) : [];
  const f = HI.f, lim = { any: Infinity, today: 1440, week: 7 * 1440, month: 30 * 1440 }[f.when];
  const out = [];
  for (const s of SESSIONS.filter(s => !s.draft && (S.histAllProfiles || profOf(s) === S.profile)).sort((a, b) => a.ago - b.ago)) {
    const w = wtOf(s), p = projOf(w);
    if (f.harness && s.harness !== f.harness) continue;
    if (f.status === 'archived' && !s.archived) continue;
    if (f.place === 'elsewhere') {
      if (!w.deleted && !p.temp && p.profile === S.profile) continue;
    } else if (f.place && w.project !== f.place) continue;
    if (s.ago >= lim) continue;
    if (f.kind === 'branch' && w.main) continue;
    if (f.kind === 'pr' && !w.pr) continue;

    if (!words.length) {
      out.push({ s, snip: null, missing: [], score: 0 });
      continue;
    }
    const hayTitle = (s.title + ' ' + p.name + ' ' + w.name).toLowerCase();
    const msgTexts = s.msgs.map(m => ({ user: m.user !== undefined, text: m.user || m.md || (S.histTools && m.tool ? `${m.tool} ${m.arg || ''} ${m.out || ''}` : '') })).filter(x => x.text);
    const fullHay = hayTitle + ' ' + msgTexts.map(x => x.text.toLowerCase()).join(' ');
    const matched = words.filter(wd => fullHay.includes(wd));
    if (!matched.length) continue;
    const missing = words.filter(wd => !fullHay.includes(wd));
    let snip = null;
    for (const m of msgTexts) {
      const low = m.text.toLowerCase();
      const wd = matched.find(x => low.includes(x));
      if (!wd) continue;
      const i = low.indexOf(wd);
      const a = Math.max(0, i - 24);
      snip = { user: m.user, text: (a ? '…' : '') + m.text.slice(a, i + 80).replace(/\s+/g, ' ') };
      break;
    }
    const titleScore = matched.filter(wd => hayTitle.includes(wd)).length * 10;
    const score = matched.length * 20 + titleScore - missing.length * 15 - Math.min(10, s.ago / 1440);
    out.push({ s, snip, missing, score });
  }
  if (rawQ && HI.group === 'best') out.sort((a, b) => b.score - a.score || a.s.ago - b.s.ago);
  return out;
}

function hiGroups(hits) {
  if (HI.q.trim() && HI.group === 'best') return [['', hits]];
  const gs = [];
  if (HI.group === 'day' || (HI.group === 'best' && !HI.q.trim())) {
    for (const h of hits) { const l = hiDay(h.s.ago); if (gs.length && gs[gs.length - 1][0] === l) gs[gs.length - 1][1].push(h); else gs.push([l, [h]]); }
  } else {
    const at = {};
    for (const h of hits) { const p = projOf(wtOf(h.s)); if (!(p.id in at)) { at[p.id] = gs.length; gs.push([p.name, []]); } gs[at[p.id]][1].push(h); }
    gs.forEach(g => g[0] += ` · ${g[1].length}`);
  }
  return gs;
}

function openHistory() {
  if (typeof setHide === 'function') setHide();
  if (typeof closeAutomationPage === 'function') closeAutomationPage(true);
  if (typeof diagHide === 'function') diagHide();
  S.hist = true; HI.q = ''; HI.sel = null; HI.find = null;
  if (HI.group === 'best') HI.group = 'day';
  renderHistory(); $('histPage').classList.add('on'); $('hiq').value = ''; $('hiq').focus(); renderList();
}
function hiHide() { S.hist = false; HI.find = null; $('histPage').classList.remove('on'); if (typeof setHide === 'function') setHide(); }
function closeHistory() { S.hist = false; HI.find = null; $('histPage').classList.remove('on'); renderList(); $('input').focus(); }
function hiChip(which, label, on) { return `<button class="hichip ${on ? 'on' : ''}" data-hichip="${which}">${esc(label)}${mi(MI.down, 10)}</button>`; }

function hiCallsSentence(items) {
  if (items.length === 1) return null;
  let reads = 0, edits = 0, cmds = 0, other = 0;
  for (const t of items) {
    const n = (t.tool || '').toLowerCase();
    if (/read|glob|grep|search|list/.test(n)) reads++;
    else if (/edit|write|patch/.test(n)) edits++;
    else if (/bash|run|exec|shell/.test(n)) cmds++;
    else other++;
  }
  const parts = [];
  if (reads) parts.push(`read ${reads} ${reads === 1 ? 'file' : 'files'}`);
  if (edits) parts.push(`edited ${edits} ${edits === 1 ? 'file' : 'files'}`);
  if (cmds) parts.push(`ran ${cmds} ${cmds === 1 ? 'command' : 'commands'}`);
  if (other) parts.push(`${other} ${other === 1 ? 'tool call' : 'tool calls'}`);
  const s = parts.join(', ');
  return s ? s[0].toUpperCase() + s.slice(1) : `${items.length} tool calls`;
}

function renderHistory() {
  if (!S.hist) return;
  const searching = !!HI.q.trim();
  if (!searching && HI.group === 'best') HI.group = 'day';
  const hits = hiHits(), f = HI.f, q = HI.q.trim().toLowerCase();
  const nf = (f.harness ? 1 : 0) + (f.place ? 1 : 0) + (f.when !== 'any' ? 1 : 0) + (f.kind !== 'any' ? 1 : 0) + (f.status !== 'any' ? 1 : 0) + (S.histTools ? 1 : 0);
  if (!hits.some(h => h.s.id === HI.sel)) HI.sel = hits[0] ? hits[0].s.id : null;
  const placeLabel = f.place === 'elsewhere' ? 'Elsewhere' : f.place ? projLabel(PROJECTS.find(p => p.id === f.place)) : 'Every project';
  const agentLabel = (f.harness ? hiHname(f.harness) : 'Every agent') + (S.histTools ? ' + tools' : '');
  const allProfBtn = multi() ? `<button class="hichip ${S.histAllProfiles ? 'on' : ''}" data-hiallprof="1">All profiles</button>` : '';
  const groupBtns = (searching ? `<button class="${HI.group === 'best' ? 'on' : ''}" data-higroup="best">Best match</button>` : '')
    + `<button class="${HI.group === 'day' ? 'on' : ''}" data-higroup="day">Day</button>`
    + `<button class="${HI.group === 'project' ? 'on' : ''}" data-higroup="project">Project</button>`;
  $('hiChips').innerHTML = hiChip('harness', agentLabel, !!f.harness || !!S.histTools)
    + hiChip('when', HI_WHEN[f.when], f.when !== 'any')
    + hiChip('place', placeLabel, !!f.place)
    + hiChip('kind', HI_KIND[f.kind], f.kind !== 'any')
    + hiChip('status', HI_STATUS[f.status], f.status !== 'any')
    + allProfBtn
    + (nf ? '<button class="hiclear" data-hiclear="1">Clear</button>' : '')
    + '<span class="sp"></span>'
    + (searching ? '' : '<span class="higl">Group by</span>')
    + `<div class="seg">${groupBtns}</div>`;

  $('hiList').innerHTML = !hits.length
    ? `<div class="hinote">${q || nf ? 'No session matches.' : 'No past sessions found.'}</div>`
    : hiGroups(hits).map(([l, hs]) => (l ? `<div class="hisec">${esc(l)}</div>` : '') + hs.map(({ s, snip, missing }) => {
      const profTag = S.histAllProfiles && profOf(s) !== S.profile ? `<span>·</span><span>${esc(PROFILES[profOf(s)].label)}</span>` : '';
      const missTag = missing && missing.length ? `<span>·</span><span class="himiss">no ${esc(missing.join(' '))}</span>` : '';
      return `<div class="hirow ${s.id === HI.sel ? 'on' : ''}" data-hi="${s.id}"><span class="ic">${hbHtml(s.harness)}</span><span class="b"><span class="t">${s.title ? ssMark(s.title, q) : '<span class="faint">Untitled session</span>'}</span>`
        + `<span class="m">${sessionPlaceHtml(s)}${live(s) ? `<span>·</span><span class="liveind"><i></i>Live</span>` : ''}${profTag}${missTag}</span>`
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

function hiHighlightFind(html, fq) {
  if (!fq) return html;
  const re = new RegExp('(' + fq.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + ')', 'gi');
  return html.replace(/(<[^>]+>)|([^<]+)/g, (m, tag, txt) => tag || txt.replace(re, '<mark class="hifm">$1</mark>'));
}

function renderHiPreview() {
  const s = SESSIONS.find(x => x.id === HI.sel), el = $('hiPrev');
  if (!s) { el.innerHTML = '<div class="hinote mid">Select a session to read it</div>'; return; }
  const w = wtOf(s);
  const prompts = s.msgs.filter(m => m.user !== undefined && !m.held).length;
  const replies = s.msgs.filter(m => m.md).length;
  const toolCount = s.msgs.filter(m => m.tool).length;
  const statParts = [];
  if (prompts > 0) statParts.push(`<b>${prompts}</b> ${prompts === 1 ? 'prompt' : 'prompts'}`);
  if (replies > 0) statParts.push(`<b>${replies}</b> ${replies === 1 ? 'reply' : 'replies'}`);
  if (toolCount > 0) statParts.push(`<b>${toolCount}</b> ${toolCount === 1 ? 'tool call' : 'tool calls'}`);
  const stats = statParts.join(' · ');

  const blocks = hiPreviewBlocks(s.msgs);
  const actions = w.deleted
    ? `<div class="hipmissing"><span class="hipm-txt">Working directory unavailable.</span><button class="hichip" data-hiact="findSnapshots">Find snapshots in…${mi(MI.down, 10)}</button>${s.harness === 'codex' ? `<button class="hichip" data-hiact="continueIn">Continue in…${mi(MI.down, 10)}</button>` : ''}</div>`
    : `<div class="hipa"><button class="btn pri" data-hiact="go">${live(s) ? 'Show' : 'Continue'}<kbd>↵</kbd></button><button class="btn" data-hiact="fork" ${s.msgs.length ? '' : 'disabled'}>Fork</button><button class="btn" data-hiact="wt">Open worktree</button></div>`;

  const fq = HI.find ? HI.find.q.trim() : '';
  const body = !blocks.length ? '<div class="hinote">Nothing indexed in this session.</div>' : '<div class="hinote">Start of the session</div>' + blocks.map((b, i) => {
    if (b.kind === 'md') return `<div class="hima">${hiHighlightFind(md(b.text), fq)}</div>`;
    if (b.kind === 'user') return `<div class="himu">${hiHighlightFind(esc(b.text), fq)}</div>`;
    if (b.items.length === 1) {
      const t = b.items[0];
      return `<div class="hitool1"><span class="tn">${esc(t.tool)}</span>${t.arg ? `<span class="ta mono">${esc(t.arg)}</span>` : ''}${t.res ? `<span class="tr">${esc(t.res)}</span>` : ''}</div>`;
    }
    const key = 'hitools:' + s.id + ':' + i, open = !!S.open[key];
    const rows = b.items.map(t => `<div class="hitools-r"><span class="tn">${esc(t.tool)}</span>${t.arg ? ' ' + esc(t.arg) : ''}${t.res ? ' · ' + esc(t.res) : ''}</div>`).join('');
    return `<div class="hitools ${open ? 'open' : ''}"><button class="hitools-h" data-hitools="${key}"><span class="chev">${mi(MI.chev || '<path d="M6 4l4 4-4 4"/>', 10)}</span><span>${esc(hiCallsSentence(b.items))}</span></button><div class="hitools-b">${rows}</div></div>`;
  }).join('');

  const findBar = HI.find ? `<div class="hifind"><svg class="mi" viewBox="0 0 16 16" width="12" height="12" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round"><circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5 14 14"/></svg><input id="hiFindQ" placeholder="Find in preview" value="${esc(HI.find.q)}" autocomplete="off" spellcheck="false"><span class="hifind-c" id="hiFindC"></span><button class="btn quiet" data-hifind="close">esc</button></div>` : '';

  el.innerHTML = `<div class="hiph"><div class="hipcol"><div class="hipt">${s.title ? esc(s.title) : 'Untitled session'}</div>`
    + `<div class="hipm">${hbHtml(s.harness)}<span>${hiHname(s.harness)}</span><span>·</span>${sessionPlaceHtml(s)}<span>·</span><span>${fmtAgo(s.ago)}</span>${live(s) ? `<span>·</span><span class="liveind"><i></i>Live</span>` : ''}</div>`
    + (stats ? `<div class="hipstats">${stats}</div>` : '')
    + actions + `</div></div>`
    + findBar
    + `<div class="hipc"><div class="hipcol">${body}</div></div>`
    + `<div class="hifoot"><div class="hipcol">Tool output isn't shown in the preview.</div></div>`;

  if (HI.find) {
    const matches = el.querySelectorAll('mark.hifm');
    const cEl = $('hiFindC');
    if (cEl) cEl.textContent = fq ? `${matches.length} ${matches.length === 1 ? 'match' : 'matches'}` : '';
    const inp = $('hiFindQ');
    if (inp) {
      inp.focus();
      inp.setSelectionRange(inp.value.length, inp.value.length);
      inp.oninput = () => { HI.find.q = inp.value; renderHiPreview(); };
      inp.onkeydown = e => {
        if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); HI.find = null; renderHiPreview(); $('hiq').focus(); }
      };
    }
  }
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
  if (which === 'harness') return opt('', 'Every agent', !f.harness) + HI_HARNS.map(h => opt(h, hiHname(h), f.harness === h)).join('') + '<hr>' + opt('tools', '+ tools (search tool output)', !!S.histTools);
  if (which === 'place') return opt('', 'Every project', !f.place) + PROJECTS.filter(p => (S.histAllProfiles || p.profile === S.profile) && !p.temp).map(p => opt(p.id, projLabel(p), f.place === p.id)).join('') + '<hr>' + opt('elsewhere', 'Elsewhere', f.place === 'elsewhere');
  if (which === 'when') return Object.entries(HI_WHEN).map(([k, t]) => opt(k, t, f.when === k)).join('');
  if (which === 'status') return Object.entries(HI_STATUS).map(([k, t]) => opt(k, t, f.status === k)).join('');
  return Object.entries(HI_KIND).map(([k, t]) => opt(k, t, f.kind === k)).join('');
}
function hiSetFilter(v) {
  const [which, val] = v.split(':');
  if (which === 'harness' && val === 'tools') { S.histTools = !S.histTools; return renderHistory(); }
  HI.f[which] = which === 'harness' || which === 'place' ? val || null : val; renderHistory();
}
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
$('hiq').addEventListener('input', e => {
  const had = !!HI.q.trim();
  HI.q = e.target.value;
  if (!had && HI.q.trim()) HI.group = 'best';
  else if (had && !HI.q.trim() && HI.group === 'best') HI.group = 'day';
  renderHistory();
});
$('histPage').addEventListener('click', e => {
  if (e.target.closest('[data-hifind="close"]')) { HI.find = null; return renderHiPreview(); }
  const r = e.target.closest('[data-hi]'), c = e.target.closest('[data-hichip]'), g = e.target.closest('[data-higroup]'), a = e.target.closest('[data-hiact]'), tc = e.target.closest('[data-hitools]');
  if (tc) { S.open[tc.dataset.hitools] = !S.open[tc.dataset.hitools]; tc.parentElement.classList.toggle('open', S.open[tc.dataset.hitools]); return; }
  if (e.target.closest('[data-hiallprof]')) { S.histAllProfiles = !S.histAllProfiles; return renderHistory(); }
  if (r) { HI.sel = r.dataset.hi; if (e.detail === 2) return hiAct('go', SESSIONS.find(x => x.id === HI.sel)); renderHistory(); }
  if (c) { e.stopPropagation(); openMenu('hiFilter', c.dataset.hichip, null, c.getBoundingClientRect().left, c.getBoundingClientRect().bottom + 4); }
  if (g) { HI.group = g.dataset.higroup; renderHistory(); }
  if (e.target.closest('[data-hiclear]')) { HI.f = { harness: null, place: null, when: 'any', kind: 'any', status: 'any' }; S.histTools = false; renderHistory(); }
  if (a) hiAct(a.dataset.hiact, SESSIONS.find(x => x.id === HI.sel));
  if (e.target.closest('[data-hiclose]')) closeHistory();
});
$('histPage').addEventListener('contextmenu', e => {
  const r = e.target.closest('[data-hi]'); if (!r) return;
  e.preventDefault(); HI.sel = r.dataset.hi; renderHistory(); openMenu('hist', r.dataset.hi, null, e.clientX, e.clientY);
});
$('histPage').addEventListener('keydown', e => {
  if (S.menu || $('hddlg').classList.contains('on')) return;
  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'f') {
    e.preventDefault(); e.stopPropagation();
    HI.find = HI.find || { q: '' };
    renderHiPreview();
    return;
  }
  const hits = hiHits(), i = hits.findIndex(h => h.s.id === HI.sel), s = SESSIONS.find(x => x.id === HI.sel);
  if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); if (HI.find) { HI.find = null; return renderHiPreview(); } return closeHistory(); }
  if (e.key === 'Enter' && document.activeElement?.id !== 'hiFindQ') { e.preventDefault(); e.stopPropagation(); return hiAct('go', s); }
  if ((e.key === 'ArrowDown' || e.key === 'ArrowUp') && hits.length && document.activeElement?.id !== 'hiFindQ') { e.preventDefault(); e.stopPropagation(); HI.sel = hits[Math.max(0, Math.min(hits.length - 1, i + (e.key === 'ArrowDown' ? 1 : -1)))].s.id; return renderHistory(); }
  if (e.key === 'Backspace' && e.metaKey && !HI.q && s) { e.preventDefault(); e.stopPropagation(); return hiAct('trash', s); }
}, true);
$('hddlg').addEventListener('click', e => { const b = e.target.closest('[data-hdact]'); if (b) hiDeleteDone(b.dataset.hdact === 'yes'); else if (e.target === $('hddlg')) hiDeleteDone(false); });
$('hddlg').addEventListener('keydown', e => { if (e.key === 'Escape' || e.key === 'Enter') { e.preventDefault(); e.stopPropagation(); hiDeleteDone(e.key === 'Enter'); } }, true);
