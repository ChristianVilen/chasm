// ---------- composer autocomplete: slash commands and @file mentions ----------
// Commands reported by the harness, alongside chasm's own commands.
const CMD_BUILTIN = {
  codex: [['clear', '', 'Start a new conversation'], ['new', '', 'Start a new conversation'], ['compact', '', 'Compact the conversation'], ['goal', '<objective> | pause | resume | clear', 'Set or change the agent’s goal']],
  claude: [['add-dir', '<path>', 'Give the agent access to another directory'], ['agents', '', 'Manage subagents'], ['clear', '', 'Start over with an empty context'],
    ['compact', '[instructions]', 'Summarise the conversation to free context'], ['config', '', 'Open settings'], ['context', '', 'Show what fills the context window'],
    ['cost', '', 'Tokens and cost of this session'], ['doctor', '', 'Check the installation'], ['export', '[file]', 'Save the conversation as text'],
    ['help', '', 'Commands and shortcuts'], ['hooks', '', 'Manage hooks'], ['init', '', 'Write a CLAUDE.md for this project'], ['mcp', '', 'Manage MCP servers'],
    ['memory', '', 'Edit the CLAUDE.md memory files'], ['model', '[name]', 'Choose the model for the next turns'], ['permissions', '', 'Allow and deny rules for tools'],
    ['pr-comments', '[pr]', 'Fetch the comments on a pull request'], ['review', '[pr]', 'Review a pull request'], ['rewind', '', 'Go back to an earlier message'],
    ['security-review', '', 'Review the pending changes for security issues'], ['status', '', 'Version, model, account and connectivity'],
    ['todos', '', 'Show the current task list'], ['usage', '', 'Plan usage and limits']],
  pi: [['compact', '[instructions]', 'Summarise the conversation to free context']],
  agy: [],
};
const CMD_CUSTOM = {
  codex: [['skill', 'review-panel', '', 'Several models review the current diff', 'review-panel'], ['skill', 'git-surgeon', '', 'Stage, split and squash hunks without a TTY', 'git-surgeon']],
  claude: [['project', 'release', '<version>', 'Bump the version, write the changelog and tag', 'release.md'], ['project', 'migrate-check', '', 'Dry-run pending migrations against a staging snapshot', 'migrate-check.md'],
    ['project', 'fix-ci', '[pr]', 'Read the failing checks and fix what they point at', 'fix-ci.md'], ['user', 'commit', '', 'Commit the staged work with a message in house style', 'commit.md'],
    ['user', 'standup', '', 'Summarise yesterday’s commits and open PRs', 'standup.md'], ['user', 'explain', '<symbol>', 'Explain a function and everything that calls it', 'explain.md'],
    ['skill', 'review-panel', '', 'Several models review the current diff', 'review-panel'], ['skill', 'git-surgeon', '', 'Stage, split and squash hunks without a TTY', 'git-surgeon'],
    ['skill', 'humanizer', '', 'Rewrite text so it reads like you wrote it', 'humanizer'], ['skill', 'docs-writing', '', 'Write or rewrite reader-facing docs', 'docs-writing']],
  pi: [['user', 'commit', '', 'Commit the staged work with a message in house style', 'commit.md'], ['user', 'standup', '', 'Summarise yesterday’s commits and open PRs', 'standup.md'],
    ['skill', 'skill:git-surgeon', '', 'Stage, split and squash hunks without a TTY', 'git-surgeon'], ['skill', 'skill:humanizer', '', 'Rewrite text so it reads like you wrote it', 'humanizer']],
  agy: [],
};
const ACGROUP = { project: 'Project', user: 'User', skill: 'Skills', 'built-in': 'Built-in', chasm: 'Built-in' };
function cmdsFor(s) {
  const env = PROFILES[S.profile].env, home = env[HDIR[s.harness]], dot = s.harness === 'pi' ? '.pi' : '.claude';
  const where = { project: `${dot}/commands/`, user: `${home}/${s.harness === 'pi' ? 'prompts' : 'commands'}/`, skill: `${home}/skills/` };
  const custom = CMD_CUSTOM[s.harness].map(([src, n, a, d, f]) => ({ src, n, a, d, f: where[src] + f + (src === 'skill' ? '/SKILL.md' : '') }));
  const own = [
    { src: 'chasm', n: 'merge', a: '[--keep]', d: 'Commit any changes and merge this worktree into its base' },
    { src: 'chasm', n: 'rebase', a: '[target]', d: 'Rebase this worktree onto its base or another branch' },
  ];
  if (s.harness !== 'agy' && !s.sideChat) for (const n of ['side', 'btw']) own.push({ src: 'chasm', n, a: '<question>', d: 'Ask a side question without interrupting this chat' });
  const built = [...own, ...CMD_BUILTIN[s.harness].map(([n, a, d]) => ({ src: 'built-in', n, a, d }))].sort((x, y) => x.n.localeCompare(y.n));
  return [...custom, ...built];
}
// Files changed in a worktree, newest first; the main checkout is clean. [path, git status, minutes ago]
const PCHANGED = {
  billing: [['crates/billing/src/invoice/allocate.rs', 'M', 3], ['crates/billing/tests/invoice_split.rs', 'A', 9], ['crates/billing/src/invoice/split.rs', 'M', 14], ['migrations/20260914_invoice_lines.sql', 'A', 52], ['crates/billing/src/invoice/totals.rs', 'M', 95]],
  rust: [['src/state.rs', 'M', 6], ['src/cli.rs', 'M', 21], ['tests/cli.rs', 'M', 40]],
  node: [['src/usage/UsagePage.tsx', 'M', 4], ['src/charts/stack.ts', 'A', 11], ['src/charts/stack.test.ts', 'A', 11], ['src/usage/format.ts', 'M', 70]],
  tf: [['modules/db/main.tf', 'M', 18], ['environments/staging/main.tf', 'M', 33]],
};
// a worktree's files and every directory above them; directories end in "/"
const ACE = {};
function acEntries(w) {
  if (ACE[w.id]) return ACE[w.id];
  const files = pickFiles(w), dirs = new Set(), p = projOf(w);
  files.forEach(f => f.split('/').slice(0, -1).forEach((_, k, a) => dirs.add(a.slice(0, k + 1).join('/') + '/')));
  const ch = w.main ? [] : PCHANGED[p.id] || PCHANGED[TKIND[p.id] || 'rust'] || [], chm = new Map(ch.map(([f, st, ago]) => [f, { st, ago }]));
  const all = [...[...dirs].map(p => ({ p, dir: true })), ...files.map(p => ({ p, ch: chm.get(p) }))];
  return ACE[w.id] = { all, known: new Set(all.map(e => e.p)), changed: ch.map(([f]) => all.find(e => e.p === f)).filter(Boolean) };
}
// what the text before the caret asks for: "/name" as the first word, or "@path" after a space
function acScan() {
  const s = current(), ta = $('input'), prev = S.ac;
  let a = null;
  if (s && !ta.disabled && document.activeElement === ta && ta.selectionStart === ta.selectionEnd) {
    const v = ta.value, c = ta.selectionStart, before = v.slice(0, c), end = c + /^\S*/.exec(v.slice(c))[0].length;
    let m;
    if ((m = /^\/([^\s/]*)$/.exec(before))) a = { kind: 'slash', start: 0, end, q: m[1] };
    else if ((m = /(?:^|\s)@([^\s@]*)$/.exec(before))) a = { kind: 'at', start: c - m[1].length - 1, end, q: m[1] };
    // a finished mention is a token, not a query; a directory still lists what is in it
    if (a && a.kind === 'at' && /[^/]$/.test(a.q) && acEntries(wtOf(s)).known.has(a.q)) a = null;
  }
  const key = a && `${s.id}:${a.kind}:${a.start}`;
  // Esc closes the menu for this trigger only; a new "/" or "@" opens it again
  if (S.acOff !== key) S.acOff = null; else a = null;
  if (a) { a.key = key; a.i = prev && prev.key === key && prev.q === a.q ? prev.i : 0; a.hits = acHits(s, a); }
  S.ac = a; paintTokens(); renderAc();
}
const acMark = (t, at, off = 0) => [...t].map((c, k) => at.includes(k + off) ? `<b>${esc(c)}</b>` : esc(c)).join('');
function acHits(s, a) {
  if (a.kind === 'slash') {
    const all = cmdsFor(s);
    if (!a.q) return all.map(c => ({ ...c, at: [] }));
    return all.map((c, n) => { const m = pickMatch(c.n, a.q); return m && { ...c, at: m.at, score: m.score + (m.at[0] ? 1 : 0), n0: n }; }).filter(Boolean).sort((x, y) => x.score - y.score || x.n0 - y.n0);
  }
  const E = acEntries(wtOf(s)), q = a.q;
  // "dir/" lists that directory, folders first, like completing a path in a shell
  if (!q || (q.endsWith('/') && E.known.has(q))) {
    const kids = E.all.filter(e => e.p !== q && e.p.startsWith(q) && !e.p.slice(q.length).replace(/\/$/, '').includes('/'))
      .sort((x, y) => !!y.dir - !!x.dir || x.p.localeCompare(y.p)).map(e => ({ ...e, at: [], sec: q ? q : 'Worktree' }));
    return q ? kids : [...E.changed.map(e => ({ ...e, at: [], sec: 'Changed in this worktree' })), ...kids];
  }
  // fuzzy over the whole path; a match inside the file name beats one spread over directories, then changed files win
  return E.all.map((e, n) => {
    const m = pickMatch(e.p, q); if (!m) return null;
    const base = e.p.replace(/\/$/, '').lastIndexOf('/') + 1;
    return { ...e, at: m.at, score: m.score + (m.at[0] >= base ? 0 : 60) - (e.ch ? .5 : 0), n0: n };
  }).filter(Boolean).sort((x, y) => x.score - y.score || x.p.length - y.p.length || x.n0 - y.n0).slice(0, 60);
}
function renderAc() {
  const el = $('acm'), a = S.ac, s = current();
  if (!a || !s) { el.className = 'acm'; el.innerHTML = ''; return; }
  const hits = a.hits, keep = a.kind === S.acKind ? el.querySelector('.acl')?.scrollTop || 0 : 0, w = wtOf(s);
  S.acKind = a.kind;
  let rows = '', sec = null;
  if (a.kind === 'slash') {
    hits.forEach((c, j) => {
      const g = a.q ? null : ACGROUP[c.src];
      if (g !== sec && g) rows += `<div class="mh">${g}${c.f && c.src !== 'skill' ? `<code>${esc(c.f.replace(/[^/]+$/, ''))}</code>` : ''}</div>`; sec = g;
      rows += `<div class="acr ${j === a.i ? 'on' : ''}" data-acr="${j}"><span class="cn">/${acMark(c.n, c.at)}${c.a ? `<i>${esc(c.a)}</i>` : ''}</span><span class="cd">${esc(c.d)}</span><span class="tg t-${c.src}">${c.src}</span></div>`;
    });
  } else {
    hits.forEach((e, j) => {
      if (e.sec && e.sec !== sec) rows += `<div class="mh">${e.sec.endsWith('/') ? `<code>${esc(e.sec)}</code>` : e.sec}</div>`; sec = e.sec;
      const base = e.p.replace(/\/$/, '').lastIndexOf('/') + 1;
      rows += `<div class="acr ${e.dir ? 'dir' : ''} ${j === a.i ? 'on' : ''}" data-acr="${j}"><span class="fi">${mi(e.dir ? MI.folder : MI.file, 13)}</span>`
        + `<span class="apath"><span class="fd">${acMark(e.p.slice(0, base), e.at)}</span><span class="fb">${acMark(e.p.slice(base), e.at, base)}</span></span>`
        + (e.ch ? `<span class="gs ${e.ch.st}" title="${{ M: 'Modified', A: 'Added', D: 'Deleted' }[e.ch.st]}">${e.ch.st}</span><span class="ago">${fmtAgo(e.ch.ago)}</span>` : '')
        + (e.dir ? `<span class="dch">${mi(MI.chev, 11)}</span>` : '') + '</div>';
    });
  }
  const cur = hits[a.i], H = hname(s.harness);
  const empty = a.kind === 'slash'
    ? (CMD_BUILTIN[s.harness].length ? `<b>No command matches <code>/${esc(a.q)}</code></b><span>↵ sends it to ${H} as typed</span>` : `<b>${H} has no commands chasm can list</b><span>Type one in full; ↵ sends it as typed</span>`)
    : `<b>No file matches <code>@${esc(a.q)}</code> in ${esc(w.name)}</b><span>esc keeps it as plain text</span>`;
  const src = !cur ? '' : a.kind === 'slash' ? (cur.f ? `<code>${esc(cur.f)}</code>` : cur.src === 'chasm' ? 'Built into chasm' : `Built into ${H}`)
    : cur.dir ? `<code>${esc(cur.p)}</code> · ⇥ opens it, ↵ mentions the folder` : `<code>${esc(pathOf(w))}/</code>`;
  const keys = hits.length ? `<span class="kh"><kbd>↑</kbd><kbd>↓</kbd></span><span class="kh"><kbd>↵</kbd>${a.kind !== 'slash' ? 'mention' : cur.n !== a.q ? 'insert' : cur.n === 'compact' && s.harness === 'codex' ? 'compact' : 'send'}</span><span class="kh"><kbd>esc</kbd></span>` : '<span class="kh"><kbd>esc</kbd>close</span>';
  el.className = `acm on ${a.kind}`;
  el.innerHTML = `<div class="acl">${hits.length ? rows : `<div class="acempty">${empty}</div>`}</div><div class="acf"><span class="src">${src}</span>${keys}</div>`;
  // the file menu starts under its "@", kept inside the composer
  if (a.kind === 'at') { const x = $('chl').querySelector('.acx'), max = $('cbox').clientWidth - el.offsetWidth; el.style.left = Math.max(0, Math.min(max, (x ? x.offsetLeft : 0) - 30)) + 'px'; }
  else el.style.left = '';
  const l = el.querySelector('.acl'), r = l.querySelector('.acr.on'); l.scrollTop = keep;
  if (r) { const h = r.previousElementSibling?.classList.contains('mh') ? r.previousElementSibling : r; if (h.offsetTop < l.scrollTop) l.scrollTop = h.offsetTop - 4; else if (r.offsetTop + r.offsetHeight > l.scrollTop + l.clientHeight) l.scrollTop = r.offsetTop + r.offsetHeight - l.clientHeight + 4; }
}
// Enter and Tab put the choice in place of the query. Tab on a folder completes into it and keeps the menu open.
function acAccept(tab) {
  const a = S.ac, h = a && a.hits[a.i]; if (!h) return;
  const ta = $('input'), v = ta.value, open = tab && h.dir;
  const ins = a.kind === 'slash' ? '/' + h.n : '@' + h.p, after = v.slice(a.end), gap = open ? '' : after.startsWith(' ') ? '' : ' ';
  ta.value = v.slice(0, a.start) + ins + gap + after;
  const c = a.start + ins.length + (open ? 0 : 1); ta.setSelectionRange(c, c);
  ta.dispatchEvent(new Event('input'));
}
// The textarea keeps plain text; the backdrop paints a pill behind each "@path" that exists in the worktree and
// behind a known command, and marks where an open file menu's "@" is.
function paintTokens() {
  const s = current(), ta = $('input'), v = ta.value, el = $('chl');
  if (!s) { el.innerHTML = ''; return; }
  const E = acEntries(wtOf(s)), cmds = new Set(cmdsFor(s).map(c => c.n)), at = S.ac && S.ac.kind === 'at' ? S.ac.start : -1;
  const re = /(^|\s)(@[^\s@]+)|^(\/[^\s/]+)/g; let out = '', i = 0, m;
  const put = (t, from) => { if (at >= from && at < from + t.length) return esc(t.slice(0, at - from)) + '<span class="acx"></span>' + esc(t.slice(at - from)); return esc(t); };
  while ((m = re.exec(v))) {
    const tok = m[2] || m[3], from = m.index + (m[1] || '').length, ok = m[2] ? E.known.has(tok.slice(1)) : cmds.has(tok.slice(1));
    out += put(v.slice(i, from), i); out += ok ? `<span class="tok ${m[3] ? 'cmd' : ''}">${put(tok, from)}</span>` : put(tok, from); i = from + tok.length;
  }
  out += put(v.slice(i), i);
  el.innerHTML = out + '​'; el.scrollTop = ta.scrollTop;
}
// In the transcript a mention shows as the file it names and a known command keeps its colour.
function userText(s, t) {
  const E = acEntries(wtOf(s)), cmds = new Set(cmdsFor(s).map(c => c.n));
  return esc(t).replace(/(^|\s)@([\w.\/-]+)/g, (all, sp, p) => {
    if (!E.known.has(p)) return all;
    const base = p.replace(/\/$/, '').lastIndexOf('/') + 1;
    return `${sp}<span class="umen" title="${esc(p)}, sent to the agent as @${esc(p)}">${mi(p.endsWith('/') ? MI.folder : MI.file, 11)}${esc(p.slice(0, base))}<b>${esc(p.slice(base))}</b></span>`;
  }).replace(/^\/([\w:-]+)/, (all, n) => cmds.has(n) ? `<span class="ucmd">${all}</span>` : all).replace(/(?:^&gt;(?: .*)?(?:\n|$))+\n?/gm, q => `<span class="uq">${q.replace(/\n+$/, '').split('\n').map(l => l.replace(/^&gt; ?/, '')).join('\n')}</span>`);
}
$('input').addEventListener('keydown', e => {
  const ta = e.target, c = ta.selectionStart;
  // a mention behaves like a chip: Backspace at its end removes all of it
  if (e.key === 'Backspace' && c === ta.selectionEnd && !e.altKey && !e.metaKey && current()) {
    const m = /(?:^|\s)@([^\s@]+)$/.exec(ta.value.slice(0, c));
    if (m && acEntries(wtOf(current())).known.has(m[1])) { e.preventDefault(); e.stopImmediatePropagation(); const from = c - m[1].length - 1; ta.setRangeText('', from, c, 'end'); return ta.dispatchEvent(new Event('input')); }
  }
  const a = S.ac; if (!a || e.isComposing) return;
  const stop = () => { e.preventDefault(); e.stopImmediatePropagation(); }, n = a.hits.length, k = e.key;
  if (k === 'Escape') { stop(); S.acOff = a.key; S.ac = null; paintTokens(); return renderAc(); }
  if (!n) return;
  const step = (k === 'ArrowDown' || (e.ctrlKey && k === 'n')) ? 1 : (k === 'ArrowUp' || (e.ctrlKey && k === 'p')) ? -1 : 0;
  if (step && !e.altKey && !e.metaKey) { stop(); a.i = (a.i + step + n) % n; return renderAc(); }
  if (k === 'Enter' && a.kind === 'slash' && a.hits[a.i].n === a.q) return;
  if ((k === 'Enter' && !e.shiftKey && !e.altKey && !e.metaKey && !e.ctrlKey) || (k === 'Tab' && !e.shiftKey)) { stop(); acAccept(k === 'Tab'); }
});
$('input').addEventListener('input', acScan);
$('input').addEventListener('click', acScan);
$('input').addEventListener('keyup', e => { if (['ArrowLeft', 'ArrowRight', 'Home', 'End'].includes(e.key)) acScan(); });
$('input').addEventListener('scroll', () => { $('chl').scrollTop = $('input').scrollTop; });
document.addEventListener('mousedown', e => { const r = e.target.closest('[data-acr]'); if (r && S.ac) { e.preventDefault(); S.ac.i = +r.dataset.acr; acAccept(false); } else if (e.target.closest('#acm')) e.preventDefault(); });
$('input').addEventListener('keydown', e => {
  if (e.isComposing) return;
  if (e.altKey && ['ArrowUp', 'ArrowDown'].includes(e.key) && !S.ac) {
    e.preventDefault(); e.stopPropagation();
    const s = current(), levels = EFFORTS[s.harness];
    const next = levels[levels.indexOf(s.nextEffort || effortNow(s)) + (e.key === 'ArrowUp' ? 1 : -1)];
    if (next) setEffort(s, next);
    return;
  }
  if (e.key === 'Tab' && e.shiftKey && unsent(current())) {
    e.preventDefault(); const s = current(), ok = HARN.filter(h => harnOk(h));
    return setDraftHarness(s, ok[(ok.indexOf(s.harness) + 1) % ok.length]);
  }
  if (e.key === 'Tab' && e.shiftKey && current() && stepsModes(current())) { e.preventDefault(); return stepMode(current()); }
  if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); if (!e.altKey) send(e.metaKey || e.ctrlKey); return; }
  if ((e.key === 'ArrowUp' || e.key === 'ArrowDown') && !e.altKey && !e.metaKey && !e.ctrlKey) return histStep(e);
});
$('input').addEventListener('input', () => { S.hidx = -1; composing(); renderComposer(); });
$('input').addEventListener('focus', composing);
$('input').addEventListener('blur', () => { composing(); acScan(); });
// Keep the editor and its selection while operating the dock.
$('composer').addEventListener('mousedown', e => {
  if (e.target.closest('button') && !e.target.closest('#requests')) e.preventDefault();
});
// a paste this large becomes an attachment instead of filling the composer
let plainPaste = false;
$('input').addEventListener('keydown', e => { plainPaste = e.shiftKey && (e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'v'; });
$('input').addEventListener('keyup', () => { plainPaste = false; });
$('input').addEventListener('paste', e => {
  const text = e.clipboardData.getData('text');
  if (plainPaste || text.length <= 10000) return;
  e.preventDefault();
  S.paste = { text, lines: text.split('\n').length, kb: Math.ceil(new Blob([text]).size / 1024) };
  renderComposer();
});
// a transcript read at its end stays at its end when the composer grows or shrinks (docks, chips, a longer draft)
new ResizeObserver(() => { const c = $('conv'); if (!S.detached) c.scrollTop = c.scrollHeight; }).observe($('composer'));
// the same holds when the chat pane itself is resized by a divider, and the minimap and find bar follow it
// A scroll event that arrives between a resize and this observer would read the new box as "scrolled away", so the
// scroll handler only judges that for the box this observer last saw.
let convBox = '';
const boxOf = c => c.clientWidth + 'x' + c.clientHeight;
new ResizeObserver(() => { const c = $('conv'); if (!S.detached) c.scrollTop = c.scrollHeight; convBox = boxOf(c); renderMap(); if (S.find) $('findbar').style.top = c.offsetTop + 10 + 'px'; }).observe($('conv'));
$('conv').addEventListener('scroll', () => { const c = $('conv'), d = c.scrollHeight - c.scrollTop - c.clientHeight > 48; if (d !== S.detached && boxOf(c) === convBox) { S.detached = d; updJump(); } if ($('mmap').classList.contains('on')) mapVis(); $('quotebtn').classList.remove('on'); });
window.addEventListener('resize', () => { syncPanes(); renderMap(); if (S.find) $('findbar').style.top = $('conv').offsetTop + 10 + 'px'; });
// panes: a press on a divider drags it; a press inside a pane makes it the active one
document.addEventListener('mousedown', e => {
  const d = e.target.closest('.pane-div'), L = curLayout();
  if (d) {
    e.preventDefault();
    const n = d.node, el = d.parentElement, ax = n.dir === 'row' ? 0 : 1;
    const move = ev => { const r = el.getBoundingClientRect(); setRatio(n, ((ax ? ev.clientY - r.top : ev.clientX - r.left) - .5) / ((ax ? r.height : r.width) - 1)); };
    const up = () => { document.removeEventListener('mousemove', move); d.classList.remove('drag'); document.body.classList.remove('pane-drag'); document.body.style.cursor = ''; };
    d.classList.add('drag'); document.body.classList.add('pane-drag'); document.body.style.cursor = ax ? 'row-resize' : 'col-resize';
    document.addEventListener('mousemove', move); document.addEventListener('mouseup', up, { once: true });
    return;
  }
  if (!L || e.target.closest('#menu, [data-pact], #popup')) return;
  const slot = e.target.closest('.pane-slot');
  if (slot && slot.dataset.leaf !== 'chat') return paneFocus(slot.dataset.leaf);
  if (slot) L.focus = 'chat';
  S.kb = false; panePaint();
});
document.addEventListener('dblclick', e => { const d = e.target.closest('.pane-div'); if (d) setRatio(d.node, .5); });
document.addEventListener('click', e => { const b = e.target.closest('[data-pact]'), slot = b && b.closest('.pane-slot'); if (b) paneAct(b.dataset.pact, slot ? slot.dataset.leaf : 'chat'); });
document.addEventListener('focusin', panePaint);
document.addEventListener('paste', e => { const t = termHasKeys(); if (!t || t.run) return; e.preventDefault(); const v = e.clipboardData.getData('text').split('\n')[0]; t.input = t.input.slice(0, t.cur) + v + t.input.slice(t.cur); t.cur += v.length; termInput(t); });
$('paneArea').addEventListener('contextmenu', e => { const slot = e.target.closest('.pane-slot'); if (!slot || slot.dataset.leaf === 'chat' || slot.dataset.leaf.startsWith('a:')) return; e.preventDefault(); openMenu('pane', slot.dataset.leaf, null, e.clientX, e.clientY); });
$('mmap').addEventListener('mouseover', e => {
  const t = e.target.closest('.tb'); clearTimeout(MAP.closeT);
  if (mapLong()) { if (!MAP.list) { clearTimeout(MAP.openT); MAP.openT = setTimeout(() => { mapList(); const c = $('mlist').querySelector('.mi2.cur'); if (c) { const ms = $('mlist').querySelector('.ms'); ms.scrollTop = c.offsetTop - ms.clientHeight / 2; } }, 200); } return; }
  mapPop(t ? +t.dataset.k : null);
});
const mapLeave = () => { clearTimeout(MAP.openT); mapPop(null); if (MAP.list && !$('mlist').contains(document.activeElement)) MAP.closeT = setTimeout(mapClose, 150); };
$('mmap').addEventListener('mouseleave', mapLeave);
$('mlist').addEventListener('mouseleave', mapLeave);
$('mlist').addEventListener('mouseenter', () => clearTimeout(MAP.closeT));
$('mmap').addEventListener('click', e => {
  const t = e.target.closest('.tb'); if (!t) return; e.stopPropagation(); mapGo(MAP.ids[+t.dataset.k]);
});
$('mlist').addEventListener('click', e => { const r = e.target.closest('.mi2'); if (r) { e.stopPropagation(); mapGo(+r.dataset.i); } });
$('mlist').addEventListener('input', e => { MAP.q = e.target.value; MAP.kb = MAP.q.trim() ? 0 : -1; mapList(); });
$('mlist').addEventListener('keydown', e => {
  const rows = [...$('mlist').querySelectorAll('.mi2')];
  if (e.key === 'ArrowDown' || e.key === 'ArrowUp') { e.preventDefault(); MAP.kb = Math.max(0, Math.min(rows.length - 1, MAP.kb + (e.key === 'ArrowDown' ? 1 : -1))); mapList(); $('mlist').querySelector('.mi2.kb')?.scrollIntoView({ block: 'nearest' }); }
  else if (e.key === 'Enter') { e.preventDefault(); const r = rows[Math.max(0, MAP.kb)]; if (r) { mapGo(+r.dataset.i); mapClose(); } }
  else if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); mapClose(); }
});
$('mlist').addEventListener('focusout', e => { if (!$('mlist').contains(e.relatedTarget)) MAP.closeT = setTimeout(mapClose, 150); });
$('findQ').addEventListener('input', e => { S.find.q = e.target.value; runFind(0); $('findQ').focus(); });
$('findQ').addEventListener('keydown', e => {
  if (e.key === 'Enter') { e.preventDefault(); return runFind(e.shiftKey ? -1 : 1); }
  if (e.key === 'Escape') { e.preventDefault(); e.stopPropagation(); closeFind(); }
});
